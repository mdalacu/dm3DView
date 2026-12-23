//! STL, binary and text, with the face colours some programs add. Corners are welded so
//! curved surfaces shade smoothly.

use std::path::Path;

use rayon::prelude::*;

use super::lines;
use crate::model::{Material, Model, Vtx};

/// Whether the file is text. "solid" alone does not tell: many binary files start with it too.
fn is_text(data: &[u8]) -> bool {
    let n = data
        .get(80..84)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if n.is_some_and(|n| n > 0 && data.len() == 84 + 50 * n) {
        return false;
    }
    let head = data[..data.len().min(2048)].to_ascii_lowercase();
    let find = |w: &[u8]| head.windows(w.len()).any(|x| x == w);
    !head.contains(&0) && (find(b"facet") || (find(b"solid") && data.len() < 84))
}

/// The colour in the two spare bytes of a face: `magics` files count the bits the other way and
/// mark the faces that have none.
fn face_color(a: u16, magics: Option<[u8; 4]>) -> [u8; 4] {
    let c = |s: u16| ((a >> s & 31) * 255 / 31) as u8;
    match magics {
        Some(all) if a & 0x8000 != 0 => all,
        Some(_) => [c(0), c(5), c(10), 255],
        None if a & 0x8000 != 0 => [c(10), c(5), c(0), 255],
        None => [255; 4],
    }
}

pub fn load(path: &Path) -> Result<Model, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut m = Model::new("STL");
    if is_text(&data) {
        m.format = "STL (text)".into();
        for l in lines(&data) {
            let mut it = l.split_ascii_whitespace();
            if it.next().is_some_and(|w| w.eq_ignore_ascii_case("vertex")) {
                let p = [it.next(), it.next(), it.next()].map(|s| super::f32_of(s));
                m.verts.push(Vtx {
                    pos: p,
                    color: [255; 4],
                    ..Default::default()
                });
            }
        }
        m.verts.truncate(m.verts.len() / 3 * 3);
    } else {
        let said = data.get(80..84).ok_or("STL too short")?;
        let said = u32::from_le_bytes([said[0], said[1], said[2], said[3]]) as usize;
        let there = (data.len() - 84) / 50;
        let n = said.min(there);
        if said > there {
            m.notes.push(format!(
                "the file is cut short: {there} of {said} triangles"
            ));
        }
        let body = &data[84..84 + 50 * n];
        let magics = data[..80]
            .windows(10)
            .find(|w| w.starts_with(b"COLOR="))
            .map(|w| [w[6], w[7], w[8], 255]);
        // Many programs leave rubbish or a constant there: colours differ from face to face.
        let attr = |t: &[u8]| u16::from_le_bytes([t[48], t[49]]);
        let first = body.get(..50).map_or(0, attr);
        let colored = (magics.is_some()
            || body.chunks_exact(50).all(|t| {
                let a = attr(t);
                a == 0 || a & 0x8000 != 0
            }))
            && body.chunks_exact(50).any(|t| attr(t) != first);
        m.verts = body
            .par_chunks_exact(50)
            .flat_map_iter(|t| {
                let f = |i: usize| f32::from_le_bytes([t[i], t[i + 1], t[i + 2], t[i + 3]]);
                let color = if colored {
                    face_color(attr(t), magics)
                } else {
                    [255; 4]
                };
                (0..3).map(move |c| {
                    let o = 12 + 12 * c;
                    Vtx {
                        pos: [f(o), f(o + 4), f(o + 8)],
                        color,
                        ..Default::default()
                    }
                })
            })
            .collect();
        m.has_vcolor = colored;
        if colored {
            m.material(Material {
                vcolor: true,
                ..Default::default()
            });
        }
    }
    m.indices = (0..m.verts.len() as u32).collect();
    m.weld();
    Ok(m)
}
