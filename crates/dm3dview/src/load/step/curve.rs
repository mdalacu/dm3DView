//! The curves of STEP edges: evaluation, the parameter of a point, and the points an edge is
//! drawn with.

use std::f64::consts::{PI, TAU};

use glam::DVec3;

use super::parse::{File, V};

/// Millimetres per length unit and radians per angle unit of the entities being read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Units {
    pub mm: f64,
    pub rad: f64,
}

/// How far the triangles may lie from the true shape (mm), and how much the direction may turn
/// between neighbouring points.
#[derive(Clone, Copy, Debug)]
pub struct Tol {
    pub dist: f64,
    pub angle: f64,
}

impl Tol {
    /// Largest step along an arc of radius `r`.
    pub fn arc(&self, r: f64) -> f64 {
        let k = (1.0 - self.dist / r.max(1e-9)).clamp(-1.0, 1.0);
        (2.0 * k.acos()).clamp(0.01, self.angle)
    }
}

/// Origin and three perpendicular unit axes.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub o: DVec3,
    pub x: DVec3,
    pub y: DVec3,
    pub z: DVec3,
}

impl Frame {
    pub fn local(&self, p: DVec3) -> DVec3 {
        let d = p - self.o;
        DVec3::new(d.dot(self.x), d.dot(self.y), d.dot(self.z))
    }
}

pub fn point(f: &File, id: u32, k: f64) -> Option<DVec3> {
    let e = f.ent(id)?;
    let v = e.part("CARTESIAN_POINT")?.last()?.nums();
    let g = |i: usize| v.get(i).copied().unwrap_or(0.0) * k;
    Some(DVec3::new(g(0), g(1), g(2)))
}

pub fn direction(f: &File, id: u32) -> Option<DVec3> {
    point_like(f, id, "DIRECTION")?.try_normalize()
}

fn point_like(f: &File, id: u32, name: &str) -> Option<DVec3> {
    let e = f.ent(id)?;
    let v = e.part(name)?.last()?.nums();
    let g = |i: usize| v.get(i).copied().unwrap_or(0.0);
    Some(DVec3::new(g(0), g(1), g(2)))
}

/// AXIS2_PLACEMENT_3D.
pub fn frame(f: &File, id: u32, u: Units) -> Option<Frame> {
    let e = f.ent(id)?;
    let a = e
        .part("AXIS2_PLACEMENT_3D")
        .or_else(|| e.part("AXIS1_PLACEMENT"))?;
    let o = point(f, a.get(1)?.id()?, u.mm)?;
    let z = a
        .get(2)
        .and_then(V::id)
        .and_then(|i| direction(f, i))
        .unwrap_or(DVec3::Z);
    let x = a
        .get(3)
        .and_then(V::id)
        .and_then(|i| direction(f, i))
        .and_then(|x| (x - z * x.dot(z)).try_normalize())
        .unwrap_or_else(|| {
            let s = if z.x.abs() < 0.9 { DVec3::X } else { DVec3::Y };
            (s - z * s.dot(z)).normalize()
        });
    Some(Frame {
        o,
        x,
        y: z.cross(x),
        z,
    })
}

/// Highest degree evaluated without the heap.
const DEG: usize = 32;

/// Knots of one direction of a spline, expanded.
#[derive(Clone, Debug)]
pub struct Knots {
    pub deg: usize,
    pub k: Vec<f64>,
    /// Number of control points.
    pub n: usize,
}

impl Knots {
    pub fn new(deg: usize, n: usize, mult: &[f64], knots: &[f64]) -> Option<Knots> {
        let mut k = Vec::with_capacity(n + deg + 1);
        for (&m, &x) in mult.iter().zip(knots) {
            for _ in 0..(m as usize).min(n + deg + 1) {
                k.push(x);
            }
        }
        ((1..DEG).contains(&deg)
            && n > deg
            && k.len() == n + deg + 1
            && k.windows(2).all(|w| w[0] <= w[1])
            && k[deg] < k[n])
            .then_some(Knots { deg, k, n })
    }

