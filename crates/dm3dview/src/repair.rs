//! Mesh repair for printing: drops degenerate and duplicate faces, turns every face the same
//! way (outwards) and fills the holes. Vertices keep their colour and texture coordinates;
//! the triangles that fill a hole reuse the rim's vertices.

use std::collections::BinaryHeap;

use glam::{DVec3, Vec3};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::model::{Model, Part, Vtx};

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub degenerate: usize,
    pub duplicate: usize,
    /// Faces removed from edges shared by more than two faces.
    pub flaps: usize,
    /// Faces turned the other way.
    pub flipped: usize,
    pub holes_filled: usize,
    pub fill_triangles: usize,
    /// Rims that could not be followed round (they run through non-manifold vertices).
    pub holes_left: usize,
    pub seconds: f64,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut s = Vec::new();
        if self.degenerate + self.duplicate > 0 {
            s.push(format!(
                "removed {} degenerate and {} duplicate faces",
                self.degenerate, self.duplicate
            ));
        }
        if self.flaps > 0 {
            s.push(format!(
                "removed {} faces on edges shared by more than 2 faces",
                self.flaps
            ));
        }
        if self.flipped > 0 {
            s.push(format!("turned {} faces outwards", self.flipped));
        }
        if self.holes_filled > 0 {
            s.push(format!(
                "filled {} holes ({} new triangles)",
                self.holes_filled, self.fill_triangles
            ));
        }
        if self.holes_left > 0 {
            s.push(format!("{} holes could not be filled", self.holes_left));
        }
        if s.is_empty() {
            "nothing to repair".into()
        } else {
            s.join("; ")
        }
    }
}

/// The repaired geometry; textures and materials stay those of the model.
pub struct Fixed {
    pub verts: Vec<Vtx>,
    pub indices: Vec<u32>,
    pub parts: Vec<Part>,
    pub report: Report,
}

impl Fixed {
    pub fn apply(self, m: &mut Model) -> Report {
        m.verts = self.verts;
        m.indices = self.indices;
        m.parts = self.parts;
        m.sharp = true;
        self.report
    }
}

#[derive(Clone, Copy)]
struct Tri {
    /// Original vertex indices (for colour and texture).
    v: [u32; 3],
    /// Welded vertex ids (for topology).
    w: [u32; 3],
    part: usize,
}

impl Tri {
    fn flip(&mut self) {
        self.v.swap(1, 2);
        self.w.swap(1, 2);
    }
}

fn key(a: u32, b: u32) -> u64 {
    (u64::from(a.min(b)) << 32) | u64::from(a.max(b))
}

