//! Triangles for one STEP face: its rims are drawn in the surface's parameter plane, filled by
//! a constrained Delaunay triangulation, and points are added inside until the triangles lie on
//! the surface. The rims keep the points they are given, which the neighbouring faces use too:
//! that is what closes the model.

use glam::{DVec2, DVec3};
use rustc_hash::{FxHashMap, FxHashSet};
use spade::Triangulation;
use spade::handles::FixedVertexHandle;
use spade::{ConstrainedDelaunayTriangulation, HasPosition, Point2, PositionInTriangulation};

use super::curve::Tol;
use super::surface::{Pole, Surface};

/// Triangles of a face; every vertex has its own normal.
#[derive(Default, Debug)]
pub struct FaceMesh {
    pub pos: Vec<DVec3>,
    pub nrm: Vec<DVec3>,
    pub idx: Vec<[u32; 3]>,
    /// The rims do not cross, so the neighbours fit without a gap.
    pub clean: bool,
}

/// No face gets more points than this.
const MAX_POINTS: usize = 150_000;

/// A point of a rim: where it is in the parameter plane and in space.
#[derive(Clone, Copy, Debug)]
struct P {
    q: DVec2,
    p: DVec3,
    /// `q` before it was moved by whole rounds, and by how many: the same place reached in two
    /// ways must be the same number.
    base: DVec2,
    k: [i32; 2],
}

impl P {
    fn new(q: DVec2, p: DVec3) -> P {
        P {
            q,
            p,
            base: q,
            k: [0; 2],
        }
    }
}

struct Rim {
    pts: Vec<P>,
    /// Full rounds it makes in u and v.
    turns: [i32; 2],
    /// Places in `pts` of the jumps made at a pole (from this point to the next).
    jumps: Vec<usize>,
}

fn area(p: &[P]) -> f64 {
    let n = p.len();
    (0..n)
        .map(|i| p[i].q.perp_dot(p[(i + 1) % n].q))
        .sum::<f64>()
        / 2.0
}

/// Even-odd over all rims.
fn inside(rims: &[Vec<P>], q: DVec2) -> bool {
    let mut odd = false;
    for r in rims {
        let n = r.len();
        for i in 0..n {
            let (a, b) = (r[i].q, r[(i + 1) % n].q);
            if (a.y > q.y) != (b.y > q.y) && q.x < (b.x - a.x) * (q.y - a.y) / (b.y - a.y) + a.x {
                odd = !odd;
            }
        }
    }
    odd
}

/// Whether two segments cross or touch, apart from shared ends.
fn cross(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> bool {
    if a == c || a == d || b == c || b == d {
        return false;
    }
    let s = |p: DVec2, q: DVec2, r: DVec2| (q - p).perp_dot(r - p);
    s(a, b, c) * s(a, b, d) <= 0.0 && s(c, d, a) * s(c, d, b) <= 0.0
}

/// `n` rounds along `axis`.
fn rounds(axis: usize, n: i32) -> [i32; 2] {
    let mut k = [0; 2];
    k[axis] = n;
    k
}

struct Face<'a> {
    s: &'a Surface,
    tol: Tol,
    period: [Option<f64>; 2],
    poles: Vec<Pole>,
}

pub fn mesh(s: &Surface, loops: &[Vec<DVec3>], same: bool, tol: Tol) -> Option<FaceMesh> {
    let f = Face {
        s,
        tol,
        period: s.period(),
        poles: s.poles(),
    };
    let rims: Vec<Rim> = loops
        .iter()
        .filter(|l| l.len() > 1)
        .map(|l| f.unroll(l))
        .collect();
    let area = f.outline(rims, same)?;
    f.fill(&area, same)
}

