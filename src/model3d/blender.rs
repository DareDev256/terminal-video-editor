//! Headless Blender: converting formats we do not parse, and rendering stills.
//! Files are opened with automatic script execution disabled.
use super::{extension, Camera, Mesh, Shading, View, FOV_Y};
use crate::media::key;
use crate::store::home;
use anyhow::{anyhow, bail, Context, Result};
use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

/// Bump when a script changes, so old results are not reused.
const VERSION: u32 = 2;
const LIMIT: Duration = Duration::from_secs(900);
const QUEUE_MINUTES: &str = "8";

const APPS: &[&str] = &["/Applications/Blender 5.2.app/Contents/MacOS/Blender", "/Applications/Blender.app/Contents/MacOS/Blender"];

const COMMON: &str = r#"
import bpy, sys, os, json

def load(path):
    ext = os.path.splitext(path)[1].lower()
    if ext == ".blend":
        bpy.ops.wm.open_mainfile(filepath=path, load_ui=False, use_scripts=False)
        return
    bpy.ops.wm.read_factory_settings(use_empty=True)
    if ext in (".glb", ".gltf"):
        bpy.ops.import_scene.gltf(filepath=path)
    elif ext == ".obj":
        bpy.ops.wm.obj_import(filepath=path)
    elif ext == ".stl":
        bpy.ops.wm.stl_import(filepath=path)
    elif ext == ".ply":
        bpy.ops.wm.ply_import(filepath=path)
    elif ext == ".fbx":
        if hasattr(bpy.ops.wm, "fbx_import"):
            bpy.ops.wm.fbx_import(filepath=path)
        else:
            bpy.ops.import_scene.fbx(filepath=path)
    else:
        bpy.ops.wm.usd_import(filepath=path)
"#;

/// Textures are baked into vertex colours: the live viewer draws one colour per triangle.
const CONVERT: &str = r#"
import math
import numpy as np

def source(sock, depth=0):
    """(constant factor, image node or None) feeding a colour socket."""
    one = np.ones(3)
    if depth > 8:
        return one, None
    if not sock.is_linked:
        try:
            v = sock.default_value
            return np.array([v[0], v[1], v[2]]), None
        except Exception:
            return one, None
    node = sock.links[0].from_node
    if node.type == "TEX_IMAGE":
        return one, node if node.image else None
    factor, image = one, None
    for s in node.inputs:
        if s.type == "RGBA" and s.enabled:
            f, n = source(s, depth + 1)
            factor, image = factor * f, image or n
    return factor, image

pictures = {}

def pixels(img):
    if img.name not in pictures:
        try:
            w, h = img.size
            small = img
            if max(w, h) > 1024:
                small = img.copy()
                k = 1024 / max(w, h)
                small.scale(max(1, int(w * k)), max(1, int(h * k)))
            w, h = small.size
            a = np.empty(w * h * 4, dtype=np.float32)
            small.pixels.foreach_get(a)
            a = a.reshape(h, w, 4)[:, :, :3]
            if img.colorspace_settings.name == "sRGB" and not img.is_float:
                a = np.where(a <= 0.04045, a / 12.92, ((a + 0.055) / 1.055) ** 2.4)
            pictures[img.name] = a
        except Exception:
            pictures[img.name] = None
    return pictures[img.name]

def mapped(node, uv):
    """The texture transform in front of an image node, if there is one."""
    link = node.inputs["Vector"].links
    if not link or link[0].from_node.type != "MAPPING":
        return uv
    m = link[0].from_node.inputs
    loc, rot, size = m["Location"].default_value, m["Rotation"].default_value[2], m["Scale"].default_value
    p = uv * np.array([size[0], size[1]])
    c, s = math.cos(rot), math.sin(rot)
    return np.stack([c * p[:, 0] - s * p[:, 1] + loc[0], s * p[:, 0] + c * p[:, 1] + loc[1]], axis=1)