pub fn repair(m: &Model) -> Fixed {
    let t0 = std::time::Instant::now();
    let mut r = Report::default();
    // Same welding as the analysis.
    let closed = crate::analysis::analyze_closed(m);
    let tol = (!closed).then(|| crate::analysis::weld_size(m));
    let (weld, rep) = crate::analysis::weld(m, tol);
    let pos = |w: u32| Vec3::from(m.verts[rep[w as usize] as usize].pos).as_dvec3();

    // 1. Faces, minus degenerate ones and duplicates. Two copies facing opposite ways are a
    // wall between two touching bodies: both go, which joins the bodies.
    let mut tris: Vec<Tri> = Vec::with_capacity(m.indices.len() / 3);
    let mut seen: FxHashMap<[u32; 3], (usize, bool)> = FxHashMap::default();
    let mut dead = Vec::new();
    for (pi, p) in m.parts.iter().enumerate() {
        let range = p.start as usize..(p.start + p.count) as usize;
        for t in m.indices[range].chunks_exact(3) {
            let v = [t[0], t[1], t[2]];
            let w = v.map(|i| weld[i as usize]);
            let [a, b, c] = w.map(pos);
            if w[0] == w[1] || w[1] == w[2] || w[0] == w[2] || (b - a).cross(c - a).length() < 1e-12
            {
                r.degenerate += 1;
                continue;
            }
            let mut s = w;
            s.sort_unstable();
            // Same cyclic order as the sorted triple, or the opposite one.
            let even = (0..3).any(|k| [w[k], w[(k + 1) % 3], w[(k + 2) % 3]] == s);
            match seen.get(&s) {
                Some(&(j, e)) => {
                    r.duplicate += 1;
                    if e != even {
                        dead.push(j);
                        r.duplicate += 1;
                    }
                }
                None => {
                    seen.insert(s, (tris.len(), even));
                    tris.push(Tri { v, w, part: pi });
                }
            }
        }
    }
    drop(seen);
    let orig: Vec<[u32; 3]> = tris.iter().map(|t| t.w).collect();
    let mut alive = vec![true; tris.len()];
    for j in dead {
        alive[j] = false;
    }

    // Edges of more than two faces break the rims of the holes next to them (a rim runs into
    // them and cannot go on). On a mesh with holes, keep the two largest faces of each such
    // edge; the faces removed leave holes that are filled below. A mesh without open edges is
    // left as it is: there these are parts that touch (multi-part 3MF) and slicers cope.
    let area = |t: &Tri| {
        let [a, b, c] = t.w.map(pos);
        (b - a).cross(c - a).length()
    };
    for _ in 0..8 {
        let mut faces: FxHashMap<u64, Vec<u32>> = FxHashMap::default();
        faces.reserve(tris.len() * 3 / 2);
        for (i, t) in tris.iter().enumerate() {
            if alive[i] {
                for k in 0..3 {
                    faces
                        .entry(key(t.w[k], t.w[(k + 1) % 3]))
                        .or_default()
                        .push(i as u32);
                }
            }
        }
        if !faces.values().any(|f| f.len() == 1) {
            break;
        }
        let mut gone = 0;
        for f in faces.values_mut() {
            f.retain(|&i| alive[i as usize]);
            if f.len() > 2 {
                f.sort_by(|&x, &y| area(&tris[y as usize]).total_cmp(&area(&tris[x as usize])));
                for &i in &f[2..] {
                    alive[i as usize] = false;
                    gone += 1;
                }
            }
        }
        r.flaps += gone;
        if gone == 0 {
            break;
        }
    }

    // 2. Turn neighbours the same way, body by body.
    orient(&mut tris, &alive);

    // 3. Fill the holes: walk each rim (edges of one face only) and close it. The walk does
    // not rely on the faces' direction: near non-manifold edges neighbouring pieces may still
    // run opposite ways.
    let mut rim_of: FxHashMap<u32, Vec<(u32, usize)>> = FxHashMap::default();
    {
        let mut count: FxHashMap<u64, (u32, usize)> = FxHashMap::default();
        count.reserve(tris.len() * 3 / 2);
        for (i, t) in tris.iter().enumerate() {
            if alive[i] {
                for k in 0..3 {
                    count
                        .entry(key(t.w[k], t.w[(k + 1) % 3]))
                        .or_insert((0, i))
                        .0 += 1;
                }
            }
        }
        for (&e, &(n, i)) in &count {
            if n == 1 {
                let (x, y) = ((e >> 32) as u32, e as u32);
                rim_of.entry(x).or_default().push((y, i));
                rim_of.entry(y).or_default().push((x, i));
            }
        }
    }
    let directed = |t: &Tri, a: u32, b: u32| (0..3).any(|k| t.w[k] == a && t.w[(k + 1) % 3] == b);
    let mut used: FxHashSet<u64> = FxHashSet::default();
    let mut starts: Vec<(u32, u32, usize)> = rim_of
        .iter()
        .flat_map(|(&a, v)| {
            v.iter()
                .filter(move |(b, _)| a < *b)
                .map(move |&(b, i)| (a, b, i))
        })
        .collect();
    starts.sort_unstable();
    let mut fills: Vec<Tri> = Vec::new();
    // Each closed rim found by the walk, with the face on each of its edges.
    let mut rims: Vec<(Vec<u32>, Vec<usize>)> = Vec::new();
    for (a0, b0, i0) in starts {
        if !used.insert(key(a0, b0)) {
            continue;
        }
        // Walk on; a vertex met again closes a rim (figure-eights give two); a dead end
        // (a pinch the walk cannot pass) steps back.
        let mut path = vec![a0, b0];
        let mut faces = vec![i0];
        let mut at: FxHashMap<u32, usize> = FxHashMap::default();
        at.insert(a0, 0);
        at.insert(b0, 1);
        while path.len() > 1 {
            let cur = *path.last().unwrap();
            let step = rim_of
                .get(&cur)
                .and_then(|v| v.iter().find(|(b, _)| !used.contains(&key(cur, *b))))
                .copied();
            let Some((next, i)) = step else {
                at.remove(&cur);
                path.pop();
                faces.pop();
                continue;
            };
            used.insert(key(cur, next));
            faces.push(i);
            if let Some(&j) = at.get(&next) {
                let rim: Vec<u32> = path[j..].to_vec();
                let fs: Vec<usize> = faces[j..].to_vec();
                for v in &path[j + 1..] {
                    at.remove(v);
                }
                path.truncate(j + 1);
                faces.truncate(j);
                rims.push((rim, fs));
            } else {
                at.insert(next, path.len());
                path.push(next);
            }
        }
    }
    let mut have: FxHashSet<u64> = FxHashSet::default();
    for (i, t) in tris.iter().enumerate() {
        if alive[i] {
            for k in 0..3 {
                have.insert(key(t.w[k], t.w[(k + 1) % 3]));
            }
        }
    }
    for (mut rim, faces) in rims {
        if rim.len() < 3 {
            r.holes_left += 1;
            continue;
        }
        // Walk it the way most of its faces run their edges.
        let n = rim.len();
        let forward = (0..n)
            .filter(|&k| directed(&tris[faces[k]], rim[k], rim[(k + 1) % n]))
            .count();
        if forward * 2 < n {
            rim.reverse();
        }
        let part = tris[faces[0]].part;
        for w in fill(&rim, &pos, &mut have) {
            fills.push(Tri {
                v: w.map(|x| rep[x as usize]),
                w,
                part,
            });
        }
        r.holes_filled += 1;
    }
    r.fill_triangles = fills.len();
    tris.extend(fills);
    alive.resize(tris.len(), true);

    // 4. Again, now that the holes are closed, then each body outwards: positive volume,
    // measured from its own middle.
    let (comp, ncomp) = orient(&mut tris, &alive);
    let mut sum = vec![(DVec3::ZERO, 0.0f64, 0.0f64); ncomp];
    for (i, t) in tris.iter().enumerate() {
        if alive[i] {
            for &w in &t.w {
                sum[comp[i] as usize].0 += pos(w);
                sum[comp[i] as usize].2 += 1.0;
            }
        }
    }
    for (i, t) in tris.iter().enumerate() {
        if alive[i] {
            let s = &mut sum[comp[i] as usize];
            let o = s.0 / s.2;
            let [p, q, rr] = t.w.map(|w| pos(w) - o);
            s.1 += p.dot(q.cross(rr));
        }
    }
    // A body that faces inwards is the wall of a hollow if it lies inside another one: a
    // hollow print must stay hollow.
    let mut turn: Vec<bool> = sum.iter().map(|s| s.1 < 0.0).collect();
    let inward: Vec<usize> = (0..ncomp).filter(|&c| turn[c]).collect();
    if ncomp > 1 && inward.len() <= 256 {
        let mut some = vec![DVec3::ZERO; ncomp];
        for (i, t) in tris.iter().enumerate() {
            if alive[i] {
                some[comp[i] as usize] = t.w.map(pos).iter().sum::<DVec3>() / 3.0;
            }
        }
        for (c, hollow) in inward
            .par_iter()
            .map(|&c| {
                // Crossings of a ray with every other body; a slanted one meets no edges.
                let d = DVec3::new(0.5471, 0.3203, 0.7734).normalize();
                let mut hits = vec![0u32; ncomp];
                for (i, t) in tris.iter().enumerate() {
                    let k = comp[i] as usize;
                    if alive[i] && k != c && crosses(some[c], d, t.w.map(pos)) {
                        hits[k] += 1;
                    }
                }
                (c, hits.iter().filter(|h| *h % 2 == 1).count() % 2 == 1)
            })
            .collect::<Vec<_>>()
        {
            turn[c] = !hollow;
        }
    }
    for (i, t) in tris.iter_mut().enumerate() {
        if alive[i] && turn[comp[i] as usize] {
            t.flip();
        }
    }
    r.flipped = orig
        .iter()
        .zip(&tris)
        .zip(&alive)
        .filter(|((o, t), a)| **a && **o != t.w && !is_rotation(**o, t.w))
        .count();

    // 5. Normals from the repaired faces, shared by everything welded together.
    let mut acc = vec![DVec3::ZERO; rep.len()];
    for (i, t) in tris.iter().enumerate() {
        if alive[i] {
            let [a, b, c] = t.w.map(pos);
            let n = (b - a).cross(c - a);
            for &w in &t.w {
                acc[w as usize] += n;
            }
        }
    }
    let mut verts = m.verts.clone();
    for (v, &w) in verts.iter_mut().zip(&weld) {
        v.normal = acc[w as usize].normalize_or_zero().as_vec3().into();
    }
    let mut indices = Vec::with_capacity(tris.len() * 3);
    let mut parts = Vec::with_capacity(m.parts.len());
    for (pi, p) in m.parts.iter().enumerate() {
        let start = indices.len() as u32;
        for (i, t) in tris.iter().enumerate() {
            if alive[i] && t.part == pi {
                indices.extend_from_slice(&t.v);
            }
        }
        let count = indices.len() as u32 - start;
        if count > 0 {
            parts.push(Part {
                start,
                count,
                material: p.material,
            });
        }
    }
    r.seconds = t0.elapsed().as_secs_f64();
    Fixed {
        verts,
        indices,
        parts,
        report: r,
    }
}

