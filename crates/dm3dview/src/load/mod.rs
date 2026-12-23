//! File loaders. Each returns a [`Model`] in millimetres.

mod amf;
mod fbx;
mod gltf;
mod gltf_pack;
mod obj;
mod off;
mod ply;
mod step;
mod stl;
mod tmf;
mod xyz;

use std::path::Path;

use crate::model::{Model, Texture};

/// Extensions the viewer opens (lower case).
pub const EXTENSIONS: &[&str] = &[
    "obj", "ply", "stl", "3mf", "glb", "gltf", "off", "step", "stp", "fbx", "amf", "xyz", "pts",
    "asc",
];

/// The same for people.
pub const NAMES: &str =
    "STL · 3MF · OBJ · PLY · STEP · GLB/glTF · FBX · AMF · OFF · XYZ, PTS, ASC point clouds";

/// Whether files of this kind do not say in which unit they are.
pub fn unitless(path: &Path) -> bool {
    ext(path)
        .is_some_and(|e| ["stl", "obj", "ply", "off", "xyz", "pts", "asc"].contains(&e.as_str()))
}

pub fn supported(path: &Path) -> bool {
    ext(path).is_some_and(|e| EXTENSIONS.contains(&e.as_str()))
}

fn ext(path: &Path) -> Option<String> {
    path.extension().map(|e| e.to_string_lossy().to_lowercase())
}

/// Loads any supported file; `status` gets short progress messages.
pub fn load(path: &Path, status: &(dyn Fn(String) + Sync)) -> Result<Model, String> {
    let e = ext(path).unwrap_or_default();
    let mut m = match e.as_str() {
        "obj" => obj::load(path, status),
        "ply" => ply::load(path),
        "stl" => stl::load(path),
        "3mf" => tmf::load(path, status),
        "glb" | "gltf" => gltf::load(path),
        "off" => off::load(path),
        "step" | "stp" => step::load(path, status),
        "fbx" => fbx::load(path),
        "amf" => amf::load(path),
        "xyz" | "pts" | "asc" => xyz::load(path),
        "" => Err("a file without an extension: its format is not known".into()),
        _ => Err(format!("unknown format: .{e}")),
    }?;
    m.finish();
    status("computing the normals".into());
    m.fill_normals();
    if m.verts.is_empty() {
        return Err("the file has no vertices".into());
    }
    Ok(m)
}

/// Reads an image file into RGBA8.
pub fn read_texture(path: &Path) -> Result<Texture, String> {
    decode_texture(&std::fs::read(path).map_err(|e| e.to_string())?)
}

/// The same for an image in memory, whatever its file was called.
pub fn decode_texture(data: &[u8]) -> Result<Texture, String> {
    let mut r = image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    // TGA has no signature.
    if r.format().is_none() {
        r.set_format(image::ImageFormat::Tga);
    }
    let img = r.decode().map_err(|e| e.to_string())?.into_rgba8();
    Ok(Texture {
        w: img.width(),
        h: img.height(),
        rgba: img.into_raw(),
    })
}

/// A file next to `base` named `name`; falls back to a case-insensitive match, and to the
/// bare file name (exporters often write absolute paths from another machine).
pub fn sibling(base: &Path, name: &str) -> Option<std::path::PathBuf> {
    let dir = base.parent().unwrap_or(Path::new("."));
    let name = name.trim().trim_matches('"').replace('\\', "/");
    let direct = dir.join(&name);
    if direct.is_file() {
        return Some(direct);
    }
    let file = Path::new(&name)
        .file_name()?
        .to_string_lossy()
        .to_lowercase();
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().to_lowercase() == file)
        })
}

/// Splits a text file into lines (handles \r\n). Text in an old Windows code page keeps its
/// line: only its accented letters are lost.
fn lines(data: &[u8]) -> impl Iterator<Item = std::borrow::Cow<'_, str>> {
    data.split(|&b| b == b'\n')
        .map(|l| String::from_utf8_lossy(l.strip_suffix(b"\r").unwrap_or(l)))
}

