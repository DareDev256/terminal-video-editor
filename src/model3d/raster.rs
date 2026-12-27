//! A tiled visibility-buffer rasteriser. Four samples per pixel; each pixel is shaded once per
//! distinct triangle in it, so anti-aliasing costs coverage tests, not lighting.
use super::{add, cross, dot, scale, sub, Camera, Mesh, Shading, View};
use crate::media::Image;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Samples per pixel along each axis.
const SS: usize = 2;
/// Output rows per band, the unit of parallel work.
const BAND: usize = 16;
const EMPTY: u32 = u32::MAX;
const LINE: u32 = 0x8000_0000;

/// A vertex in view space (x right, y up, z forward) and in sample space.
#[derive(Clone, Copy, Default)]
struct Vert {
    v: [f32; 3],
    s: [f32; 2],
    /// Larger is nearer, and linear across the screen.
    d: f32,
}

#[derive(Clone, Copy)]
struct Proj {
    cx: f32,
    cy: f32,
    k: f32,
    ortho: bool,
    near: f32,
}

impl Proj {
    fn vert(&self, v: [f32; 3]) -> Vert {
        if self.ortho {
            Vert { v, s: [self.cx + v[0] * self.k, self.cy - v[1] * self.k], d: -v[2] }
        } else {
            let iz = 1.0 / v[2].max(self.near);
            Vert { v, s: [self.cx + v[0] * self.k * iz, self.cy - v[1] * self.k * iz], d: iz }
        }
    }
    fn visible(&self, z: f32) -> bool {
        self.ortho || z >= self.near
    }
    /// Where the edge a-b meets the near plane.
    fn cut(&self, a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        let t = (self.near - a[2]) / (b[2] - a[2]);
        let mut p = add(a, scale(sub(b, a), t));
        p[2] = self.near;
        p
    }
}

/// Edge functions and a depth plane, relative to the first corner for precision.
struct Setup {
    origin: [f32; 2],
    e: [[f32; 3]; 3],
    depth: [f32; 3],
    x: [u32; 2],
    y: [u32; 2],
    id: u32,
}

fn setup(p: [Vert; 3], id: u32, w: usize, h: usize) -> Option<Setup> {
    let lo = |i: usize| p[0].s[i].min(p[1].s[i]).min(p[2].s[i]);
    let hi = |i: usize| p[0].s[i].max(p[1].s[i]).max(p[2].s[i]);
    // Sample centres sit at n + 0.5.
    let x0 = (lo(0) - 0.5).ceil().max(0.0);
    let x1 = (hi(0) - 0.5).floor().min(w as f32 - 1.0);
    let y0 = (lo(1) - 0.5).ceil().max(0.0);
    let y1 = (hi(1) - 0.5).floor().min(h as f32 - 1.0);
    if !(x0 <= x1 && y0 <= y1) {
        return None;
    }
    let origin = p[0].s;
    let q = p.map(|v| [v.s[0] - origin[0], v.s[1] - origin[1]]);
    let area = (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[1][1] - q[0][1]) * (q[2][0] - q[0][0]);
    if !(area.abs() > 1e-8) || !area.is_finite() {
        return None;
    }
    let inv = 1.0 / area;
    // e[i] is the barycentric weight of corner i as a*x + b*y + c.
    let e = [(1, 2), (2, 0), (0, 1)].map(|(i, j): (usize, usize)| {
        [(q[i][1] - q[j][1]) * inv, (q[j][0] - q[i][0]) * inv, (q[i][0] * q[j][1] - q[i][1] * q[j][0]) * inv]
    });
    let depth = [0, 1, 2].map(|k| e[0][k] * p[0].d + e[1][k] * p[1].d + e[2][k] * p[2].d);
    Some(Setup { origin, e, depth, x: [x0 as u32, x1 as u32], y: [y0 as u32, y1 as u32], id })
}

struct Line {
    a: [f32; 3],
    b: [f32; 3],
    color: u32,
}

