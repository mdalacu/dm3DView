//! Measurements of a mesh for the info panel: area, volume, centre of mass, and its topology
//! (separate bodies, open edges and holes, non-manifold edges), which tell whether it is a
//! closed solid a slicer can print.

use std::sync::Arc;

use glam::{DVec3, Vec3};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::model::{Model, same};

#[derive(Clone, Debug, Default)]
pub struct Analysis {
    pub triangles: usize,
    /// Vertices after merging those at the same position.
    pub vertices: usize,
    pub edges: usize,
    /// Edges of only one triangle (the rim of a hole or of an open surface).
    pub open_edges: usize,
    /// Edges shared by more than two triangles.
    pub nonmanifold_edges: usize,
    /// Closed loops of open edges.
    pub holes: usize,
    /// Separate connected bodies.
    pub shells: usize,
    /// Triangles with (almost) no area.
    pub degenerate: usize,
    /// mm².
    pub area: f64,
    /// mm³, signed: negative when the triangles face inwards.
    pub volume: f64,
    /// Centre of the volume (mm, file coordinates).
    pub centroid: Vec3,
    pub seconds: f64,
    /// The open and the over-shared edges themselves (file coordinates), to show on the model;
    /// open ones first. Shared, as the panel copies the analysis for every picture.
    pub defects: Arc<Vec<DefectEdge>>,
}

/// An edge that keeps the mesh from being a clean solid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DefectEdge {
    pub a: [f32; 3],
    pub b: [f32; 3],
    /// Shared by more than two triangles (otherwise: open, used by one only).
    pub shared: bool,
}

/// So many defect edges are drawn, unless the user wants all.
pub const DEFECTS_DRAWN: usize = 500_000;

impl Analysis {
    /// Closed and manifold: a solid with an inside and an outside.
    pub fn watertight(&self) -> bool {
        self.triangles > 0 && self.open_edges == 0 && self.nonmanifold_edges == 0
    }

    /// The defect edges to draw when there may be `most`: the open ones before the others, and
    /// of what is too much a choice from everywhere, so that no side of the model looks clean.
    pub fn defects_to_draw(&self, most: usize) -> Vec<DefectEdge> {
        let (open, shared) = self
            .defects
            .split_at(self.open_edges.min(self.defects.len()));
        let mut out = spread(open, most);
        out.extend(spread(shared, most - out.len()));
        out
    }

    /// Handles (tunnels through the body, like a mug's handle) of a closed surface.
    pub fn genus(&self) -> Option<i64> {
        if !self.watertight() {
            return None;
        }
        let chi = self.vertices as i64 - self.edges as i64 + self.triangles as i64;
        Some((2 * self.shells as i64 - chi) / 2)
    }
}

struct Dsu(Vec<u32>);

/// At most `most` of them: one from each of so many stretches of the same length. Not always
/// the first of its stretch, or a regular mesh would show a pattern.
fn spread(all: &[DefectEdge], most: usize) -> Vec<DefectEdge> {
    if all.len() <= most {
        return all.to_vec();
    }
    let at = |i: usize| (i as u128 * all.len() as u128 / most as u128) as usize;
    (0..most)
        .map(|i| {
            let (from, to) = (at(i), at(i + 1));
            let any = (i as u32).wrapping_mul(2_654_435_769) >> 8;
            all[from + any as usize % (to - from)]
        })
        .collect()
}

impl Dsu {
    fn new(n: usize) -> Dsu {
        Dsu((0..n as u32).collect())
    }

    fn find(&mut self, mut a: u32) -> u32 {
        while self.0[a as usize] != a {
            let p = self.0[self.0[a as usize] as usize];
            self.0[a as usize] = p;
            a = p;
        }
        a
    }

    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a as usize] = b;
        }
    }
}