/// Turns the faces of each body so that neighbours across an edge of exactly two faces run it
/// opposite ways. Returns each face's body and the number of bodies.
fn orient(tris: &mut [Tri], alive: &[bool]) -> (Vec<u32>, usize) {
    let mut edges: FxHashMap<u64, Vec<u32>> = FxHashMap::default();
    edges.reserve(tris.len() * 3 / 2);
    for (i, t) in tris.iter().enumerate() {
        if alive[i] {
            for k in 0..3 {
                edges
                    .entry(key(t.w[k], t.w[(k + 1) % 3]))
                    .or_default()
                    .push(i as u32);
            }
        }
    }
    let mut comp = vec![u32::MAX; tris.len()];
    let mut ncomp = 0u32;
    let mut stack = Vec::new();
    for s in 0..tris.len() {
        if !alive[s] || comp[s] != u32::MAX {
            continue;
        }
        comp[s] = ncomp;
        stack.push(s);
        while let Some(i) = stack.pop() {
            let t = tris[i];
            for k in 0..3 {
                let (a, b) = (t.w[k], t.w[(k + 1) % 3]);
                let f = &edges[&key(a, b)];
                if f.len() != 2 {
                    continue;
                }
                let j = if f[0] as usize == i { f[1] } else { f[0] } as usize;
                if comp[j] != u32::MAX {
                    continue;
                }
                // A consistent neighbour runs the shared edge the other way.
                if (0..3).any(|m| tris[j].w[m] == a && tris[j].w[(m + 1) % 3] == b) {
                    tris[j].flip();
                }
                comp[j] = ncomp;
                stack.push(j);
            }
        }
        ncomp += 1;
    }
    (comp, ncomp as usize)
}