/// The ground grid with its axes. In an axis view it stands behind the model, as Blender's does.
fn grid(mesh: &Mesh, view: &View, cam: &Camera, p: &Proj) -> (Vec<Line>, Vec<[f32; 3]>) {
    // The two in-plane axes and the one the plane is flat in.
    let (u, v, n) = if cam.ortho && view.pitch.sin().abs() < 0.5 {
        if view.yaw.cos().abs() > 0.5 { (0, 2, 1) } else { (1, 2, 0) }
    } else {
        (0, 1, 2)
    };
    let level = if n == 2 { mesh.min[2] - mesh.radius * 0.001 } else if cam.back[n] > 0.0 { mesh.min[n] - mesh.radius } else { mesh.max[n] + mesh.radius };
    let r = mesh.radius;
    let raw = r / 4.0;
    let pow = 10f32.powf(raw.log10().floor());
    let step = pow * if raw / pow >= 5.0 { 5.0 } else if raw / pow >= 2.0 { 2.0 } else { 1.0 };
    let half = 18i64;
    let mid = [(mesh.center[u] / step).round() as i64, (mesh.center[v] / step).round() as i64];
    let reach = half as f32 * step;
    let axis_color = [[0.50, 0.045, 0.075], [0.16, 0.37, 0.012], [0.025, 0.17, 0.50]];
    let mut lines = Vec::new();
    let mut colors = Vec::new();
    for (along, across, m) in [(u, v, 1usize), (v, u, 0usize)] {
        let other = 1 - m;
        for i in -half..=half {
            let k = mid[m] + i;
            let at = k as f32 * step;
            let base = if k == 0 { axis_color[along] } else if k % 10 == 0 { [0.052; 3] } else { [0.022; 3] };
            const SEGS: i64 = 24;
            for s in 0..SEGS {
                let t = |s: i64| mid[other] as f32 * step - reach + 2.0 * reach * s as f32 / SEGS as f32;
                let (t0, t1) = (t(s), t(s + 1));
                let d = ((at - mesh.center[across]).powi(2) + ((t0 + t1) * 0.5 - mesh.center[along]).powi(2)).sqrt();
                let fade = (1.0 - d / reach).clamp(0.0, 1.0).powf(1.3);
                if fade <= 0.01 {
                    continue;
                }
                let mut a = [0.0; 3];
                a[n] = level;
                a[across] = at;
                let mut b = a;
                a[along] = t0;
                b[along] = t1;
                push_line(&mut lines, &mut colors, cam, p, a, b, scale(base, fade));
            }
        }
    }
    // The vertical axis, where the ground grid is showing.
    if n == 2 && !cam.ortho {
        let a = [0.0, 0.0, level];
        if (mesh.center[0].powi(2) + mesh.center[1].powi(2)).sqrt() < reach {
            push_line(&mut lines, &mut colors, cam, p, a, [0.0, 0.0, mesh.max[2].max(0.0) + r * 0.25], scale(axis_color[2], 0.8));
        }
    }
    (lines, colors)
}

fn to_view(cam: &Camera, p: [f32; 3]) -> [f32; 3] {
    let d = sub(p, cam.eye);
    [dot(d, cam.right), dot(d, cam.up), -dot(d, cam.back)]
}

fn push_line(lines: &mut Vec<Line>, colors: &mut Vec<[f32; 3]>, cam: &Camera, p: &Proj, a: [f32; 3], b: [f32; 3], color: [f32; 3]) {
    let (mut a, mut b) = (to_view(cam, a), to_view(cam, b));
    match (p.visible(a[2]), p.visible(b[2])) {
        (false, false) => return,
        (false, true) => a = p.cut(a, b),
        (true, false) => b = p.cut(b, a),
        _ => {}
    }
    let (a, b) = (p.vert(a), p.vert(b));
    lines.push(Line { a: [a.s[0], a.s[1], a.d], b: [b.s[0], b.s[1], b.d], color: colors.len() as u32 });
    colors.push(color);
}

