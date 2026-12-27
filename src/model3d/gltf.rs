//! glTF 2.0 (.glb and .gltf): scene transforms, rest-pose skins, indices, base colour factor.
use super::{check_file, z_up, Mesh, NeedsBlender, GREY, MAX_VERTS};
use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::path::{Component, Path};

/// Required extensions that change nothing about geometry or base colour factor.
fn harmless(ext: &str) -> bool {
    ext.starts_with("KHR_materials_") || matches!(ext, "KHR_texture_transform" | "EXT_texture_webp" | "KHR_texture_basisu" | "EXT_texture_avif" | "KHR_mesh_quantization" | "KHR_lights_punctual" | "KHR_xmp_json_ld")
}

/// Column-major 4x4, as glTF stores it.
type M = [f32; 16];
const IDENTITY: M = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

fn mul(a: &M, b: &M) -> M {
    let mut r = [0.0; 16];
    for c in 0..4 {
        for row in 0..4 {
            r[c * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[c * 4 + k]).sum();
        }
    }
    r
}
fn point(m: &M, p: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r])
}
/// Cofactor matrix times the sign of the determinant: correct normals under any scale or mirror.
fn normal(m: &M, n: [f32; 3]) -> [f32; 3] {
    let col = |i: usize| [m[i * 4], m[i * 4 + 1], m[i * 4 + 2]];
    let (a, b, c) = (col(0), col(1), col(2));
    let (x, y, z) = (super::cross(b, c), super::cross(c, a), super::cross(a, b));
    let s = if super::dot(a, x) < 0.0 { -1.0 } else { 1.0 };
    [0, 1, 2].map(|r| s * (x[r] * n[0] + y[r] * n[1] + z[r] * n[2]))
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}
fn uint(v: &Value, k: &str) -> Option<usize> {
    v.get(k).and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok())
}
fn floats<const N: usize>(v: &Value, k: &str, d: [f32; N]) -> Result<[f32; N]> {
    let Some(a) = v.get(k) else { return Ok(d) };
    let a = a.as_array().filter(|a| a.len() == N).ok_or_else(|| anyhow!("{k} must hold {N} numbers"))?;
    let mut r = d;
    for (o, x) in r.iter_mut().zip(a) {
        *o = x.as_f64().ok_or_else(|| anyhow!("{k} must hold numbers"))? as f32;
    }
    Ok(r)
}

fn local(node: &Value) -> Result<M> {
    if node.get("matrix").is_some() {
        return floats(node, "matrix", IDENTITY);
    }
    let t = floats(node, "translation", [0.0; 3])?;
    let [x, y, z, w] = floats(node, "rotation", [0.0, 0.0, 0.0, 1.0])?;
    let s = floats(node, "scale", [1.0; 3])?;
    let l = (x * x + y * y + z * z + w * w).sqrt();
    let [x, y, z, w] = if l > 1e-9 { [x / l, y / l, z / l, w / l] } else { [0.0, 0.0, 0.0, 1.0] };
    Ok([
        (1. - 2. * (y * y + z * z)) * s[0], 2. * (x * y + z * w) * s[0], 2. * (x * z - y * w) * s[0], 0.,
        2. * (x * y - z * w) * s[1], (1. - 2. * (x * x + z * z)) * s[1], 2. * (y * z + x * w) * s[1], 0.,
        2. * (x * z + y * w) * s[2], 2. * (y * z - x * w) * s[2], (1. - 2. * (x * x + y * y)) * s[2], 0.,
        t[0], t[1], t[2], 1.,
    ])
}

struct Doc {
    json: Value,
    buffers: Vec<Vec<u8>>,
}

struct Data {
    width: usize,
    values: Vec<f32>,
    /// Exact integers, for indices and joints (f32 would round large ones).
    ints: Vec<u32>,
}