src, dst = sys.argv[sys.argv.index("--") + 1:][:2]
load(src)
textured = {}
for m in bpy.data.materials:
    if not m.node_tree:
        continue
    for node in m.node_tree.nodes:
        if node.type != "BSDF_PRINCIPLED":
            continue
        sock = node.inputs["Base Color"]
        if not sock.is_linked:
            continue
        factor, image = source(sock)
        for link in list(sock.links):
            m.node_tree.links.remove(link)
        if image is not None and pixels(image.image) is not None:
            textured[m.name] = (factor, image)
            sock.default_value = (1, 1, 1, 1)
        else:
            f = factor if image is None else factor * 0.6
            sock.default_value = (f[0], f[1], f[2], 1)

for mesh in bpy.data.meshes:
    slots = [textured.get(m.name) if m else None for m in mesh.materials]
    if not any(slots) or not mesh.loops:
        continue
    n = len(mesh.loops)
    uv = np.zeros(n * 2, dtype=np.float32)
    layer = next((l for l in mesh.uv_layers if l.active_render), None)
    if layer:
        layer.uv.foreach_get("vector", uv)
    uv = uv.reshape(n, 2)
    count = len(mesh.polygons)
    total, slot = (np.empty(count, dtype=np.int32) for _ in range(2))
    mesh.polygons.foreach_get("loop_total", total)
    mesh.polygons.foreach_get("material_index", slot)
    owner = np.repeat(np.arange(count), total)
    centre = np.stack([np.bincount(owner, uv[:, k], count) / np.maximum(total, 1) for k in (0, 1)], axis=1)
    # Step inside the face, away from atlas seams.
    inner = uv * 0.7 + centre[owner] * 0.3
    colour = np.ones((n, 4), dtype=np.float32)
    for i, entry in enumerate(slots):
        if not entry:
            continue
        pick = slot[owner] == i
        factor, node = entry
        a = pixels(node.image)
        at = mapped(node, inner[pick]) % 1.0
        x = np.minimum((at[:, 0] * a.shape[1]).astype(int), a.shape[1] - 1)
        y = np.minimum((at[:, 1] * a.shape[0]).astype(int), a.shape[0] - 1)
        colour[pick, :3] = a[y, x] * factor
    attr = mesh.color_attributes.new("model3d", "FLOAT_COLOR", "CORNER")
    attr.data.foreach_set("color", colour.ravel())
    mesh.color_attributes.active_color = mesh.color_attributes["model3d"]
opts = dict(filepath=dst, export_format="GLB", export_yup=True, export_apply=True,
            export_image_format="NONE", export_animations=False, use_visible=True,
            export_vertex_color="ACTIVE", export_all_vertex_colors=False,
            export_active_vertex_color_when_no_material=True)
known = bpy.ops.export_scene.gltf.get_rna_type().properties.keys()
bpy.ops.export_scene.gltf(**{k: v for k, v in opts.items() if k in known})
"#;

const STILL: &str = r#"
from mathutils import Matrix, Vector

src, dst, spec = sys.argv[sys.argv.index("--") + 1:][:3]
q = json.loads(spec)
load(src)
scene = bpy.context.scene
for o in list(scene.objects):
    if o.type in ("CAMERA", "LIGHT"):
        bpy.data.objects.remove(o)
    elif o.name.startswith("Icosphere") and o.users_collection and o.users_collection[0].name == "glTF_not_exported":
        o.hide_render = True
r, u, b, e = (Vector(q[k]) for k in ("right", "up", "back", "eye"))
cam = bpy.data.cameras.new("view")
cam.sensor_fit = "VERTICAL"
if q["ortho"]:
    cam.type = "ORTHO"
    cam.ortho_scale = q["span"]
else:
    cam.angle_y = q["fov"]
cam.clip_start = q["near"]
cam.clip_end = q["far"]
ob = bpy.data.objects.new("view", cam)
scene.collection.objects.link(ob)
ob.matrix_world = Matrix(((r.x, u.x, b.x, e.x), (r.y, u.y, b.y, e.y), (r.z, u.z, b.z, e.z), (0, 0, 0, 1)))
scene.camera = ob
scene.render.resolution_x = q["w"]
scene.render.resolution_y = q["h"]
scene.render.resolution_percentage = 100
scene.render.film_transparent = False
scene.render.image_settings.file_format = "PNG"
scene.render.filepath = dst
world = bpy.data.worlds.new("black")
scene.world = world
world.use_nodes = True
bg = next(n for n in world.node_tree.nodes if n.type == "BACKGROUND")