/// One number per point of the surface for every vertex, and the first vertex at each. Vertices
/// split for colours, texture or normals are one point; with a `tol` (mm) so are those less than
/// about that far apart.
pub fn weld(m: &Model, tol: Option<f64>) -> (Vec<u32>, Vec<u32>) {
    let Some(tol) = tol else {
        // -0 and 0 are the same place.
        return same(m.verts.len(), |i| {
            m.verts[i].pos.map(|c| (c + 0.0).to_bits())
        });
    };
    let mut first: Vec<u32> = Vec::new();
    let mut ids: FxHashMap<[i64; 3], u32> = FxHashMap::default();
    ids.reserve(m.verts.len() / 2);
    let of = m
        .verts
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let q = v.pos.map(|c| f64::from(c) / tol);
            let cell = q.map(|c| c.round() as i64);
            if let Some(&n) = ids.get(&cell) {
                return n;
            }
            // Close to the border of its cell the same point may have fallen into the next one.
            let side: [i64; 3] = std::array::from_fn(|k| {
                let d = q[k] - cell[k] as f64;
                if d.abs() > 0.4 { d.signum() as i64 } else { 0 }
            });
            for mask in 1..8 {
                let on = |k: usize| mask >> k & 1 == 1;
                if (0..3).any(|k| on(k) && side[k] == 0) {
                    continue;
                }
                let c = std::array::from_fn(|k| cell[k] + if on(k) { side[k] } else { 0 });
                if let Some(&n) = ids.get(&c) {
                    let o = m.verts[first[n as usize] as usize].pos;
                    let d = Vec3::from(o)
                        .as_dvec3()
                        .distance(Vec3::from(v.pos).as_dvec3());
                    if d < 0.3 * tol {
                        return n;
                    }
                }
            }
            first.push(i as u32);
            ids.insert(cell, first.len() as u32 - 1);
            first.len() as u32 - 1
        })
        .collect();
    (of, first)
}

/// Whether the model is closed point by point.
pub fn analyze_closed(m: &Model) -> bool {
    analyze_with(m, None).watertight()
}

/// How far apart points may be and still count as one: 10 µm, less for tiny models.
pub fn weld_size(m: &Model) -> f64 {
    let (lo, hi) = m.bounds();
    (f64::from((hi - lo).length()) * 1e-4).clamp(1e-6, 0.01)
}

/// Measures the model. Only when it is not closed point by point are points a few micrometres
/// apart taken for one (CAD faces triangulated one by one differ in the last bits): doing that
/// at once would make defects out of very fine triangles.
pub fn analyze(m: &Model) -> Analysis {
    let t0 = std::time::Instant::now();
    let mut a = analyze_with(m, None);
    if !a.watertight() && !m.points {
        let b = analyze_with(m, Some(weld_size(m)));
        if (b.open_edges, b.nonmanifold_edges) < (a.open_edges, a.nonmanifold_edges) {
            a = b;
        }
    }
    a.seconds = t0.elapsed().as_secs_f64();
    a
}