impl Doc {
    fn accessor(&self, i: usize, integers: bool) -> Result<Data> {
        let a = arr(&self.json, "accessors").get(i).ok_or_else(|| anyhow!("accessor {i} is missing"))?;
        if a.get("sparse").is_some() {
            return Err(NeedsBlender("sparse accessors".into()).into());
        }
        let width = match a.get("type").and_then(Value::as_str) {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            Some("MAT4") => 16,
            t => bail!("accessor {i} has unsupported type {t:?}"),
        };
        let kind = uint(a, "componentType").ok_or_else(|| anyhow!("accessor {i} has no componentType"))?;
        let size = match kind {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            k => bail!("accessor {i} has unknown componentType {k}"),
        };
        let count = uint(a, "count").ok_or_else(|| anyhow!("accessor {i} has no count"))?;
        if count > MAX_VERTS.max(super::MAX_TRIS * 3) {
            bail!("model is too large: accessor {i} has {count} entries");
        }
        let vi = uint(a, "bufferView").ok_or_else(|| anyhow!("accessor {i} has no bufferView"))?;
        let view = arr(&self.json, "bufferViews").get(vi).ok_or_else(|| anyhow!("bufferView {vi} is missing"))?;
        let buf = uint(view, "buffer").and_then(|b| self.buffers.get(b)).ok_or_else(|| anyhow!("bufferView {vi} names no buffer"))?;
        let start = uint(view, "byteOffset").unwrap_or(0);
        let len = uint(view, "byteLength").ok_or_else(|| anyhow!("bufferView {vi} has no byteLength"))?;
        let slice = start.checked_add(len).and_then(|end| buf.get(start..end)).ok_or_else(|| anyhow!("bufferView {vi} runs past its buffer (truncated file?)"))?;
        let elem = size * width;
        let stride = uint(view, "byteStride").filter(|&s| s != 0).unwrap_or(elem);
        let offset = uint(a, "byteOffset").unwrap_or(0);
        if count > 0 {
            let end = (count - 1).checked_mul(stride).and_then(|n| n.checked_add(offset)).and_then(|n| n.checked_add(elem));
            if stride < elem || end.is_none_or(|e| e > slice.len()) {
                bail!("accessor {i} runs past its bufferView");
            }
        }
        let norm = a.get("normalized").and_then(Value::as_bool).unwrap_or(false);
        let total = count * width;
        let mut d = Data { width, values: Vec::new(), ints: Vec::new() };
        if integers {
            d.ints.reserve_exact(total);
        } else {
            d.values.reserve_exact(total);
        }
        for n in 0..count {
            let e = &slice[offset + n * stride..][..elem];
            for c in e.chunks_exact(size) {
                if integers {
                    d.ints.push(match kind {
                        5121 => c[0] as u32,
                        5123 => u16::from_le_bytes([c[0], c[1]]) as u32,
                        5125 => u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
                        k => bail!("accessor {i}: componentType {k} cannot be an index"),
                    });
                } else {
                    let (v, max) = match kind {
                        5120 => (c[0] as i8 as f32, 127.0),
                        5121 => (c[0] as f32, 255.0),
                        5122 => (i16::from_le_bytes([c[0], c[1]]) as f32, 32767.0),
                        5123 => (u16::from_le_bytes([c[0], c[1]]) as f32, 65535.0),
                        5125 => (u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32, u32::MAX as f32),
                        _ => (f32::from_le_bytes([c[0], c[1], c[2], c[3]]), 1.0),
                    };
                    d.values.push(if norm && kind != 5126 { (v / max).max(-1.0) } else { v });
                }
            }
        }
        Ok(d)
    }

