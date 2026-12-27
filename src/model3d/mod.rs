//! 3D model viewing: native glTF/OBJ/STL loading, a multithreaded software rasteriser,
//! and headless Blender for every other format and for beauty stills.
//!
//! Coordinates are Blender's: Z up, front view looks along +Y.

mod blender;
mod gltf;
mod raster;
mod simple;
#[cfg(test)]
mod tests;

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::path::{Path, PathBuf};

/// Refuse anything bigger: the viewer holds the whole mesh in memory and redraws it live.
pub const MAX_TRIS: usize = 3_000_000;
pub const MAX_VERTS: usize = 6_000_000;
const MAX_FILE: u64 = 768 << 20;
/// Workbench's default material grey (linear).
const GREY: [f32; 3] = [0.6, 0.6, 0.6];

const EXTENSIONS: &[&str] = &["glb", "gltf", "obj", "stl", "ply", "fbx", "blend", "usd", "usda", "usdc", "usdz"];

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

pub fn is_model(path: &Path) -> bool {
    EXTENSIONS.contains(&extension(path).as_str())
}

/// A file we cannot read natively but Blender may.
#[derive(Debug)]
struct NeedsBlender(String);

impl std::fmt::Display for NeedsBlender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "needs Blender: {}", self.0)
    }
}
impl std::error::Error for NeedsBlender {}

/// Triangles in world space.
pub struct Mesh {
    pos: Vec<[f32; 3]>,
    /// One per vertex; all zero means "shade this face flat".
    nrm: Vec<[f32; 3]>,
    tris: Vec<[u32; 3]>,
    /// Index into `colors`, one per triangle.
    mat: Vec<u32>,
    /// Linear RGB.
    colors: Vec<[f32; 3]>,
    palette: HashMap<[u16; 3], u32>,
    parts: usize,
    min: [f32; 3],
    max: [f32; 3],
    center: [f32; 3],
    radius: f32,
}

impl Mesh {
    fn empty() -> Self {
        Mesh { pos: vec![], nrm: vec![], tris: vec![], mat: vec![], colors: vec![], palette: HashMap::new(), parts: 0, min: [0.0; 3], max: [0.0; 3], center: [0.0; 3], radius: 1.0 }
    }

    fn color(&mut self, c: [f32; 3]) -> u32 {
        let c = c.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
        // Merge colours closer than the eye can tell (square root spends the steps on darks).
        *self.palette.entry(c.map(|v| (v.sqrt() * 1023.0).round() as u16)).or_insert_with(|| {
            self.colors.push(c);
            (self.colors.len() - 1) as u32
        })
    }

    fn room(&self, verts: usize, tris: usize) -> Result<()> {
        if self.tris.len().saturating_add(tris) > MAX_TRIS {
            bail!("model is too large: more than {MAX_TRIS} triangles; decimate it before viewing");
        }
        if self.pos.len().saturating_add(verts) > MAX_VERTS {
            bail!("model is too large: more than {MAX_VERTS} vertices; decimate it before viewing");
        }
        Ok(())
    }