    /// The knots a file leaves out: `bezier`: one span per `deg` points, else evenly spaced.
    pub fn implied(kind: &str, deg: usize, n: usize) -> Option<Knots> {
        let k: Vec<f64> = match kind {
            "BEZIER" => {
                if deg == 0 || !(n - 1).is_multiple_of(deg) {
                    return None;
                }
                let spans = (n - 1) / deg;
                let mut k = vec![0.0; deg + 1];
                for s in 1..spans {
                    k.extend(std::iter::repeat_n(s as f64, deg));
                }
                k.extend(std::iter::repeat_n(spans as f64, deg + 1));
                k
            }
            "QUASI_UNIFORM" => {
                let spans = n.checked_sub(deg)?;
                let mut k = vec![0.0; deg + 1];
                k.extend((1..spans).map(|s| s as f64));
                k.extend(std::iter::repeat_n(spans as f64, deg + 1));
                k
            }
            _ => (0..n + deg + 1).map(|i| i as f64 - deg as f64).collect(),
        };
        let mult = vec![1.0; k.len()];
        Knots::new(deg, n, &mult, &k)
    }

    pub fn lo(&self) -> f64 {
        self.k[self.deg]
    }

    pub fn hi(&self) -> f64 {
        self.k[self.n]
    }

    /// Distinct knots within the domain, ends included.
    pub fn breaks(&self) -> Vec<f64> {
        let mut b = self.k[self.deg..=self.n].to_vec();
        b.dedup();
        b
    }

    /// First control point with an influence at `t`, the basis functions and their derivatives.
    pub fn basis(&self, t: f64) -> (usize, [f64; DEG], [f64; DEG]) {
        let (p, k) = (self.deg, &self.k);
        let t = t.clamp(self.lo(), self.hi());
        let mut s = k[p..=self.n].partition_point(|&x| x <= t) + p - 1;
        // At the upper end: the last span that is not empty.
        while s > p && (s >= self.n || k[s] >= k[s + 1]) {
            s -= 1;
        }
        let mut b = [0.0; DEG];
        let mut low = [0.0; DEG];
        let (mut left, mut right) = ([0.0; DEG], [0.0; DEG]);
        b[0] = 1.0;
        for j in 1..=p {
            if j == p {
                low = b;
            }
            left[j] = t - k[s + 1 - j];
            right[j] = k[s + j] - t;
            let mut saved = 0.0;
            for r in 0..j {
                let den = right[r + 1] + left[j - r];
                let q = if den > 0.0 { b[r] / den } else { 0.0 };
                b[r] = saved + right[r + 1] * q;
                saved = left[j - r] * q;
            }
            b[j] = saved;
        }
        let mut d = [0.0; DEG];
        let base = s - p;
        let scale = |i: usize| {
            // Basis function of degree p-1 number i over its support.
            let den = k[i + p] - k[i];
            if den > 0.0 { p as f64 / den } else { 0.0 }
        };
        for r in 0..=p {
            let a = if r > 0 {
                low[r - 1] * scale(base + r)
            } else {
                0.0
            };
            let c = if r < p {
                low[r] * scale(base + r + 1)
            } else {
                0.0
            };
            d[r] = a - c;
        }
        (base, b, d)
    }
}

#[derive(Clone, Debug)]
pub struct Spline {
    pub k: Knots,
    /// Control points times weight, and the weight.
    pub p: Vec<(DVec3, f64)>,
    closed: bool,
}

impl Spline {
    fn new(k: Knots, p: Vec<(DVec3, f64)>) -> Spline {
        let mut s = Spline {
            k,
            p,
            closed: false,
        };
        let (a, b) = (s.at(s.k.lo()), s.at(s.k.hi()));
        let size =
            s.p.iter()
                .map(|(q, w)| (*q / *w).distance(a))
                .fold(0.0, f64::max);
        s.closed = a.distance(b) <= 1e-6 * size + 1e-9;
        s
    }

