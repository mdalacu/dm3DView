//! glTF 2.0 (.gltf with its buffers, .glb): the default scene's nodes with their transforms,
//! base colour (factor, texture, vertex colour). glTF is in metres and Y-up. Meshes packed
//! with meshopt or Draco are unpacked first ([`super::gltf_pack`]).

use std::path::Path;

use glam::{Mat3, Mat4, Vec3};
use rustc_hash::FxHashMap;

use super::gltf_pack::{self, Parts};
use crate::model::{Alpha, Material, Model, Up, Vtx};

/// Reads any accessor as floats (f32 or integer, normalized or not: KHR_mesh_quantization),
/// `n` components per element.
fn read_floats(acc: &gltf::Accessor, buffers: &[Vec<u8>], n: usize) -> Option<Vec<f32>> {
    use gltf::accessor::DataType as D;
    let view = acc.view()?;
    let data = buffers.get(view.buffer().index())?;
    let size = match acc.data_type() {
        D::I8 | D::U8 => 1,
        D::I16 | D::U16 => 2,
        D::U32 | D::F32 => 4,
    };
    let dims = acc.dimensions().multiplicity();
    let stride = view.stride().unwrap_or(size * dims);
    let base = view.offset() + acc.offset();
    let norm = acc.normalized();
    let mut out = Vec::with_capacity(acc.count() * n);
    for i in 0..acc.count() {
        for c in 0..n {
            if c >= dims {
                out.push(if c == 3 { 1.0 } else { 0.0 });
                continue;
            }
            let o = base + i * stride + c * size;
            let b = data.get(o..o + size)?;
            let v = match acc.data_type() {
                D::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                D::U32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
                D::I8 => {
                    let v = f32::from(b[0] as i8);
                    if norm { (v / 127.0).max(-1.0) } else { v }
                }
                D::U8 => {
                    let v = f32::from(b[0]);
                    if norm { v / 255.0 } else { v }
                }
                D::I16 => {
                    let v = f32::from(i16::from_le_bytes([b[0], b[1]]));
                    if norm { (v / 32767.0).max(-1.0) } else { v }
                }
                D::U16 => {
                    let v = f32::from(u16::from_le_bytes([b[0], b[1]]));
                    if norm { v / 65535.0 } else { v }
                }
            };
            out.push(v);
        }
    }
    Some(out)
}