fn analyze_with(m: &Model, tol: Option<f64>) -> Analysis {
    let mut a = Analysis::default();
    let mut defects = Vec::new();
    if m.points || m.indices.is_empty() {
        a.vertices = m.verts.len();
        return a;
    }
    let (weld, first) = weld(m, tol);
    let place: Vec<[f32; 3]> = first.iter().map(|&i| m.verts[i as usize].pos).collect();
    a.vertices = place.len();

    let mut shells = Dsu::new(a.vertices);
    #[derive(Clone, Copy, Default)]
    struct Sum {
        tris: usize,
        degenerate: usize,
        area: f64,
        vol: f64,
        cen: DVec3,
    }
    let ends = |t: &[u32]| [t[0], t[1], t[2]].map(|i| weld[i as usize]);
    let flat = |w: [u32; 3]| w[0] == w[1] || w[1] == w[2] || w[0] == w[2];
    let sum = m
        .indices
        .par_chunks_exact(3)
        .fold(Sum::default, |mut s, t| {
            if flat(ends(t)) {
                s.degenerate += 1;
                return s;
            }
            s.tris += 1;
            let [p, q, r] =
                [t[0], t[1], t[2]].map(|i| Vec3::from(m.verts[i as usize].pos).as_dvec3());
            let ar = (q - p).cross(r - p).length() / 2.0;
            s.degenerate += usize::from(ar < 1e-12);
            s.area += ar;
            // Signed tetrahedron with the origin.
            let v = p.dot(q.cross(r)) / 6.0;
            s.vol += v;
            s.cen += v * (p + q + r) / 4.0;
            s
        })
        .reduce(Sum::default, |x, y| Sum {
            tris: x.tris + y.tris,
            degenerate: x.degenerate + y.degenerate,
            area: x.area + y.area,
            vol: x.vol + y.vol,
            cen: x.cen + y.cen,
        });
    let Sum { area, vol, cen, .. } = sum;
    a.triangles = sum.tris;
    a.degenerate = sum.degenerate;
    // Every edge once per triangle, sorted: those of one edge stand together.
    let mut sides: Vec<u64> = m
        .indices
        .par_chunks_exact(3)
        .flat_map_iter(|t| {
            let w = ends(t);
            let n = if flat(w) { 0 } else { 3 };
            (0..n).map(move |k| {
                let (x, y) = (w[k], w[(k + 1) % 3]);
                (u64::from(x.min(y)) << 32) | u64::from(x.max(y))
            })
        })
        .collect();
    sides.par_sort_unstable();
    let edges: Vec<(u64, u32)> = sides
        .chunk_by(|x, y| x == y)
        .map(|e| (e[0], e.len() as u32))
        .collect();
    drop(sides);
    a.edges = edges.len();
    a.area = area;
    a.volume = vol;
    a.centroid = if vol.abs() > 1e-9 {
        (cen / vol).as_vec3()
    } else {
        Vec3::ZERO
    };
    // Bodies: roots among vertices that some triangle uses.
    let mut used = vec![false; a.vertices];
    let mut holes = Dsu::new(a.vertices);
    let mut rim = vec![false; a.vertices];
    for &(key, n) in &edges {
        let (x, y) = ((key >> 32) as u32, key as u32);
        shells.union(x, y);
        used[x as usize] = true;
        used[y as usize] = true;
        if n == 1 {
            a.open_edges += 1;
            holes.union(x, y);
            rim[x as usize] = true;
            rim[y as usize] = true;
        } else if n > 2 {
            a.nonmanifold_edges += 1;
        }
        if n != 2 {
            defects.push(DefectEdge {
                a: place[x as usize],
                b: place[y as usize],
                shared: n > 2,
            });
        }
    }
    // Open edges first, then a fixed order.
    defects.sort_unstable_by(|p, q| {
        (p.shared, p.a, p.b)
            .partial_cmp(&(q.shared, q.a, q.b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    a.defects = Arc::new(defects);
    let mut roots = rustc_hash::FxHashSet::default();
    for v in 0..a.vertices as u32 {
        if used[v as usize] {
            roots.insert(shells.find(v));
        }
    }
    a.shells = roots.len();
    let mut loops = rustc_hash::FxHashSet::default();
    for v in 0..a.vertices as u32 {
        if rim[v as usize] {
            loops.insert(holes.find(v));
        }
    }
    a.holes = loops.len();
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Vtx;

    /// Unit cube, 12 outward triangles; vertices duplicated per face as exporters do.
    fn cube(open: bool) -> Model {
        let mut m = Model::new("test");
        let c = |x: f32, y: f32, z: f32| [x * 10.0, y * 10.0, z * 10.0];
        let quads = [
            [c(0., 0., 0.), c(0., 1., 0.), c(1., 1., 0.), c(1., 0., 0.)], // bottom (-z)
            [c(0., 0., 1.), c(1., 0., 1.), c(1., 1., 1.), c(0., 1., 1.)], // top
            [c(0., 0., 0.), c(1., 0., 0.), c(1., 0., 1.), c(0., 0., 1.)], // -y
            [c(0., 1., 0.), c(0., 1., 1.), c(1., 1., 1.), c(1., 1., 0.)], // +y
            [c(0., 0., 0.), c(0., 0., 1.), c(0., 1., 1.), c(0., 1., 0.)], // -x
            [c(1., 0., 0.), c(1., 1., 0.), c(1., 1., 1.), c(1., 0., 1.)], // +x
        ];
        for q in quads.iter().take(if open { 5 } else { 6 }) {
            let b = m.verts.len() as u32;
            for p in q {
                m.verts.push(Vtx {
                    pos: *p,
                    ..Default::default()
                });
            }
            m.indices
                .extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }
        m.finish();
        m
    }

    #[test]
    fn too_many_defects_are_taken_from_everywhere() {
        let edge = |x: usize, shared| DefectEdge {
            a: [x as f32, 0.0, 0.0],
            b: [x as f32, 1.0, 0.0],
            shared,
        };
        let a = Analysis {
            open_edges: 10,
            nonmanifold_edges: 1000,
            defects: Arc::new(
                (0..10)
                    .map(|x| edge(x, false))
                    .chain((0..1000).map(|x| edge(x, true)))
                    .collect(),
            ),
            ..Default::default()
        };
        assert_eq!(a.defects_to_draw(5000), *a.defects);
        let d = a.defects_to_draw(110);
        assert_eq!((d.len(), d.iter().filter(|e| !e.shared).count()), (110, 10));
        // One in every tenth of the way.
        for (i, e) in d[10..].iter().enumerate() {
            assert_eq!(e.a[0] as usize / 10, i);
        }
        let d = a.defects_to_draw(4);
        assert!(d.len() == 4 && d.iter().all(|e| !e.shared));
        assert!(a.defects_to_draw(0).is_empty());
    }

    #[test]
    fn closed_cube() {
        let a = analyze(&cube(false));
        assert!((a.volume - 1000.0).abs() < 1e-6, "{}", a.volume);
        assert!((a.area - 600.0).abs() < 1e-6);
        assert_eq!((a.vertices, a.edges, a.triangles), (8, 18, 12));
        assert!(a.watertight());
        assert_eq!((a.shells, a.holes, a.genus()), (1, 0, Some(0)));
        assert!((a.centroid - Vec3::splat(5.0)).length() < 1e-4);
        assert!(a.defects.is_empty());
    }

    #[test]
    fn open_box_has_one_hole() {
        let a = analyze(&cube(true));
        assert!(!a.watertight());
        assert_eq!((a.open_edges, a.holes, a.shells), (4, 1, 1));
        // The four edges of the missing side (x = 10), none shared.
        assert_eq!(a.defects.len(), 4);
        assert!(
            a.defects
                .iter()
                .all(|e| !e.shared && e.a[0] == 10.0 && e.b[0] == 10.0)
        );
    }
}

#[cfg(test)]
mod weld_tests {
    use super::*;
    use crate::model::Vtx;

    /// Two triangles whose common edge differs in the last bits, right at the border between
    /// two cells of the welding grid.
    #[test]
    fn points_a_hair_apart_are_one() {
        let mut m = Model::new("test");
        let e = 2e-6;
        for p in [
            [0.0, 0.005 - e, 0.0],
            [50.0, 0.005 - e, 0.0],
            [0.0, 9.0, 0.0],
            [0.0, 0.005 + e, 0.0],
            [50.0, 0.005 + e, 0.0],
            [0.0, -9.0, 0.0],
        ] {
            m.verts.push(Vtx {
                pos: p,
                ..Default::default()
            });
        }
        m.indices = vec![0, 1, 2, 4, 3, 5];
        m.finish();
        let a = analyze(&m);
        assert_eq!((a.vertices, a.open_edges, a.shells), (4, 4, 1));
    }

    /// A model of one millimetre is as good as a large one.
    #[test]
    fn tiny_models_keep_their_points() {
        let mut m = Model::new("test");
        let n = 60u32;
        let at = |i: u32, j: u32| {
            let (u, v) = (
                f64::from(i % n) * std::f64::consts::TAU / f64::from(n),
                f64::from(j) * std::f64::consts::PI / f64::from(n),
            );
            [v.sin() * u.cos(), v.sin() * u.sin(), v.cos()].map(|c| (c * 0.2) as f32)
        };
        for j in 0..n {
            for i in 0..n {
                for (a, b) in [(0, 0), (0, 1), (1, 1), (0, 0), (1, 1), (1, 0)] {
                    let mut p = at(i + a, j + b);
                    if j + b == 0 || j + b == n {
                        p[0] = 0.0;
                        p[1] = 0.0;
                    }
                    m.indices.push(m.verts.len() as u32);
                    m.verts.push(Vtx {
                        pos: p,
                        ..Default::default()
                    });
                }
            }
        }
        m.finish();
        let a = analyze(&m);
        assert!(a.watertight(), "{a:?}");
    }
}