    fn at_d(&self, t: f64) -> (DVec3, DVec3) {
        let (i0, b, d) = self.k.basis(t);
        let (mut p, mut w) = (DVec3::ZERO, 0.0);
        let (mut dp, mut dw) = (DVec3::ZERO, 0.0);
        for j in 0..=self.k.deg {
            let (q, qw) = self.p[i0 + j];
            p += b[j] * q;
            w += b[j] * qw;
            dp += d[j] * q;
            dw += d[j] * qw;
        }
        let x = p / w;
        (x, (dp - dw * x) / w)
    }

    fn at(&self, t: f64) -> DVec3 {
        self.at_d(t).0
    }
}

#[derive(Clone, Debug)]
pub enum Curve {
    Line {
        p: DVec3,
        d: DVec3,
    },
    Ellipse {
        f: Frame,
        a: f64,
        b: f64,
    },
    /// `f` with `a` (and `b`): x = a·cosh t, y = b·sinh t.
    Hyperbola {
        f: Frame,
        a: f64,
        b: f64,
    },
    /// x = a·t², y = 2a·t.
    Parabola {
        f: Frame,
        a: f64,
    },
    Spline(Box<Spline>),
    /// Straight pieces; the parameter counts the points.
    Poly(Vec<DVec3>),
}

/// The curve of an entity, and whether it runs against its basis curve.
pub fn curve(f: &File, id: u32, u: Units) -> Option<(Curve, bool)> {
    curve_at(f, id, u, 0)
}

fn curve_at(f: &File, id: u32, u: Units, depth: usize) -> Option<(Curve, bool)> {
    if depth > 8 {
        return None;
    }
    let e = f.ent(id)?;
    let (name, a) = e.first();
    let c = match name {
        "LINE" => {
            let p = point(f, a.get(1)?.id()?, u.mm)?;
            let v = f.ent(a.get(2)?.id()?)?;
            Curve::Line {
                p,
                d: direction(f, v.part("VECTOR")?.get(1)?.id()?)?,
            }
        }
        "CIRCLE" => {
            let r = a.get(2)?.num()? * u.mm;
            Curve::Ellipse {
                f: frame(f, a.get(1)?.id()?, u)?,
                a: r,
                b: r,
            }
        }
        "ELLIPSE" => Curve::Ellipse {
            f: frame(f, a.get(1)?.id()?, u)?,
            a: a.get(2)?.num()? * u.mm,
            b: a.get(3)?.num()? * u.mm,
        },
        "HYPERBOLA" => Curve::Hyperbola {
            f: frame(f, a.get(1)?.id()?, u)?,
            a: a.get(2)?.num()? * u.mm,
            b: a.get(3)?.num()? * u.mm,
        },
        "PARABOLA" => Curve::Parabola {
            f: frame(f, a.get(1)?.id()?, u)?,
            a: a.get(2)?.num()? * u.mm,
        },
        "TRIMMED_CURVE" => {
            let (c, back) = curve_at(f, a.get(1)?.id()?, u, depth + 1)?;
            return Some((c, back == a.get(4)?.yes()));
        }
        "SURFACE_CURVE" | "SEAM_CURVE" | "INTERSECTION_CURVE" | "BOUNDED_SURFACE_CURVE" => {
            return curve_at(f, a.get(1)?.id()?, u, depth + 1);
        }
        "POLYLINE" => Curve::Poly(
            a.get(1)?
                .ids()
                .map(|i| point(f, i, u.mm))
                .collect::<Option<_>>()?,
        ),
        _ => Curve::Spline(Box::new(spline(f, &e, u)?)),
    };
    let ok = match &c {
        Curve::Ellipse { a, b, .. } | Curve::Hyperbola { a, b, .. } => *a > 0.0 && *b > 0.0,
        Curve::Parabola { a, .. } => *a > 0.0,
        Curve::Poly(p) => p.len() > 1,
        _ => true,
    };
    ok.then_some((c, false))
}