/// Draws the part of a line inside rows y0..y1, one pixel (SS samples) thick.
fn draw_line(l: &Line, depth: &mut [f32], ids: &mut [u32], w: usize, y0: usize, y1: usize) {
    let d = [l.b[0] - l.a[0], l.b[1] - l.a[1]];
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    let pad = SS as f32;
    for (k, lo, hi) in [(0usize, -pad, w as f32 + pad), (1, y0 as f32 - pad, y1 as f32 + pad)] {
        if d[k].abs() < 1e-9 {
            if l.a[k] < lo || l.a[k] > hi {
                return;
            }
        } else {
            let (a, b) = ((lo - l.a[k]) / d[k], (hi - l.a[k]) / d[k]);
            t0 = t0.max(a.min(b));
            t1 = t1.min(a.max(b));
        }
    }
    if !(t0 < t1) {
        return;
    }
    let steep = d[1].abs() > d[0].abs();
    let len = if steep { d[1].abs() } else { d[0].abs() } * (t1 - t0);
    let n = (len.ceil() as usize).clamp(1, 65536);
    for i in 0..=n {
        let t = t0 + (t1 - t0) * i as f32 / n as f32;
        let (x, y, z) = (l.a[0] + d[0] * t, l.a[1] + d[1] * t, l.a[2] + (l.b[2] - l.a[2]) * t);
        for o in 0..SS {
            let off = o as f32 - (SS as f32 - 1.0) * 0.5;
            let (px, py) = if steep { (x + off, y) } else { (x, y + off) };
            if px < 0.0 || py < y0 as f32 {
                continue;
            }
            let (px, py) = (px as usize, py as usize);
            if px >= w || py >= y1 {
                continue;
            }
            let at = (py - y0) * w + px;
            if z > depth[at] {
                depth[at] = z;
                ids[at] = LINE | l.color;
            }
        }
    }
}

fn fill(s: &Setup, depth: &mut [f32], ids: &mut [u32], w: usize, y0: usize, y1: usize) {
    let (ya, yb) = ((s.y[0] as usize).max(y0), (s.y[1] as usize).min(y1 - 1));
    let (xa, xb) = (s.x[0] as usize, s.x[1] as usize);
    // Slightly generous, so neighbours never leave a pinhole between them.
    const IN: f32 = -2e-5;
    let wide = xb - xa > 12;
    for y in ya..=yb {
        let py = y as f32 + 0.5 - s.origin[1];
        let row = s.e.map(|e| e[1] * py + e[2]);
        let (mut a, mut b) = (xa, xb);
        if wide {
            // Solve each edge for this row instead of walking the empty half of the box.
            let (mut lo, mut hi) = (xa as f32, xb as f32);
            for k in 0..3 {
                let ex = s.e[k][0];
                let x = (IN - row[k]) / ex + s.origin[0] - 0.5;
                if ex > 1e-12 {
                    lo = lo.max(x - 1.0);
                } else if ex < -1e-12 {
                    hi = hi.min(x + 1.0);
                }
            }
            if !(lo <= hi) {
                continue;
            }
            (a, b) = (lo.max(0.0) as usize, hi as usize);
        }
        let base = (y - y0) * w;
        for x in a..=b.min(xb) {
            let px = x as f32 + 0.5 - s.origin[0];
            let w0 = s.e[0][0] * px + row[0];
            let w1 = s.e[1][0] * px + row[1];
            let w2 = s.e[2][0] * px + row[2];
            if w0 >= IN && w1 >= IN && w2 >= IN {
                let z = s.depth[0] * px + s.depth[1] * py + s.depth[2];
                let at = base + x;
                if z > depth[at] {
                    depth[at] = z;
                    ids[at] = s.id;
                }
            }
        }
    }
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    let l = dot(v, v).sqrt();
    if l > 1e-20 { scale(v, 1.0 / l) } else { [0.0, 0.0, 1.0] }
}

struct Scene<'a> {
    mesh: &'a Mesh,
    verts: &'a [Vert],
    /// Vertex normals in lighting space (x right, y up, z to the viewer); zero for flat.
    normals: &'a [[f32; 3]],
    proj: Proj,
    shading: Shading,
}

