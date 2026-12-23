//! The surfaces of STEP faces: evaluation, normals, and the parameters of a point.

use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::sync::OnceLock;

use glam::{DVec2, DVec3};

use super::curve::{Curve, Frame, Knots, Units, curve, direction, frame, implied_kind, point};
use super::parse::{Ent, File, V};

#[derive(Debug)]
pub struct Patch {
    ku: Knots,
    kv: Knots,
    /// Control points times weight, and the weight; `kv.n` per value of u.
    p: Vec<(DVec3, f64)>,
    closed: [bool; 2],
    size: f64,
    /// Points spread over the patch, to start the search for a point's parameters from.
    seeds: OnceLock<Vec<(DVec2, DVec3)>>,
}

#[derive(Debug)]
pub enum Surface {
    Plane(Frame),
    Cylinder(Frame, f64),
    /// Radius at the origin, slope of the radius along the axis.
    Cone(Frame, f64, f64),
    Sphere(Frame, f64),
    Torus(Frame, f64, f64),
    Patch(Box<Patch>),
    Extrusion(Curve, DVec3),
    /// Turned round the axis of the frame (u: angle, v: parameter of the curve).
    Revolution(Frame, Curve),
    Offset(Box<Surface>, f64),
}

/// A line of the parameter plane that is one point of the surface (a pole, a cone's tip).
#[derive(Clone, Copy, Debug)]
pub struct Pole {
    /// The parameter that is fixed (0: u, 1: v) and its value.
    pub axis: usize,
    pub at: f64,
    pub p: DVec3,
}

pub fn surface(f: &File, id: u32, u: Units) -> Option<Surface> {
    surface_at(f, id, u, 0)
}

fn surface_at(f: &File, id: u32, u: Units, depth: usize) -> Option<Surface> {
    if depth > 8 {
        return None;
    }
    let e = f.ent(id)?;
    let (name, a) = e.first();
    let fr = || frame(f, a.get(1)?.id()?, u);
    let len = |i: usize| Some(a.get(i)?.num()? * u.mm);
    Some(match name {
        "PLANE" => Surface::Plane(fr()?),
        "CYLINDRICAL_SURFACE" => Surface::Cylinder(fr()?, len(2).filter(|r| *r > 0.0)?),
        "CONICAL_SURFACE" => {
            let slope = (a.get(3)?.num()? * u.rad).tan();
            if slope.abs() < 1e-12 {
                Surface::Cylinder(fr()?, len(2)?)
            } else {
                Surface::Cone(fr()?, len(2)?, slope)
            }
        }
        "SPHERICAL_SURFACE" => Surface::Sphere(fr()?, len(2).filter(|r| *r > 0.0)?),
        "TOROIDAL_SURFACE" | "DEGENERATE_TOROIDAL_SURFACE" => {
            Surface::Torus(fr()?, len(2)?, len(3).filter(|r| *r > 0.0)?)
        }
        "SURFACE_OF_LINEAR_EXTRUSION" => {
            let v = f.ent(a.get(2)?.id()?)?;
            Surface::Extrusion(
                curve(f, a.get(1)?.id()?, u)?.0,
                direction(f, v.part("VECTOR")?.get(1)?.id()?)?,
            )
        }
        "SURFACE_OF_REVOLUTION" => Surface::Revolution(
            frame(f, a.get(2)?.id()?, u)?,
            curve(f, a.get(1)?.id()?, u)?.0,
        ),
        "OFFSET_SURFACE" => Surface::Offset(
            Box::new(surface_at(f, a.get(1)?.id()?, u, depth + 1)?),
            len(2)?,
        ),
        "RECTANGULAR_TRIMMED_SURFACE" | "CURVE_BOUNDED_SURFACE" => {
            return surface_at(f, a.get(1)?.id()?, u, depth + 1);
        }
        _ => Surface::Patch(Box::new(patch(f, &e, u)?)),
    })
}

