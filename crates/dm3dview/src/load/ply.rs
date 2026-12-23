//! Stanford PLY: ASCII and binary (both byte orders), meshes and point clouds, vertex colours,
//! normals, per-vertex (`s t`, `u v`) or per-face (`texcoord`, MeshLab) texture coordinates
//! with `comment TextureFile`.

use std::path::Path;

use super::{read_texture, sibling};
use crate::model::{Material, Model, Vtx, polygon};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ty {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Ty {
    fn parse(s: &str) -> Option<Ty> {
        Some(match s {
            "char" | "int8" => Ty::I8,
            "uchar" | "uint8" => Ty::U8,
            "short" | "int16" => Ty::I16,
            "ushort" | "uint16" => Ty::U16,
            "int" | "int32" => Ty::I32,
            "uint" | "uint32" => Ty::U32,
            "float" | "float32" => Ty::F32,
            "double" | "float64" => Ty::F64,
            _ => return None,
        })
    }

    fn size(self) -> usize {
        match self {
            Ty::I8 | Ty::U8 => 1,
            Ty::I16 | Ty::U16 => 2,
            Ty::I32 | Ty::U32 | Ty::F32 => 4,
            Ty::F64 => 8,
        }
    }

    fn is_float(self) -> bool {
        matches!(self, Ty::F32 | Ty::F64)
    }
}

struct Prop {
    name: String,
    ty: Ty,
    /// Count type of a list property.
    list: Option<Ty>,
}

struct Element {
    name: String,
    count: usize,
    props: Vec<Prop>,
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Ascii,
    Le,
    Be,
}

/// Reads values one after another from the body.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    fmt: Format,
}

impl Reader<'_> {
    fn next_token(&mut self) -> Option<&str> {
        let d = self.data;
        while self.at < d.len() && d[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
        let s = self.at;
        while self.at < d.len() && !d[self.at].is_ascii_whitespace() {
            self.at += 1;
        }
        (self.at > s).then(|| std::str::from_utf8(&d[s..self.at]).unwrap_or("0"))
    }

    fn read(&mut self, ty: Ty) -> Option<f64> {
        if self.fmt == Format::Ascii {
            return self.next_token()?.parse().ok();
        }
        let n = ty.size();
        let b = self.data.get(self.at..self.at + n)?;
        self.at += n;
        let mut a = [0u8; 8];
        a[..n].copy_from_slice(b);
        if self.fmt == Format::Be {
            a[..n].reverse();
        }
        Some(match ty {
            Ty::I8 => f64::from(a[0] as i8),
            Ty::U8 => f64::from(a[0]),
            Ty::I16 => f64::from(i16::from_le_bytes([a[0], a[1]])),
            Ty::U16 => f64::from(u16::from_le_bytes([a[0], a[1]])),
            Ty::I32 => f64::from(i32::from_le_bytes([a[0], a[1], a[2], a[3]])),
            Ty::U32 => f64::from(u32::from_le_bytes([a[0], a[1], a[2], a[3]])),
            Ty::F32 => f64::from(f32::from_le_bytes([a[0], a[1], a[2], a[3]])),
            Ty::F64 => f64::from_le_bytes(a),
        })
    }
}

