use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use std::path::PathBuf;

/// A fresh folder per test, removed afterwards.
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let p = crate::store::scratch().join(format!("m3d-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
    fn file(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Positions (3 x VEC3) then u16 indices.
fn triangle_bin() -> Vec<u8> {
    let mut b = Vec::new();
    for v in [[0f32, 0., 0.], [1., 0., 0.], [0., 2., 0.]] {
        v.iter().for_each(|f| b.extend(f.to_le_bytes()));
    }
    [0u16, 1, 2].iter().for_each(|i| b.extend(i.to_le_bytes()));
    b.extend([0, 0]);
    b
}

fn gltf_json(buffer_uri: Option<&str>, extra: &str, node: &str) -> String {
    let uri = buffer_uri.map(|u| format!(r#","uri":"{u}""#)).unwrap_or_default();
    format!(
        r#"{{"asset":{{"version":"2.0"}},{extra}"scene":0,"scenes":[{{"nodes":[0]}}],
"nodes":[{{"children":[1],"translation":[10,0,0]}},{{"mesh":0{node}}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"indices":1,"material":0}}]}}],
"materials":[{{"pbrMetallicRoughness":{{"baseColorFactor":[1,0,0,1]}}}}],
"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},{{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}}],
"bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":6}}],
"buffers":[{{"byteLength":44{uri}}}]}}"#
    )
}

fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut j = json.as_bytes().to_vec();
    while j.len() % 4 != 0 {
        j.push(b' ');
    }
    let total = 12 + 8 + j.len() + 8 + bin.len();
    let mut out = b"glTF".to_vec();
    for n in [2, total as u32, j.len() as u32, 0x4E4F534A] {
        out.extend(n.to_le_bytes());
    }
    out.extend(&j);
    for n in [bin.len() as u32, 0x004E4942] {
        out.extend(n.to_le_bytes());
    }
    out.extend(bin);
    out
}

fn close(a: [f32; 3], b: [f32; 3]) {
    assert!((0..3).all(|k| (a[k] - b[k]).abs() < 1e-4), "{a:?} != {b:?}");
}

fn cube_obj() -> String {
    let mut s = String::from("mtllib c.mtl\no cube\n");
    for z in [-1, 1] {
        for y in [-1, 1] {
            for x in [-1, 1] {
                s += &format!("v {x} {y} {z}\n");
            }
        }
    }
    s + "usemtl green\nf 1 3 4 2\nf 5 6 8 7\nf 1 2 6 5\nf 3 7 8 4\nf 1 5 7 3\nf -7 -5 -1 -3\n"
}

#[test]
fn extensions() {
    for e in ["glb", "GLTF", "obj", "stl", "ply", "fbx", "blend", "usd", "usda", "usdc", "usdz"] {
        assert!(is_model(Path::new(&format!("a.{e}"))), "{e}");
    }
    assert!(!is_model(Path::new("a.mp4")) && !is_model(Path::new("glb")));
}

#[test]
fn glb_embedded_with_node_transforms_and_colour() {
    let d = Dir::new("glb");
    let node = r#","scale":[2,2,2],"translation":[0,0,5]"#;
    let m = load(&d.file("a.glb", glb(&gltf_json(None, "", node), &triangle_bin()))).unwrap();
    assert_eq!((m.tris.len(), m.pos.len(), m.parts), (1, 3, 1));
    // Parent moves +10 X, child scales by 2 and moves +5 Z (glTF), which is -Y in Z-up.
    close(m.min, [10.0, -5.0, 0.0]);
    close(m.max, [12.0, -5.0, 4.0]);
    assert_eq!(m.colors[m.mat[0] as usize], [1.0, 0.0, 0.0]);
    assert!(m.info().starts_with("1 tris · 3 verts"), "{}", m.info());
}