fn patch(f: &File, e: &Ent, u: Units) -> Option<Patch> {
    let kn = e.part("B_SPLINE_SURFACE_WITH_KNOTS");
    let (a, tail): (&[V], Option<&[V]>) = if let Some(b) = e.part("B_SPLINE_SURFACE") {
        (b, kn)
    } else {
        (e.first().1.get(1..)?, kn.and_then(|k| k.get(8..)))
    };
    let (du, dv) = (a.first()?.num()? as usize, a.get(1)?.num()? as usize);
    let rows = a.get(2)?.list();
    let (nu, nv) = (rows.len(), rows.first()?.list().len());
    let (ku, kv) = match tail {
        Some(t) => (
            Knots::new(du, nu, &t.first()?.nums(), &t.get(2)?.nums())?,
            Knots::new(dv, nv, &t.get(1)?.nums(), &t.get(3)?.nums())?,
        ),
        None => {
            let k = implied_kind(e, "SURFACE")?;
            (Knots::implied(k, du, nu)?, Knots::implied(k, dv, nv)?)
        }
    };
    let w = e
        .part("RATIONAL_B_SPLINE_SURFACE")
        .and_then(|a| a.last())
        .map(V::list);
    let mut p = Vec::with_capacity(nu * nv);
    for (i, r) in rows.iter().enumerate() {
        if r.list().len() != nv {
            return None;
        }
        for (j, q) in r.list().iter().enumerate() {
            let w = match w {
                Some(w) => w.get(i)?.list().get(j)?.num().filter(|w| *w > 0.0)?,
                None => 1.0,
            };
            p.push((point(f, q.id()?, u.mm)? * w, w));
        }
    }
    Some(Patch::new(ku, kv, p))
}

impl Patch {
    fn new(ku: Knots, kv: Knots, p: Vec<(DVec3, f64)>) -> Patch {
        let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for (q, w) in &p {
            lo = lo.min(*q / *w);
            hi = hi.max(*q / *w);
        }
        let mut s = Patch {
            ku,
            kv,
            p,
            closed: [false; 2],
            size: (hi - lo).length(),
            seeds: OnceLock::new(),
        };
        let near = 1e-6 * s.size + 1e-9;
        let (u, v) = ((s.ku.lo(), s.ku.hi()), (s.kv.lo(), s.kv.hi()));
        let along = |f: &dyn Fn(f64) -> f64| (0..=12).all(|i| f(f64::from(i) / 12.0) <= near);
        let cu = along(&|k| {
            let y = v.0 + (v.1 - v.0) * k;
            s.at(u.0, y).distance(s.at(u.1, y))
        });
        let cv = along(&|k| {
            let x = u.0 + (u.1 - u.0) * k;
            s.at(x, v.0).distance(s.at(x, v.1))
        });
        s.closed = [cu, cv];
        s
    }

    fn dom(&self, i: usize) -> (f64, f64) {
        let k = if i == 0 { &self.ku } else { &self.kv };
        (k.lo(), k.hi())
    }

    fn wrap(&self, i: usize, t: f64) -> f64 {
        let (a, b) = self.dom(i);
        if (a..=b).contains(&t) {
            t
        } else if self.closed[i] {
            a + (t - a).rem_euclid(b - a)
        } else {
            t.clamp(a, b)
        }
    }

    fn at_d(&self, u: f64, v: f64) -> (DVec3, DVec3, DVec3) {
        let (i0, bu, du) = self.ku.basis(self.wrap(0, u));
        let (j0, bv, dv) = self.kv.basis(self.wrap(1, v));
        let (mut s, mut su, mut sv) = (DVec3::ZERO, DVec3::ZERO, DVec3::ZERO);
        let (mut w, mut wu, mut wv) = (0.0, 0.0, 0.0);
        for i in 0..=self.ku.deg {
            let row = &self.p[(i0 + i) * self.kv.n + j0..][..=self.kv.deg];
            let (mut q, mut qv, mut r, mut rv) = (DVec3::ZERO, DVec3::ZERO, 0.0, 0.0);
            for (j, (p, pw)) in row.iter().enumerate() {
                q += bv[j] * *p;
                r += bv[j] * pw;
                qv += dv[j] * *p;
                rv += dv[j] * pw;
            }
            s += bu[i] * q;
            w += bu[i] * r;
            su += du[i] * q;
            wu += du[i] * r;
            sv += bu[i] * qv;
            wv += bu[i] * rv;
        }
        let x = s / w;
        (x, (su - wu * x) / w, (sv - wv * x) / w)
    }

    fn at(&self, u: f64, v: f64) -> DVec3 {
        self.at_d(u, v).0
    }

    fn seeds(&self) -> &[(DVec2, DVec3)] {
        self.seeds.get_or_init(|| {
            let line = |k: &Knots| {
                let b = k.breaks();
                let m = (k.deg + 1).min(4).max(12 / b.len());
                b.windows(2)
                    .flat_map(|w| (0..m).map(move |i| w[0] + (w[1] - w[0]) * i as f64 / m as f64))
                    .chain([k.hi()])
                    .collect::<Vec<f64>>()
            };
            let (us, vs) = (line(&self.ku), line(&self.kv));
            us.iter()
                .flat_map(|&u| vs.iter().map(move |&v| DVec2::new(u, v)))
                .map(|q| (q, self.at(q.x, q.y)))
                .collect()
        })
    }
}