/// Whether the ray from `o` along `d` goes through the triangle.
fn crosses(o: DVec3, d: DVec3, [a, b, c]: [DVec3; 3]) -> bool {
    let (e1, e2) = (b - a, c - a);
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-18 {
        return false;
    }
    let s = o - a;
    let u = s.dot(p) / det;
    let q = s.cross(e1);
    let v = d.dot(q) / det;
    u >= 0.0 && v >= 0.0 && u + v <= 1.0 && e2.dot(q) / det > 0.0
}

fn is_rotation(a: [u32; 3], b: [u32; 3]) -> bool {
    (0..3).any(|k| [a[k], a[(k + 1) % 3], a[(k + 2) % 3]] == b)
}

/// Triangles closing a rim. The rim runs the way its faces run their edges; the new triangles
/// run them the other way. Ears with the smallest angle go first (they give the fewest slivers).
/// `have` holds the mesh's edges; a cut along one of them would make it shared by more than
/// two faces, so such ears wait until no other is left. New cuts are added to it.
fn fill(rim: &[u32], pos: &impl Fn(u32) -> DVec3, have: &mut FxHashSet<u64>) -> Vec<[u32; 3]> {
    let n = rim.len();
    let p: Vec<DVec3> = rim.iter().map(|&w| pos(w)).collect();
    // Normal of the patch: the rim walked backwards (Newell).
    let mut nrm = DVec3::ZERO;
    for i in 0..n {
        let (a, b) = (p[(i + 1) % n], p[i]);
        nrm += DVec3::new(
            (a.y - b.y) * (a.z + b.z),
            (a.z - b.z) * (a.x + b.x),
            (a.x - b.x) * (a.y + b.y),
        );
    }
    let mut prev: Vec<usize> = (0..n).map(|i| (i + n - 1) % n).collect();
    let mut next: Vec<usize> = (0..n).map(|i| (i + 1) % n).collect();
    let mut ver = vec![0u32; n];
    let score = |i: usize, prev: &[usize], next: &[usize], have: &FxHashSet<u64>| -> f64 {
        let taken = if have.contains(&key(rim[prev[i]], rim[next[i]])) {
            100.0
        } else {
            0.0
        };
        let (a, c, b) = (p[prev[i]], p[i], p[next[i]]);
        let (u, v) = (a - c, b - c);
        let ang = u.angle_between(v);
        let ang = if ang.is_finite() { ang } else { 0.0 };
        // The new triangle (next, cur, prev) against the patch normal: reflex if opposite.
        let t = (c - b).cross(a - b);
        taken
            + if t.dot(nrm) < 0.0 {
                std::f64::consts::TAU - ang
            } else {
                ang
            }
    };
    #[derive(PartialEq)]
    struct E(f64, usize, u32);
    impl Eq for E {}
    impl PartialOrd for E {
        fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(o))
        }
    }
    impl Ord for E {
        fn cmp(&self, o: &Self) -> std::cmp::Ordering {
            // Smallest angle first.
            o.0.total_cmp(&self.0)
        }
    }
    let mut heap: BinaryHeap<E> = (0..n)
        .map(|i| E(score(i, &prev, &next, have), i, 0))
        .collect();
    let mut left = n;
    let mut out = Vec::with_capacity(n - 2);
    let mut gone = vec![false; n];
    while left > 3 {
        let Some(E(_, i, v)) = heap.pop() else { break };
        if gone[i] || v != ver[i] {
            continue;
        }
        let (a, b) = (prev[i], next[i]);
        out.push([rim[b], rim[i], rim[a]]);
        have.insert(key(rim[a], rim[b]));
        gone[i] = true;
        next[a] = b;
        prev[b] = a;
        left -= 1;
        for j in [a, b] {
            ver[j] += 1;
            heap.push(E(score(j, &prev, &next, have), j, ver[j]));
        }
    }
    if let Some(i) = (0..n).find(|&i| !gone[i]) {
        out.push([rim[next[i]], rim[i], rim[prev[i]]]);
    }
    out
}

