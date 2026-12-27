//! Wavefront OBJ (with MTL diffuse colour) and STL, ascii and binary.
use super::{z_up, Mesh, GREY};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

fn three<'a>(it: &mut impl Iterator<Item = &'a str>) -> Result<[f32; 3]> {
    let mut r = [0.0; 3];
    for v in &mut r {
        let s = it.next().ok_or_else(|| anyhow!("expected three numbers"))?;
        *v = s.parse().map_err(|_| anyhow!("not a number: {s:?}"))?;
    }
    Ok(r)
}

fn mtl(path: &Path, out: &mut HashMap<String, [f32; 3]>) {
    // A missing material library only costs colour, as in Blender.
    let Ok(meta) = std::fs::metadata(path) else { return };
    if !meta.is_file() || meta.len() > 16 << 20 {
        return;
    }
    let Ok(bytes) = std::fs::read(path) else { return };
    let mut name = String::new();
    for line in String::from_utf8_lossy(&bytes).lines() {
        let line = line.trim();
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match word {
            "newmtl" => name = rest.trim().to_string(),
            "Kd" => {
                if let Ok(c) = three(&mut rest.split_whitespace()) {
                    out.insert(name.clone(), c);
                }
            }
            _ => {}
        }
    }
}

/// OBJ indices are 1-based, or negative counting back from the latest.
fn index(s: &str, len: usize) -> Result<usize> {
    let i: i64 = s.parse().map_err(|_| anyhow!("bad index {s:?}"))?;
    let k = if i < 0 { len as i64 + i } else { i - 1 };
    if k < 0 || k as usize >= len {
        bail!("index {i} is out of range ({len} defined)");
    }
    Ok(k as usize)
}

pub(super) fn obj(path: &Path) -> Result<Mesh> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let (mut v, mut vn): (Vec<[f32; 3]>, Vec<[f32; 3]>) = (Vec::new(), Vec::new());
    let mut mats = HashMap::new();
    let mut verts: HashMap<(usize, usize), u32> = HashMap::new();
    let mut mesh = Mesh::empty();
    let mut color: Option<u32> = None;
    let mut parts = HashSet::new();
    let mut part = 0usize;
    let mut face = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut it = line.split_whitespace();
        let at = || format!("OBJ line {}", n + 1);
        match it.next() {
            Some("v") => {
                if v.len() >= super::MAX_VERTS {
                    bail!("model is too large: more than {} vertices", super::MAX_VERTS);
                }
                v.push(z_up(three(&mut it).with_context(at)?));
            }
            Some("vn") => {
                if vn.len() >= super::MAX_VERTS {
                    bail!("model is too large: too many normals");
                }
                vn.push(z_up(three(&mut it).with_context(at)?));
            }
            Some("f") => {
                face.clear();
                for corner in it {
                    let mut f = corner.split('/');
                    let p = index(f.next().unwrap_or_default(), v.len()).with_context(at)?;
                    let nn = match f.nth(1).filter(|s| !s.is_empty()) {
                        Some(s) => index(s, vn.len()).with_context(at)?,
                        None => usize::MAX,
                    };
                    mesh.room(1, 0)?;
                    let id = *verts.entry((p, nn)).or_insert_with(|| {
                        mesh.pos.push(v[p]);
                        mesh.nrm.push(vn.get(nn).copied().unwrap_or([0.0; 3]));
                        (mesh.pos.len() - 1) as u32
                    });
                    face.push(id);
                }
                if face.len() < 3 {
                    continue;
                }
                mesh.room(0, face.len() - 2)?;
                let c = match color {
                    Some(c) => c,
                    None => *color.insert(mesh.color(GREY)),
                };
                // A fan: right for the convex faces modellers export.
                for k in 1..face.len() - 1 {
                    mesh.tris.push([face[0], face[k], face[k + 1]]);
                    mesh.mat.push(c);
                }
                parts.insert(part);
            }
            Some("o" | "g") => part += 1,
            Some("usemtl") => {
                let name = it.collect::<Vec<_>>().join(" ");
                let c = mats.get(&name).copied().unwrap_or(GREY);
                color = Some(mesh.color(c));
            }
            Some("mtllib") => {
                let name = line.trim().strip_prefix("mtllib").unwrap_or_default().trim();
                if Path::new(name).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
                    mtl(&path.parent().unwrap_or(Path::new(".")).join(name), &mut mats);
                }
            }
            _ => {}
        }
    }
    mesh.parts = parts.len();
    mesh.finish()
}

pub(super) fn stl(path: &Path) -> Result<Mesh> {
    let b = std::fs::read(path)?;
    let declared = b.get(80..84).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize);
    let size = declared.and_then(|n| n.checked_mul(50)).and_then(|n| n.checked_add(84));
    let ascii = b.iter().position(|c| !c.is_ascii_whitespace()).is_some_and(|i| b[i..].starts_with(b"solid"));
    let mut mesh = Mesh::empty();
    let color = mesh.color(GREY);
    let mut welded: HashMap<[u32; 3], u32> = HashMap::new();
    let mut push = |mesh: &mut Mesh, tri: [[f32; 3]; 3]| -> Result<()> {
        mesh.room(0, 1)?;
        let t = tri.map(|p| {
            *welded.entry(p.map(f32::to_bits)).or_insert_with(|| {
                mesh.pos.push(p);
                mesh.nrm.push([0.0; 3]);
                (mesh.pos.len() - 1) as u32
            })
        });
        mesh.tris.push(t);
        mesh.mat.push(color);
        Ok(())
    };
    // Binary files may also begin with "solid", so an exact length wins.
    if size == Some(b.len()) || (!ascii && size.is_some_and(|s| s <= b.len())) {
        let n = declared.unwrap_or(0);
        if n > super::MAX_TRIS {
            bail!("model is too large: {n} triangles (limit {}); decimate it before viewing", super::MAX_TRIS);
        }
        for r in b[84..84 + n * 50].chunks_exact(50) {
            let f = |i: usize| f32::from_le_bytes([r[i], r[i + 1], r[i + 2], r[i + 3]]);
            push(&mut mesh, [12, 24, 36].map(|o| [f(o), f(o + 4), f(o + 8)]))?;
        }
    } else if ascii {
        let text = std::str::from_utf8(&b).map_err(|_| anyhow!("truncated or corrupt STL"))?;
        let mut it = text.split_ascii_whitespace();
        let mut tri = Vec::with_capacity(3);
        let mut ended = false;
        while let Some(w) = it.next() {
            match w {
                "vertex" => tri.push(three(&mut it).context("ascii STL vertex")?),
                "endloop" => {
                    if tri.len() != 3 {
                        bail!("ascii STL facet has {} vertices", tri.len());
                    }
                    push(&mut mesh, [tri[0], tri[1], tri[2]])?;
                    tri.clear();
                }
                "endsolid" => ended = true,
                _ => {}
            }
        }
        if !ended || !tri.is_empty() {
            bail!("truncated ascii STL");
        }
    } else {
        bail!("truncated or corrupt STL");
    }
    mesh.parts = 1;
    mesh.finish()
}