impl Face<'_> {
    /// The same point `by` rounds further.
    fn shift(&self, p: P, by: [i32; 2]) -> P {
        let k = [p.k[0] + by[0], p.k[1] + by[1]];
        let mut q = p.base;
        for i in 0..2 {
            q[i] += f64::from(k[i]) * self.period[i].unwrap_or(0.0);
        }
        P { q, k, ..p }
    }

    fn pole_at(&self, p: DVec3) -> Option<&Pole> {
        self.poles.iter().find(|q| q.p.distance(p) < 1e-6)
    }

    /// The rim in the parameter plane, without jumps where the surface closes on itself.
    fn unroll(&self, l: &[DVec3]) -> Rim {
        let near = |mut q: DVec2, to: DVec2| {
            for i in 0..2 {
                if let Some(p) = self.period[i] {
                    q[i] -= ((q[i] - to[i]) / p).round() * p;
                }
            }
            q
        };
        // Starts after a pole, where the surface has no direction to follow.
        let n = l.len();
        let start = (0..n)
            .find(|&i| self.pole_at(l[(i + n - 1) % n]).is_some() && self.pole_at(l[i]).is_none())
            .unwrap_or(0);
        let mut pts: Vec<P> = Vec::with_capacity(n + 4);
        let mut jumps = Vec::new();
        // The first point on a pole waits for the next one that is not.
        let mut pole: Option<(Pole, DVec3)> = None;
        for k in 0..n {
            let p = l[(start + k) % n];
            if let Some(q) = self.pole_at(p) {
                if let (None, Some(last)) = (pole, pts.last()) {
                    let mut at = last.q;
                    at[q.axis] = near_value(q.at, at[q.axis], self.period[q.axis]);
                    pts.push(P::new(at, q.p));
                }
                pole = Some((*q, p));
                continue;
            }
            let hint = pts.last().map(|x| x.q);
            let mut q = self.s.uv(p, hint);
            if let Some(h) = hint {
                q = near(q, h);
            }
            if let (Some((o, _)), false) = (pole.take(), pts.is_empty()) {
                let mut at = q;
                at[o.axis] = near_value(o.at, at[o.axis], self.period[o.axis]);
                jumps.push(pts.len() - 1);
                pts.push(P::new(at, o.p));
            }
            pts.push(P::new(q, p));
        }
        let first = pts.first().map_or(DVec2::ZERO, |p| p.q);
        let mut turns = [0; 2];
        if let Some((o, _)) = pole {
            // Back to the start over the pole.
            let mut at = first;
            at[o.axis] = near_value(o.at, at[o.axis], self.period[o.axis]);
            jumps.push(pts.len() - 1);
            pts.push(P::new(at, o.p));
        } else if let Some(last) = pts.last() {
            let back = near(first, last.q);
            for i in 0..2 {
                if let Some(p) = self.period[i] {
                    turns[i] = ((back[i] - first[i]) / p).round() as i32;
                }
            }
        }
        Rim { pts, turns, jumps }
    }

    /// The closed outlines whose even-odd inside is the face.
    fn outline(&self, rims: Vec<Rim>, same: bool) -> Option<Vec<Vec<P>>> {
        let sign = if same { 1.0 } else { -1.0 };
        let (round, mut flat): (Vec<Rim>, Vec<Rim>) =
            rims.into_iter().partition(|r| r.turns != [0, 0]);
        // From pole to pole and back: which way round is told by the direction of the rim.
        for r in &mut flat {
            if r.jumps.len() > 1 && area(&r.pts) * sign <= 1e-9 {
                let axis = 1 - self.poles.first()?.axis;
                let (a, b) = (r.jumps[0], r.jumps[1]);
                let old = r.pts.clone();
                for d in [1, -1] {
                    r.pts.clone_from(&old);
                    for x in &mut r.pts[a + 1..=b] {
                        *x = self.shift(*x, rounds(axis, d));
                    }
                    if area(&r.pts) * sign > 0.0 {
                        break;
                    }
                }
            }
        }
        let mut rims: Vec<Vec<P>> = flat.into_iter().map(|r| r.pts).collect();
        match round.len() {
            0 => {
                let big = (0..rims.len())
                    .max_by(|&a, &b| area(&rims[a]).abs().total_cmp(&area(&rims[b]).abs()));
                let out = match big {
                    // The rims are holes in a surface closed all round.
                    Some(b) if area(&rims[b]) * sign < 0.0 => self.all_round(&rims),
                    None => self.all_round(&rims),
                    _ => None,
                };
                match (out, big) {
                    (Some(o), _) => Some(self.with_holes(o, rims)),
                    (None, Some(b)) => {
                        let o = rims.swap_remove(b);
                        Some(self.with_holes(o, rims))
                    }
                    _ => None,
                }
            }
            1 => {
                let r = &round[0];
                let axis = usize::from(r.turns[0] == 0);
                let o = self.cap(r, axis, same, &rims)?;
                Some(self.with_holes(o, rims))
            }
            2 => {
                let axis = usize::from(round[0].turns[0] == 0);
                let (a, b) = (&round[0], &round[1]);
                if a.turns[axis] != -b.turns[axis] || a.turns[axis].abs() != 1 {
                    return None;
                }
                let (a, b) = if a.turns[axis] > 0 { (a, b) } else { (b, a) };
                let o = self.strip(a, b, axis, same, &rims)?;
                Some(self.with_holes(o, rims))
            }
            _ => None,
        }
    }

    /// The outline and the holes, each moved by whole rounds to where it lies inside.
    fn with_holes(&self, outer: Vec<P>, holes: Vec<Vec<P>>) -> Vec<Vec<P>> {
        let mut out = vec![outer];
        for h in holes {
            let m = h.iter().map(|p| p.q).sum::<DVec2>() / h.len() as f64;
            let ks = |i: usize| {
                if self.period[i].is_some() {
                    -2..=2i32
                } else {
                    0..=0
                }
            };
            let mut best: Option<(usize, i32, [i32; 2])> = None;
            for i in ks(0) {
                for j in ks(1) {
                    let step = h.len().div_ceil(16);
                    let d = self.shift(P::new(m, h[0].p), [i, j]).q - m;
                    // A little inwards: the cut may run along the hole.
                    let n = h
                        .iter()
                        .step_by(step)
                        .filter(|p| inside(&out[..1], p.q.lerp(m, 0.01) + d))
                        .count();
                    let far = i.abs() + j.abs();
                    if best.is_none_or(|(b, f, _)| n > b || (n == b && far < f)) {
                        best = Some((n, far, [i, j]));
                    }
                }
            }
            let d = best.map_or([0; 2], |b| b.2);
            out.push(h.iter().map(|p| self.shift(*p, d)).collect());
        }
        out
    }

    /// Points between two places of the parameter plane, dense enough for the surface.
    fn line(&self, a: P, b: P) -> Vec<P> {
        fn go(f: &Face, a: P, b: P, depth: usize, out: &mut Vec<P>) {
            let q = (a.q + b.q) / 2.0;
            let p = f.s.at(q.x, q.y);
            let turn =
                f.s.normal(a.q.x, a.q.y)
                    .angle_between(f.s.normal(b.q.x, b.q.y));
            let off = p.distance((a.p + b.p) / 2.0);
            if depth >= 9
                || (off <= f.tol.dist && (turn <= f.tol.angle || a.p.distance(b.p) < f.tol.dist))
            {
                return;
            }
            let m = P::new(q, p);
            go(f, a, m, depth + 1, out);
            out.push(m);
            go(f, m, b, depth + 1, out);
        }
        let mut out = Vec::new();
        go(self, a, b, 0, &mut out);
        out
    }

    /// A rim that goes round once, closed over the pole it encloses.
    fn cap(&self, r: &Rim, axis: usize, same: bool, holes: &[Vec<P>]) -> Option<Vec<P>> {
        let other = 1 - axis;
        let turn = r.turns[axis];
        if turn.abs() != 1 {
            return None;
        }
        // The face is on the left of its rim, seen along the outward normal.
        let up = ((turn > 0) == same) == (axis == 0);
        let mean = r.pts.iter().map(|p| p.q[other]).sum::<f64>() / r.pts.len() as f64;
        let poles: Vec<&Pole> = self.poles.iter().filter(|p| p.axis == other).collect();
        let pole = poles
            .iter()
            .find(|p| (p.at > mean) == up)
            .or(match self.s {
                // A cone has one tip, and the rims of careless files run the wrong way.
                _ if poles.len() == 1 => poles.first(),
                _ => None,
            })?;
        let n = r.pts.len();
        let on = rounds(axis, turn);
        for k in tries(n) {
            let mut o: Vec<P> = (0..=n)
                .map(|i| {
                    self.shift(
                        r.pts[(k + i) % n],
                        rounds(axis, turn * ((k + i) / n) as i32),
                    )
                })
                .collect();
            let tip = |p: &P| {
                let mut q = p.q;
                q[other] = pole.at;
                P::new(q, pole.p)
            };
            let Some(seam) = self.route(o[0], tip(&o[0]), axis, &[&r.pts], holes) else {
                continue;
            };
            let ends: Vec<P> = o.iter().rev().map(tip).collect();
            o.extend(seam.iter().map(|p| self.shift(*p, on)));
            o.extend(ends);
            o.extend(seam.iter().rev());
            return Some(o);
        }
        None
    }

    /// Two rims that go round opposite ways: the band between them, cut open along a line.
    fn strip(&self, a: &Rim, b: &Rim, axis: usize, same: bool, holes: &[Vec<P>]) -> Option<Vec<P>> {
        let other = 1 - axis;
        let per = self.period[axis]?;
        let mut bp: Vec<P> = b.pts.iter().rev().copied().collect();
        if let Some(p) = self.period[other] {
            // Closed the other way too (a ring): the band on the side the direction tells.
            let up = same == (axis == 0);
            let mean = |x: &[P]| x.iter().map(|p| p.q[other]).sum::<f64>() / x.len() as f64;
            let d = mean(&bp) - mean(&a.pts);
            let want = if up {
                d.rem_euclid(p)
            } else {
                d.rem_euclid(p) - p
            };
            let by = rounds(other, ((want - d) / p).round() as i32);
            for x in &mut bp {
                *x = self.shift(*x, by);
            }
        }
        let (n, m) = (a.pts.len(), bp.len());
        for k in tries(n) {
            let from = a.pts[k];
            // The point of the other rim nearest across.
            let (j, r) = (0..m)
                .map(|j| (j, ((from.q[axis] - bp[j].q[axis]) / per).round()))
                .min_by(|x, y| {
                    let d = |&(j, r): &(usize, f64)| (from.q[axis] - bp[j].q[axis] - r * per).abs();
                    d(x).total_cmp(&d(y))
                })?;
            let r = r as i32;
            let to = self.shift(bp[j], rounds(axis, r));
            let Some(seam) = self.route(from, to, axis, &[&a.pts, &bp], holes) else {
                continue;
            };
            let mut o: Vec<P> = (0..=n)
                .map(|i| self.shift(a.pts[(k + i) % n], rounds(axis, ((k + i) / n) as i32)))
                .collect();
            o.extend(seam.iter().map(|p| self.shift(*p, rounds(axis, 1))));
            o.extend(
                (0..=m)
                    .rev()
                    .map(|i| self.shift(bp[(j + i) % m], rounds(axis, r + ((j + i) / m) as i32))),
            );
            o.extend(seam.iter().rev());
            return Some(o);
        }
        None
    }

    /// The first place where a straight line meets a rim, over all rounds: how far along, and
    /// the round. `close`: from the last point on to the first, a round further.
    fn hit(&self, a: DVec2, b: DVec2, axis: usize, pts: &[P], close: f64) -> Option<(f64, i32)> {
        let per = self.period[axis].unwrap_or(0.0);
        let n = pts.len();
        let (lo, hi) = pts
            .iter()
            .fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |s, p| {
                (s.0.min(p.q), s.1.max(p.q))
            });
        let mut best: Option<(f64, i32)> = None;
        for k in -2..=2i32 {
            let mut d = DVec2::ZERO;
            d[axis] = f64::from(k) * per;
            let mut far = DVec2::ZERO;
            far[axis] = close.abs();
            if (hi + d + far).cmplt(a.min(b)).any() || (lo + d - far).cmpgt(a.max(b)).any() {
                continue;
            }
            for i in 0..n {
                let (p, mut q) = (pts[i].q + d, pts[(i + 1) % n].q + d);
                if i + 1 == n {
                    q[axis] += close;
                }
                // The ends of the line are points of the rims.
                let touch =
                    |x: DVec2| x.distance_squared(a) < 1e-20 || x.distance_squared(b) < 1e-20;
                if touch(p) || touch(q) || !cross(a, b, p, q) {
                    continue;
                }
                let e = q - p;
                let den = (b - a).perp_dot(e);
                let t = if den.abs() > 0.0 {
                    (p - a).perp_dot(e) / den
                } else {
                    0.0
                };
                if best.is_none_or(|b| t < b.0) {
                    best = Some((t, k));
                }
            }
        }
        best
    }

    /// A cut from `a` to `b` that stays on the face: straight where it can, along the edge of
    /// the holes that are in the way. The points between the two ends.
    fn route(
        &self,
        a: P,
        b: P,
        axis: usize,
        round: &[&Vec<P>],
        holes: &[Vec<P>],
    ) -> Option<Vec<P>> {
        let per = self.period[axis].unwrap_or(0.0);
        let rim = |a: DVec2, b: DVec2| {
            round.iter().any(|r| {
                let d = r[r.len() - 1].q[axis] - r[0].q[axis];
                self.hit(a, b, axis, r, if d > 0.0 { per } else { -per })
                    .is_some()
            })
        };
        let first = |a: DVec2, b: DVec2| {
            holes
                .iter()
                .enumerate()
                .filter_map(|(i, h)| self.hit(a, b, axis, h, 0.0).map(|(t, k)| (t, i, k)))
                .min_by(|x, y| x.0.total_cmp(&y.0))
        };
        let on = (b.q[1 - axis] - a.q[1 - axis]).signum();
        let mut out = Vec::new();
        let mut at = a;
        let mut been = Vec::new();
        loop {
            if rim(at.q, b.q) {
                return None;
            }
            let Some((_, i, k)) = first(at.q, b.q) else {
                out.extend(self.line(at, b));
                return Some(out);
            };
            if been.contains(&(i, k)) || been.len() > 60 {
                return None;
            }
            been.push((i, k));
            let h: Vec<P> = holes[i]
                .iter()
                .map(|p| self.shift(*p, rounds(axis, k)))
                .collect();
            let n = h.len();
            let mut near: Vec<usize> = (0..n).collect();
            near.sort_by(|&x, &y| h[x].p.distance(at.p).total_cmp(&h[y].p.distance(at.p)));
            let i0 = near
                .into_iter()
                .take(16)
                .find(|&i| !rim(at.q, h[i].q) && first(at.q, h[i].q).is_none())?;
            let i1 = (0..n)
                .max_by(|&x, &y| (on * h[x].q[1 - axis]).total_cmp(&(on * h[y].q[1 - axis])))?;
            out.extend(self.line(at, h[i0]));
            let ahead = (i1 + n - i0) % n;
            if ahead <= n - ahead {
                out.extend((0..=ahead).map(|s| h[(i0 + s) % n]));
            } else {
                out.extend((0..=n - ahead).map(|s| h[(i0 + n - s) % n]));
            }
            at = h[i1];
        }
    }

    /// The outline of a ball or ring cut open where no hole is in the way.
    fn all_round(&self, holes: &[Vec<P>]) -> Option<Vec<P>> {
        let free = |axis: usize| {
            let Some(p) = self.period[axis] else {
                return 0.0;
            };
            (0..64)
                .map(|i| p * f64::from(i) / 64.0)
                .find(|&x| {
                    holes.iter().all(|h| {
                        h.iter().zip(h.iter().cycle().skip(1)).all(|(a, b)| {
                            let k = |q: DVec2| ((q[axis] - x) / p).floor();
                            k(a.q) == k(b.q)
                        })
                    })
                })
                .unwrap_or(0.0)
        };
        let (lo, hi) = self.s.whole(free(0), free(1))?;
        let c = [lo, DVec2::new(hi.x, lo.y), hi, DVec2::new(lo.x, hi.y)];
        // A side that is a pole is one point; opposite sides that meet have the same points.
        let at = |q: DVec2| {
            let near = |p: &&Pole| (q[p.axis] - p.at).abs() < 1e-9;
            let p = self.poles.iter().find(near);
            P::new(q, p.map_or_else(|| self.s.at(q.x, q.y), |p| p.p))
        };
        let side = |a: DVec2, b: DVec2| {
            // In four pieces, so that a full round is not taken for a point.
            let mut v = Vec::new();
            for i in 0..4 {
                let (x, y) = (
                    a.lerp(b, f64::from(i) / 4.0),
                    a.lerp(b, f64::from(i + 1) / 4.0),
                );
                let (x, y) = (at(x), at(y));
                v.push(x);
                v.extend(self.line(x, y));
            }
            v
        };
        let (bottom, left) = (side(c[0], c[1]), side(c[0], c[3]));
        let du = DVec2::new(hi.x - lo.x, 0.0);
        let dv = DVec2::new(0.0, hi.y - lo.y);
        let fix = |v: Vec<P>, d: DVec2, axis: usize| -> Vec<P> {
            let closed = self.period[axis].is_some();
            v.into_iter()
                .map(|p| {
                    if closed {
                        self.shift(p, rounds(axis, 1))
                    } else {
                        at(p.q + d)
                    }
                })
                .collect()
        };
        let mut o = bottom.clone();
        // The corner points belong to the side that starts there.
        o.extend(fix(left.clone(), du, 0));
        let mut top = fix(bottom, dv, 1);
        top.push(at(hi));
        let mut l = left;
        l.push(at(c[3]));
        o.extend(top.into_iter().skip(1).rev());
        o.extend(l.into_iter().skip(1).rev());
        o.dedup_by(|a, b| a.q == b.q);
        Some(o)
    }

    /// Triangles for the even-odd inside of the outlines.
    fn fill(&self, rims: &[Vec<P>], same: bool) -> Option<FaceMesh> {
        // The parameter plane stretched so that lengths are about those on the surface.
        let mut k = DVec2::ZERO;
        let mut n = 0.0;
        for r in rims {
            for p in r.iter().step_by(r.len().div_ceil(24)) {
                let (_, a, b) = self.s.at_d(p.q.x, p.q.y);
                k += DVec2::new(a.length(), b.length());
                n += 1.0;
            }
        }
        k = (k / n).max(DVec2::splat(1e-9));
        if !k.is_finite() {
            return None;
        }
        let mut cdt: ConstrainedDelaunayTriangulation<S> = ConstrainedDelaunayTriangulation::new();
        let mut at: Vec<P> = Vec::new();
        // All points first: one that falls on a line between two others parts that line.
        let mut rows: Vec<Vec<FixedVertexHandle>> = Vec::with_capacity(rims.len());
        for r in rims {
            let mut hs: Vec<FixedVertexHandle> = Vec::with_capacity(r.len());
            for p in r {
                let q = p.q * k;
                let before = cdt.num_vertices();
                let h = cdt.insert(S(Point2::new(tidy(q.x), tidy(q.y)))).ok()?;
                if cdt.num_vertices() > before {
                    at.push(*p);
                }
                if hs.last() != Some(&h) {
                    hs.push(h);
                }
            }
            rows.push(hs);
        }
        let mut walls = Some(Walls::default());
        for hs in &rows {
            for i in 0..hs.len() {
                let (a, b) = (hs[i], hs[(i + 1) % hs.len()]);
                if a == b {
                    continue;
                }
                let edges = cdt.try_add_constraint(a, b);
                if edges.is_empty() {
                    // Two rims cross.
                    walls = None;
                }
                if let Some(w) = &mut walls {
                    for e in edges {
                        let [x, y] = cdt.directed_edge(e).vertices().map(|v| v.index());
                        // A line drawn twice parts nothing.
                        if !w.insert((x.min(y), x.max(y))) {
                            w.remove(&(x.min(y), x.max(y)));
                        }
                    }
                }
            }
        }
        if cdt.num_inner_faces() == 0 {
            // No wider than a line: nothing to draw, and nothing missing.
            return Some(FaceMesh {
                clean: true,
                ..Default::default()
            });
        }
        self.refine(&mut cdt, &mut at, rims, k, walls.as_ref());

        let keep = select(&cdt, rims, k, walls.as_ref());
        let mut out = FaceMesh {
            clean: walls.is_some(),
            ..Default::default()
        };
        let mut new: FxHashMap<usize, u32> = FxHashMap::default();
        for f in cdt.inner_faces() {
            if !keep[f.index()] {
                continue;
            }
            let v = f.vertices().map(|v| v.index());
            let p = v.map(|i| at[i].p);
            if p[0] == p[1] || p[1] == p[2] || p[2] == p[0] {
                continue;
            }
            let mut t = v.map(|i| {
                *new.entry(i).or_insert_with(|| {
                    let n = self.s.normal(at[i].q.x, at[i].q.y);
                    out.pos.push(at[i].p);
                    out.nrm.push(if same { n } else { -n });
                    (out.pos.len() - 1) as u32
                })
            });
            if !same {
                t.swap(1, 2);
            }
            out.idx.push(t);
        }
        Some(out)
    }

    /// Adds points inside the face until the triangles are as close to the surface as asked.
    fn refine(
        &self,
        cdt: &mut ConstrainedDelaunayTriangulation<S>,
        at: &mut Vec<P>,
        rims: &[Vec<P>],
        k: DVec2,
        walls: Option<&Walls>,
    ) {
        if matches!(self.s, Surface::Plane(_)) {
            return;
        }
        let mut nrm: Vec<DVec3> = Vec::new();
        for _ in 0..14 {
            for p in &at[nrm.len()..] {
                nrm.push(self.s.normal(p.q.x, p.q.y));
            }
            let keep = select(cdt, rims, k, walls);
            let mut add: Vec<DVec2> = Vec::new();
            // Edges between two kept triangles; an edge of a rim stays as it is.
            for e in cdt.undirected_edges() {
                if e.is_constraint_edge() {
                    continue;
                }
                let d = e.as_directed();
                let kept = |f: Option<usize>| f.is_some_and(|i| keep[i]);
                let faces = [d, d.rev()].map(|x| x.face().as_inner().map(|f| f.index()));
                if !faces.into_iter().any(kept) {
                    continue;
                }
                let [a, b] = e.vertices().map(|v| v.index());
                let (pa, pb) = (at[a], at[b]);
                if pa.p == pb.p {
                    continue;
                }
                let q = (pa.q + pb.q) / 2.0;
                let long = pa.p.distance(pb.p);
                let x = self.s.at(q.x, q.y);
                let turn = nrm[a].angle_between(nrm[b]);
                if x.distance((pa.p + pb.p) / 2.0) > self.tol.dist
                    || (turn > 1.3 * self.tol.angle && long > 2.0 * self.tol.dist)
                {
                    add.push(q);
                }
            }
            // Triangles whose edges are fine but whose middle is off.
            if add.is_empty() {
                for f in cdt.inner_faces() {
                    if !keep[f.index()] {
                        continue;
                    }
                    let v = f.vertices().map(|v| at[v.index()]);
                    let q = (v[0].q + v[1].q + v[2].q) / 3.0;
                    let m = (v[0].p + v[1].p + v[2].p) / 3.0;
                    if self.s.at(q.x, q.y).distance(m) > 1.5 * self.tol.dist {
                        add.push(q);
                    }
                }
            }
            if add.is_empty() || at.len() + add.len() > MAX_POINTS {
                break;
            }
            for q in add {
                let s = DVec2::new(tidy(q.x * k.x), tidy(q.y * k.y));
                let p = Point2::new(s.x, s.y);
                // Never on a rim: the neighbouring face does not have the point.
                match cdt.locate(p) {
                    PositionInTriangulation::OnFace(_) => {}
                    PositionInTriangulation::OnEdge(e)
                        if !cdt.directed_edge(e).as_undirected().is_constraint_edge() => {}
                    _ => continue,
                }
                let before = cdt.num_vertices();
                if cdt.insert(S(p)).is_ok() && cdt.num_vertices() > before {
                    at.push(P::new(q, self.s.at(q.x, q.y)));
                }
            }
        }
    }
}