impl Surface {
    /// Point and derivatives along u and v.
    pub fn at_d(&self, u: f64, v: f64) -> (DVec3, DVec3, DVec3) {
        let (s, c) = u.sin_cos();
        match self {
            Surface::Plane(f) => (f.o + u * f.x + v * f.y, f.x, f.y),
            Surface::Cylinder(f, r) => {
                let e = c * f.x + s * f.y;
                (f.o + *r * e + v * f.z, *r * (c * f.y - s * f.x), f.z)
            }
            Surface::Cone(f, r, k) => {
                let e = c * f.x + s * f.y;
                let q = r + v * k;
                (f.o + q * e + v * f.z, q * (c * f.y - s * f.x), *k * e + f.z)
            }
            Surface::Sphere(f, r) => {
                let (sv, cv) = v.sin_cos();
                let e = c * f.x + s * f.y;
                (
                    f.o + *r * (cv * e + sv * f.z),
                    r * cv * (c * f.y - s * f.x),
                    *r * (cv * f.z - sv * e),
                )
            }
            Surface::Torus(f, big, r) => {
                let (sv, cv) = v.sin_cos();
                let e = c * f.x + s * f.y;
                let q = big + r * cv;
                (
                    f.o + q * e + r * sv * f.z,
                    q * (c * f.y - s * f.x),
                    *r * (cv * f.z - sv * e),
                )
            }
            Surface::Patch(p) => p.at_d(u, v),
            Surface::Extrusion(cv, d) => (cv.at(u) + v * *d, cv.tangent(u), *d),
            Surface::Revolution(f, cv) => {
                let turn = |q: DVec3| {
                    let q = DVec3::new(c * q.x - s * q.y, s * q.x + c * q.y, q.z);
                    q.x * f.x + q.y * f.y + q.z * f.z
                };
                let l = f.local(cv.at(v));
                let t = cv.tangent(v);
                let t = DVec3::new(t.dot(f.x), t.dot(f.y), t.dot(f.z));
                (f.o + turn(l), turn(DVec3::new(-l.y, l.x, 0.0)), turn(t))
            }
            Surface::Offset(b, d) => {
                let at = |u: f64, v: f64| b.at(u, v) + *d * b.normal(u, v);
                let (_, su, sv) = b.at_d(u, v);
                let (hu, hv) = (1e-4 / su.length().max(1e-6), 1e-4 / sv.length().max(1e-6));
                (
                    at(u, v),
                    (at(u + hu, v) - at(u - hu, v)) / (2.0 * hu),
                    (at(u, v + hv) - at(u, v - hv)) / (2.0 * hv),
                )
            }
        }
    }

    pub fn at(&self, u: f64, v: f64) -> DVec3 {
        self.at_d(u, v).0
    }

    /// Unit normal, su × sv; next to a pole that of the surface around it.
    pub fn normal(&self, u: f64, v: f64) -> DVec3 {
        let n = |u: f64, v: f64| {
            let (_, a, b) = self.at_d(u, v);
            let c = a.cross(b);
            (c.length() > 1e-7 * a.length() * b.length() && c.length() > 1e-14)
                .then(|| c.normalize())
        };
        if let Some(x) = n(u, v) {
            return x;
        }
        match self {
            Surface::Sphere(f, _) => return (self.at(u, v) - f.o).normalize_or_zero(),
            Surface::Cone(f, r, k) => {
                // On the tip: as just beside it, on the side the face is on.
                let e = u.cos() * f.x + u.sin() * f.y;
                let s = if *r < 0.0 { -1.0 } else { 1.0 };
                return (s * (e - *k * f.z)).normalize();
            }
            _ => {}
        }
        let (du, dv) = match self {
            Surface::Patch(p) => {
                let (a, b) = (p.dom(0), p.dom(1));
                ((a.1 - a.0) * 1e-3, (b.1 - b.0) * 1e-3)
            }
            _ => (1e-3, 1e-3),
        };
        [
            (0., 1.),
            (0., -1.),
            (1., 0.),
            (-1., 0.),
            (1., 1.),
            (-1., -1.),
        ]
        .iter()
        .find_map(|&(a, b)| n(u + a * du, v + b * dv))
        .unwrap_or(DVec3::Z)
    }