    /// Checks every index and coordinate, then measures. Nothing renders without passing here.
    fn finish(mut self) -> Result<Self> {
        if self.tris.is_empty() {
            bail!("no triangles in this model");
        }
        let n = self.pos.len();
        if self.nrm.len() != n || self.mat.len() != self.tris.len() {
            bail!("internal: mesh arrays disagree");
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for t in &self.tris {
            for &i in t {
                let Some(p) = self.pos.get(i as usize) else { bail!("triangle index {i} is out of range ({n} vertices)") };
                for k in 0..3 {
                    // The bound keeps squared lengths finite in f32.
                    if !p[k].is_finite() || p[k].abs() > 1e15 {
                        bail!("model has a non-finite or absurd coordinate");
                    }
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        for v in &mut self.nrm {
            let l = dot(*v, *v).sqrt();
            *v = if l.is_finite() && l > 1e-12 { scale(*v, 1.0 / l) } else { [0.0; 3] };
        }
        let center = [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5);
        let mut r2 = 0.0f32;
        for t in &self.tris {
            for &i in t {
                let d = sub(self.pos[i as usize], center);
                r2 = r2.max(dot(d, d));
            }
        }
        let radius = r2.sqrt();
        self.radius = if radius > 1e-9 { radius } else { 1.0 };
        (self.min, self.max, self.center) = (lo, hi, center);
        Ok(self)
    }

    pub fn info(&self) -> String {
        let d = sub(self.max, self.min);
        format!(
            "{} tris · {} verts · {} × {} × {} (X Y Z) · {} part{}",
            self.tris.len(),
            self.pos.len(),
            short(d[0]),
            short(d[1]),
            short(d[2]),
            self.parts,
            if self.parts == 1 { "" } else { "s" }
        )
    }

    pub fn render(&self, view: &View, w: u32, h: u32) -> crate::media::Image {
        raster::render(self, view, w.clamp(1, 8192), h.clamp(1, 8192))
    }

    fn camera(&self, view: &View, w: u32, h: u32) -> Camera {
        let v = view.sane();
        let (sy, cy) = v.yaw.sin_cos();
        let (sp, cp) = v.pitch.sin_cos();
        let back = [sy * cp, -cy * cp, sp];
        let right = [cy, sy, 0.0];
        let up = [-sy * sp, cy * sp, cp];
        let tan = (FOV_Y * 0.5).tan();
        // Fit the bounding sphere into the narrower side of the picture.
        let narrow = (tan * (w as f32 / h as f32).min(1.0)).atan();
        let dist = self.radius / narrow.sin() * 0.94 / v.zoom;
        let span = 2.0 * dist * tan;
        let target = add(self.center, add(scale(right, -v.pan_x * span), scale(up, v.pan_y * span)));
        Camera { eye: add(target, scale(back, dist)), right, up, back, tan, dist, ortho: v.is_ortho(), near: self.radius * 0.004 }
    }
}

fn short(v: f32) -> String {
    let a = v.abs();
    if a >= 100.0 {
        format!("{v:.0}")
    } else if a >= 1.0 || a == 0.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    }
}

pub fn load(path: &Path) -> Result<Mesh> {
    if !is_model(path) {
        bail!("{} is not a 3D model format", path.display());
    }
    check_file(path)?;
    let ext = extension(path);
    let native = match ext.as_str() {
        "glb" | "gltf" => gltf::load(path),
        "obj" => simple::obj(path),
        "stl" => simple::stl(path),
        _ => return gltf::load(&blender::convert(path)?).with_context(|| format!("reading Blender's conversion of {}", path.display())),
    };
    match native {
        Err(e) if e.downcast_ref::<NeedsBlender>().is_some() => {
            let why = e.to_string();
            let glb = blender::convert(path).with_context(|| why.clone())?;
            gltf::load(&glb).with_context(|| format!("reading Blender's conversion ({why})"))
        }
        r => r.with_context(|| format!("cannot load {}", path.display())),
    }
}

fn check_file(path: &Path) -> Result<()> {
    let m = std::fs::metadata(path).with_context(|| format!("no model at {}", path.display()))?;
    if !m.is_file() {
        bail!("{} is not a file", path.display());
    }
    if m.len() > MAX_FILE {
        bail!("{} is larger than {} MB", path.display(), MAX_FILE >> 20);
    }
    Ok(())
}

/// A Blender-rendered still of the same model from the same camera.
pub fn beauty(path: &Path, view: &View, w: u32, h: u32) -> Result<PathBuf> {
    let (w, h) = (w.clamp(16, 4096), h.clamp(16, 4096));
    let mesh = load(path)?;
    blender::still(path, &mesh, &view.sane(), w, h)
}

const FOV_Y: f32 = 32.0 * PI / 180.0;
/// Blender's turntable sensitivity: 0.4 degrees per pixel dragged.
const ORBIT_PER_PX: f32 = 0.4 * PI / 180.0;
/// Blender's wheel notch.
const ZOOM_NOTCH: f32 = 1.2;
const TURNTABLE_STEP: f32 = 3.0 * PI / 180.0;
const AXIS_EPS: f32 = 1e-4;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Shading {
    Solid,
    Wire,
    Normals,
}

/// Angles in radians. `zoom` above 1 is closer. `pan_x`/`pan_y` move the picture right/down,
/// as a fraction of its height. Views exactly down an axis are orthographic.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
    pub shading: Shading,
}

impl Default for View {
    fn default() -> Self {
        View { yaw: 40f32.to_radians(), pitch: 22f32.to_radians(), zoom: 1.0, pan_x: 0.0, pan_y: 0.0, shading: Shading::Solid }
    }
}

fn wrap(a: f32) -> f32 {
    let a = (a + PI).rem_euclid(TAU) - PI;
    if a <= -PI + 1e-6 { PI } else { a }
}

impl View {
    fn snap(&mut self, yaw: f32, pitch: f32) {
        (self.yaw, self.pitch, self.pan_x, self.pan_y) = (yaw, pitch, 0.0, 0.0);
    }
    /// Numpad 1.
    pub fn front(&mut self) {
        self.snap(0.0, 0.0)
    }
    /// Numpad 3: the right side, looking along -X.
    pub fn side(&mut self) {
        self.snap(FRAC_PI_2, 0.0)
    }
    /// Numpad 7.
    pub fn top(&mut self) {
        self.snap(0.0, FRAC_PI_2)
    }
    pub fn is_ortho(&self) -> bool {
        let near = |a: f32, step: f32| (a - (a / step).round() * step).abs() < AXIS_EPS;
        near(self.pitch, PI) && near(self.yaw, FRAC_PI_2) || near(self.pitch - FRAC_PI_2, PI)
    }
    fn leave_axis(&mut self) {
        if self.is_ortho() {
            self.pitch += if self.pitch > 1.0 { -0.002 } else { 0.002 };
        }
    }
    /// Drag by pixels: right turns the model right, down tips the camera up and over.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        // Upside down, horizontal drag reverses so the model still follows the pointer.
        let flip = if self.pitch.cos() < -AXIS_EPS { -1.0 } else { 1.0 };
        self.yaw = wrap(self.yaw - dx * ORBIT_PER_PX * flip);
        self.pitch = wrap(self.pitch + dy * ORBIT_PER_PX);
        self.leave_axis();
    }
    /// Drag by pixels in a picture `height` pixels tall; the model stays under the pointer.
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let h = height.max(1.0);
        self.pan_x += dx / h;
        self.pan_y += dy / h;
    }
    /// Wheel notches, positive is closer. `at` is the pointer relative to the picture centre,
    /// in picture heights; that spot stays put. Use (0.0, 0.0) for a plain zoom.
    pub fn zoom_at(&mut self, notches: f32, at: (f32, f32)) {
        let before = self.sane().zoom;
        self.zoom = (before * ZOOM_NOTCH.powf(notches)).clamp(0.02, 200.0);
        let k = self.zoom / before;
        self.pan_x = at.0 - (at.0 - self.pan_x) * k;
        self.pan_y = at.1 - (at.1 - self.pan_y) * k;
    }
    /// One tick of an automatic spin (3 degrees, 120 to a turn).
    pub fn turntable_step(&mut self) {
        self.leave_axis();
        self.yaw = wrap(self.yaw + TURNTABLE_STEP);
    }
    fn sane(&self) -> View {
        let f = |v: f32, d: f32| if v.is_finite() { v } else { d };
        View {
            yaw: wrap(f(self.yaw, 0.0)),
            pitch: wrap(f(self.pitch, 0.0)),
            zoom: f(self.zoom, 1.0).clamp(0.02, 200.0),
            pan_x: f(self.pan_x, 0.0).clamp(-100.0, 100.0),
            pan_y: f(self.pan_y, 0.0).clamp(-100.0, 100.0),
            shading: self.shading,
        }
    }
}

/// Shared by the rasteriser and the Blender still, so both frame identically.
struct Camera {
    eye: [f32; 3],
    right: [f32; 3],
    up: [f32; 3],
    /// From the target towards the eye.
    back: [f32; 3],
    /// tan of half the vertical field of view.
    tan: f32,
    dist: f32,
    ortho: bool,
    near: f32,
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
/// glTF and OBJ are Y-up; Blender's importers turn them Z-up like this.
fn z_up(p: [f32; 3]) -> [f32; 3] {
    [p[0], -p[2], p[1]]
}