pub fn load(path: &Path) -> Result<Model, String> {
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    let Parts {
        doc,
        buffers,
        mut notes,
    } = gltf_pack::open(&raw, path)?;
    let mut m = Model::new(
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
        {
            "GLB"
        } else {
            "glTF"
        },
    );
    m.up = Up::Y;
    m.notes.append(&mut notes);
    let mut tex_of: FxHashMap<usize, Option<usize>> = FxHashMap::default();
    let mut mat_of: FxHashMap<Option<usize>, usize> = FxHashMap::default();
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or("glTF without a scene")?;
    let mut stack: Vec<(gltf::Node, Mat4)> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    // Points are drawn only if the scene is nothing else.
    let cloud = !doc.meshes().flat_map(|m| m.primitives()).any(|p| {
        use gltf::mesh::Mode as M;
        matches!(p.mode(), M::Triangles | M::TriangleStrip | M::TriangleFan)
    });
    while let Some((node, parent)) = stack.pop() {
        let t = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        for c in node.children() {
            stack.push((c, t));
        }
        let Some(mesh) = node.mesh() else { continue };
        let nt = Mat3::from_mat4(t).inverse().transpose();
        let flip = t.determinant() < 0.0;
        for prim in mesh.primitives() {
            use gltf::mesh::Mode;
            let mode = prim.mode();
            match mode {
                Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan => {}
                Mode::Points if cloud => {}
                _ => continue,
            }
            let r = prim.reader(|b| buffers.get(b.index()).map(Vec::as_slice));
            let attr = |sem: gltf::Semantic, n: usize| {
                prim.get(&sem).and_then(|a| read_floats(&a, &buffers, n))
            };
            let Some(pos) = attr(gltf::Semantic::Positions, 3) else {
                continue;
            };
            let pos: Vec<Vec3> = pos
                .chunks_exact(3)
                .map(|p| t.transform_point3(Vec3::from_slice(p)))
                .collect();
            let nrm: Option<Vec<[f32; 3]>> = attr(gltf::Semantic::Normals, 3).map(|n| {
                n.chunks_exact(3)
                    .map(|n| (nt * Vec3::from_slice(n)).normalize_or_zero().into())
                    .collect()
            });
            // Base colour texture: its texture coordinate set and transform.
            let mat = prim.material();
            // Older exporters describe the colour as "diffuse" in an extension.
            let old = mat.pbr_specular_glossiness();
            let info = match &old {
                Some(o) => o.diffuse_texture(),
                None => mat.pbr_metallic_roughness().base_color_texture(),
            };
            let set = info.as_ref().map_or(0, |i| i.tex_coord());
            let xf = info.as_ref().and_then(|i| i.texture_transform()).map(|x| {
                let (s, c) = x.rotation().sin_cos();
                (x.offset(), x.scale(), s, c)
            });
            let uv: Option<Vec<[f32; 2]>> = attr(gltf::Semantic::TexCoords(set), 2).map(|u| {
                u.chunks_exact(2)
                    .map(|u| match xf {
                        Some((o, sc, s, c)) => {
                            let (x, y) = (u[0] * sc[0], u[1] * sc[1]);
                            [c * x + s * y + o[0], -s * x + c * y + o[1]]
                        }
                        None => [u[0], u[1]],
                    })
                    .collect()
            });
            let col: Option<Vec<[u8; 4]>> = attr(gltf::Semantic::Colors(0), 4).map(|c| {
                c.chunks_exact(4)
                    .map(|c| {
                        // glTF vertex colours are linear; the shader expects sRGB.
                        let s = |v: f32| (v.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
                        [
                            s(c[0]),
                            s(c[1]),
                            s(c[2]),
                            (c[3].clamp(0.0, 1.0) * 255.0) as u8,
                        ]
                    })
                    .collect()
            });
            let mut idx: Vec<u32> = match r.read_indices() {
                Some(i) => i.into_u32().collect(),
                None => (0..pos.len() as u32).collect(),
            };
            match mode {
                Mode::TriangleStrip => {
                    idx = (2..idx.len())
                        .flat_map(|k| {
                            if k % 2 == 0 {
                                [idx[k - 2], idx[k - 1], idx[k]]
                            } else {
                                [idx[k - 1], idx[k - 2], idx[k]]
                            }
                        })
                        .collect()
                }
                Mode::TriangleFan => {
                    idx = (2..idx.len())
                        .flat_map(|k| [idx[0], idx[k - 1], idx[k]])
                        .collect()
                }
                Mode::Points => idx.clear(),
                _ => {}
            }
            if flip {
                for tri in idx.chunks_exact_mut(3) {
                    tri.swap(1, 2);
                }
            }
            let key = mat.index();
            let mi = if let Some(&i) = mat_of.get(&key) {
                i
            } else {
                let f = match &old {
                    Some(o) => o.diffuse_factor(),
                    None => mat.pbr_metallic_roughness().base_color_factor(),
                };
                let s = |v: f32| v.clamp(0.0, 1.0).powf(1.0 / 2.2);
                let texture = info.as_ref().and_then(|info| {
                    let img = info.texture().source();
                    *tex_of.entry(img.index()).or_insert_with(|| {
                        match gltf_pack::image(&img, &buffers, path) {
                            Ok(t) => {
                                m.textures.push(t);
                                Some(m.textures.len() - 1)
                            }
                            Err(e) => {
                                m.notes.push(format!("cannot read a texture: {e}"));
                                None
                            }
                        }
                    })
                });
                use gltf::material::AlphaMode;
                let i = m.material(Material {
                    color: [s(f[0]), s(f[1]), s(f[2]), f[3]],
                    texture,
                    vcolor: col.is_some(),
                    alpha: match mat.alpha_mode() {
                        AlphaMode::Opaque => Alpha::Opaque,
                        AlphaMode::Mask => Alpha::Mask(mat.alpha_cutoff().unwrap_or(0.5)),
                        AlphaMode::Blend => Alpha::Blend,
                    },
                });
                mat_of.insert(key, i);
                i
            };
            if col.is_some() {
                m.has_vcolor = true;
                m.materials[mi].vcolor = true;
            }
            let off = m.verts.len() as u32;
            m.begin_part(mi);
            for (i, p) in pos.iter().enumerate() {
                m.verts.push(Vtx {
                    pos: (*p).into(),
                    normal: nrm
                        .as_ref()
                        .and_then(|n| n.get(i))
                        .copied()
                        .unwrap_or([0.0; 3]),
                    uv: uv
                        .as_ref()
                        .and_then(|u| u.get(i))
                        .copied()
                        .unwrap_or([0.0; 2]),
                    color: col
                        .as_ref()
                        .and_then(|c| c.get(i))
                        .copied()
                        .unwrap_or([255; 4]),
                });
            }
            m.indices.extend(idx.iter().map(|i| i + off));
        }
    }
    m.scale(1000.0); // metres → mm
    Ok(m)
}