    /// Length of a full round in u and v, where the surface closes on itself.
    pub fn period(&self) -> [Option<f64>; 2] {
        match self {
            Surface::Plane(_) => [None; 2],
            Surface::Cylinder(..) | Surface::Cone(..) | Surface::Sphere(..) => [Some(TAU), None],
            Surface::Torus(..) => [Some(TAU), Some(TAU)],
            Surface::Patch(p) => [0, 1].map(|i| {
                let (a, b) = p.dom(i);
                p.closed[i].then_some(b - a)
            }),
            Surface::Extrusion(c, _) => [c.period(), None],
            Surface::Revolution(_, c) => [Some(TAU), c.period()],
            Surface::Offset(b, _) => b.period(),
        }
    }

    pub fn poles(&self) -> Vec<Pole> {
        let v = |at: f64, p: DVec3| Pole { axis: 1, at, p };
        match self {
            Surface::Cone(f, r, k) => vec![v(-r / k, f.o - r / k * f.z)],
            Surface::Sphere(f, r) => {
                vec![v(FRAC_PI_2, f.o + *r * f.z), v(-FRAC_PI_2, f.o - *r * f.z)]
            }
            Surface::Torus(f, big, r) if big <= r => {
                let a = (-big / r).acos();
                vec![
                    v(a, f.o + r * a.sin() * f.z),
                    v(-a, f.o - r * a.sin() * f.z),
                ]
            }
            Surface::Patch(p) => {
                let near = 1e-6 * p.size + 1e-9;
                let mut out = Vec::new();
                for axis in 0..2 {
                    let (a, b) = p.dom(axis);
                    let (c, d) = p.dom(1 - axis);
                    for at in [a, b] {
                        let q = |k: i32| {
                            let t = c + (d - c) * f64::from(k) / 12.0;
                            if axis == 0 { p.at(at, t) } else { p.at(t, at) }
                        };
                        let first = q(0);
                        if (1..=12).all(|k| q(k).distance(first) <= near) {
                            out.push(Pole { axis, at, p: first });
                        }
                    }
                }
                out
            }
            Surface::Revolution(f, c) => {
                let mut out = Vec::new();
                let on_axis = |p: DVec3| {
                    let l = f.local(p);
                    l.x.hypot(l.y) < 1e-6
                };
                if let Curve::Line { p, d } = c {
                    let (l, e) = (f.local(*p), DVec3::new(d.dot(f.x), d.dot(f.y), 0.0));
                    if e.length() > 1e-9 {
                        let t = -(l.x * e.x + l.y * e.y) / e.length_squared();
                        if on_axis(c.at(t)) {
                            out.push(v(t, c.at(t)));
                        }
                    }
                } else if let Curve::Ellipse { .. } = c {
                    // Where the arc meets the axis (a ball turned from a half circle).
                    let far = |t: f64| {
                        let l = f.local(c.at(t));
                        l.x.hypot(l.y)
                    };
                    for i in 0..64 {
                        let (a, b) = (f64::from(i) * TAU / 64.0, f64::from(i + 1) * TAU / 64.0);
                        let (mut lo, mut hi) = (a - TAU / 64.0, b);
                        if far(a) <= far(lo) && far(a) <= far(hi) {
                            for _ in 0..80 {
                                let (x, y) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
                                if far(x) < far(y) { hi = y } else { lo = x }
                            }
                            let t = (lo + hi) / 2.0;
                            if far(t) < 1e-6 {
                                out.push(v(t, c.at(t)));
                            }
                        }
                    }
                } else if let Some((a, b)) = c.domain() {
                    out.extend(
                        [a, b]
                            .into_iter()
                            .filter(|&t| on_axis(c.at(t)))
                            .map(|t| v(t, c.at(t))),
                    );
                }
                out
            }
            Surface::Offset(b, d) => {
                let mut out = b.poles();
                for p in &mut out {
                    let q = if p.axis == 1 {
                        (0.0, p.at)
                    } else {
                        (p.at, 0.0)
                    };
                    p.p += *d * b.normal(q.0, q.1);
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// Parameters of a point on the surface; `hint`: those of a point close by.
    pub fn uv(&self, p: DVec3, hint: Option<DVec2>) -> DVec2 {
        match self {
            Surface::Plane(f) => f.local(p).truncate(),
            Surface::Cylinder(f, _) => {
                let l = f.local(p);
                DVec2::new(l.y.atan2(l.x), l.z)
            }
            Surface::Cone(f, r, k) => {
                let l = f.local(p);
                // Beyond the tip the radius is negative and the angle turns round.
                let u = l.y.atan2(l.x);
                let u = if r + l.z * k < 0.0 { u + PI } else { u };
                DVec2::new(u, l.z)
            }
            Surface::Sphere(f, _) => {
                let l = f.local(p);
                DVec2::new(l.y.atan2(l.x), l.z.atan2(l.x.hypot(l.y)))
            }
            Surface::Torus(f, big, _) => {
                let l = f.local(p);
                DVec2::new(l.y.atan2(l.x), l.z.atan2(l.x.hypot(l.y) - big))
            }
            Surface::Extrusion(c, d) => {
                let flat = |q: DVec3| q - *d * q.dot(*d);
                let u = c.nearest(&flat, flat(p), hint.map(|h| h.x));
                DVec2::new(u, (p - c.at(u)).dot(*d))
            }
            Surface::Revolution(f, c) => {
                let flat = |q: DVec3| {
                    let l = f.local(q);
                    DVec3::new(l.x.hypot(l.y), l.z, 0.0)
                };
                let v = c.nearest(&flat, flat(p), hint.map(|h| h.y));
                let (a, b) = (f.local(p), f.local(c.at(v)));
                DVec2::new(a.y.atan2(a.x) - b.y.atan2(b.x), v)
            }
            Surface::Patch(s) => {
                let polish = |q: DVec2| self.polish(p, q, Some(s));
                let good = 1e-6 * s.size + 1e-7;
                if let Some(h) = hint {
                    let (e, q) = polish(h);
                    if e < good {
                        return q;
                    }
                }
                let mut near: Vec<(f64, DVec2)> = s
                    .seeds()
                    .iter()
                    .map(|(q, x)| (x.distance_squared(p), *q))
                    .collect();
                let k = 6.min(near.len());
                near.select_nth_unstable_by(k - 1, |a, b| a.0.total_cmp(&b.0));
                near.truncate(k);
                near.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut best = (f64::MAX, DVec2::ZERO);
                for (_, q) in near.into_iter().chain(hint.map(|h| (0.0, h))) {
                    let r = polish(q);
                    if r.0 < best.0 {
                        best = r;
                    }
                    if best.0 < good {
                        break;
                    }
                }
                best.1
            }
            Surface::Offset(b, d) => {
                let mut q = hint.unwrap_or_else(|| b.uv(p, None));
                for _ in 0..3 {
                    q = b.uv(p - *d * b.normal(q.x, q.y), Some(q));
                }
                let patch = match &**b {
                    Surface::Patch(s) => Some(&**s),
                    _ => None,
                };
                self.polish(p, q, patch).1
            }
        }
    }

    /// Gauss-Newton towards the point of the surface nearest to `p`: distance and parameters.
    fn polish(&self, p: DVec3, mut q: DVec2, dom: Option<&Patch>) -> (f64, DVec2) {
        let mut best = (f64::MAX, q);
        for _ in 0..30 {
            let (x, a, b) = self.at_d(q.x, q.y);
            let r = p - x;
            let e = r.length();
            if e < best.0 {
                best = (e, q);
            }
            let (aa, ab, bb) = (a.dot(a), a.dot(b), b.dot(b));
            let (ra, rb) = (r.dot(a), r.dot(b));
            let damp = 1e-12 * (aa + bb) + 1e-30;
            let det = (aa + damp) * (bb + damp) - ab * ab;
            if det <= 0.0 {
                break;
            }
            let mut step = DVec2::new(
                (ra * (bb + damp) - rb * ab) / det,
                (rb * (aa + damp) - ra * ab) / det,
            );
            if let Some(s) = dom {
                for i in 0..2 {
                    let (lo, hi) = s.dom(i);
                    let m = 0.25 * (hi - lo);
                    step[i] = step[i].clamp(-m, m);
                }
            }
            let mut n = q + step;
            if let Some(s) = dom {
                for i in 0..2 {
                    if !s.closed[i] {
                        let (lo, hi) = s.dom(i);
                        n[i] = n[i].clamp(lo, hi);
                    }
                }
            }
            if (a * (n.x - q.x)).length() + (b * (n.y - q.y)).length() < 1e-11 {
                break;
            }
            q = n;
        }
        best
    }

    /// The whole parameter range of a surface closed all round (ball, ring), from `u0`, `v0`.
    pub fn whole(&self, u0: f64, v0: f64) -> Option<(DVec2, DVec2)> {
        let (a, b) = (DVec2::new(u0, v0), DVec2::new(u0 + TAU, v0 + TAU));
        match self {
            Surface::Sphere(..) => Some((DVec2::new(u0, -FRAC_PI_2), DVec2::new(b.x, FRAC_PI_2))),
            Surface::Torus(_, big, r) if big <= r => {
                let v = (-big / r).acos();
                Some((DVec2::new(u0, -v), DVec2::new(b.x, v)))
            }
            Surface::Torus(..) => Some((a, b)),
            Surface::Patch(p) => {
                let poles = self.poles();
                let mut lo = a;
                let mut hi = b;
                for i in 0..2 {
                    let (x, y) = p.dom(i);
                    if p.closed[i] {
                        hi[i] = lo[i] + (y - x);
                    } else if [x, y]
                        .iter()
                        .all(|&t| poles.iter().any(|q| q.axis == i && q.at == t))
                    {
                        (lo[i], hi[i]) = (x, y);
                    } else {
                        return None;
                    }
                }
                Some((lo, hi))
            }
            Surface::Revolution(_, c) => {
                let mut v: Vec<f64> = self.poles().iter().map(|p| p.at).collect();
                v.sort_by(f64::total_cmp);
                match (&v[..], c.period()) {
                    ([x, .., y], None) => Some((DVec2::new(u0, *x), DVec2::new(b.x, *y))),
                    ([], Some(p)) => Some((a, DVec2::new(b.x, v0 + p))),
                    _ => None,
                }
            }
            Surface::Offset(b, _) => b.whole(u0, v0),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fr() -> Frame {
        let z = DVec3::new(1.0, 2.0, 3.0).normalize();
        let x = (DVec3::X - z * z.x).normalize();
        Frame {
            o: DVec3::new(4.0, -2.0, 1.0),
            x,
            y: z.cross(x),
            z,
        }
    }

    /// Every surface: the parameters of a point give the point back, and the derivatives
    /// are those of the surface.
    #[test]
    fn there_and_back() {
        let arc = Curve::Ellipse {
            f: Frame {
                o: fr().o + 10.0 * fr().x,
                x: fr().x,
                y: fr().z,
                z: -fr().y,
            },
            a: 3.0,
            b: 3.0,
        };
        let k = |d: usize| Knots::implied("QUASI_UNIFORM", d, 5).unwrap();
        let pts = (0..25)
            .map(|i| {
                let (x, y) = (f64::from(i / 5) * 5.0, f64::from(i % 5) * 4.0);
                (DVec3::new(x, y, (x * 0.4).sin() * 3.0 + y * y * 0.05), 1.0)
            })
            .collect();
        let patch = || Surface::Patch(Box::new(Patch::new(k(3), k(2), Vec::clone(&pts))));
        let all = [
            Surface::Plane(fr()),
            Surface::Cylinder(fr(), 5.0),
            Surface::Cone(fr(), 5.0, 0.4),
            Surface::Sphere(fr(), 5.0),
            Surface::Torus(fr(), 10.0, 3.0),
            Surface::Extrusion(arc.clone(), fr().y),
            Surface::Revolution(fr(), arc),
            patch(),
            Surface::Offset(Box::new(patch()), 0.5),
        ];
        for s in &all {
            for (u, v) in [(0.3, 0.2), (1.9, 1.1), (0.9, 0.9)] {
                let (p, su, sv) = s.at_d(u, v);
                let q = s.uv(p, None);
                assert!(
                    s.at(q.x, q.y).distance(p) < 1e-5,
                    "{s:?} {u} {v} -> {q} {}",
                    s.at(q.x, q.y).distance(p)
                );
                let h = 1e-6;
                let du = (s.at(u + h, v) - s.at(u - h, v)) / (2.0 * h);
                let dv = (s.at(u, v + h) - s.at(u, v - h)) / (2.0 * h);
                assert!(
                    (du - su).length() < 1e-2 && (dv - sv).length() < 1e-2,
                    "{s:?}"
                );
                assert!((s.normal(u, v).length() - 1.0).abs() < 1e-9);
            }
        }
        // Turning a circle beside the axis makes the ring.
        let (a, b) = (all[4].at(1.0, 0.7), all[6].at(1.0, 0.7));
        assert!(a.distance(b) < 1e-9);
    }
}
