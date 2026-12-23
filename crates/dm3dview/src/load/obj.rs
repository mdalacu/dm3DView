//! Wavefront OBJ (+ MTL materials and their diffuse textures, `v x y z r g b` colours).

use std::path::Path;

use glam::Vec3;
use rustc_hash::FxHashMap;

use super::{f32_of, lines, read_texture, sibling};
use crate::model::{Material, Model, Vtx, polygon};

struct Mtl {
    color: [f32; 4],
    map: Option<String>,
}

fn read_mtl(path: &Path, out: &mut FxHashMap<String, Mtl>) {
    let Ok(data) = std::fs::read(path) else {
        return;
    };
    let mut cur: Option<String> = None;
    for l in lines(&data) {
        let l = l.trim();
        if l.starts_with('#') {
            continue;
        }
        let (key, rest) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
        let rest = rest.trim();
        match key {
            "newmtl" => {
                cur = Some(rest.to_string());
                out.insert(
                    rest.to_string(),
                    Mtl {
                        color: [1.0; 4],
                        map: None,
                    },
                );
            }
            "Kd" | "d" | "Tr" | "map_Kd" => {
                let Some(m) = cur.as_ref().and_then(|c| out.get_mut(c)) else {
                    continue;
                };
                let mut it = rest.split_whitespace();
                match key {
                    "Kd" => {
                        let r = f32_of(it.next());
                        m.color[0] = r;
                        m.color[1] = it.next().map_or(r, |s| s.parse().unwrap_or(r));
                        m.color[2] = it.next().map_or(r, |s| s.parse().unwrap_or(r));
                    }
                    "d" => m.color[3] = f32_of(it.next()).clamp(0.05, 1.0),
                    "Tr" => m.color[3] = (1.0 - f32_of(it.next())).clamp(0.05, 1.0),
                    _ => {
                        // Options (-s 1 1 1, -bm 0.5 …) come first; the file name is the rest.
                        let toks: Vec<&str> = rest.split_whitespace().collect();
                        let mut i = 0;
                        while i < toks.len() && toks[i].starts_with('-') {
                            i += 1;
                            while i < toks.len() - 1 && toks[i].parse::<f32>().is_ok() {
                                i += 1;
                            }
                            if i < toks.len() - 1 && ["on", "off"].contains(&toks[i]) {
                                i += 1;
                            }
                        }
                        m.map = Some(toks[i.min(toks.len().saturating_sub(1))..].join(" "));
                    }
                }
            }
            _ => {}
        }
    }
}

/// OBJ index (1-based, negative = relative) → 0-based.
fn index(s: &str, n: usize) -> Option<u32> {
    let i: i64 = s.parse().ok()?;
    let r = if i < 0 { n as i64 + i } else { i - 1 };
    (0..n as i64).contains(&r).then_some(r as u32)
}