/// The knot-less spline types.
const KINDS: [&str; 3] = ["BEZIER", "QUASI_UNIFORM", "UNIFORM"];

pub fn implied_kind(e: &super::parse::Ent, what: &str) -> Option<&'static str> {
    KINDS.into_iter().find(|k| e.has(&format!("{k}_{what}")))
}

fn spline(f: &File, e: &super::parse::Ent, u: Units) -> Option<Spline> {
    // Simple entity: a name, then everything; complex: everything split over its parts.
    let kn = e.part("B_SPLINE_CURVE_WITH_KNOTS");
    let (deg, pts, tail): (f64, Vec<u32>, Option<Vec<V>>) =
        if let Some(b) = e.part("B_SPLINE_CURVE") {
            (
                b.first()?.num()?,
                b.get(1)?.ids().collect(),
                kn.map(<[V]>::to_vec),
            )
        } else {
            let a = e.first().1;
            (
                a.get(1)?.num()?,
                a.get(2)?.ids().collect(),
                kn.and_then(|k| k.get(6..)).map(<[V]>::to_vec),
            )
        };
    let (deg, n) = (deg as usize, pts.len());
    let k = match &tail {
        Some(t) => Knots::new(deg, n, &t.first()?.nums(), &t.get(1)?.nums())?,
        None => Knots::implied(implied_kind(e, "CURVE")?, deg, n)?,
    };
    let w = e
        .part("RATIONAL_B_SPLINE_CURVE")
        .and_then(|a| a.last())
        .map(V::nums);
    let p = pts
        .iter()
        .enumerate()
        .map(|(i, &id)| {
            let w = w.as_ref().map_or(Some(1.0), |w| w.get(i).copied())?;
            (w > 0.0).then_some(())?;
            Some((point(f, id, u.mm)? * w, w))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Spline::new(k, p))
}

impl Curve {
    pub fn at(&self, t: f64) -> DVec3 {
        match self {
            Curve::Line { p, d } => *p + t * *d,
            Curve::Ellipse { f, a, b } => {
                let (s, c) = t.sin_cos();
                f.o + a * c * f.x + b * s * f.y
            }
            Curve::Hyperbola { f, a, b } => f.o + a * t.cosh() * f.x + b * t.sinh() * f.y,
            Curve::Parabola { f, a } => f.o + a * t * t * f.x + 2.0 * a * t * f.y,
            Curve::Spline(s) => s.at(self.wrap(t)),
            Curve::Poly(p) => {
                let i = (t.max(0.0) as usize).min(p.len() - 2);
                p[i].lerp(p[i + 1], t - i as f64)
            }
        }
    }

    pub fn tangent(&self, t: f64) -> DVec3 {
        match self {
            Curve::Line { d, .. } => *d,
            Curve::Ellipse { f, a, b } => {
                let (s, c) = t.sin_cos();
                -a * s * f.x + b * c * f.y
            }
            Curve::Hyperbola { f, a, b } => a * t.sinh() * f.x + b * t.cosh() * f.y,
            Curve::Parabola { f, a } => 2.0 * a * t * f.x + 2.0 * a * f.y,
            Curve::Spline(s) => s.at_d(self.wrap(t)).1,
            Curve::Poly(p) => {
                let i = (t.max(0.0) as usize).min(p.len() - 2);
                p[i + 1] - p[i]
            }
        }
    }

    /// Parameter of a closed spline brought back into its domain.
    fn wrap(&self, t: f64) -> f64 {
        match self {
            Curve::Spline(s) if s.closed => {
                let (a, b) = (s.k.lo(), s.k.hi());
                if (a..=b).contains(&t) {
                    t
                } else {
                    a + (t - a).rem_euclid(b - a)
                }
            }
            _ => t,
        }
    }

    /// Where the parameter may go; none for the unbounded curves.
    pub fn domain(&self) -> Option<(f64, f64)> {
        match self {
            Curve::Spline(s) => Some((s.k.lo(), s.k.hi())),
            Curve::Poly(p) => Some((0.0, (p.len() - 1) as f64)),
            _ => None,
        }
    }

    /// Length of one round in the parameter, for closed curves.
    pub fn period(&self) -> Option<f64> {
        match self {
            Curve::Ellipse { .. } => Some(TAU),
            Curve::Spline(s) if s.closed => Some(s.k.hi() - s.k.lo()),
            Curve::Poly(p) if p.first() == p.last() => Some((p.len() - 1) as f64),
            _ => None,
        }
    }

    /// Parameter at which `map` of the curve comes nearest to `to`, from `hint` if that leads
    /// there, else from the best of many places.
    pub fn nearest(&self, map: &dyn Fn(DVec3) -> DVec3, to: DVec3, hint: Option<f64>) -> f64 {
        let dist = |t: f64| map(self.at(t)).distance(to);
        let polish = |mut t: f64| {
            let mut best = (dist(t), t);
            for _ in 0..20 {
                let (p, d) = (self.at(t), self.tangent(t));
                let q = map(p);
                // The map is applied to a small step along the tangent.
                let h = 1e-4 / d.length().max(1e-12);
                let dq = (map(p + d * h) - q) / h;
                let den = dq.length_squared();
                if den < 1e-24 {
                    break;
                }
                let step = (to - q).dot(dq) / den;
                let mut n = t + step;
                if let (Some((a, b)), None) = (self.domain(), self.period()) {
                    n = n.clamp(a, b);
                }
                let e = dist(n);
                if e < best.0 {
                    best = (e, n);
                }
                if (n - t).abs() < 1e-13 * (1.0 + t.abs()) {
                    break;
                }
                t = n;
            }
            best
        };
        if let Some(h) = hint {
            let (e, t) = polish(h);
            if e < 1e-5 {
                return t;
            }
        }
        let seeds: Vec<f64> = match self {
            Curve::Line { .. } => vec![0.0],
            Curve::Ellipse { .. } => (0..16).map(|i| f64::from(i) * TAU / 16.0).collect(),
            Curve::Hyperbola { .. } | Curve::Parabola { .. } => {
                (-8..=8).map(|i| f64::from(i) * 0.5).collect()
            }
            Curve::Spline(s) => {
                let b = s.k.breaks();
                let m = (s.k.deg + 1).max(64 / b.len());
                b.windows(2)
                    .flat_map(|w| (0..m).map(move |i| w[0] + (w[1] - w[0]) * i as f64 / m as f64))
                    .chain([s.k.hi()])
                    .collect()
            }
            Curve::Poly(p) => (0..2 * p.len() - 1).map(|i| i as f64 / 2.0).collect(),
        };
        let mut s: Vec<(f64, f64)> = seeds.into_iter().map(|t| (dist(t), t)).collect();
        s.sort_by(|a, b| a.0.total_cmp(&b.0));
        s.iter()
            .take(4)
            .map(|&(_, t)| polish(t))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map_or(0.0, |(_, t)| t)
    }

    /// Parameter of a point on the curve.
    pub fn param(&self, p: DVec3) -> f64 {
        match self {
            Curve::Line { p: o, d } => (p - *o).dot(*d),
            Curve::Ellipse { f, a, b } => {
                let l = f.local(p);
                (l.y / b).atan2(l.x / a)
            }
            Curve::Hyperbola { f, b, .. } => (f.local(p).y / b).asinh(),
            Curve::Parabola { f, a } => f.local(p).y / (2.0 * a),
            Curve::Spline(s) => {
                // Mostly an end of the curve.
                let (a, b) = (s.k.lo(), s.k.hi());
                let near = 1e-6;
                if self.at(a).distance(p) < near {
                    a
                } else if self.at(b).distance(p) < near {
                    b
                } else {
                    self.nearest(&|q| q, p, None)
                }
            }
            Curve::Poly(_) => self.nearest(&|q| q, p, None),
        }
    }

    /// Points along the curve from `a` to `b` (exactly these at the ends), running with the
    /// parameter or `back` against it. A closed curve from a point to itself goes all round.
    pub fn points(&self, a: DVec3, b: DVec3, back: bool, tol: Tol) -> Vec<DVec3> {
        if matches!(self, Curve::Line { .. }) {
            return vec![a, b];
        }
        let (mut t0, mut t1) = (self.param(a), self.param(b));
        let whole = a.distance(b) < 1e-9;
        if let Some(p) = self.period() {
            let s = if back { -1.0 } else { 1.0 };
            if whole {
                t1 = t0 + s * p;
            } else {
                let mut d = ((t1 - t0) * s).rem_euclid(p);
                if d < 1e-9 * p {
                    d += p;
                }
                t1 = t0 + s * d;
            }
        } else if let (true, Some((lo, hi))) = (whole, self.domain()) {
            (t0, t1) = if back { (hi, lo) } else { (lo, hi) };
        }
        let mut ts = vec![t0];
        match self {
            Curve::Ellipse { a, b, .. } => {
                let n = ((t1 - t0).abs() / tol.arc(a.max(*b))).ceil().max(1.0) as usize;
                // A whole circle keeps its shape in any case.
                let n = if (t1 - t0).abs() > 1.5 * PI {
                    n.max(12)
                } else {
                    n
                };
                ts.extend((1..=n).map(|i| t0 + (t1 - t0) * i as f64 / n as f64));
            }
            _ => {
                let mut stops: Vec<f64> = match self {
                    Curve::Spline(s) => {
                        let per = self.period().unwrap_or(0.0);
                        let (lo, hi) = (t0.min(t1), t0.max(t1));
                        let mut v: Vec<f64> =
                            s.k.breaks()
                                .into_iter()
                                .flat_map(|b| [b - per, b, b + per])
                                .filter(|&b| b > lo && b < hi)
                                .collect();
                        v.sort_by(f64::total_cmp);
                        v.dedup();
                        v
                    }
                    Curve::Poly(p) => (0..p.len())
                        .map(|i| i as f64)
                        .filter(|&t| t > t0.min(t1) && t < t0.max(t1))
                        .collect(),
                    _ => Vec::new(),
                };
                if t1 < t0 {
                    stops.reverse();
                }
                stops.push(t1);
                let mut s = t0;
                for e in stops {
                    self.split(s, e, tol, 0, &mut ts);
                    ts.push(e);
                    s = e;
                }
                self.thin(&mut ts, tol);
            }
        }
        let n = ts.len();
        let mut out: Vec<DVec3> = Vec::with_capacity(n);
        out.push(a);
        out.extend(ts[1..n - 1].iter().map(|&t| self.at(t)));
        out.push(b);
        out.dedup();
        if out.len() < 2 {
            out.push(b);
        }
        out
    }

    /// Whether the chord between two parameters stands for the curve between them.
    fn straight(&self, a: f64, b: f64, tol: Tol) -> bool {
        let (p, q) = (self.at(a), self.at(b));
        let off = |x: DVec3| {
            let d = q - p;
            let l = d.length_squared();
            if l < 1e-24 {
                x.distance(p)
            } else {
                let t = ((x - p).dot(d) / l).clamp(0.0, 1.0);
                x.distance(p + d * t)
            }
        };
        let turn = self.tangent(a).angle_between(self.tangent(b));
        (turn.is_nan() || turn <= tol.angle || p.distance(q) < tol.dist)
            && [0.5, 0.21, 0.77]
                .iter()
                .all(|&k| off(self.at(a + (b - a) * k)) <= tol.dist)
    }

    fn split(&self, a: f64, b: f64, tol: Tol, depth: usize, out: &mut Vec<f64>) {
        if depth >= 12 || self.straight(a, b, tol) {
            return;
        }
        let m = (a + b) / 2.0;
        self.split(a, m, tol, depth + 1, out);
        out.push(m);
        self.split(m, b, tol, depth + 1, out);
    }

    /// Splines often have far more spans than their shape needs: leaves out the points
    /// without which the chords still stand for the curve.
    fn thin(&self, ts: &mut Vec<f64>, tol: Tol) {
        if ts.len() < 3 || matches!(self, Curve::Poly(_)) {
            return;
        }
        let mut keep = vec![ts[0]];
        let mut i = 0;
        while i + 1 < ts.len() {
            let mut j = i + 1;
            while j + 1 < ts.len()
                && self.straight(ts[i], ts[j + 1], tol)
                // The points between are on the chord as well.
                && ts[i + 1..=j].iter().all(|&t| {
                    let (p, q, x) = (self.at(ts[i]), self.at(ts[j + 1]), self.at(t));
                    let d = (q - p).normalize_or_zero();
                    ((x - p) - d * (x - p).dot(d)).length() <= tol.dist
                })
            {
                j += 1;
            }
            keep.push(ts[j]);
            i = j;
        }
        *ts = keep;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOL: Tol = Tol {
        dist: 0.01,
        angle: 0.3,
    };

    /// A quarter circle of radius 10 as a rational quadratic.
    fn quarter() -> Curve {
        let w = 0.5f64.sqrt();
        let k = Knots::new(2, 3, &[3.0, 3.0], &[0.0, 1.0]).unwrap();
        let p = [(10., 0., 1.0), (10., 10., w), (0., 10., 1.0)]
            .map(|(x, y, w)| (DVec3::new(x, y, 0.0) * w, w));
        Curve::Spline(Box::new(Spline::new(k, p.to_vec())))
    }

    #[test]
    fn rational_spline_is_a_circle() {
        let c = quarter();
        for i in 0..=10 {
            let t = f64::from(i) / 10.0;
            assert!((c.at(t).length() - 10.0).abs() < 1e-12);
            let h = 1e-6;
            let d = (c.at((t + h).min(1.0)) - c.at((t - h).max(0.0)))
                / ((t + h).min(1.0) - (t - h).max(0.0));
            assert!((c.tangent(t) - d).length() < 1e-3, "{t}");
        }
        let t = c.param(c.at(0.37));
        assert!((t - 0.37).abs() < 1e-6, "{t}");
        let p = c.points(c.at(0.0), c.at(1.0), false, TOL);
        assert!(p.len() > 5 && p.len() < 40, "{}", p.len());
        for w in p.windows(2) {
            assert!(10.0 - ((w[0] + w[1]) / 2.0).length() < 0.011);
        }
    }

    #[test]
    fn arcs_go_the_right_way() {
        let f = Frame {
            o: DVec3::ZERO,
            x: DVec3::X,
            y: DVec3::Y,
            z: DVec3::Z,
        };
        let c = Curve::Ellipse { f, a: 5.0, b: 5.0 };
        let (a, b) = (DVec3::X * 5.0, DVec3::Y * 5.0);
        let short = c.points(a, b, false, TOL);
        let long = c.points(a, b, true, TOL);
        assert!(long.len() > 2 * short.len());
        assert!(long.iter().any(|p| p.x < -4.9) && short.iter().all(|p| p.x > -0.1));
        let round = c.points(a, a, false, TOL);
        assert_eq!((round[0], *round.last().unwrap()), (a, a));
        assert!(round.len() > 12);
    }
}