#[test]
fn gltf_external_and_data_buffers() {
    let d = Dir::new("gltf");
    d.file("the data.bin", triangle_bin());
    let ext = load(&d.file("a.gltf", gltf_json(Some("the%20data.bin"), "", ""))).unwrap();
    let uri = format!("data:application/octet-stream;base64,{}", STANDARD.encode(triangle_bin()));
    let emb = load(&d.file("b.gltf", gltf_json(Some(&uri), "", ""))).unwrap();
    assert_eq!(ext.pos, emb.pos);
    let out = load(&d.file("c.gltf", gltf_json(Some("../x.bin"), "", ""))).err().unwrap();
    assert!(format!("{out:#}").contains("outside"), "{out:#}");
}

#[test]
fn compressed_gltf_asks_for_blender() {
    let d = Dir::new("draco");
    let extra = r#""extensionsRequired":["KHR_draco_mesh_compression"],"#;
    let e = gltf::load(&d.file("a.glb", glb(&gltf_json(None, extra, ""), &triangle_bin()))).err().unwrap();
    assert!(e.downcast_ref::<NeedsBlender>().is_some());
    assert!(e.to_string().contains("draco"));
    // Material-only extensions stay native.
    let extra = r#""extensionsRequired":["EXT_texture_webp","KHR_materials_clearcoat"],"#;
    assert!(gltf::load(&d.file("b.glb", glb(&gltf_json(None, extra, ""), &triangle_bin()))).is_ok());
}