fn f32_of(s: Option<&str>) -> f32 {
    s.and_then(|s| s.parse().ok()).unwrap_or(0.0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn tmp(name: &str, data: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("dm3dview-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    fn quiet(_: String) {}

    #[test]
    fn obj_with_polygons_colors_and_materials() {
        let mtl = b"newmtl red\nKd 1 0 0\nnewmtl tex\nmap_Kd t.png\n";
        tmp("a.mtl", mtl);
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255]));
        img.save(tmp("t.png", b"")).unwrap();
        let obj = b"mtllib a.mtl\nv 0 0 0 1 0 0\nv 1 0 0 1 0 0\nv 1 1 0 1 0 0\nv 0 1 0 1 0 0\n\
vt 0 0\nvt 1 0\nvt 1 1\nusemtl red\nf 1 2 3 4\nusemtl tex\nf -4/1 -3/2 -2/3\n";
        let m = load(&tmp("a.obj", obj), &quiet).unwrap();
        assert_eq!(m.triangles(), 3);
        assert_eq!(m.parts.len(), 2);
        assert_eq!(m.materials[m.parts[0].material].color[1], 0.0);
        assert!(!m.textures.is_empty());
        assert!(m.has_vcolor);
        // Texture v is flipped to image rows from the top.
        let uvs: Vec<[f32; 2]> = m.indices[6..]
            .iter()
            .map(|&i| m.verts[i as usize].uv)
            .collect();
        assert_eq!(uvs, vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]);
    }

    #[test]
    fn ascii_and_binary_ply() {
        let ascii =
            b"ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\n\
property float z\nproperty uchar red\nproperty uchar green\nproperty uchar blue\n\
element face 1\nproperty list uchar int vertex_indices\nend_header\n\
0 0 0 255 0 0\n1 0 0 0 255 0\n0 1 0 0 0 255\n3 0 1 2\n";
        let m = load(&tmp("a.ply", ascii), &quiet).unwrap();
        assert_eq!(m.triangles(), 1);
        assert_eq!(m.verts[1].color, [0, 255, 0, 255]);

        let mut bin = b"ply\nformat binary_little_endian 1.0\nelement vertex 4\nproperty double x\n\
property double y\nproperty double z\nelement face 1\nproperty list uchar uint vertex_index\nend_header\n"
            .to_vec();
        for p in [[0.0f64, 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]] {
            for c in p {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        bin.push(4);
        for i in 0u32..4 {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let m = load(&tmp("b.ply", &bin), &quiet).unwrap();
        assert_eq!(m.triangles(), 2);
        assert_eq!(m.verts[2].pos, [1.0, 1.0, 0.0]);
    }

    #[test]
    fn ply_point_cloud() {
        let ascii =
            b"ply\nformat ascii 1.0\nelement vertex 2\nproperty float x\nproperty float y\n\
property float z\nend_header\n0 0 0\n1 2 3\n";
        let m = load(&tmp("c.ply", ascii), &quiet).unwrap();
        assert!(m.points);
        assert_eq!(m.parts[0].count, 2);
    }

    #[test]
    fn stl_ascii_and_binary() {
        let ascii = b"solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\n\
endloop\nendfacet\nfacet normal 0 0 1\nouter loop\nvertex 1 0 0\nvertex 1 1 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n";
        let m = load(&tmp("a.stl", ascii), &quiet).unwrap();
        assert_eq!((m.triangles(), m.verts.len()), (2, 4));

        let mut bin = vec![0u8; 80];
        bin.extend_from_slice(&1u32.to_le_bytes());
        for v in [[0f32, 0., 1.], [0., 0., 0.], [2., 0., 0.], [0., 2., 0.]] {
            for c in v {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        bin.extend_from_slice(&[0, 0]);
        let m = load(&tmp("b.stl", &bin), &quiet).unwrap();
        assert_eq!(m.triangles(), 1);
        assert_eq!(m.verts[2].pos, [0.0, 2.0, 0.0]);
    }

    #[test]
    fn off_with_face_colors() {
        let off = b"OFF\n4 1 0\n0 0 0\n1 0 0\n1 1 0\n0 1 0\n4 0 1 2 3 255 0 0\n";
        let m = load(&tmp("a.off", off), &quiet).unwrap();
        assert_eq!(m.triangles(), 2);
        assert_eq!(m.verts[m.indices[0] as usize].color, [255, 0, 0, 255]);
    }

    #[test]
    fn stl_that_starts_with_solid_and_colours() {
        // Binary, though it starts with "solid" and has bytes after its triangles.
        let mut bin = b"solid made by a CAD program".to_vec();
        bin.resize(80, b' ');
        bin.extend_from_slice(&2u32.to_le_bytes());
        for (z, attr) in [(0f32, 0x8000u16 | 31 << 10), (1.0, 0x8000 | 31)] {
            for c in [0., 0., 1., 0., 0., z, 2., 0., z, 0., 2., z] {
                bin.extend_from_slice(&c.to_le_bytes());
            }
            bin.extend_from_slice(&attr.to_le_bytes());
        }
        bin.extend_from_slice(b"\0\0trailer");
        let m = load(&tmp("solid.stl", &bin), &quiet).unwrap();
        assert_eq!(m.triangles(), 2);
        assert!(m.has_vcolor && m.materials[m.parts[0].material].vcolor);
        assert_eq!(m.verts[0].color, [255, 0, 0, 255]);
        assert_eq!(m.verts[5].color, [0, 0, 255, 255]);
        // Cut short: what is there is shown, and told.
        let m = load(&tmp("cut.stl", &bin[..84 + 60]), &quiet).unwrap();
        assert_eq!((m.triangles(), m.notes.len()), (1, 1));
        let up = b"SOLID X\r\nFACET NORMAL 0 0 1\r\nOUTER LOOP\r\nVERTEX 0 0 0\r\nVERTEX 1 0 0\r\nVERTEX 0 1 0\r\nENDLOOP\r\nENDFACET\r\nENDSOLID\r\n";
        assert_eq!(load(&tmp("up.stl", up), &quiet).unwrap().triangles(), 1);
    }

    #[test]
    fn obj_from_everywhere() {
        // Names in an old code page, a line that goes on, colours 0-255, a concave face.
        tmp("w.mtl", b"newmtl ro\xbau\nKd 0 0 1\n");
        let obj =
            b"mtllib w.mtl\nusemtl ro\xbau\nv 2 0 0 255 0 0\nv 2 1 0 1 1 0\nv 1 1 0\nv 1 2 0\n\
v 0 2 0\nv 0 0 0\nf 1 2 3 \\\n4 5 6\n";
        let m = load(&tmp("w.obj", obj), &quiet).unwrap();
        assert_eq!(m.triangles(), 4);
        assert_eq!(m.materials[m.parts[0].material].color, [0.0, 0.0, 1.0, 1.0]);
        // Without normals of its own its edges are drawn sharp.
        assert!(m.sharp);
        let at = |x: f32, y: f32| {
            let mut v = m.verts.iter();
            v.find(|v| v.pos == [x, y, 0.0]).unwrap().color
        };
        assert_eq!(at(2.0, 0.0), [255, 0, 0, 255]);
        assert_eq!(at(2.0, 1.0), [1, 1, 0, 255]);
        assert_eq!(at(0.0, 0.0), [255; 4]);
        assert!((crate::analysis::analyze(&m).area - 3.0).abs() < 1e-6);
    }

    #[test]
    fn ply_face_colours_strips_and_splats() {
        let v = "element vertex 4\nproperty float x\nproperty float y\nproperty float z\n";
        let p = "0 0 0\n1 0 0\n0 1 0\n1 1 0\n";
        let s = format!(
            "ply\nformat ascii 1.0\n{v}element face 2\nproperty list uchar int vertex_indices\n\
property uchar red\nproperty uchar green\nproperty uchar blue\nend_header\n{p}3 0 1 2 255 0 0\n3 1 3 2 0 255 0\n"
        );
        let m = load(&tmp("fc.ply", s.as_bytes()), &quiet).unwrap();
        assert!(m.has_vcolor);
        assert_eq!(m.verts[m.indices[3] as usize].color, [0, 255, 0, 255]);
        let s = format!(
            "ply\nformat ascii 1.0\n{v}element tristrips 1\nproperty list int int vertex_indices\n\
end_header\n{p}4 0 1 2 3\n"
        );
        let m = load(&tmp("ts.ply", s.as_bytes()), &quiet).unwrap();
        assert_eq!(m.indices, vec![0, 1, 2, 2, 1, 3]);
        let s = "ply\nformat ascii 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\n\
property float f_dc_0\nproperty float f_dc_1\nproperty float f_dc_2\nend_header\n0 0 0 1.7724539 -1.7724539 0\n";
        let m = load(&tmp("gs.ply", s.as_bytes()), &quiet).unwrap();
        assert_eq!(m.verts[0].color[..2], [255, 0]);
        // A header that promises more than any file holds.
        let s = "ply\nformat ascii 1.0\nelement vertex 99999999999999\nproperty float x\nend_header\n1\n";
        assert!(load(&tmp("big.ply", s.as_bytes()), &quiet).is_err());
    }

    #[test]
    fn off_without_its_name() {
        let m = load(
            &tmp("n.off", b"3 1 0\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n"),
            &quiet,
        )
        .unwrap();
        assert_eq!(m.triangles(), 1);
    }

    #[test]
    fn gltf_with_data_inside() {
        use base64::Engine;
        let b64 = |d: &[u8]| base64::engine::general_purpose::STANDARD.encode(d);
        let mut buf = Vec::new();
        for c in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
            buf.extend_from_slice(&c.to_le_bytes());
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([9, 8, 7, 0]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let s = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"mesh":0,"scale":[2,1,1]}}],
"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"material":0}},{{"attributes":{{"POSITION":0}},"material":1}}]}}],
"materials":[{{"pbrMetallicRoughness":{{"baseColorTexture":{{"index":0}}}}}},{{"alphaMode":"BLEND","pbrMetallicRoughness":{{"baseColorTexture":{{"index":1}}}}}}],
"textures":[{{"source":0}},{{"extensions":{{"KHR_texture_basisu":{{"source":0}}}}}}],
"images":[{{"uri":"data:image/png;base64,{}"}}],
"accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}}],
"bufferViews":[{{"buffer":0,"byteLength":36}}],
"buffers":[{{"byteLength":36,"uri":"data:application/octet-stream;base64,{}"}}]}}"#,
            b64(png.get_ref()),
            b64(&buf)
        );
        let m = load(&tmp("i.gltf", s.as_bytes()), &quiet).unwrap();
        assert_eq!((m.triangles(), m.textures.len()), (2, 1));
        assert_eq!(m.bounds().1, glam::Vec3::new(2000.0, 1000.0, 0.0));
        // Opaque whatever the texture says; the other one is see-through, its image unknown.
        assert_eq!(m.materials[0].alpha, crate::model::Alpha::Opaque);
        assert!(m.materials[1].see_through());
        assert!(
            m.notes.iter().any(|n| n.contains("texture")),
            "{:?}",
            m.notes
        );
        // Without textures, images or materials.
        let s = r#"{"asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],"bufferViews":[{"buffer":0,"byteLength":36}],"buffers":[{"byteLength":36,"uri":"DATA"}]}"#
            .replace("DATA", &format!("data:;base64,{}", b64(&buf)));
        let m = load(&tmp("p.gltf", s.as_bytes()), &quiet).unwrap();
        assert_eq!((m.triangles(), m.notes.len()), (1, 0));
        assert!(
            load(&tmp("bad.glb", b"MESHY.AI...."), &quiet)
                .err()
                .unwrap()
                .contains("not a glTF")
        );
    }

    #[test]
    fn amf_with_colours_and_a_constellation() {
        let s = br#"<?xml version="1.0"?><amf unit="inch"><material id="7"><color><r>1</r><g>0</g><b>0</b></color></material>
<object id="1"><mesh><vertices>
<vertex><coordinates><x>0</x><y>0</y><z>0</z></coordinates></vertex>
<vertex><coordinates><x>1</x><y>0</y><z>0</z></coordinates></vertex>
<vertex><coordinates><x>0</x><y>1</y><z>0</z></coordinates></vertex></vertices>
<volume materialid="7"><triangle><v1>0</v1><v2>1</v2><v3>2</v3></triangle></volume></mesh></object>
<constellation id="2"><instance objectid="1"><deltax>0</deltax></instance>
<instance objectid="1"><deltax>3</deltax><rz>90</rz></instance></constellation></amf>"#;
        let m = load(&tmp("a.amf", s), &quiet).unwrap();
        assert_eq!(m.triangles(), 2);
        assert!((m.bounds().1.x - 76.2).abs() < 1e-3, "{:?}", m.bounds());
        assert_eq!(m.verts[0].color, [255, 0, 0, 255]);
    }

    #[test]
    fn text_clouds() {
        let m = load(
            &tmp("c.xyz", b"0 0 0 255 0 0\n1 2 3 0 255 0\n1 0 0 0 0 9\n"),
            &quiet,
        )
        .unwrap();
        assert!(m.points && m.has_vcolor);
        assert_eq!(m.verts[1].color, [0, 255, 0, 255]);
        // The number of points first, long coordinates, intensities.
        let p =
            b"3\n500000.25,4900000.5,10,5\n500001.25,4900000.5,11,7\n500002.25,4900000.5,12,9\n";
        let m = load(&tmp("c.pts", p), &quiet).unwrap();
        assert_eq!(m.verts[1].pos, [1.25, 0.5, 11.0]);
        assert_eq!(m.notes.len(), 1);
        assert!(
            load(
                &tmp("mol.xyz", b"3\nwater\nO 0 0 0\nH 1 0 0\nH 0 1 0\n"),
                &quiet
            )
            .is_err()
        );
    }
}
