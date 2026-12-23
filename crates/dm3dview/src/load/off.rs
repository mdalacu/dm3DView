//! Object File Format (OFF, COFF): vertices with optional colours, polygons with optional
//! face colours.

use std::path::Path;

use crate::model::{Model, Vtx, polygon};

pub fn load(path: &Path) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut data = String::from_utf8_lossy(&data).into_owned();
    // The word may be missing.
    if data.trim_start().starts_with(|c: char| c.is_ascii_digit()) {
        data.insert_str(0, "OFF\n");
    }
    if data.lines().next().is_some_and(|l| l.contains("BINARY")) {
        return Err("binary OFF is not supported".into());
    }
    // Tokens without comments.
    let mut toks = data
        .lines()
        .map(|l| l.split('#').next().unwrap_or(""))
        .flat_map(str::split_whitespace);
    let head = toks.next().ok_or("empty OFF")?;
    if !head.ends_with("OFF") {
        return Err("not an OFF file".into());
    }
    let colored = head.contains('C');
    let normals = head.contains('N');
    let mut num = |what: &str| -> Result<f64, String> {
        toks.next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| format!("OFF: missing {what}"))
    };
    // The counts may follow "OFF" on the same line or on the next one: same token stream.
    let nv = num("vertex count")? as usize;
    let nf = num("face count")? as usize;
    num("edge count")?;
    let mut m = Model::new("OFF");
    let mut lines = data
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty());
    // Skip the header line(s) up to and including the counts.
    let mut seen = 0;
    for l in lines.by_ref() {
        seen += l.split_whitespace().count();
        if seen >= 4 {
            break;
        }
    }
    let col = |v: &[f64]| -> [u8; 4] {
        let k = if v.iter().any(|&c| c > 1.0) {
            1.0
        } else {
            255.0
        };
        let c = |i: usize| {
            v.get(i)
                .map_or(255, |c| (c * k).round().clamp(0.0, 255.0) as u8)
        };
        [c(0), c(1), c(2), c(3)]
    };
    for _ in 0..nv {
        let v: Vec<f64> = lines
            .next()
            .ok_or("OFF truncated (vertices)")?
            .split_whitespace()
            .filter_map(|t| t.parse().ok())
            .collect();
        let g = |i: usize| v.get(i).copied().unwrap_or(0.0) as f32;
        let rest = if normals { 6 } else { 3 };
        m.verts.push(Vtx {
            pos: [g(0), g(1), g(2)],
            normal: if normals {
                [g(3), g(4), g(5)]
            } else {
                [0.0; 3]
            },
            color: if colored && v.len() > rest {
                col(&v[rest..])
            } else {
                [255; 4]
            },
            ..Default::default()
        });
    }
    m.has_vcolor = colored;
    let mut split: Vec<Vtx> = Vec::new();
    let mut idx: Vec<u32> = Vec::new();
    let mut face_colored = false;
    for _ in 0..nf {
        let v: Vec<f64> = lines
            .next()
            .ok_or("OFF truncated (faces)")?
            .split_whitespace()
            .filter_map(|t| t.parse().ok())
            .collect();
        let n = *v.first().unwrap_or(&0.0) as usize;
        let poly: Vec<u32> = v.iter().skip(1).take(n).map(|&i| i as u32).collect();
        let fc = (v.len() >= n + 4).then(|| col(&v[n + 1..]));
        face_colored |= fc.is_some();
        let at: Vec<glam::Vec3> = poly
            .iter()
            .map(|&i| m.verts.get(i as usize).map_or([0.0; 3], |v| v.pos).into())
            .collect();
        let mut tris = Vec::new();
        polygon(&at, &mut tris);
        for t in tris {
            for i in t.map(|k| poly[k]) {
                let mut vx = m.verts.get(i as usize).copied().unwrap_or_default();
                if let Some(c) = fc {
                    vx.color = c;
                }
                split.push(vx);
                idx.push(i);
            }
        }
    }
    if face_colored {
        // Face colours: one vertex per corner.
        m.indices = (0..split.len() as u32).collect();
        m.verts = split;
        m.has_vcolor = true;
    } else {
        m.indices = idx;
    }
    Ok(m)
}