    fn vec3(&self, i: usize) -> Result<Vec<[f32; 3]>> {
        let d = self.accessor(i, false)?;
        if d.width != 3 {
            bail!("accessor {i} should be VEC3");
        }
        Ok(d.values.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
    }

    /// Rest-pose skinning: one matrix per vertex, blended from the joints.
    fn skin(&self, skin: usize, attrs: &Value, verts: usize, globals: &[M]) -> Result<Option<Vec<M>>> {
        let (Some(ji), Some(wi)) = (uint(attrs, "JOINTS_0"), uint(attrs, "WEIGHTS_0")) else { return Ok(None) };
        let s = arr(&self.json, "skins").get(skin).ok_or_else(|| anyhow!("skin {skin} is missing"))?;
        let inverse = match uint(s, "inverseBindMatrices") {
            Some(i) => self.accessor(i, false)?.values,
            None => Vec::new(),
        };
        let mut joints = Vec::new();
        for (n, j) in arr(s, "joints").iter().enumerate() {
            let g = j.as_u64().and_then(|j| globals.get(j as usize)).ok_or_else(|| anyhow!("skin {skin} names a missing joint"))?;
            let ib: M = inverse.get(n * 16..n * 16 + 16).and_then(|s| s.try_into().ok()).unwrap_or(IDENTITY);
            joints.push(mul(g, &ib));
        }
        let j = self.accessor(ji, true)?;
        let w = self.accessor(wi, false)?;
        if j.width != 4 || w.width != 4 || j.ints.len() != verts * 4 || w.values.len() != verts * 4 {
            bail!("skin attributes do not match the vertex count");
        }
        let mut out = Vec::with_capacity(verts);
        for v in 0..verts {
            let ws = &w.values[v * 4..v * 4 + 4];
            let sum: f32 = ws.iter().sum();
            if sum.abs() < 1e-6 {
                out.push(IDENTITY);
                continue;
            }
            let mut m = [0.0; 16];
            for k in 0..4 {
                if ws[k] != 0.0 {
                    let jm = joints.get(j.ints[v * 4 + k] as usize).ok_or_else(|| anyhow!("vertex names a joint outside its skin"))?;
                    for (o, x) in m.iter_mut().zip(jm) {
                        *o += x * ws[k] / sum;
                    }
                }
            }
            out.push(m);
        }
        Ok(Some(out))
    }

    fn emit(&self, mesh: &mut Mesh, node: &Value, world: &M, globals: &[M]) -> Result<()> {
        let Some(mi) = uint(node, "mesh") else { return Ok(()) };
        let m = arr(&self.json, "meshes").get(mi).ok_or_else(|| anyhow!("mesh {mi} is missing"))?;
        for prim in arr(m, "primitives") {
            let mode = uint(prim, "mode").unwrap_or(4);
            if !(4..=6).contains(&mode) {
                continue; // points and lines have no surface
            }
            let attrs = prim.get("attributes").ok_or_else(|| anyhow!("primitive without attributes"))?;
            let pi = uint(attrs, "POSITION").ok_or_else(|| anyhow!("primitive without POSITION"))?;
            let pos = self.vec3(pi)?;
            let idx: Vec<u32> = match uint(prim, "indices") {
                Some(i) => self.accessor(i, true)?.ints,
                None => (0..pos.len() as u32).collect(),
            };
            if let Some(bad) = idx.iter().find(|&&i| i as usize >= pos.len()) {
                bail!("index {bad} is out of range ({} vertices)", pos.len());
            }
            let count = match mode {
                4 => idx.len() / 3,
                _ => idx.len().saturating_sub(2),
            };
            mesh.room(pos.len(), count)?;
            let nrm = match uint(attrs, "NORMAL") {
                Some(i) => Some(self.vec3(i)?).filter(|n| n.len() == pos.len()),
                None => None,
            };
            let skin = match uint(node, "skin") {
                Some(s) => self.skin(s, attrs, pos.len(), globals)?,
                None => None,
            };
            let color = uint(prim, "material")
                .map(|i| -> Result<[f32; 3]> {
                    let mat = arr(&self.json, "materials").get(i).ok_or_else(|| anyhow!("material {i} is missing"))?;
                    let pbr = mat.get("pbrMetallicRoughness").unwrap_or(&Value::Null);
                    let c = floats(pbr, "baseColorFactor", [1.0; 4])?;
                    // An untouched factor under a texture would glare white; show it as grey.
                    Ok(if pbr.get("baseColorTexture").is_some() && c[..3] == [1.0; 3] { GREY } else { [c[0], c[1], c[2]] })
                })
                .transpose()?
                .unwrap_or(GREY);
            // COLOR_0 multiplies the base colour; the viewer keeps one colour per triangle.
            let tint = match uint(attrs, "COLOR_0") {
                Some(i) => Some(self.accessor(i, false)?).filter(|d| d.width >= 3 && d.values.len() == pos.len() * d.width),
                None => None,
            };
            let flat = if tint.is_none() { mesh.color(color) } else { 0 };
            let base = mesh.pos.len() as u32;
            for (v, p) in pos.iter().enumerate() {
                let mat = skin.as_ref().map(|s| &s[v]).unwrap_or(world);
                mesh.pos.push(z_up(point(mat, *p)));
                mesh.nrm.push(nrm.as_ref().map(|n| z_up(normal(mat, n[v]))).unwrap_or([0.0; 3]));
            }
            for t in 0..count {
                let [a, b, c] = match mode {
                    4 => [idx[t * 3], idx[t * 3 + 1], idx[t * 3 + 2]],
                    5 if t % 2 == 1 => [idx[t + 1], idx[t], idx[t + 2]],
                    5 => [idx[t], idx[t + 1], idx[t + 2]],
                    _ => [idx[0], idx[t + 1], idx[t + 2]],
                };
                mesh.tris.push([base + a, base + b, base + c]);
                let m = match &tint {
                    Some(d) => {
                        let at = |v: u32, k: usize| d.values[v as usize * d.width + k];
                        mesh.color([0, 1, 2].map(|k| color[k] * (at(a, k) + at(b, k) + at(c, k)) / 3.0))
                    }
                    None => flat,
                };
                mesh.mat.push(m);
            }
            mesh.parts += 1;
        }
        Ok(())
    }
}

fn read_u32(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| anyhow!("truncated GLB"))
}