def engine(*names):
    for n in names:
        try:
            scene.render.engine = n
            return
        except TypeError:
            pass

if q["shading"] == "solid":
    engine("BLENDER_EEVEE", "BLENDER_EEVEE_NEXT")
    # Dim grey light for reflections, black to the camera.
    nt = world.node_tree
    path = nt.nodes.new("ShaderNodeLightPath")
    mix = nt.nodes.new("ShaderNodeMixShader")
    lit = nt.nodes.new("ShaderNodeBackground")
    black = nt.nodes.new("ShaderNodeBackground")
    lit.inputs["Color"].default_value = (0.22, 0.23, 0.26, 1)
    black.inputs["Color"].default_value = (0, 0, 0, 1)
    out = next(n for n in nt.nodes if n.type == "OUTPUT_WORLD")
    nt.links.new(path.outputs["Is Camera Ray"], mix.inputs[0])
    nt.links.new(lit.outputs[0], mix.inputs[1])
    nt.links.new(black.outputs[0], mix.inputs[2])
    nt.links.new(mix.outputs[0], out.inputs["Surface"])
    # Suns fixed to the camera, so every angle is lit.
    for direction, power, tint in (((-0.5, 0.65, 0.57), 3.2, (1, 0.97, 0.93)),
                                   ((0.85, 0.1, 0.5), 1.1, (0.85, 0.9, 1)),
                                   ((0.3, 0.65, -0.7), 3.0, (0.8, 0.87, 1))):
        d = (r * direction[0] + u * direction[1] + b * direction[2]).normalized()
        sun = bpy.data.lights.new("sun", "SUN")
        sun.energy = power
        sun.color = tint
        sun.angle = 0.25
        s = bpy.data.objects.new("sun", sun)
        scene.collection.objects.link(s)
        s.rotation_mode = "QUATERNION"
        s.rotation_quaternion = d.to_track_quat("Z", "Y")
else:
    bg.inputs["Color"].default_value = (0, 0, 0, 1)
    world.color = (0, 0, 0)
    engine("BLENDER_WORKBENCH")
    scene.view_settings.view_transform = "Standard"
    sh = scene.display.shading
    if q["shading"] == "normals":
        sh.light = "MATCAP"
        try:
            sh.studio_light = "check_normal+y.exr"
        except TypeError:
            pass
    else:
        sh.light = "FLAT"
        sh.color_type = "SINGLE"
        sh.single_color = (0.5, 0.55, 0.6)
        for o in scene.objects:
            if o.type == "MESH":
                m = o.modifiers.new("wire", "WIREFRAME")
                m.use_even_offset = False
                m.thickness = q["wire"] / max(1e-9, abs(o.matrix_world.to_scale().x))
bpy.ops.render.render(write_still=True)
"#;

fn app() -> Result<&'static str> {
    APPS.iter().copied().find(|p| Path::new(p).exists()).ok_or_else(|| anyhow!("Blender is not installed in /Applications; it is needed for this file"))
}

fn heavy() -> Option<PathBuf> {
    let mine = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/bin/heavy");
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::iter::once(mine).chain(std::env::split_paths(&path).map(|d| d.join("heavy"))).find(|p| p.is_file())
}

fn cache() -> Result<PathBuf> {
    let p = home().join("cache");
    fs::create_dir_all(&p)?;
    Ok(fs::canonicalize(p)?)
}

/// Path, size and modification time of the source.
fn identity(path: &Path) -> Result<(PathBuf, u64, u128)> {
    let full = fs::canonicalize(path).with_context(|| format!("no model at {}", path.display()))?;
    let m = fs::metadata(&full)?;
    let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    Ok((full, m.len(), t))
}