/// Key, fill and rim lights fixed to the camera, like Workbench's studio setup.
fn studio(n: [f32; 3], eye: [f32; 3], base: [f32; 3]) -> [f32; 3] {
    const KEY: [f32; 3] = [-0.458, 0.562, 0.689];
    const FILL: [f32; 3] = [0.848, 0.106, 0.519];
    const RIM: [f32; 3] = [0.314, 0.628, -0.712];
    const HALF: [f32; 3] = [-0.249, 0.306, 0.919];
    let wrap = |l: [f32; 3], w: f32| ((dot(n, l) + w) / (1.0 + w)).max(0.0);
    let key = wrap(KEY, 0.15);
    let fill = wrap(FILL, 0.35);
    let rim = wrap(RIM, 0.0);
    let sky = 0.5 + 0.5 * n[1];
    let light = [
        0.07 + 0.09 * sky + 0.80 * key + 0.22 * fill + 0.30 * rim,
        0.07 + 0.095 * sky + 0.79 * key + 0.24 * fill + 0.33 * rim,
        0.08 + 0.11 * sky + 0.76 * key + 0.29 * fill + 0.40 * rim,
    ];
    let s2 = dot(n, HALF).max(0.0).powi(2);
    let s8 = s2 * s2 * s2 * s2;
    let spec = s8 * s8 * s2 * s2 * 0.16;
    // Grazing light keeps black paint readable against a black background.
    let edge = (1.0 - dot(n, eye).clamp(0.0, 1.0)).powi(3);
    let sheen = spec + edge * (0.035 + 0.075 * sky);
    // A floor under the albedo, so pure black materials still show their form.
    [0, 1, 2].map(|k| (0.018 + base[k] * 0.972) * light[k] + sheen)
}

impl Scene<'_> {
    /// Linear colour of triangle `id` at sample-space point (x, y).
    fn shade(&self, id: u32, x: f32, y: f32) -> [f32; 3] {
        let t = self.mesh.tris[id as usize];
        let [a, b, c] = t.map(|i| self.verts[i as usize]);
        let p = &self.proj;
        // The view ray through this point, in view space.
        let (rx, ry) = ((x - p.cx) / p.k, (p.cy - y) / p.k);
        let (o, d) = if p.ortho { ([rx, ry, 0.0], [0.0, 0.0, 1.0]) } else { ([0.0; 3], [rx, ry, 1.0]) };
        let eye = unit([-d[0], -d[1], d[2]]);
        let ns = t.map(|i| self.normals[i as usize]);
        let smooth = ns.iter().all(|n| *n != [0.0; 3]);
        let mut n = if smooth {
            let (e1, e2) = (sub(b.v, a.v), sub(c.v, a.v));
            let q = cross(d, e2);
            let det = dot(e1, q);
            let (mut u, mut v) = (1.0 / 3.0, 1.0 / 3.0);
            if det.abs() > 1e-30 {
                let s = sub(o, a.v);
                u = (dot(s, q) / det).clamp(0.0, 1.0);
                v = (dot(d, cross(s, e1)) / det).clamp(0.0, 1.0 - u);
            }
            unit([0, 1, 2].map(|k| ns[0][k] * (1.0 - u - v) + ns[1][k] * u + ns[2][k] * v))
        } else {
            let f = cross(sub(b.v, a.v), sub(c.v, a.v));
            unit([f[0], f[1], -f[2]])
        };
        // Two sided: face the viewer using the true face plane, whatever the winding says.
        let f = cross(sub(b.v, a.v), sub(c.v, a.v));
        let face = [f[0], f[1], -f[2]];
        let facing = if dot(face, eye) < 0.0 { -1.0 } else { 1.0 };
        if smooth {
            if dot(n, face) * facing < 0.0 {
                n = scale(n, -1.0);
            }
        } else if dot(n, eye) < 0.0 {
            n = scale(n, -1.0);
        }
        match self.shading {
            Shading::Normals => [0, 1, 2].map(|k| to_linear(n[k] * 0.5 + 0.5)),
            Shading::Solid => studio(n, eye, self.mesh.colors[self.mesh.mat[id as usize] as usize]),
            Shading::Wire => {
                let mut near = f32::MAX;
                if [a, b, c].iter().all(|v| p.visible(v.v[2])) {
                    for (i, j) in [(a, b), (b, c), (c, a)] {
                        let e = [j.s[0] - i.s[0], j.s[1] - i.s[1]];
                        let len = (e[0] * e[0] + e[1] * e[1]).sqrt().max(1e-6);
                        near = near.min(((x - i.s[0]) * e[1] - (y - i.s[1]) * e[0]).abs() / len);
                    }
                }
                if near < SS as f32 * 0.55 {
                    [0.42, 0.46, 0.50]
                } else {
                    scale([0.010, 0.012, 0.015], 0.4 + dot(n, eye).abs())
                }
            }
        }
    }
}

