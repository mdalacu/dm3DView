//! Point clouds as text, a point per line: XYZ, ASC, PTS. After the coordinates may come an
//! intensity, a colour (0–255) or a normal, in the orders scanner programs write them.

use std::path::Path;

use glam::DVec3;
use rayon::prelude::*;

use super::lines;
use crate::model::{Model, Vtx};

pub fn load(path: &Path) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let rows: Vec<&[u8]> = data.split(|b| *b == b'\n').collect();
    let row = |l: &&[u8]| -> Option<([f64; 9], usize)> {
        let l = lines(l).next()?;
        let mut v = [0.0; 9];
        let mut n = 0;
        for t in l
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|t| !t.is_empty())
        {
            if n == 9 {
                break;
            }
            v[n] = t.parse().ok()?;
            n += 1;
        }
        (n >= 3).then_some((v, n))
    };
    let pts: Vec<([f64; 9], usize)> = rows.par_iter().filter_map(row).collect();
    let filled = rows
        .iter()
        .filter(|l| !l.trim_ascii().is_empty() && !l.starts_with(b"#"))
        .count();
    // Molecules are kept in files of the same name.
    if pts.len() < 3 || pts.len() * 10 + 10 < filled * 9 {
        return Err("no points in it (a coordinate per column, a point per line)".into());
    }
    let width = pts.iter().map(|p| p.1).min().unwrap_or(3);
    // What the three columns from `c` on are.
    let whole = |c: usize| {
        pts.iter().all(|(v, _)| {
            v[c..c + 3]
                .iter()
                .all(|x| (0.0..=255.0).contains(x) && x.fract() == 0.0)
        })
    };
    let unit = |c: usize| {
        pts.iter().take(1000).all(|(v, _)| {
            let n = DVec3::new(v[c], v[c + 1], v[c + 2]).length();
            (n - 1.0).abs() < 0.05
        })
    };
    let mut color = None;
    let mut normal = None;
    match width {
        6 if whole(3) => color = Some(3),
        6 if unit(3) => normal = Some(3),
        7 | 8 if whole(4) => color = Some(4),
        7 | 8 if whole(3) => color = Some(3),
        9 => {
            for c in [3, 6] {
                if color.is_none() && whole(c) {
                    color = Some(c);
                } else if unit(c) {
                    normal = Some(c);
                }
            }
        }
        _ => {}
    }
    let grey = color.is_none() && normal.is_none() && matches!(width, 4 | 5);
    let (lo, hi) = pts.iter().fold((f64::MAX, f64::MIN), |s, (v, _)| {
        (s.0.min(v[3]), s.1.max(v[3]))
    });
    let mut m = Model::new("point cloud (text)");
    m.has_vcolor = color.is_some() || grey;
    // Surveyed coordinates are too long for the numbers the graphics card works with.
    let first = DVec3::new(pts[0].0[0], pts[0].0[1], pts[0].0[2]);
    let off = if first.abs().max_element() > 1e5 {
        let o = (first / 1000.0).round() * 1000.0;
        m.notes.push(format!(
            "moved by {:.0}, {:.0}, {:.0} to be near the origin",
            -o.x, -o.y, -o.z
        ));
        o
    } else {
        DVec3::ZERO
    };
    m.verts = pts
        .par_iter()
        .map(|(v, _)| {
            let c = match color {
                Some(c) => [v[c] as u8, v[c + 1] as u8, v[c + 2] as u8, 255],
                None if grey && hi > lo => {
                    let g = (40.0 + 215.0 * (v[3] - lo) / (hi - lo)) as u8;
                    [g, g, g, 255]
                }
                None => [255; 4],
            };
            Vtx {
                pos: (DVec3::new(v[0], v[1], v[2]) - off).as_vec3().into(),
                normal: normal.map_or([0.0; 3], |n| [n, n + 1, n + 2].map(|i| v[i] as f32)),
                color: c,
                ..Default::default()
            }
        })
        .collect();
    Ok(m)
}