fn near_value(x: f64, to: f64, period: Option<f64>) -> f64 {
    period.map_or(x, |p| x - ((x - to) / p).round() * p)
}

/// Rounded to a hundredth of a nanometre: a rim along the parameter lines is exactly straight
/// then, instead of leaving slivers between its points and their noise.
fn tidy(x: f64) -> f64 {
    (x * 1e8).round() / 1e8 + 0.0
}

/// Places to try a cut from: all over the rim, a few dozen at most.
fn tries(n: usize) -> impl Iterator<Item = usize> {
    let step = n.div_ceil(48);
    (0..step).flat_map(move |o| (o..n).step_by(step)).take(200)
}

/// A vertex of the triangulation.
#[derive(Clone, Copy, Debug)]
struct S(Point2<f64>);

impl HasPosition for S {
    type Scalar = f64;
    fn position(&self) -> Point2<f64> {
        self.0
    }
}

/// The lines of the rims, as pairs of vertices (the smaller first).
type Walls = FxHashSet<(usize, usize)>;

/// Which triangles (by index) are part of the face: those reached from outside over an odd
/// number of rims. That needs no arithmetic, so the thinnest sliver along a rim is right too.
/// Where rims cross, the middle of each triangle decides.
fn select(
    cdt: &ConstrainedDelaunayTriangulation<S>,
    rims: &[Vec<P>],
    k: DVec2,
    walls: Option<&Walls>,
) -> Vec<bool> {
    let mut keep = vec![false; cdt.num_all_faces()];
    let Some(walls) = walls else {
        for f in cdt.inner_faces() {
            let c = f.center();
            keep[f.index()] = inside(rims, DVec2::new(c.x, c.y) / k);
        }
        return keep;
    };
    let mut seen = vec![false; keep.len()];
    let outer = cdt.outer_face().index();
    seen[outer] = true;
    let mut stack: Vec<_> = cdt
        .convex_hull()
        .map(|e| if e.face().is_outer() { e } else { e.rev() })
        .collect();
    while let Some(e) = stack.pop() {
        let Some(g) = e.rev().face().as_inner() else {
            continue;
        };
        let i = g.index();
        if seen[i] {
            continue;
        }
        seen[i] = true;
        let [x, y] = e.vertices().map(|v| v.index());
        keep[i] = keep[e.face().index()] != walls.contains(&(x.min(y), x.max(y)));
        stack.extend(g.adjacent_edges());
    }
    keep
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::super::curve::{Curve, Frame};
    use super::*;

    const TOL: Tol = Tol {
        dist: 0.01,
        angle: 0.3,
    };

    fn fr(z: f64) -> Frame {
        Frame {
            o: DVec3::new(0.0, 0.0, z),
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        }
    }

    /// Points of a circle round the z axis, without the last one (it is the first).
    fn ring(r: f64, z: f64, back: bool) -> Vec<DVec3> {
        let c = Curve::Ellipse {
            f: fr(z),
            a: r,
            b: r,
        };
        let p = c.at(0.4);
        let mut v = c.points(p, p, back, TOL);
        v.pop();
        v
    }

    /// Area, and the volume of the cone from the origin over the triangles.
    fn measure(m: &FaceMesh) -> (f64, f64) {
        let mut wrong = 0.0;
        let r = m.idx.iter().fold((0.0, 0.0), |s, t| {
            let [a, b, c] = t.map(|i| m.pos[i as usize]);
            let n = (b - a).cross(c - a);
            if n.dot(m.nrm[t[0] as usize]) < 0.0 {
                wrong += n.length() / 2.0;
            }
            (s.0 + n.length() / 2.0, s.1 + a.dot(b.cross(c)) / 6.0)
        });
        // The normals agree with the way the triangles face, but for specks at the poles.
        assert!(wrong < 1e-3 * r.0, "{wrong} of {}", r.0);
        r
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.01 * b.abs()
    }

    #[test]
    fn cylinder_side_and_washer() {
        let s = Surface::Cylinder(fr(0.0), 5.0);
        let m = mesh(
            &s,
            &[ring(5.0, 0.0, false), ring(5.0, 20.0, true)],
            true,
            TOL,
        )
        .unwrap();
        let (a, v) = measure(&m);
        assert!(close(a, 2.0 * PI * 5.0 * 20.0), "{a}");
        assert!(close(v, 2.0 / 3.0 * PI * 25.0 * 20.0), "{v}");
        let p = Surface::Plane(fr(3.0));
        let m = mesh(
            &p,
            &[ring(5.0, 3.0, false), ring(2.0, 3.0, true)],
            true,
            TOL,
        )
        .unwrap();
        assert!(close(measure(&m).0, PI * 21.0));
    }

    #[test]
    fn caps_and_whole_balls() {
        let s = Surface::Sphere(fr(0.0), 5.0);
        let up = mesh(&s, &[ring(4.0, 3.0, false)], true, TOL).unwrap();
        assert!(
            close(measure(&up).0, 2.0 * PI * 5.0 * 2.0),
            "{:?}",
            measure(&up)
        );
        let rest = mesh(&s, &[ring(4.0, 3.0, true)], true, TOL).unwrap();
        assert!(close(measure(&rest).0, 2.0 * PI * 5.0 * 8.0));
        let all = mesh(&s, &[], true, TOL).unwrap();
        assert!(close(measure(&all).1, 4.0 / 3.0 * PI * 125.0));
        let ring_ = mesh(&Surface::Torus(fr(0.0), 10.0, 3.0), &[], true, TOL).unwrap();
        assert!(close(measure(&ring_).1, 2.0 * PI * PI * 10.0 * 9.0));
        let cone = Surface::Cone(fr(0.0), 5.0, -0.5);
        let m = mesh(&cone, &[ring(5.0, 0.0, false)], true, TOL).unwrap();
        assert!(close(measure(&m).1, PI * 25.0 * 10.0 / 3.0));
    }

    /// A ball with a round hole in its side, away from the poles, and the piece taken out.
    #[test]
    fn hole_in_a_ball() {
        let s = Surface::Sphere(fr(0.0), 5.0);
        let c = Curve::Ellipse {
            f: Frame {
                o: DVec3::X * 4.0,
                x: DVec3::Y,
                y: DVec3::Z,
                z: DVec3::X,
            },
            a: 3.0,
            b: 3.0,
        };
        let p = c.at(0.0);
        let mut l = c.points(p, p, false, TOL);
        l.pop();
        let lid = mesh(&s, &[l.clone()], true, TOL).unwrap();
        assert!(
            close(measure(&lid).0, 2.0 * PI * 5.0 * 1.0),
            "{:?}",
            measure(&lid)
        );
        l.reverse();
        let rest = mesh(&s, &[l], true, TOL).unwrap();
        assert!(
            close(measure(&rest).0, 2.0 * PI * 5.0 * 9.0),
            "{:?}",
            measure(&rest)
        );
    }

    /// The two halves of a ball, each from pole to pole.
    #[test]
    fn wedge_between_the_poles() {
        let s = Surface::Sphere(fr(0.0), 5.0);
        let arc = |u: f64| {
            let c = Curve::Ellipse {
                f: Frame {
                    o: DVec3::ZERO,
                    x: DVec3::new(u.cos(), u.sin(), 0.0),
                    y: DVec3::Z,
                    z: DVec3::new(u.sin(), -u.cos(), 0.0),
                },
                a: 5.0,
                b: 5.0,
            };
            c.points(-DVec3::Z * 5.0, DVec3::Z * 5.0, false, TOL)
        };
        let wedge = |from: f64, to: f64| {
            let mut l = arc(to);
            let mut back = arc(from);
            back.reverse();
            l.pop();
            l.extend(back);
            l.pop();
            measure(&mesh(&s, &[l], true, TOL).unwrap()).0
        };
        let whole = 4.0 * PI * 25.0;
        assert!(close(wedge(0.0, 1.0), whole / (2.0 * PI)));
        assert!(close(wedge(1.0, 0.0), whole * (1.0 - 1.0 / (2.0 * PI))));
    }
}