pub fn load(path: &Path) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let end = data
        .windows(10)
        .position(|w| w == b"end_header")
        .ok_or("PLY without end_header")?;
    let mut body = end + 10;
    while body < data.len() && data[body] != b'\n' {
        body += 1;
    }
    body += 1;
    let header = String::from_utf8_lossy(&data[..end]);
    let mut fmt = Format::Ascii;
    let mut elems: Vec<Element> = Vec::new();
    let mut texture_files: Vec<String> = Vec::new();
    for l in header.lines() {
        let t: Vec<&str> = l.split_whitespace().collect();
        match t.as_slice() {
            ["format", f, ..] => {
                fmt = match *f {
                    "binary_little_endian" => Format::Le,
                    "binary_big_endian" => Format::Be,
                    _ => Format::Ascii,
                }
            }
            ["element", name, count] => elems.push(Element {
                name: name.to_string(),
                count: count.parse().map_err(|_| "bad element count")?,
                props: Vec::new(),
            }),
            ["property", "list", ct, ty, name] => {
                let known = || format!("PLY: unknown type {ct} {ty}");
                let (ct, ty) = Ty::parse(ct).zip(Ty::parse(ty)).ok_or_else(known)?;
                if let Some(e) = elems.last_mut() {
                    e.props.push(Prop {
                        name: name.to_string(),
                        ty,
                        list: Some(ct),
                    });
                }
            }
            ["property", ty, name] => {
                let ty = Ty::parse(ty).ok_or_else(|| format!("PLY: unknown type {ty}"))?;
                if let Some(e) = elems.last_mut() {
                    e.props.push(Prop {
                        name: name.to_string(),
                        ty,
                        list: None,
                    });
                }
            }
            ["comment", "TextureFile", ..] => {
                texture_files.push(l.trim()["comment TextureFile".len()..].trim().to_string())
            }
            _ => {}
        }
    }

    let mut m = Model::new("PLY");
    let mut r = Reader {
        data: &data,
        at: body,
        fmt,
    };
    let mut face_uv: Vec<[f32; 2]> = Vec::new();
    // Per triangle: which of several textures, and the colour of its face.
    let mut face_tex: Vec<u32> = Vec::new();
    let mut face_col: Vec<[u8; 4]> = Vec::new();
    let mut tris: Vec<[usize; 3]> = Vec::new();
    // However many a damaged header promises.
    let most = data.len();
    let mut vertex_uv = false;
    for e in &elems {
        let find = |names: &[&str]| {
            e.props
                .iter()
                .position(|p| names.contains(&p.name.as_str()))
        };
        match e.name.as_str() {
            "vertex" => {
                let xyz = [find(&["x"]), find(&["y"]), find(&["z"])];
                let nxyz = [find(&["nx"]), find(&["ny"]), find(&["nz"])];
                let rgb = [
                    find(&["red", "r", "diffuse_red"]),
                    find(&["green", "g", "diffuse_green"]),
                    find(&["blue", "b", "diffuse_blue"]),
                ];
                let alpha = find(&["alpha", "a"]);
                let st = [
                    find(&["s", "u", "texture_u", "texture_s"]),
                    find(&["t", "v", "texture_v", "texture_t"]),
                ];
                vertex_uv = st.iter().all(Option::is_some);
                // Gaussian splats keep their colour as the first harmonic.
                let splat = [find(&["f_dc_0"]), find(&["f_dc_1"]), find(&["f_dc_2"])];
                let splat = splat.iter().all(Option::is_some).then_some(splat);
                m.has_vcolor = rgb.iter().all(Option::is_some) || splat.is_some();
                let float_col = rgb[0].is_some_and(|i| e.props[i].ty.is_float());
                let mut vals = vec![0f64; e.props.len()];
                m.verts.reserve(e.count.min(most));
                for _ in 0..e.count {
                    for (i, p) in e.props.iter().enumerate() {
                        if let Some(ct) = p.list {
                            let n = r.read(ct).ok_or("PLY truncated")? as usize;
                            for _ in 0..n {
                                r.read(p.ty).ok_or("PLY truncated")?;
                            }
                        } else {
                            vals[i] = r.read(p.ty).ok_or("PLY truncated (vertices)")?;
                        }
                    }
                    let g = |i: Option<usize>, d: f64| i.map_or(d, |i| vals[i]);
                    let c = |i: Option<usize>| {
                        let v = g(i, if float_col { 1.0 } else { 255.0 });
                        (if float_col { v * 255.0 } else { v })
                            .round()
                            .clamp(0.0, 255.0) as u8
                    };
                    let color = match splat {
                        Some(s) => {
                            let k = |i| ((0.5 + 0.282_095 * g(i, 0.0)) * 255.0) as u8;
                            [k(s[0]), k(s[1]), k(s[2]), 255]
                        }
                        None => [c(rgb[0]), c(rgb[1]), c(rgb[2]), c(alpha)],
                    };
                    m.verts.push(Vtx {
                        pos: xyz.map(|i| g(i, 0.0) as f32),
                        normal: nxyz.map(|i| g(i, 0.0) as f32),
                        uv: [g(st[0], 0.0) as f32, 1.0 - g(st[1], 0.0) as f32],
                        color,
                    });
                }
            }
            "face" => {
                let idx = find(&["vertex_indices", "vertex_index"]);
                let tc = find(&["texcoord"]);
                let tn = find(&["texnumber"]);
                let rgb = [find(&["red"]), find(&["green"]), find(&["blue"])];
                let colored = rgb.iter().all(Option::is_some);
                let mut vals = vec![0f64; e.props.len()];
                let mut poly: Vec<u32> = Vec::new();
                let mut puv: Vec<f32> = Vec::new();
                m.indices.reserve(e.count.min(most) * 3);
                for _ in 0..e.count {
                    for (i, p) in e.props.iter().enumerate() {
                        let Some(ct) = p.list else {
                            vals[i] = r.read(p.ty).ok_or("PLY truncated (faces)")?;
                            continue;
                        };
                        let n = r.read(ct).ok_or("PLY truncated (faces)")? as usize;
                        if Some(i) == idx {
                            poly.clear();
                            for _ in 0..n {
                                poly.push(r.read(p.ty).ok_or("PLY truncated (faces)")? as u32);
                            }
                        } else if Some(i) == tc {
                            puv.clear();
                            for _ in 0..n {
                                puv.push(r.read(p.ty).ok_or("PLY truncated (faces)")? as f32);
                            }
                        } else {
                            for _ in 0..n {
                                r.read(p.ty).ok_or("PLY truncated (faces)")?;
                            }
                        }
                    }
                    tris.clear();
                    if poly.len() == 3 {
                        tris.push([0, 1, 2]);
                    } else {
                        let at = |&i: &u32| m.verts.get(i as usize).map_or([0.0; 3], |v| v.pos);
                        let at: Vec<glam::Vec3> = poly.iter().map(|i| at(i).into()).collect();
                        polygon(&at, &mut tris);
                    }
                    for t in &tris {
                        m.indices.extend(t.map(|k| poly[k]));
                        if let Some(i) = tn {
                            face_tex.push(vals[i] as u32);
                        }
                        if colored {
                            let float = e.props[rgb[0].unwrap()].ty.is_float();
                            let k = if float { 255.0 } else { 1.0 };
                            let [r, g, b] = rgb.map(|i| (vals[i.unwrap()] * k).round() as u8);
                            face_col.push([r, g, b, 255]);
                        }
                        if tc.is_some() {
                            for c in *t {
                                face_uv.push([
                                    puv.get(2 * c).copied().unwrap_or(0.0),
                                    1.0 - puv.get(2 * c + 1).copied().unwrap_or(0.0),
                                ]);
                            }
                        }
                    }
                }
            }
            // Strips of triangles, a break at every -1.
            "tristrips" => {
                for _ in 0..e.count {
                    for p in &e.props {
                        let n = match p.list {
                            Some(ct) => r.read(ct).ok_or("PLY truncated")? as usize,
                            None => 1,
                        };
                        let (mut a, mut b, mut odd) = (-1i64, -1i64, false);
                        for _ in 0..n {
                            let c = r.read(p.ty).ok_or("PLY truncated")? as i64;
                            if c < 0 {
                                (a, b, odd) = (-1, -1, false);
                                continue;
                            }
                            if a >= 0 {
                                let t = if odd { [b, a, c] } else { [a, b, c] };
                                m.indices.extend(t.map(|i| i as u32));
                                odd = !odd;
                            }
                            (a, b) = (b, c);
                        }
                    }
                }
            }
            _ => {
                // Skip other elements.
                for _ in 0..e.count {
                    for p in &e.props {
                        if let Some(ct) = p.list {
                            let n = r.read(ct).ok_or("PLY truncated")? as usize;
                            for _ in 0..n {
                                r.read(p.ty).ok_or("PLY truncated")?;
                            }
                        } else {
                            r.read(p.ty).ok_or("PLY truncated")?;
                        }
                    }
                }
            }
        }
    }

    // Colours or texture coordinates per face need one vertex per corner.
    let uv = !face_uv.is_empty() && face_uv.len() == m.indices.len();
    let col = !m.has_vcolor && !face_col.is_empty() && face_col.len() * 3 == m.indices.len();
    if uv || col {
        let verts: Vec<Vtx> = m
            .indices
            .iter()
            .enumerate()
            .map(|(k, &i)| {
                let mut v = m.verts.get(i as usize).copied().unwrap_or_default();
                if uv {
                    v.uv = face_uv[k];
                }
                if col {
                    v.color = face_col[k / 3];
                }
                v
            })
            .collect();
        m.indices = (0..verts.len() as u32).collect();
        m.verts = verts;
        vertex_uv |= uv;
        m.has_vcolor |= col;
    }
    let plain = Material {
        vcolor: m.has_vcolor,
        ..Default::default()
    };
    let mut mats = Vec::new();
    if vertex_uv {
        for name in &texture_files {
            let mut mat = plain.clone();
            match sibling(path, name).map(|p| read_texture(&p)) {
                Some(Ok(t)) => {
                    m.textures.push(t);
                    mat.texture = Some(m.textures.len() - 1);
                    mat.vcolor = false;
                }
                _ => m.notes.push(format!("cannot read texture {name}")),
            }
            mats.push(m.material(mat));
        }
    }
    if mats.len() > 1 && face_tex.len() * 3 == m.indices.len() {
        // A part per texture.
        let old = std::mem::take(&mut m.indices);
        for (k, &mat) in mats.iter().enumerate() {
            m.begin_part(mat);
            for (t, &n) in old.chunks_exact(3).zip(&face_tex) {
                if n as usize == k || (k == 0 && n as usize >= mats.len()) {
                    m.indices.extend_from_slice(t);
                }
            }
        }
    } else if mats.is_empty() {
        // The only material: `finish` makes the single part with it.
        m.material(plain);
    }
    Ok(m)
}