/// Splits a GLB into its JSON and optional binary chunk.
fn chunks(b: &[u8]) -> Result<(&[u8], Option<&[u8]>)> {
    if read_u32(b, 4)? != 2 {
        bail!("only glTF 2.0 is supported");
    }
    let total = read_u32(b, 8)? as usize;
    if total > b.len() {
        bail!("truncated GLB: header says {total} bytes, file has {}", b.len());
    }
    let (mut at, mut json, mut bin) = (12, None, None);
    while at + 8 <= total {
        let len = read_u32(b, at)? as usize;
        let kind = read_u32(b, at + 4)?;
        let data = (at + 8).checked_add(len).and_then(|e| b.get(at + 8..e)).ok_or_else(|| anyhow!("truncated GLB chunk"))?;
        match kind {
            0x4E4F534A => json = Some(data),
            0x004E4942 => bin = Some(data),
            _ => {}
        }
        at += 8 + len;
    }
    Ok((json.ok_or_else(|| anyhow!("GLB has no JSON chunk"))?, bin))
}

fn unescape(uri: &str) -> String {
    let b = uri.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn load(path: &Path) -> Result<Mesh> {
    let bytes = std::fs::read(path)?;
    let (text, bin) = if bytes.starts_with(b"glTF") { chunks(&bytes)? } else { (bytes.as_slice(), None) };
    let json: Value = serde_json::from_slice(text).context("not valid glTF JSON")?;
    let version = json.pointer("/asset/version").and_then(Value::as_str).ok_or_else(|| anyhow!("not a glTF file (no asset.version)"))?;
    if !version.starts_with('2') {
        bail!("glTF {version} is not supported, only 2.x");
    }
    let hard: Vec<&str> = arr(&json, "extensionsRequired").iter().filter_map(Value::as_str).filter(|e| !harmless(e)).collect();
    if !hard.is_empty() {
        return Err(NeedsBlender(format!("compressed or unsupported glTF extension {}", hard.join(", "))).into());
    }
    let mut buffers = Vec::new();
    let mut total = 0u64;
    for (i, b) in arr(&json, "buffers").iter().enumerate() {
        let want = uint(b, "byteLength").ok_or_else(|| anyhow!("buffer {i} has no byteLength"))?;
        let data = match b.get("uri").and_then(Value::as_str) {
            None => bin.filter(|_| i == 0).ok_or_else(|| anyhow!("buffer {i} has no data"))?.to_vec(),
            Some(u) if u.starts_with("data:") => {
                let (_, enc) = u.split_once(";base64,").ok_or_else(|| anyhow!("buffer {i}: data URI is not base64"))?;
                STANDARD.decode(enc).with_context(|| format!("buffer {i}: bad base64"))?
            }
            Some(u) => {
                let rel = unescape(u);
                // A model may only pull in files that sit beside it.
                if !Path::new(&rel).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
                    bail!("buffer {i} points outside the model's folder: {rel}");
                }
                let file = path.parent().unwrap_or(Path::new(".")).join(&rel);
                check_file(&file)?;
                std::fs::read(&file)?
            }
        };
        if data.len() < want {
            bail!("buffer {i} is truncated: {} of {want} bytes", data.len());
        }
        total += data.len() as u64;
        if total > super::MAX_FILE {
            bail!("model buffers are too large");
        }
        buffers.push(data);
    }
    let doc = Doc { json, buffers };

    let nodes = arr(&doc.json, "nodes");
    if nodes.len() > 100_000 {
        bail!("model is too large: {} nodes", nodes.len());
    }
    let mut child = vec![false; nodes.len()];
    for n in nodes {
        for c in arr(n, "children") {
            let c = c.as_u64().map(|c| c as usize).filter(|&c| c < nodes.len()).ok_or_else(|| anyhow!("node has a missing child"))?;
            child[c] = true;
        }
    }
    // Every node's world matrix; skins may use joints from anywhere in the file.
    let mut globals = vec![IDENTITY; nodes.len()];
    let mut seen = vec![false; nodes.len()];
    let mut stack: Vec<(usize, M)> = (0..nodes.len()).filter(|&i| !child[i]).map(|i| (i, IDENTITY)).collect();
    while let Some((i, parent)) = stack.pop() {
        if std::mem::replace(&mut seen[i], true) {
            bail!("node hierarchy is not a tree");
        }
        globals[i] = mul(&parent, &local(&nodes[i])?);
        stack.extend(arr(&nodes[i], "children").iter().filter_map(Value::as_u64).map(|c| (c as usize, globals[i])));
    }
    // A loop with no root is never reached from one.
    if seen.contains(&false) {
        bail!("node hierarchy is not a tree");
    }
    // Draw only what the default scene reaches.
    let scene = arr(&doc.json, "scenes").get(uint(&doc.json, "scene").unwrap_or(0));
    let mut todo: Vec<usize> = match scene {
        Some(s) => arr(s, "nodes").iter().filter_map(Value::as_u64).map(|n| n as usize).collect(),
        None => (0..nodes.len()).filter(|&i| !child[i]).collect(),
    };
    todo.reverse();
    let mut mesh = Mesh::empty();
    let mut drawn = vec![false; nodes.len()];
    while let Some(i) = todo.pop() {
        let node = nodes.get(i).ok_or_else(|| anyhow!("scene names a missing node"))?;
        if std::mem::replace(&mut drawn[i], true) {
            continue;
        }
        doc.emit(&mut mesh, node, &globals[i], &globals)?;
        todo.extend(arr(node, "children").iter().rev().filter_map(Value::as_u64).map(|c| c as usize));
    }
    mesh.finish()
}
