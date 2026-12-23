//! The in-memory model every loader produces: one indexed vertex buffer, split in parts that
//! each use one material (colour, optional texture). Units are millimetres.

use glam::Vec3;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vtx {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// sRGB vertex colour (white when the file has none).
    pub color: [u8; 4],
}

#[derive(Clone)]
pub struct Texture {
    pub w: u32,
    pub h: u32,
    /// RGBA8, sRGB, rows from the top.
    pub rgba: Vec<u8>,
}

/// What becomes of the see-through parts of a material.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Alpha {
    /// See-through if the colour is, else only what the texture leaves empty is left out.
    #[default]
    Auto,
    /// Never see-through, whatever the texture says.
    Opaque,
    /// Left out below this opacity, solid above.
    Mask(f32),
    Blend,
}

#[derive(Clone, Debug)]
pub struct Material {
    /// Linear-ish base colour factor (multiplied with texture and vertex colour).
    pub color: [f32; 4],
    pub texture: Option<usize>,
    /// Multiply by the vertex colour.
    pub vcolor: bool,
    pub alpha: Alpha,
}

impl Material {
    pub fn see_through(&self) -> bool {
        match self.alpha {
            Alpha::Auto => self.color[3] < 0.995,
            Alpha::Blend => true,
            _ => false,
        }
    }
}