/// Binary STL of the model with every point moved by `to` (a rotation and a shift).
pub fn write_stl_moved(m: &Model, to: &glam::Mat4, path: &std::path::Path) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut head = [0u8; 80];
    let name = b"dm3DView";
    head[..name.len()].copy_from_slice(name);
    f.write_all(&head)?;
    f.write_all(&(m.triangles() as u32).to_le_bytes())?;
    for t in m.indices.chunks_exact(3) {
        let [a, b, c] =
            [t[0], t[1], t[2]].map(|i| to.transform_point3(Vec3::from(m.verts[i as usize].pos)));
        let n = (b - a).cross(c - a).normalize_or_zero();
        for v in [n, a, b, c] {
            for x in v.to_array() {
                f.write_all(&x.to_le_bytes())?;
            }
        }
        f.write_all(&[0, 0])?;
    }
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    /// 10 mm cube, faces split per side; `skip` leaves sides out, `flip` turns sides inwards.
    fn cube(skip: &[usize], flip: &[usize]) -> Model {
        let mut m = Model::new("test");
        let c = |x: f32, y: f32, z: f32| [x * 10.0, y * 10.0, z * 10.0];
        let quads = [
            [c(0., 0., 0.), c(0., 1., 0.), c(1., 1., 0.), c(1., 0., 0.)],
            [c(0., 0., 1.), c(1., 0., 1.), c(1., 1., 1.), c(0., 1., 1.)],
            [c(0., 0., 0.), c(1., 0., 0.), c(1., 0., 1.), c(0., 0., 1.)],
            [c(0., 1., 0.), c(0., 1., 1.), c(1., 1., 1.), c(1., 1., 0.)],
            [c(0., 0., 0.), c(0., 0., 1.), c(0., 1., 1.), c(0., 1., 0.)],
            [c(1., 0., 0.), c(1., 1., 0.), c(1., 1., 1.), c(1., 0., 1.)],
        ];
        for (s, q) in quads.iter().enumerate() {
            if skip.contains(&s) {
                continue;
            }
            let b = m.verts.len() as u32;
            for p in q {
                m.verts.push(Vtx {
                    pos: *p,
                    ..Default::default()
                });
            }
            let t = if flip.contains(&s) {
                [b, b + 2, b + 1, b, b + 3, b + 2]
            } else {
                [b, b + 1, b + 2, b, b + 2, b + 3]
            };
            m.indices.extend_from_slice(&t);
        }
        m.finish();
        m
    }

    fn repaired(mut m: Model) -> (Model, Report) {
        let r = repair(&m).apply(&mut m);
        (m, r)
    }

    #[test]
    fn closes_and_orients_an_open_inverted_box() {
        // The top missing, two sides turned inwards.
        let (m, r) = repaired(cube(&[1], &[0, 2]));
        let a = analyze(&m);
        assert!(a.watertight(), "{a:?} {r:?}");
        assert!((a.volume - 1000.0).abs() < 1e-3, "{}", a.volume);
        assert_eq!(r.holes_filled, 1);
        assert_eq!(r.flipped, 4);
    }

    #[test]
    fn whole_inside_out_body_is_turned() {
        let (m, r) = repaired(cube(&[], &[0, 1, 2, 3, 4, 5]));
        let a = analyze(&m);
        assert!(a.watertight() && a.volume > 999.0, "{}", a.volume);
        assert_eq!(r.flipped, 12);
    }

    /// A cube with a smaller one hollowed out, and a doubled face to give it something to do.
    #[test]
    fn a_hollow_stays_hollow() {
        let mut m = cube(&[], &[]);
        let inner = cube(&[], &[0, 1, 2, 3, 4, 5]);
        let n = m.verts.len() as u32;
        m.verts.extend(inner.verts.iter().map(|v| Vtx {
            pos: v.pos.map(|c| c * 0.5 + 2.0),
            ..*v
        }));
        m.indices.extend(inner.indices.iter().map(|i| i + n));
        let first: Vec<u32> = m.indices[..3].to_vec();
        m.indices.extend(first);
        m.parts[0].count = m.indices.len() as u32;
        let (m, r) = repaired(m);
        assert_eq!((r.duplicate, r.flipped), (1, 0));
        let a = analyze(&m);
        assert!((a.volume - 875.0).abs() < 1e-3, "{}", a.volume);
    }

    #[test]
    fn duplicates_and_degenerates_go() {
        let mut m = cube(&[], &[]);
        let n = m.indices.len();
        let first: Vec<u32> = m.indices[..3].to_vec();
        m.indices.extend_from_slice(&first);
        m.indices.extend_from_slice(&[0, 0, 1]);
        m.parts[0].count = m.indices.len() as u32;
        let (m, r) = repaired(m);
        assert_eq!(m.indices.len(), n);
        assert_eq!((r.duplicate, r.degenerate), (1, 1));
        assert!(analyze(&m).watertight());
    }

    #[test]
    fn stl_is_written_moved() {
        let m = cube(&[], &[]);
        let path = std::env::temp_dir().join(format!("dm3dview-test-{}.stl", std::process::id()));
        // Quarter turn about X (y → z), then 5 mm up.
        let to = glam::Mat4::from_translation(Vec3::new(0.0, 0.0, 5.0))
            * glam::Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2);
        write_stl_moved(&m, &to, &path).unwrap();
        let d = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(d.len(), 84 + 12 * 50);
        assert_eq!(u32::from_le_bytes(d[80..84].try_into().unwrap()), 12);
        let f = |o: usize| f32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for t in 0..12 {
            for v in 1..4 {
                let o = 84 + t * 50 + v * 12;
                let p = Vec3::new(f(o), f(o + 4), f(o + 8));
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        // The cube 0..10 turned about X spans y −10..0 and, lifted, z 5..15.
        assert!((lo - Vec3::new(0.0, -10.0, 5.0)).length() < 1e-4, "{lo}");
        assert!((hi - Vec3::new(10.0, 0.0, 15.0)).length() < 1e-4, "{hi}");
        // Normals still point outwards: the first triangle is the bottom, now facing +y.
        let n = Vec3::new(f(84), f(88), f(92));
        assert!((n - Vec3::Y).length() < 1e-4, "{n}");
    }

    #[test]
    fn a_good_mesh_is_left_alone() {
        let (m, r) = repaired(cube(&[], &[]));
        assert_eq!(r.summary(), "nothing to repair");
        assert_eq!(m.triangles(), 12);
    }
}