pub fn load(path: &Path, status: &(dyn Fn(String) + Sync)) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    status(format!("reading {} MB", data.len() / 1_000_000));
    let mut m = Model::new("OBJ");
    let mut pos: Vec<Vec3> = Vec::new();
    let mut col: Vec<[u8; 4]> = Vec::new();
    let mut uv: Vec<[f32; 2]> = Vec::new();
    let mut nrm: Vec<[f32; 3]> = Vec::new();
    // Corners: (v, vt, vn) with u32::MAX for "none".
    let mut corners: Vec<[u32; 3]> = Vec::new();
    let mut mtls: FxHashMap<String, Mtl> = FxHashMap::default();
    let mut groups: Vec<(usize, String)> = Vec::new();
    let mut poly: Vec<[u32; 3]> = Vec::new();
    let mut tris: Vec<[usize; 3]> = Vec::new();
    let mut raw: Vec<[f32; 3]> = Vec::new();

    let mut rows = lines(&data);
    while let Some(mut l) = rows.next() {
        // A line that ends in a backslash goes on in the next one.
        while l.ends_with('\\') {
            let mut s = l.into_owned();
            s.pop();
            s.push(' ');
            let next = rows.next();
            s.push_str(next.as_deref().unwrap_or(""));
            l = s.into();
        }
        let l = l.trim_start();
        let mut it = l.split_ascii_whitespace();
        match it.next() {
            Some("v") => {
                let x = f32_of(it.next());
                let y = f32_of(it.next());
                let z = f32_of(it.next());
                pos.push(Vec3::new(x, y, z));
                if let (Some(r), Some(g), Some(b)) = (it.next(), it.next(), it.next()) {
                    let c = [r, g, b].map(|s| s.parse::<f32>().unwrap_or(1.0));
                    // White until known better; 0–1 or 0–255 is told by the whole file.
                    raw.resize(pos.len() - 1, [f32::NAN; 3]);
                    raw.push(c);
                }
            }
            Some("vt") => {
                let u = f32_of(it.next());
                let v = f32_of(it.next());
                uv.push([u, 1.0 - v]);
            }
            Some("vn") => nrm.push([f32_of(it.next()), f32_of(it.next()), f32_of(it.next())]),
            Some("f") => {
                poly.clear();
                for c in it {
                    let mut p = c.split('/');
                    let Some(v) = p.next().and_then(|s| index(s, pos.len())) else {
                        continue;
                    };
                    let t = p
                        .next()
                        .and_then(|s| index(s, uv.len()))
                        .unwrap_or(u32::MAX);
                    let n = p
                        .next()
                        .and_then(|s| index(s, nrm.len()))
                        .unwrap_or(u32::MAX);
                    poly.push([v, t, n]);
                }
                if let [a, b, c] = poly[..] {
                    corners.extend_from_slice(&[a, b, c]);
                } else {
                    let at: Vec<Vec3> = poly.iter().map(|c| pos[c[0] as usize]).collect();
                    tris.clear();
                    polygon(&at, &mut tris);
                    corners.extend(tris.iter().flatten().map(|&i| poly[i]));
                }
            }
            Some("usemtl") => groups.push((corners.len(), it.collect::<Vec<_>>().join(" "))),
            Some("mtllib") => {
                let name = l["mtllib".len()..].trim();
                if let Some(p) = sibling(path, name) {
                    read_mtl(&p, &mut mtls);
                } else {
                    // Several files may be named on one line.
                    for name in name.split_whitespace() {
                        match sibling(path, name) {
                            Some(p) => read_mtl(&p, &mut mtls),
                            None => m.notes.push(format!("missing {name}")),
                        }
                    }
                }
            }
            _ => {}
        }
    }
    m.has_vcolor = !raw.is_empty();
    if m.has_vcolor {
        let k = if raw.iter().flatten().any(|&v| v > 1.0) {
            1.0
        } else {
            255.0
        };
        col = raw
            .iter()
            .map(|c| {
                if c[0].is_nan() {
                    return [255; 4];
                }
                let [r, g, b] = c.map(|v| (v * k).round().clamp(0.0, 255.0) as u8);
                [r, g, b, 255]
            })
            .collect();
        col.resize(pos.len(), [255; 4]);
    }

    status("preparing materials".into());
    let mut mat_of: FxHashMap<String, usize> = FxHashMap::default();
    let mut tex_of: FxHashMap<String, usize> = FxHashMap::default();
    let default = m.material(Material {
        vcolor: m.has_vcolor,
        ..Default::default()
    });
    let mut parts: Vec<(usize, usize)> = vec![(0, default)];
    for (start, name) in &groups {
        let mi = if let Some(&i) = mat_of.get(name) {
            i
        } else {
            let mut mat = Material {
                vcolor: m.has_vcolor,
                ..Default::default()
            };
            if let Some(d) = mtls.get(name) {
                mat.color = d.color;
                if let Some(map) = &d.map {
                    let tex = if let Some(&t) = tex_of.get(map) {
                        Some(t)
                    } else {
                        status(format!("reading texture {map}"));
                        match sibling(path, map).map(|p| read_texture(&p)) {
                            Some(Ok(t)) => {
                                m.textures.push(t);
                                tex_of.insert(map.clone(), m.textures.len() - 1);
                                Some(m.textures.len() - 1)
                            }
                            _ => {
                                m.notes.push(format!("cannot read texture {map}"));
                                None
                            }
                        }
                    };
                    if tex.is_some() {
                        mat.texture = tex;
                        // Some exporters write black or nothing as the colour of a texture.
                        if mat.color[..3].iter().all(|c| *c < 0.02) {
                            mat.color[..3].fill(1.0);
                        }
                        // A texture carries the colour; vertex colours would tint it twice.
                        mat.vcolor = false;
                    }
                }
            }
            let i = m.material(mat);
            mat_of.insert(name.clone(), i);
            i
        };
        parts.push((*start, mi));
    }

    // Smooth normals per position, for corners without their own.
    status("building the mesh".into());
    let need_n = corners.iter().any(|c| c[2] == u32::MAX);
    m.sharp = need_n;
    let mut pn = Vec::new();
    if need_n {
        pn = vec![Vec3::ZERO; pos.len()];
        for t in corners.chunks_exact(3) {
            let [a, b, c] = [t[0][0], t[1][0], t[2][0]].map(|i| pos[i as usize]);
            let n = (b - a).cross(c - a);
            for k in t {
                pn[k[0] as usize] += n;
            }
        }
        for n in &mut pn {
            *n = n.normalize_or_zero();
        }
    }

    // One vertex per distinct (v, vt, vn); groups in file order become parts.
    let mut seen: FxHashMap<[u32; 3], u32> = FxHashMap::default();
    seen.reserve(pos.len());
    m.verts.reserve(pos.len());
    m.indices.reserve(corners.len());
    let mut next_part = 0;
    for (k, c) in corners.iter().enumerate() {
        while next_part < parts.len() && parts[next_part].0 <= k && k % 3 == 0 {
            m.begin_part(parts[next_part].1);
            next_part += 1;
        }
        let i = *seen.entry(*c).or_insert_with(|| {
            let [v, t, n] = *c;
            m.verts.push(Vtx {
                pos: pos[v as usize].into(),
                normal: if n != u32::MAX {
                    nrm[n as usize]
                } else {
                    pn[v as usize].into()
                },
                uv: if t != u32::MAX {
                    uv[t as usize]
                } else {
                    [0.0; 2]
                },
                color: col.get(v as usize).copied().unwrap_or([255; 4]),
            });
            (m.verts.len() - 1) as u32
        });
        m.indices.push(i);
    }
    while next_part < parts.len() {
        m.begin_part(parts[next_part].1);
        next_part += 1;
    }
    if corners.is_empty() {
        // Point cloud.
        m.verts = pos
            .iter()
            .enumerate()
            .map(|(i, p)| Vtx {
                pos: (*p).into(),
                color: col.get(i).copied().unwrap_or([255; 4]),
                ..Default::default()
            })
            .collect();
        m.parts.clear();
    }
    Ok(m)
}