#[test]
fn gltf_vertex_colours_tint_the_base_colour() {
    let d = Dir::new("tint");
    let mut bin = triangle_bin();
    for _ in 0..3 {
        bin.extend([128u8, 255, 0, 255]);
    }
    let json = gltf_json(None, "", "")
        .replace(r#""POSITION":0}"#, r#""POSITION":0,"COLOR_0":2}"#)
        .replace(r#""type":"SCALAR"}"#, r#""type":"SCALAR"},{"bufferView":2,"componentType":5121,"normalized":true,"count":3,"type":"VEC4"}"#)
        .replace(r#""byteLength":6}"#, r#""byteLength":6},{"buffer":0,"byteOffset":44,"byteLength":12}"#)
        .replace(r#""byteLength":44"#, r#""byteLength":56"#);
    let m = load(&d.file("a.glb", glb(&json, &bin))).unwrap();
    let c = m.colors[m.mat[0] as usize];
    assert!((c[0] - 128.0 / 255.0).abs() < 1e-3 && c[1] == 0.0, "{c:?}");
}

#[test]
fn obj_with_mtl_and_negative_indices() {
    let d = Dir::new("obj");
    d.file("c.mtl", "newmtl green\nKd 0 0.5 0\n");
    let m = load(&d.file("c.obj", cube_obj())).unwrap();
    assert_eq!((m.tris.len(), m.pos.len(), m.parts), (12, 8, 1));
    assert_eq!(m.colors[m.mat[0] as usize], [0.0, 0.5, 0.0]);
    close(m.min, [-1.0; 3]);
    close(m.max, [1.0; 3]);
}

fn stl_binary(n: u32) -> Vec<u8> {
    let mut b = vec![0u8; 80];
    b[..5].copy_from_slice(b"solid"); // binary files may say this too
    b.extend(n.to_le_bytes());
    for _ in 0..n {
        for f in [0f32, 0., 1., 0., 0., 0., 1., 0., 0., 0., 1., 0.] {
            b.extend(f.to_le_bytes());
        }
        b.extend([0, 0]);
    }
    b
}

const STL_ASCII: &str = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n";

#[test]
fn stl_both_kinds() {
    let d = Dir::new("stl");
    let b = load(&d.file("b.stl", stl_binary(2))).unwrap();
    assert_eq!((b.tris.len(), b.pos.len()), (2, 3));
    let a = load(&d.file("a.stl", STL_ASCII)).unwrap();
    assert_eq!((a.tris.len(), a.pos.len()), (1, 3));
    // STL is already Z-up.
    close(a.max, [1.0, 1.0, 0.0]);
}

#[test]
fn malformed_files_error() {
    let d = Dir::new("bad");
    let good = glb(&gltf_json(None, "", ""), &triangle_bin());
    let mut huge = stl_binary(1);
    huge[80..84].copy_from_slice(&u32::MAX.to_le_bytes());
    let json = gltf_json(None, "", "");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty.glb", vec![]),
        ("magic.glb", b"glTF".to_vec()),
        ("cut.glb", good[..good.len() - 9].to_vec()),
        ("text.gltf", b"hello".to_vec()),
        ("noasset.gltf", b"{}".to_vec()),
        ("short.glb", glb(&json, &triangle_bin()[..20])),
        ("count.glb", glb(&json.replace(r#""count":3,"type":"VEC3""#, r#""count":4000000000,"type":"VEC3""#), &triangle_bin())),
        ("over.glb", glb(&json.replace(r#""byteOffset":36"#, r#""byteOffset":18446744073709551615"#), &triangle_bin())),
        ("index.glb", glb(&json, &{
            let mut b = triangle_bin();
            b[36] = 200;
            b
        })),
        ("cycle.glb", glb(&json.replace(r#"{"mesh":0}"#, r#"{"mesh":0,"children":[0]}"#), &triangle_bin())),
        ("self.glb", glb(&json.replace(r#"{"mesh":0}"#, r#"{"mesh":0,"children":[1]}"#), &triangle_bin())),
        ("nan.glb", glb(&json, &{
            let mut b = triangle_bin();
            b[..4].copy_from_slice(&f32::NAN.to_le_bytes());
            b
        })),
        ("range.obj", b"v 0 0 0\nf 1 2 3\n".to_vec()),
        ("zero.obj", b"v 0 0 0\nf 0 0 0\n".to_vec()),
        ("word.obj", b"v a b c\n".to_vec()),
        ("none.obj", b"v 0 0 0\n".to_vec()),
        ("inf.obj", b"v inf 0 0\nv 0 1 0\nv 0 0 1\nf 1 2 3\n".to_vec()),
        ("huge.stl", huge),
        ("cut.stl", stl_binary(3)[..120].to_vec()),
        ("cuta.stl", STL_ASCII.as_bytes()[..60].to_vec()),
        ("junk.stl", vec![7; 200]),
    ];
    for (name, bytes) in cases {
        let p = d.file(name, bytes);
        assert!(load(&p).is_err(), "{name} loaded");
    }
    assert!(load(&d.0.join("missing.glb")).is_err());
}

/// Every truncation and a spread of single-byte corruptions must return, not panic.
#[test]
fn corrupted_bytes_never_panic() {
    let d = Dir::new("fuzz");
    let seeds: [(&str, Vec<u8>); 3] = [("f.glb", glb(&gltf_json(None, "", ""), &triangle_bin())), ("f.stl", stl_binary(2)), ("g.obj", cube_obj().into_bytes())];
    for (name, good) in seeds {
        let native = |p: &Path| match extension(p).as_str() {
            "glb" => gltf::load(p),
            "stl" => simple::stl(p),
            _ => simple::obj(p),
        };
        let try_one = |bytes: &[u8]| {
            if let Ok(m) = native(&d.file(name, bytes)) {
                m.render(&View::default(), 32, 24);
            }
        };
        for n in 0..good.len() {
            try_one(&good[..n]);
        }
        for i in 0..good.len() {
            for v in [0u8, b'9', b'-', 0xff] {
                let mut b = good.clone();
                b[i] = v;
                try_one(&b);
            }
        }
    }
}

#[test]
fn triangle_cap_refuses() {
    let d = Dir::new("cap");
    let e = load(&d.file("big.stl", {
        let mut b = vec![0u8; 80];
        let n = MAX_TRIS + 1;
        b.extend((n as u32).to_le_bytes());
        b.resize(84 + n * 50, 0);
        b
    }))
    .err()
    .unwrap();
    assert!(format!("{e:#}").contains("too large"), "{e:#}");
}

fn cube(d: &Dir) -> Mesh {
    d.file("c.mtl", "newmtl green\nKd 0 0.8 0\n");
    load(&d.file("c.obj", cube_obj())).unwrap()
}

fn pixel(i: &crate::media::Image, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * i.w + x) * 4) as usize;
    i.rgba[at..at + 4].try_into().unwrap()
}

#[test]
fn renders_model_on_black_in_every_mode() {
    let d = Dir::new("render");
    let m = cube(&d);
    for shading in [Shading::Solid, Shading::Wire, Shading::Normals] {
        let i = m.render(&View { shading, ..View::default() }, 200, 150);
        assert_eq!(i.rgba.len(), 200 * 150 * 4);
        assert_eq!(pixel(&i, 1, 1), [0, 0, 0, 255], "{shading:?} background");
        assert!(i.rgba.chunks(4).all(|p| p[3] == 255));
    }
    let c = pixel(&m.render(&View::default(), 200, 150), 100, 70);
    assert!(c[1] > c[0] + 30 && c[1] > c[2] + 30, "green cube, got {c:?}");
}

#[test]
fn axis_views_face_the_right_way() {
    let d = Dir::new("axes");
    // A marker on +X only (right of the front view), and one on +Z (up).
    let obj = "v 0 0 0\nv 0.2 0 0\nv 0 0.2 0\nv 3 0 0\nv 4 0 0\nv 3 1 0\nf 1 2 3\nf 4 5 6\n";
    let m = load(&d.file("m.obj", obj)).unwrap();
    let mut v = View::default();
    v.front();
    assert!(v.is_ortho());
    let cam = m.camera(&v, 100, 100);
    close(cam.back, [0.0, -1.0, 0.0]);
    close(cam.right, [1.0, 0.0, 0.0]);
    close(cam.up, [0.0, 0.0, 1.0]);
    v.side();
    close(m.camera(&v, 100, 100).back, [1.0, 0.0, 0.0]);
    v.top();
    let cam = m.camera(&v, 100, 100);
    close(cam.back, [0.0, 0.0, 1.0]);
    close(cam.up, [0.0, 1.0, 0.0]);
}

#[test]
fn view_controls() {
    let mut v = View::default();
    assert!(!v.is_ortho());
    v.front();
    v.orbit(10.0, 0.0);
    assert!(!v.is_ortho() && v.yaw < 0.0);
    v.front();
    for _ in 0..240 {
        v.turntable_step();
        assert!(!v.is_ortho(), "turntable must not flicker into ortho: {v:?}");
    }
    let mut v = View::default();
    v.zoom_at(1.0, (0.3, -0.2));
    assert!((v.zoom - 1.2).abs() < 1e-5);
    assert!((v.pan_x + 0.06).abs() < 1e-5 && (v.pan_y - 0.04).abs() < 1e-5, "{v:?}");
    v.pan(50.0, 0.0, 500.0);
    assert!((v.pan_x - 0.04).abs() < 1e-5);
}

#[test]
fn pan_moves_the_picture_with_the_pointer() {
    let d = Dir::new("pan");
    let m = cube(&d);
    let centre = |v: &View| {
        let i = m.render(v, 200, 200);
        let (mut sx, mut sy, mut n) = (0u64, 0u64, 0u64);
        for (k, p) in i.rgba.chunks(4).enumerate() {
            if p[1] > 60 && p[1] as u32 > p[0] as u32 * 2 {
                (sx, sy, n) = (sx + k as u64 % 200, sy + k as u64 / 200, n + 1);
            }
        }
        (sx as f32 / n as f32, sy as f32 / n as f32)
    };
    let mut v = View::default();
    v.front();
    let a = centre(&v);
    v.pan(30.0, 20.0, 200.0);
    let b = centre(&v);
    assert!((b.0 - a.0 - 30.0).abs() < 2.0 && (b.1 - a.1 - 20.0).abs() < 2.0, "{a:?} {b:?}");
}

#[test]
fn hostile_views_and_sizes_do_not_panic() {
    let d = Dir::new("hostile");
    let m = cube(&d);
    for zoom in [f32::NAN, 0.0, -3.0, 1e30, 8.0, 200.0] {
        for pan in [0.0, f32::INFINITY, 1e9] {
            let v = View { zoom, pan_x: pan, yaw: 1e20, pitch: f32::NAN, ..View::default() };
            m.render(&v, 64, 48);
        }
    }
    assert_eq!(m.render(&View::default(), 0, 0).rgba.len(), 4);
    m.render(&View::default(), 1, 700);
    m.render(&View::default(), 700, 1);
}

/// Needs Blender. `VS_HOME=/some/tmp heavy -- cargo test ... model3d -- --ignored blender`
#[test]
#[ignore]
fn blender_converts_and_renders() {
    let d = Dir::new("blender");
    let ply = "ply\nformat ascii 1.0\nelement vertex 4\nproperty float x\nproperty float y\nproperty float z\nelement face 4\nproperty list uchar int vertex_indices\nend_header\n0 0 0\n1 0 0\n0 1 0\n0 0 1\n3 0 2 1\n3 0 1 3\n3 0 3 2\n3 1 2 3\n";
    let p = d.file("t.ply", ply);
    let m = load(&p).unwrap();
    assert_eq!(m.tris.len(), 4);
    close(m.max, [1.0; 3]);
    let usda = "#usda 1.0\n(\n    metersPerUnit = 1\n    upAxis = \"Z\"\n)\ndef Mesh \"t\"\n{\n    int[] faceVertexCounts = [3]\n    int[] faceVertexIndices = [0, 1, 2]\n    point3f[] points = [(0, 0, 0), (2, 0, 0), (0, 0, 3)]\n}\n";
    close(load(&d.file("t.usda", usda)).unwrap().max, [2.0, 0.0, 3.0]);
    for shading in [Shading::Solid, Shading::Wire, Shading::Normals] {
        let png = beauty(&p, &View { shading, ..View::default() }, 160, 120).unwrap();
        assert!(std::fs::read(png).unwrap().starts_with(b"\x89PNG"));
    }
    assert!(load(&d.file("bad.blend", b"not a blend")).is_err());
    assert!(load(&d.file("bad.fbx", b"not an fbx")).is_err());
}

/// Renders a real file and times it:
/// `M3D_FILE=x.glb M3D_OUT=/dir heavy -- cargo test ... model3d -- --ignored real --nocapture`
#[test]
#[ignore]
fn real_file() {
    let file = PathBuf::from(std::env::var("M3D_FILE").expect("M3D_FILE"));
    let out = PathBuf::from(std::env::var("M3D_OUT").expect("M3D_OUT"));
    let t = std::time::Instant::now();
    let m = load(&file).unwrap();
    let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
    println!("{stem}: {} (load {:.1} ms)", m.info(), t.elapsed().as_secs_f64() * 1e3);
    let mut front = View::default();
    front.front();
    let mut side = View::default();
    side.side();
    let mut top = View::default();
    top.top();
    let views = [
        ("solid", View::default()),
        ("wire", View { shading: Shading::Wire, ..View::default() }),
        ("normals", View { shading: Shading::Normals, ..View::default() }),
        ("front", front),
        ("side", side),
        ("top", top),
        ("close", View { zoom: 4.0, ..View::default() }),
    ];
    for (name, v) in views {
        let mut ms = Vec::new();
        let mut v2 = v;
        for i in 0..60 {
            if i > 0 && !v.is_ortho() {
                v2.turntable_step();
            }
            let t = std::time::Instant::now();
            std::hint::black_box(m.render(&v2, 960, 720));
            ms.push(t.elapsed().as_secs_f64() * 1e3);
        }
        ms.sort_by(f64::total_cmp);
        println!("  {name:8} 960x720 min {:.2} median {:.2} p95 {:.2} ms", ms[0], ms[30], ms[57]);
        std::fs::write(out.join(format!("{stem}-{name}.rgba")), m.render(&v, 960, 720).rgba).unwrap();
    }
    if std::env::var_os("M3D_BEAUTY").is_some() {
        let t = std::time::Instant::now();
        let p = beauty(&file, &View::default(), 960, 720).unwrap();
        println!("  beauty {:.1} s -> {}", t.elapsed().as_secs_f64(), p.display());
        std::fs::copy(p, out.join(format!("{stem}-beauty.png"))).unwrap();
    }
}
