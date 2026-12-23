//! FBX (binary and text), through ufbx: every mesh of the scene in its place, with material
//! colours, textures (inside the file or beside it) and vertex colours.

use std::path::Path;

use rustc_hash::FxHashMap;

use super::{decode_texture, read_texture, sibling};
use crate::model::{Material, Model, Vtx};

pub fn load(path: &Path) -> Result<Model, String> {
    let name = path.to_str().ok_or("the file name is not valid text")?;
    let opts = ufbx::LoadOpts {
        target_axes: ufbx::CoordinateAxes::right_handed_z_up(),
        target_unit_meters: 0.001,
        ignore_animation: true,
        generate_missing_normals: true,
        ..Default::default()
    };
    let scene = ufbx::load_file(name, opts).map_err(|e| format!("FBX: {}", &*e.description))?;
    let mut m = Model::new("FBX");
    // By the number of the material in the file.
    let mut mats: FxHashMap<u32, usize> = FxHashMap::default();
    let mut texs: FxHashMap<u32, Option<usize>> = FxHashMap::default();
    let mut plain = None;
    for node in scene.nodes.iter() {
        let Some(mesh) = &node.mesh else { continue };
        if !node.visible {
            continue;
        }
        let to = &node.geometry_to_world;
        let turn = ufbx::matrix_for_normals(to);
        let flip = ufbx::matrix_determinant(to) < 0.0;
        let list = if node.materials.is_empty() {
            &mesh.materials
        } else {
            &node.materials
        };
        let mut tri = vec![0u32; mesh.max_face_triangles * 3];
        for part in mesh.material_parts.iter().filter(|p| p.num_triangles > 0) {
            let mat = match list.get(part.index as usize) {
                Some(x) => *mats.entry(x.element.element_id).or_insert_with(|| {
                    let c = if x.pbr.base_color.has_value {
                        &x.pbr.base_color
                    } else {
                        &x.fbx.diffuse_color
                    };
                    let k = if x.pbr.base_factor.has_value {
                        x.pbr.base_factor.value_vec4.x
                    } else {
                        1.0
                    };
                    let tex = c.texture.as_ref().and_then(|t| {
                        *texs.entry(t.element.element_id).or_insert_with(|| {
                            let r = if t.content.is_empty() {
                                [&*t.filename, &*t.relative_filename]
                                    .iter()
                                    .find_map(|n| sibling(path, n))
                                    .ok_or_else(|| "missing".into())
                                    .and_then(|p| read_texture(&p))
                            } else {
                                decode_texture(&t.content)
                            };
                            match r {
                                Ok(t) => {
                                    m.textures.push(t);
                                    Some(m.textures.len() - 1)
                                }
                                Err(e) => {
                                    let n = t.filename.rsplit(['/', '\\']).next().unwrap_or("");
                                    m.notes.push(format!("cannot read texture {n}: {e}"));
                                    None
                                }
                            }
                        })
                    });
                    let v = c.value_vec4;
                    let color = if tex.is_some() || !c.has_value {
                        [1.0; 4]
                    } else {
                        let g = |x: f64| (x * k).clamp(0.0, 1.0) as f32;
                        [g(v.x), g(v.y), g(v.z), 1.0]
                    };
                    m.material(Material {
                        color,
                        texture: tex,
                        vcolor: tex.is_none(),
                        ..Default::default()
                    })
                }),
                None => *plain.get_or_insert_with(|| {
                    m.material(Material {
                        vcolor: true,
                        ..Default::default()
                    })
                }),
            };
            m.has_vcolor |= mesh.vertex_color.exists;
            m.begin_part(mat);
            // Corners with the same values are one vertex.
            let mut seen: FxHashMap<[u32; 4], u32> = FxHashMap::default();
            for &f in part.face_indices.iter() {
                let face = mesh.faces[f as usize];
                let n = ufbx::triangulate_face(&mut tri, mesh, face) as usize;
                for t in tri[..3 * n].chunks_exact_mut(3) {
                    if flip != mesh.reversed_winding && flip {
                        t.swap(1, 2);
                    }
                    for &c in t.iter() {
                        let c = c as usize;
                        let at = |l: &[u32], on: bool| if on { l[c] } else { u32::MAX };
                        let key = [
                            mesh.vertex_position.indices[c],
                            at(&mesh.vertex_normal.indices, mesh.vertex_normal.exists),
                            at(&mesh.vertex_uv.indices, mesh.vertex_uv.exists),
                            at(&mesh.vertex_color.indices, mesh.vertex_color.exists),
                        ];
                        let i = *seen.entry(key).or_insert_with(|| {
                            let p = ufbx::transform_position(
                                to,
                                ufbx::get_vertex_vec3(&mesh.vertex_position, c),
                            );
                            let mut v = Vtx {
                                pos: [p.x as f32, p.y as f32, p.z as f32],
                                color: [255; 4],
                                ..Default::default()
                            };
                            if mesh.vertex_normal.exists {
                                let n = ufbx::get_vertex_vec3(&mesh.vertex_normal, c);
                                let n = ufbx::transform_direction(&turn, n);
                                let n = glam::DVec3::new(n.x, n.y, n.z).normalize_or_zero();
                                v.normal = n.as_vec3().into();
                            }
                            if mesh.vertex_uv.exists {
                                let u = ufbx::get_vertex_vec2(&mesh.vertex_uv, c);
                                v.uv = [u.x as f32, 1.0 - u.y as f32];
                            }
                            if mesh.vertex_color.exists {
                                let k = ufbx::get_vertex_vec4(&mesh.vertex_color, c);
                                v.color = [k.x, k.y, k.z, k.w]
                                    .map(|x| (x * 255.0).round().clamp(0.0, 255.0) as u8);
                            }
                            m.verts.push(v);
                            m.verts.len() as u32 - 1
                        });
                        m.indices.push(i);
                    }
                }
            }
        }
    }
    if m.indices.is_empty() {
        return Err("this FBX holds no meshes".into());
    }
    Ok(m)
}