fn to_linear(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn srgb_table() -> &'static [u8; 4097] {
    static T: std::sync::OnceLock<[u8; 4097]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        std::array::from_fn(|i| {
            let l = i as f32 / 4096.0;
            let s = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
            (s * 255.0 + 0.5) as u8
        })
    })
}

fn threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(16)
}

/// One worker's share of the triangles, sorted into bands.
#[derive(Default)]
struct Bins {
    tris: Vec<Setup>,
    bands: Vec<Vec<u32>>,
}

pub(super) fn render(mesh: &Mesh, view: &View, w: u32, h: u32) -> Image {
    let view = view.sane();
    let cam = mesh.camera(&view, w, h);
    let (w, h) = (w as usize, h as usize);
    let (sw, sh) = (w * SS, h * SS);
    let k = if cam.ortho { sh as f32 * 0.5 / (cam.dist * cam.tan) } else { sh as f32 * 0.5 / cam.tan };
    let proj = Proj { cx: sw as f32 * 0.5, cy: sh as f32 * 0.5, k, ortho: cam.ortho, near: cam.near };
    let n = threads();

    let mut verts = vec![Vert::default(); mesh.pos.len()];
    let mut normals = vec![[0.0f32; 3]; mesh.pos.len()];
    let chunk = mesh.pos.len().div_ceil(n).max(4096);
    std::thread::scope(|s| {
        for ((out, nout), (pos, nrm)) in verts.chunks_mut(chunk).zip(normals.chunks_mut(chunk)).zip(mesh.pos.chunks(chunk).zip(mesh.nrm.chunks(chunk))) {
            let (cam, proj) = (&cam, &proj);
            s.spawn(move || {
                for i in 0..pos.len() {
                    out[i] = proj.vert(to_view(cam, pos[i]));
                    nout[i] = [dot(nrm[i], cam.right), dot(nrm[i], cam.up), dot(nrm[i], cam.back)];
                }
            });
        }
    });

    let nbands = h.div_ceil(BAND);
    let per = mesh.tris.len().div_ceil(n).max(2048);
    let bins: Vec<Bins> = std::thread::scope(|s| {
        let handles: Vec<_> = mesh
            .tris
            .chunks(per)
            .enumerate()
            .map(|(c, tris)| {
                let (verts, proj) = (&verts, &proj);
                s.spawn(move || {
                    let mut b = Bins { tris: Vec::with_capacity(tris.len() / 2), bands: vec![Vec::new(); nbands] };
                    let mut put = |p: [Vert; 3], id: u32| {
                        if let Some(t) = setup(p, id, sw, sh) {
                            let at = b.tris.len() as u32;
                            for band in t.y[0] as usize / (BAND * SS)..=t.y[1] as usize / (BAND * SS) {
                                b.bands[band].push(at);
                            }
                            b.tris.push(t);
                        }
                    };
                    for (i, t) in tris.iter().enumerate() {
                        let id = (c * per + i) as u32;
                        let p = t.map(|i| verts[i as usize]);
                        let inside = p.map(|v| proj.visible(v.v[2]));
                        if inside == [true; 3] {
                            put(p, id);
                        } else if inside != [false; 3] {
                            // Clip against the near plane: up to a quad.
                            let mut poly = [Vert::default(); 4];
                            let mut m = 0;
                            for k in 0..3 {
                                let (a, z) = (k, (k + 1) % 3);
                                if inside[a] {
                                    poly[m] = p[a];
                                    m += 1;
                                }
                                if inside[a] != inside[z] {
                                    poly[m] = proj.vert(proj.cut(p[a].v, p[z].v));
                                    m += 1;
                                }
                            }
                            for k in 1..m.saturating_sub(1) {
                                put([poly[0], poly[k], poly[k + 1]], id);
                            }
                        }
                    }
                    b
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("raster worker")).collect()
    });

    let (lines, line_colors) = grid(mesh, &view, &cam, &proj);
    let scene = Scene { mesh, verts: &verts, normals: &normals, proj, shading: view.shading };
    let table = srgb_table();
    let mut rgba = vec![0u8; w * h * 4];
    {
        let work: Vec<Mutex<&mut [u8]>> = rgba.chunks_mut(w * BAND * 4).map(Mutex::new).collect();
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..n.min(nbands) {
                s.spawn(|| {
                    let mut depth = vec![0.0f32; sw * BAND * SS];
                    let mut ids = vec![EMPTY; sw * BAND * SS];
                    loop {
                        let band = next.fetch_add(1, Ordering::Relaxed);
                        let Some(out) = work.get(band) else { break };
                        let mut out = out.lock().expect("band");
                        let (y0, y1) = (band * BAND * SS, ((band + 1) * BAND * SS).min(sh));
                        depth.fill(f32::NEG_INFINITY);
                        ids.fill(EMPTY);
                        for b in &bins {
                            for &t in &b.bands[band] {
                                fill(&b.tris[t as usize], &mut depth, &mut ids, sw, y0, y1);
                            }
                        }
                        for l in &lines {
                            draw_line(l, &mut depth, &mut ids, sw, y0, y1);
                        }
                        for (row, px) in out.chunks_mut(w * 4).enumerate() {
                            for (x, px) in px.chunks_exact_mut(4).enumerate() {
                                let at: [usize; SS * SS] = std::array::from_fn(|i| (row * SS + i / SS) * sw + x * SS + i % SS);
                                let s = at.map(|a| ids[a]);
                                let mut sum = [0.0f32; 3];
                                if s != [EMPTY; SS * SS] {
                                    let mut done = [false; SS * SS];
                                    for i in 0..SS * SS {
                                        if done[i] || s[i] == EMPTY {
                                            continue;
                                        }
                                        let mut count = 0;
                                        let (mut mx, mut my) = (0.0, 0.0);
                                        for j in i..SS * SS {
                                            if s[j] == s[i] {
                                                done[j] = true;
                                                count += 1;
                                                mx += (x * SS + j % SS) as f32 + 0.5;
                                                my += (y0 + row * SS + j / SS) as f32 + 0.5;
                                            }
                                        }
                                        let c = if s[i] & LINE != 0 {
                                            line_colors[(s[i] & !LINE) as usize]
                                        } else if scene.shading == Shading::Wire {
                                            // Edges are thinner than a pixel's samples: shade each one.
                                            let mut acc = [0.0; 3];
                                            for j in i..SS * SS {
                                                if s[j] == s[i] {
                                                    acc = add(acc, scene.shade(s[i], (x * SS + j % SS) as f32 + 0.5, (y0 + row * SS + j / SS) as f32 + 0.5));
                                                }
                                            }
                                            scale(acc, 1.0 / count as f32)
                                        } else {
                                            scene.shade(s[i], mx / count as f32, my / count as f32)
                                        };
                                        sum = add(sum, scale(c, count as f32));
                                    }
                                }
                                for k in 0..3 {
                                    px[k] = table[((sum[k] / (SS * SS) as f32).clamp(0.0, 1.0) * 4096.0) as usize];
                                }
                                px[3] = 255;
                            }
                        }
                    }
                });
            }
        });
    }
    Image { w: w as u32, h: h as u32, rgba }
}
