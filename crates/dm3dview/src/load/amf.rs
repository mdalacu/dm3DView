//! AMF (ISO/ASTM 52915), plain or zipped: objects, their colours, constellations, units.

use std::io::Read;
use std::path::Path;

use glam::{Mat4, Vec3};
use quick_xml::events::Event;
use rustc_hash::FxHashMap;

use super::tmf::{attr, num};
use crate::model::{Material, Model, Vtx};

type Color = [f32; 4];

#[derive(Default)]
struct Volume {
    material: Option<u32>,
    color: Option<Color>,
    tris: Vec<([u32; 3], Option<Color>)>,
}

#[derive(Default)]
struct Object {
    color: Option<Color>,
    verts: Vec<(Vec3, Option<Color>)>,
    volumes: Vec<Volume>,
    /// Members of a constellation: object, place and turn (degrees).
    members: Vec<(u32, [f32; 6])>,
}

pub fn load(path: &Path) -> Result<Model, String> {
    let mut raw = std::fs::read(path).map_err(|e| e.to_string())?;
    if raw.starts_with(b"PK") {
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(&raw))
            .map_err(|e| format!("AMF (zip): {e}"))?;
        let mut s = Vec::new();
        z.by_index(0)
            .map_err(|e| format!("AMF (zip): {e}"))?
            .read_to_end(&mut s)
            .map_err(|e| e.to_string())?;
        raw = s;
    }
    let mut r = quick_xml::Reader::from_reader(raw.as_slice());
    r.config_mut().trim_text(true);
    let mut objects: Vec<(u32, Object)> = Vec::new();
    let mut materials: FxHashMap<u32, Color> = FxHashMap::default();
    let mut unit = None;
    // Names of the open elements, and the text of the innermost one.
    let mut open: Vec<Vec<u8>> = Vec::new();
    let mut text = String::new();
    let mut color = [0.0, 0.0, 0.0, 1.0];
    let mut corner = [0u32; 3];
    let mut tri_color = None;
    let mut material = None;
    let mut buf = Vec::new();
    loop {
        let ev = r
            .read_event_into(&mut buf)
            .map_err(|e| format!("AMF: {e}"))?;
        match ev {
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                text.clear();
                match name.as_slice() {
                    b"amf" => {
                        unit = Some(match attr(&e, "unit").as_deref() {
                            Some("inch") => 25.4,
                            Some("feet" | "foot") => 304.8,
                            Some("meter") => 1000.0,
                            Some("micron" | "micrometer") => 0.001,
                            _ => 1.0,
                        })
                    }
                    b"object" | b"constellation" => {
                        objects.push((num(&e, "id").unwrap_or(0), Object::default()));
                    }
                    b"material" => material = num(&e, "id"),
                    b"color" => color = [0.0, 0.0, 0.0, 1.0],
                    b"triangle" => tri_color = None,
                    _ => {}
                }
                if let Some((_, o)) = objects.last_mut() {
                    match name.as_slice() {
                        b"vertex" => o.verts.push((Vec3::ZERO, None)),
                        b"volume" => o.volumes.push(Volume {
                            material: num(&e, "materialid"),
                            ..Default::default()
                        }),
                        b"instance" => {
                            o.members.push((num(&e, "objectid").unwrap_or(0), [0.0; 6]));
                        }
                        _ => {}
                    }
                }
                open.push(name);
            }
            Event::Text(t) => text.push_str(&String::from_utf8_lossy(&t)),
            Event::End(_) => {
                let Some(name) = open.pop() else { break };
                let v: f32 = text.trim().parse().unwrap_or(0.0);
                let inside = |n: &[u8]| open.last().is_some_and(|o| o == n);
                if inside(b"color") {
                    if let Some(i) = [b"r", b"g", b"b", b"a"]
                        .iter()
                        .position(|c| *c == &name[..])
                    {
                        color[i] = v.clamp(0.0, 1.0);
                    }
                }
                let last = objects.last_mut().map(|o| &mut o.1);
                match (name.as_slice(), last) {
                    (b"x" | b"y" | b"z", Some(o)) if inside(b"coordinates") => {
                        if let Some(p) = o.verts.last_mut() {
                            p.0[usize::from(name[0] - b'x')] = v;
                        }
                    }
                    (b"v1" | b"v2" | b"v3", _) if inside(b"triangle") => {
                        corner[usize::from(name[1] - b'1')] = text.trim().parse().unwrap_or(0);
                    }
                    (b"triangle", Some(o)) => {
                        if let Some(w) = o.volumes.last_mut() {
                            w.tris.push((corner, tri_color.take()));
                        }
                    }
                    (b"color", last) => {
                        let parent = open.last().map_or(&b""[..], Vec::as_slice);
                        match (parent, last) {
                            (b"material", _) => {
                                if let Some(m) = material {
                                    materials.insert(m, color);
                                }
                            }
                            (b"object", Some(o)) => o.color = Some(color),
                            (b"volume", Some(o)) => {
                                if let Some(w) = o.volumes.last_mut() {
                                    w.color = Some(color);
                                }
                            }
                            (b"vertex", Some(o)) => {
                                if let Some(p) = o.verts.last_mut() {
                                    p.1 = Some(color);
                                }
                            }
                            (b"triangle", _) => tri_color = Some(color),
                            _ => {}
                        }
                    }
                    (n, Some(o)) if inside(b"instance") => {
                        let k = [&b"deltax"[..], b"deltay", b"deltaz", b"rx", b"ry", b"rz"];
                        if let (Some(i), Some(m)) =
                            (k.iter().position(|k| *k == n), o.members.last_mut())
                        {
                            m.1[i] = v;
                        }
                    }
                    _ => {}
                }
                text.clear();
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    let unit = unit.ok_or("not an AMF file")?;

    let mut m = Model::new("AMF");
    let mat = m.material(Material {
        vcolor: true,
        ..Default::default()
    });
    m.begin_part(mat);
    let member: Vec<u32> = objects
        .iter()
        .flat_map(|o| &o.1.members)
        .map(|m| m.0)
        .collect();
    let mut todo: Vec<(usize, Mat4, usize)> = objects
        .iter()
        .enumerate()
        .filter(|(_, (id, _))| !member.contains(id))
        .map(|(i, _)| (i, Mat4::IDENTITY, 0))
        .collect();
    while let Some((i, at, depth)) = todo.pop() {
        let o = &objects[i].1;
        for (id, p) in &o.members {
            let r = |i: usize| p[i].to_radians();
            let t = Mat4::from_translation(Vec3::new(p[0], p[1], p[2]))
                * Mat4::from_rotation_z(r(5))
                * Mat4::from_rotation_y(r(4))
                * Mat4::from_rotation_x(r(3));
            if let Some(k) = objects.iter().position(|o| o.0 == *id)
                && depth < 16
            {
                todo.push((k, at * t, depth + 1));
            }
        }
        for w in &o.volumes {
            let base = w
                .color
                .or_else(|| materials.get(&w.material?).copied())
                .or(o.color);
            m.has_vcolor |= base.is_some();
            for (t, c) in &w.tris {
                if t.iter().any(|&i| i as usize >= o.verts.len()) {
                    continue;
                }
                for &i in t {
                    let (p, own) = o.verts[i as usize];
                    let c = c.or(own).or(base).unwrap_or([0.8, 0.8, 0.78, 1.0]);
                    m.has_vcolor |= own.is_some();
                    m.indices.push(m.verts.len() as u32);
                    m.verts.push(Vtx {
                        pos: at.transform_point3(p).into(),
                        color: c.map(|v| (v * 255.0).round() as u8),
                        ..Default::default()
                    });
                }
            }
        }
    }
    if m.indices.is_empty() {
        return Err("this AMF holds no objects".into());
    }
    m.weld();
    m.scale(unit);
    Ok(m)
}