impl Default for Material {
    fn default() -> Self {
        Material {
            color: [1.0; 4],
            texture: None,
            vcolor: false,
            alpha: Alpha::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Part {
    /// Range in `indices` (or in `verts` for a point cloud).
    pub start: u32,
    pub count: u32,
    pub material: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Up {
    Z,
    Y,
}

#[derive(Clone)]
pub struct Model {
    pub verts: Vec<Vtx>,
    pub indices: Vec<u32>,
    pub parts: Vec<Part>,
    pub materials: Vec<Material>,
    pub textures: Vec<Texture>,
    /// Edges of the part itself (from CAD files), as straight pieces; drawn over the faces.
    pub lines: Vec<[[f32; 3]; 2]>,
    /// No faces: draw the vertices as points.
    pub points: bool,
    pub has_vcolor: bool,
    /// The file's up axis (glTF is Y-up, most print/scan formats Z-up).
    pub up: Up,
    pub format: String,
    /// The normals were computed here (not given by the file): shade sharp edges flat.
    pub sharp: bool,
    /// Things worth telling the user (missing texture, skipped parts…).
    pub notes: Vec<String>,
}

impl Model {
    pub fn new(format: impl Into<String>) -> Model {
        Model {
            verts: Vec::new(),
            indices: Vec::new(),
            parts: Vec::new(),
            materials: Vec::new(),
            textures: Vec::new(),
            lines: Vec::new(),
            points: false,
            has_vcolor: false,
            up: Up::Z,
            format: format.into(),
            sharp: false,
            notes: Vec::new(),
        }
    }

    pub fn triangles(&self) -> usize {
        if self.points {
            0
        } else {
            self.indices.len() / 3
        }
    }

    pub fn bounds(&self) -> (Vec3, Vec3) {
        if self.verts.is_empty() {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        // Only vertices that triangles use (files may carry unused ones).
        let all: Vec<u32>;
        let used: &[u32] = if self.points || self.indices.is_empty() {
            all = (0..self.verts.len() as u32).collect();
            &all
        } else {
            &self.indices
        };
        used.par_iter()
            .fold(
                || (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
                |(lo, hi), &i| {
                    let p = Vec3::from(self.verts[i as usize].pos);
                    (lo.min(p), hi.max(p))
                },
            )
            .reduce(
                || (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
                |a, b| (a.0.min(b.0), a.1.max(b.1)),
            )
    }

    /// Smallest `dot(p, dir)` over the vertices the model uses (e.g. its lowest point).
    pub fn min_along(&self, dir: Vec3) -> f32 {
        let f = |i: &u32| Vec3::from(self.verts[*i as usize].pos).dot(dir);
        if self.points || self.indices.is_empty() {
            self.verts
                .par_iter()
                .map(|v| Vec3::from(v.pos).dot(dir))
                .reduce(|| f32::MAX, f32::min)
        } else {
            self.indices.par_iter().map(f).reduce(|| f32::MAX, f32::min)
        }
    }

    /// Adds a material and returns its index.
    pub fn material(&mut self, m: Material) -> usize {
        self.materials.push(m);
        self.materials.len() - 1
    }

    /// Ends the current part at the end of `indices` and starts one with `material`.
    /// A part that goes on with the same material stays one part.
    pub fn begin_part(&mut self, material: usize) {
        self.close_part();
        let start = self.part_end();
        if self.parts.last().is_some_and(|p| p.material == material) {
            return;
        }
        self.parts.push(Part {
            start,
            count: 0,
            material,
        });
    }

    fn part_end(&self) -> u32 {
        if self.points {
            self.verts.len() as u32
        } else {
            self.indices.len() as u32
        }
    }

    /// Fixes the count of the last part and drops empty parts; adds a default part when the
    /// loader made none.
    pub fn finish(&mut self) {
        if self.indices.is_empty() && !self.verts.is_empty() {
            self.points = true;
        }
        if self.parts.is_empty() {
            let m = if self.materials.is_empty() {
                self.material(Material {
                    // Pure white would leave no room for the light.
                    color: if self.has_vcolor {
                        [1.0; 4]
                    } else {
                        [0.80, 0.81, 0.83, 1.0]
                    },
                    vcolor: self.has_vcolor,
                    ..Default::default()
                })
            } else {
                0
            };
            self.parts.push(Part {
                start: 0,
                count: 0,
                material: m,
            });
        }
        self.close_part();
        self.parts.retain(|p| p.count > 0);
        // Drop triangles that point outside the vertex buffer (broken files).
        let n = self.verts.len() as u32;
        if self.indices.iter().any(|&i| i >= n) {
            for t in self.indices.chunks_exact_mut(3) {
                if t.iter().any(|&i| i >= n) {
                    t.copy_from_slice(&[0, 0, 0]);
                }
            }
            self.notes.push("some triangles had invalid indices".into());
        }
        self.drop_unreal();
    }

    /// Leaves out what has a coordinate that is not a number: one such point would make the
    /// size of the whole model unknown.
    fn drop_unreal(&mut self) {
        let real = |v: &Vtx| v.pos.iter().all(|c| c.is_finite() && c.abs() < 1e30);
        if self.verts.par_iter().all(real) {
            return;
        }
        let bad: Vec<bool> = self.verts.iter().map(|v| !real(v)).collect();
        let n = bad.iter().filter(|b| **b).count();
        for (v, b) in self.verts.iter_mut().zip(&bad) {
            if *b {
                v.pos = [0.0; 3];
            }
        }
        if self.points {
            let mut i = 0;
            self.verts.retain(|_| {
                i += 1;
                !bad[i - 1]
            });
            // The colours of a cloud are in its points: one part does.
            let material = self.parts.first().map_or(0, |p| p.material);
            self.parts = vec![Part {
                start: 0,
                count: self.verts.len() as u32,
                material,
            }];
        }
        for t in self.indices.chunks_exact_mut(3) {
            if t.iter().any(|&i| bad[i as usize]) {
                let keep = t.iter().find(|&&i| !bad[i as usize]).copied();
                // Without a sound corner the triangle collapses onto any sound point.
                let to = keep.or_else(|| bad.iter().position(|b| !b).map(|i| i as u32));
                t.fill(to.unwrap_or(0));
            }
        }
        self.notes.push(format!(
            "{n} points without valid coordinates were left out"
        ));
    }

    fn close_part(&mut self) {
        let end = self.part_end();
        if let Some(p) = self.parts.last_mut() {
            p.count = end - p.start;
        }
    }

    /// Area-weighted vertex normals for vertices whose normal is zero.
    pub fn fill_normals(&mut self) {
        if self.points {
            return;
        }
        let missing = self
            .verts
            .iter()
            .any(|v| v.normal == [0.0; 3] || v.normal.iter().any(|c| !c.is_finite()));
        if !missing {
            return;
        }
        self.sharp = true;
        let mut acc = vec![Vec3::ZERO; self.verts.len()];
        for t in self.indices.chunks_exact(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(self.verts[i as usize].pos));
            let n = (b - a).cross(c - a);
            for &i in t {
                acc[i as usize] += n;
            }
        }
        for (v, n) in self.verts.iter_mut().zip(acc) {
            if v.normal == [0.0; 3] || v.normal.iter().any(|c| !c.is_finite()) {
                v.normal = n.normalize_or_zero().into();
            }
        }
    }

    /// Merges vertices with the same position and colour (STL stores every triangle on its own)
    /// so the normals can be smoothed.
    pub fn weld(&mut self) {
        let (of, first) = same(self.verts.len(), |i| {
            let v = &self.verts[i];
            let [x, y, z] = v.pos.map(|c| (c + 0.0).to_bits());
            [x, y, z, u32::from_le_bytes(v.color)]
        });
        self.indices
            .par_iter_mut()
            .for_each(|i| *i = of[*i as usize]);
        self.verts = first.par_iter().map(|&i| self.verts[i as usize]).collect();
    }

    /// Scales positions (unit conversion to mm).
    pub fn scale(&mut self, k: f32) {
        if k != 1.0 {
            self.verts.par_iter_mut().for_each(|v| {
                v.pos = (Vec3::from(v.pos) * k).into();
            });
            for p in self.lines.iter_mut().flatten() {
                *p = (Vec3::from(*p) * k).into();
            }
        }
    }

    /// Nearest hit of the ray `o + t·d` (t > 0) with a triangle, among the points that `shown`
    /// lets through: the distance `t` and the number of the triangle.
    pub fn raycast(
        &self,
        o: Vec3,
        d: Vec3,
        shown: impl Fn(Vec3) -> bool + Sync,
    ) -> Option<(f32, usize)> {
        if self.points {
            return None;
        }
        self.indices
            .par_chunks_exact(3)
            .enumerate()
            .filter_map(|(k, t)| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(self.verts[i as usize].pos));
                ray_triangle(o, d, a, b, c)
                    .filter(|t| shown(o + d * *t))
                    .map(|t| (t, k))
            })
            .reduce_with(|a, b| if b.0 < a.0 { b } else { a })
    }

    /// How many more faces the ray leaves by than it enters by, among the points that `shown`
    /// lets through: above zero, a closed body is around the place where these begin.
    pub fn depth_along(&self, o: Vec3, d: Vec3, shown: impl Fn(Vec3) -> bool + Sync) -> i32 {
        self.indices
            .par_chunks_exact(3)
            .filter_map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(self.verts[i as usize].pos));
                let s = ray_triangle(o, d, a, b, c)?;
                shown(o + d * s).then(|| {
                    if (b - a).cross(c - a).dot(d) > 0.0 {
                        1
                    } else {
                        -1
                    }
                })
            })
            .sum()
    }

    /// The point of the cut `n·p = w` through the model for which `far` is least and below
    /// `most`; `far` is asked for the ends of a straight piece and gives the place on it.
    pub fn nearest_cut(
        &self,
        n: Vec3,
        w: f32,
        most: f32,
        far: impl Fn(Vec3, Vec3) -> Option<(f32, Vec3)> + Sync,
    ) -> Option<Vec3> {
        self.indices
            .par_chunks_exact(3)
            .filter_map(|t| {
                let p = [t[0], t[1], t[2]].map(|i| Vec3::from(self.verts[i as usize].pos));
                let h = p.map(|p| n.dot(p) - w);
                let mut ends = [Vec3::ZERO; 2];
                let mut k = 0;
                for i in 0..3 {
                    let j = (i + 1) % 3;
                    if (h[i] > 0.0) != (h[j] > 0.0) && k < 2 {
                        ends[k] = p[i].lerp(p[j], h[i] / (h[i] - h[j]));
                        k += 1;
                    }
                }
                if k < 2 {
                    return None;
                }
                far(ends[0], ends[1]).filter(|f| f.0 < most)
            })
            .reduce_with(|a, b| if b.0 < a.0 { b } else { a })
            .map(|f| f.1)
    }

    /// For a point cloud: the nearest point in front of `o` that lies within `spread` × its
    /// distance of the ray (`d` unit length): the distance along the ray.
    pub fn raycast_points(
        &self,
        o: Vec3,
        d: Vec3,
        spread: f32,
        shown: impl Fn(Vec3) -> bool + Sync,
    ) -> Option<f32> {
        self.verts
            .par_iter()
            .filter_map(|v| {
                let r = Vec3::from(v.pos) - o;
                let t = r.dot(d);
                (t > 0.0
                    && (r - d * t).length_squared() <= (spread * t).powi(2)
                    && shown(v.pos.into()))
                .then_some(t)
            })
            .reduce_with(f32::min)
    }

    /// Unit normal of the flat region around triangle `face`: the area-weighted mean over the
    /// triangles within `radius` of its centre that face the same way (within ~25°). On a
    /// scanned surface one triangle's own normal is too noisy to lay the model down by.
    pub fn region_normal(&self, face: usize, radius: f32) -> Vec3 {
        let tri = |k: usize| {
            let t = &self.indices[3 * k..3 * k + 3];
            [t[0], t[1], t[2]].map(|i| Vec3::from(self.verts[i as usize].pos))
        };
        let [a, b, c] = tri(face);
        let n0 = (b - a).cross(c - a).normalize_or_zero();
        let centre = (a + b + c) / 3.0;
        let sum = (0..self.indices.len() / 3)
            .into_par_iter()
            .map(|k| {
                let [a, b, c] = tri(k);
                if ((a + b + c) / 3.0).distance_squared(centre) > radius * radius {
                    return Vec3::ZERO;
                }
                let n = (b - a).cross(c - a);
                if n.normalize_or_zero().dot(n0) > 0.9 {
                    n
                } else {
                    Vec3::ZERO
                }
            })
            .reduce(|| Vec3::ZERO, |x, y| x + y);
        let n = sum.normalize_or_zero();
        if n == Vec3::ZERO { n0 } else { n }
    }
}

/// Numbers `n` things so that those with the same key have the same number, in the order they
/// first come: the number of each, and the first thing of each number.
pub fn same<K>(n: usize, key: impl Fn(usize) -> K + Sync) -> (Vec<u32>, Vec<u32>)
where
    K: std::hash::Hash + Eq + Copy + Send + Sync,
{
    use std::hash::{BuildHasher, BuildHasherDefault};
    const BINS: usize = 64;
    let hasher = BuildHasherDefault::<rustc_hash::FxHasher>::default();
    // Things are dealt out by the hash of their key, so every bin can be searched on its own.
    let step = n.div_ceil(4 * rayon::current_num_threads()).max(4096);
    let dealt: Vec<Vec<Vec<(K, u32)>>> = (0..n)
        .into_par_iter()
        .step_by(step)
        .map(|s| {
            let mut bins: Vec<Vec<(K, u32)>> = (0..BINS)
                .map(|_| Vec::with_capacity(step / BINS * 5 / 4))
                .collect();
            for i in s..(s + step).min(n) {
                let k = key(i);
                bins[(hasher.hash_one(k) >> 58) as usize].push((k, i as u32));
            }
            bins
        })
        .collect();
    // The first thing with the key of each.
    let mut of = vec![0u32; n];
    let found: Vec<Vec<(u32, u32)>> = (0..BINS)
        .into_par_iter()
        .map(|b| {
            let len: usize = dealt.iter().map(|d| d[b].len()).sum();
            let mut map: FxHashMap<K, u32> = FxHashMap::default();
            map.reserve(len / 3);
            let mut out = Vec::with_capacity(len);
            for (k, i) in dealt.iter().flat_map(|d| &d[b]) {
                out.push((*i, *map.entry(*k).or_insert(*i)));
            }
            out
        })
        .collect();
    drop(dealt);
    for (i, f) in found.into_iter().flatten() {
        of[i as usize] = f;
    }
    let mut first = Vec::with_capacity(n / 3);
    for i in 0..n {
        if of[i] as usize == i {
            of[i] = first.len() as u32;
            first.push(i as u32);
        } else {
            // Its first thing came before: already numbered.
            of[i] = of[of[i] as usize];
        }
    }
    (of, first)
}

/// Splits a flat polygon into triangles (indices into `p`): as a fan where every corner is
/// convex, else by cutting off ears.
pub fn polygon(p: &[Vec3], out: &mut Vec<[usize; 3]>) {
    let n = p.len();
    if n < 3 {
        return;
    }
    // Newell's normal.
    let nrm = (0..n).fold(Vec3::ZERO, |s, i| {
        let (a, b) = (p[i] - p[0], p[(i + 1) % n] - p[0]);
        s + a.cross(b)
    });
    let turn = |a: usize, b: usize, c: usize| (p[b] - p[a]).cross(p[c] - p[b]).dot(nrm);
    let eps = 1e-6 * nrm.length_squared();
    if n == 3 || (0..n).all(|i| turn(i, (i + 1) % n, (i + 2) % n) >= -eps) {
        out.extend((1..n - 1).map(|k| [0, k, k + 1]));
        return;
    }
    let mut left: Vec<usize> = (0..n).collect();
    let mut stuck = 0;
    let mut i = 0;
    while left.len() > 3 && stuck <= left.len() {
        let m = left.len();
        let (a, b, c) = (left[(i + m - 1) % m], left[i % m], left[(i + 1) % m]);
        let ear = turn(a, b, c) > 0.0
            && !left.iter().any(|&q| {
                q != a
                    && q != b
                    && q != c
                    && p[q] != p[a]
                    && p[q] != p[b]
                    && p[q] != p[c]
                    && [(a, b), (b, c), (c, a)]
                        .iter()
                        .all(|&(x, y)| (p[y] - p[x]).cross(p[q] - p[x]).dot(nrm) >= 0.0)
            });
        if ear {
            out.push([a, b, c]);
            left.remove(i % m);
            stuck = 0;
            i = i.max(1) - 1;
        } else {
            stuck += 1;
            i = (i + 1) % m;
        }
    }
    // What is left of a polygon that crosses itself.
    out.extend((1..left.len() - 1).map(|k| [left[0], left[k], left[k + 1]]));
}

/// Möller–Trumbore.
fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

/// "#RRGGBB" or "#RRGGBBAA" → RGBA 0..1.
pub fn hex_color(s: &str) -> Option<[f32; 4]> {
    let h = s.trim().trim_start_matches('#');
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    let a = if h.len() >= 8 { byte(6)? } else { 255 };
    match h.len() {
        6 | 8 => Some([byte(0)?, byte(2)?, byte(4)?, a].map(|c| f32::from(c) / 255.0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad() -> Model {
        let mut m = Model::new("test");
        for p in [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]] {
            m.verts.push(Vtx {
                pos: p,
                ..Default::default()
            });
        }
        m.indices = vec![0, 1, 2, 0, 2, 3];
        m.finish();
        m
    }

    #[test]
    fn normals_and_raycast() {
        let mut m = quad();
        m.fill_normals();
        assert!(m.verts.iter().all(|v| v.normal == [0.0, 0.0, 1.0]));
        let all = |_| true;
        let t = m.raycast(Vec3::new(0.3, 0.6, 5.0), -Vec3::Z, all).unwrap();
        assert!((t.0 - 5.0).abs() < 1e-5);
        assert!(m.raycast(Vec3::new(3.0, 0.6, 5.0), -Vec3::Z, all).is_none());
        // Cut away there.
        let cut = |p: Vec3| p.x > 0.5;
        assert!(m.raycast(Vec3::new(0.3, 0.6, 5.0), -Vec3::Z, cut).is_none());
        // The second triangle (0, 2, 3) is the one above y = x.
        assert_eq!(t.1, 1);
        assert!((m.region_normal(1, 10.0) - Vec3::Z).length() < 1e-5);
        assert_eq!(m.parts.len(), 1);
        assert_eq!(m.parts[0].count, 6);
    }

    #[test]
    fn weld_merges_shared_corners() {
        let mut m = Model::new("stl");
        for p in [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
        ] {
            m.verts.push(Vtx {
                pos: p,
                ..Default::default()
            });
        }
        m.indices = (0..6).collect();
        m.weld();
        assert_eq!(m.verts.len(), 4);
        assert_eq!(m.indices, vec![0, 1, 2, 0, 2, 3]);
    }

    #[test]
    fn point_cloud_pick_takes_the_nearest_point_near_the_ray() {
        let mut m = Model::new("ply");
        for p in [[0.0, 0.0, 10.0], [0.05, 0.0, 4.0], [3.0, 0.0, 2.0]] {
            m.verts.push(Vtx {
                pos: p,
                ..Default::default()
            });
        }
        m.finish();
        assert!(m.points);
        // Along +z from the origin: the point at z = 4 is 0.05 off the ray, the one at z = 2 far.
        assert_eq!(
            m.raycast_points(Vec3::ZERO, Vec3::Z, 0.02, |_| true),
            Some(4.0)
        );
        assert_eq!(
            m.raycast_points(Vec3::ZERO, Vec3::Z, 0.001, |_| true),
            Some(10.0)
        );
        assert_eq!(m.raycast_points(Vec3::ZERO, -Vec3::Z, 0.1, |_| true), None);
    }

    #[test]
    fn concave_polygons_keep_their_shape() {
        // An L: a fan from its first corner would cover the notch.
        let l = [(2., 0.), (2., 1.), (1., 1.), (1., 2.), (0., 2.), (0., 0.)];
        let p: Vec<Vec3> = l.iter().map(|&(x, y)| Vec3::new(x, y, 5.0)).collect();
        for s in 0..p.len() {
            let mut q = p.clone();
            q.rotate_left(s);
            let mut t = Vec::new();
            polygon(&q, &mut t);
            assert_eq!(t.len(), 4);
            let area: f32 = t
                .iter()
                .map(|t| {
                    let n = (q[t[1]] - q[t[0]]).cross(q[t[2]] - q[t[0]]);
                    assert!(n.z >= 0.0);
                    n.length() / 2.0
                })
                .sum();
            assert!((area - 3.0).abs() < 1e-5, "{s}: {area}");
        }
    }

    #[test]
    fn same_numbers_in_order() {
        let v: Vec<u32> = (0..50_000u32).map(|i| i * 7919 % 1000).collect();
        let (of, first) = same(v.len(), |i| v[i]);
        assert_eq!(first.len(), 1000);
        assert_eq!((of[0], of[1], first[0], first[1]), (0, 1, 0, 1));
        assert!((0..v.len()).all(|i| v[first[of[i] as usize] as usize] == v[i]));
    }

    #[test]
    fn points_that_are_not_numbers_go() {
        let mut m = quad();
        m.verts[3].pos[1] = f32::NAN;
        m.finish();
        let (lo, hi) = m.bounds();
        assert_eq!((lo, hi), (Vec3::ZERO, Vec3::new(1.0, 1.0, 0.0)));
        assert_eq!(m.notes.len(), 1);
    }

    #[test]
    fn hex_colors() {
        assert_eq!(hex_color("#FF0000"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(hex_color("#00000080").unwrap()[3], 128.0 / 255.0);
        assert_eq!(hex_color("nope"), None);
    }
}