/// Runs a script, waiting its turn in the machine's heavy-work queue.
fn run(id: &str, script: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
    let blender = app()?;
    let dir = cache()?;
    let unique = format!("{id}-{}", std::process::id());
    let py = dir.join(format!("blender-{unique}.py"));
    let log = dir.join(format!("blender-{unique}.log"));
    fs::write(&py, format!("{COMMON}\n{script}"))?;
    let mut cmd = match heavy() {
        Some(h) => {
            let mut c = Command::new(h);
            c.args(["--light", "--max-wait", QUEUE_MINUTES, "--label", "model3d", "--", blender]);
            c
        }
        None => Command::new(blender),
    };
    cmd.args(["--background", "--factory-startup", "--disable-autoexec", "-noaudio", "--python-exit-code", "1", "--python"]).arg(&py).arg("--").args(args);
    let out = File::create(&log)?;
    cmd.current_dir(&dir).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out).process_group(0);
    let mut child = cmd.spawn().context("could not start Blender")?;
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() > LIMIT {
            // SAFETY: signals the process group we created for this child.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            bail!("Blender took longer than {} s; log at {}", LIMIT.as_secs(), log.display());
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let _ = fs::remove_file(&py);
    if status.code() == Some(75) {
        bail!("Blender never started: the heavy-work queue stayed busy for {QUEUE_MINUTES} minutes");
    }
    if !status.success() {
        let text = String::from_utf8_lossy(&fs::read(&log).unwrap_or_default()).into_owned();
        let why = text.lines().rev().find(|l| l.contains("Error") || l.contains("error")).or_else(|| text.lines().last()).unwrap_or("no output");
        bail!("Blender could not process this file: {} (log: {})", why.trim(), log.display());
    }
    let _ = fs::remove_file(&log);
    Ok(())
}

/// Runs a script that must produce `out`; it appears there only when complete.
fn produce(out: &Path, script: &str, src: &Path, extra: Option<&str>) -> Result<()> {
    let stem = out.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = out.extension().unwrap_or_default().to_string_lossy().into_owned();
    let tmp = out.with_file_name(format!("{stem}.part{}.{ext}", std::process::id()));
    let mut args = vec![src.as_os_str(), tmp.as_os_str()];
    if let Some(e) = extra {
        args.push(std::ffi::OsStr::new(e));
    }
    let r = run(&stem, script, &args);
    if r.is_ok() && fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false) {
        fs::rename(&tmp, out)?;
        return Ok(());
    }
    let _ = fs::remove_file(&tmp);
    r?;
    bail!("Blender finished without writing a result for {}", src.display())
}

/// The model as a plain GLB, converted once per path and modification time.
pub(super) fn convert(path: &Path) -> Result<PathBuf> {
    let id = identity(path)?;
    let out = cache()?.join(format!("model-{}.glb", key((&id, VERSION))));
    if !out.exists() {
        produce(&out, CONVERT, &id.0, None).with_context(|| format!("converting {}", path.display()))?;
    }
    Ok(out)
}

pub(super) fn still(path: &Path, mesh: &Mesh, view: &View, w: u32, h: u32) -> Result<PathBuf> {
    let id = identity(path)?;
    let cam: Camera = mesh.camera(view, w, h);
    let shading = match view.shading {
        Shading::Solid => "solid",
        Shading::Wire => "wire",
        Shading::Normals => "normals",
    };
    let spec = serde_json::json!({
        "eye": cam.eye, "right": cam.right, "up": cam.up, "back": cam.back,
        "ortho": cam.ortho, "span": 2.0 * cam.dist * cam.tan, "fov": FOV_Y,
        "near": cam.near, "far": cam.dist + mesh.radius * 40.0,
        "wire": mesh.radius * 0.0015,
        "w": w, "h": h, "shading": shading,
    })
    .to_string();
    let out = cache()?.join(format!("beauty-{}.png", key((&id, VERSION, &spec))));
    if !out.exists() {
        // A .blend is rendered from its conversion, so nothing saved in it (compositor outputs,
        // render settings) takes part.
        let src = match extension(path).as_str() {
            "blend" => convert(path)?,
            _ => id.0.clone(),
        };
        produce(&out, STILL, &src, Some(&spec))?;
    }
    Ok(out)
}
