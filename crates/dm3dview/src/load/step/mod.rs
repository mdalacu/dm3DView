//! STEP (ISO 10303-21, AP203/AP214/AP242): the solids and surface models of the file as
//! triangles, with their colours, each part of an assembly in its place, in millimetres.
//!
//! Every edge is turned into points once and both faces that meet there use them, so a closed
//! solid gives a closed mesh.

mod curve;
mod face;
mod parse;
mod surface;

use std::collections::HashMap;
use std::path::Path;

use glam::{DAffine3, DMat3, DVec3};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::model::{Material, Model, Vtx};
use curve::{Tol, Units};
use face::FaceMesh;
use parse::{File, V};

/// Colour of what the file gives none.
const PLAIN: [f32; 4] = [0.72, 0.75, 0.80, 1.0];
/// Copies of parts beyond this are left out.
const MAX_COPIES: usize = 50_000;

type Color = [f32; 4];

/// A solid or a surface model, by its entity number.
struct Body {
    id: u32,
    /// Shells, and whether they are turned inside out (the hollows of a solid).
    shells: Vec<(u32, bool)>,
    units: Units,
}

/// What one body looks like.
#[derive(Default)]
struct Looks {
    /// Its faces, by colour.
    faces: Vec<(Color, Vec<FaceMesh>)>,
    edges: Vec<Vec<DVec3>>,
}

fn list(f: &File, id: u32, i: usize) -> Vec<u32> {
    f.ent(id)
        .and_then(|e| Some(e.first().1.get(i)?.ids().collect()))
        .unwrap_or_default()
}

fn arg(f: &File, id: u32, i: usize) -> Option<u32> {
    f.ent(id)?.first().1.get(i)?.id()
}

/// Size of a unit in millimetres or radians: (is a length, size).
fn unit(f: &File, id: u32, depth: usize) -> Option<(bool, f64)> {
    let e = f.ent(id)?;
    let length = e.has("LENGTH_UNIT");
    if !length && !e.has("PLANE_ANGLE_UNIT") && depth == 0 {
        return None;
    }
    if let Some(a) = e.part("SI_UNIT") {
        let prefix = match a.first()? {
            V::Enum("MILLI") => 1e-3,
            V::Enum("CENTI") => 1e-2,
            V::Enum("DECI") => 0.1,
            V::Enum("MICRO") => 1e-6,
            V::Enum("KILO") => 1e3,
            _ => 1.0,
        };
        let metre = matches!(a.get(1)?, V::Enum("METRE"));
        return Some((length, prefix * if metre { 1000.0 } else { 1.0 }));
    }
    if depth > 4 {
        return None;
    }
    let m = f.ent(e.part("CONVERSION_BASED_UNIT")?.get(1)?.id()?)?;
    let a = m.first().1;
    let (_, base) = unit(f, a.get(1)?.id()?, depth + 1)?;
    Some((length, a.first()?.num()? * base))
}

/// Units of a representation, from its context.
fn units_of(f: &File, rep: u32) -> Units {
    let mut u = Units { mm: 1.0, rad: 1.0 };
    let ctx = f
        .ent(rep)
        .and_then(|e| e.first().1.iter().rev().find_map(V::id))
        .and_then(|c| f.ent(c));
    if let Some(l) = ctx
        .as_ref()
        .and_then(|c| c.part("GLOBAL_UNIT_ASSIGNED_CONTEXT")?.last())
    {
        for (length, k) in l.ids().filter_map(|i| unit(f, i, 0)) {
            if length {
                u.mm = k;
            } else {
                u.rad = k;
            }
        }
    }
    u
}

fn body(f: &File, id: u32, units: Units) -> Option<Body> {
    let e = f.ent(id)?;
    let shells = match e.first().0 {
        "MANIFOLD_SOLID_BREP" | "FACETED_BREP" => vec![(arg(f, id, 1)?, false)],
        "BREP_WITH_VOIDS" => {
            let mut s = vec![(arg(f, id, 1)?, false)];
            for v in list(f, id, 2) {
                let o = f.ent(v)?;
                match o.part("ORIENTED_CLOSED_SHELL") {
                    Some(a) => s.push((a.get(2)?.id()?, !a.get(3)?.yes())),
                    None => s.push((v, false)),
                }
            }
            s
        }
        "SHELL_BASED_SURFACE_MODEL" | "FACE_BASED_SURFACE_MODEL" => {
            list(f, id, 1).into_iter().map(|s| (s, false)).collect()
        }
        _ => return None,
    };
    Some(Body { id, shells, units })
}

/// The first colour a style leads to, and its opacity.
fn style_color(f: &File, style: &V) -> Option<Color> {
    fn go(f: &File, id: u32, depth: usize, alpha: &mut f32) -> Option<[f32; 3]> {
        if depth > 10 {
            return None;
        }
        let e = f.ent(id)?;
        let (name, a) = e.first();
        match name {
            "COLOUR_RGB" => {
                let c = |i: usize| a.get(i).and_then(V::num).unwrap_or(0.8).clamp(0.0, 1.0) as f32;
                return Some([c(1), c(2), c(3)]);
            }
            "DRAUGHTING_PRE_DEFINED_COLOUR" | "PRE_DEFINED_COLOUR" => {
                let V::Str(n) = a.first()? else { return None };
                return Some(match *n {
                    b"red" => [1.0, 0.0, 0.0],
                    b"green" => [0.0, 1.0, 0.0],
                    b"blue" => [0.0, 0.0, 1.0],
                    b"yellow" => [1.0, 1.0, 0.0],
                    b"magenta" => [1.0, 0.0, 1.0],
                    b"cyan" => [0.0, 1.0, 1.0],
                    b"black" => [0.0; 3],
                    b"white" => [1.0; 3],
                    _ => return None,
                });
            }
            "SURFACE_STYLE_TRANSPARENT" => {
                *alpha = 1.0 - a.first()?.num()?.clamp(0.0, 0.95) as f32;
                return None;
            }
            // Colours of lines and points, not of the surface.
            "CURVE_STYLE" | "POINT_STYLE" | "SURFACE_STYLE_BOUNDARY" => return None,
            _ => {}
        }
        let mut found = None;
        for v in a {
            let here = v.id().into_iter().chain(v.ids());
            for i in here {
                let c = go(f, i, depth + 1, alpha);
                found = found.or(c);
            }
        }
        found
    }
    let mut alpha = 1.0;
    let mut c = None;
    for i in style.ids() {
        c = c.or(go(f, i, 0, &mut alpha));
    }
    let [r, g, b] = c?;
    Some([r, g, b, alpha])
}

/// Colour given to a face, a shell or a body.
fn colors(f: &File) -> FxHashMap<u32, Color> {
    let mut out = FxHashMap::default();
    for name in ["STYLED_ITEM", "OVER_RIDING_STYLED_ITEM"] {
        for (_, e) in f.all(&[name]) {
            let a = e.part(name).unwrap_or(&[]);
            // A complex one keeps its name apart.
            let k = usize::from(e.0.len() == 1);
            if let (Some(s), Some(i)) = (a.get(k), a.get(k + 1).and_then(V::id))
                && let Some(c) = style_color(f, s)
            {
                out.insert(i, c);
            }
        }
    }
    out
}

struct FaceDef {
    id: u32,
    surface: u32,
    same: bool,
    /// Edges of each rim, and whether they are walked backwards.
    rims: Vec<Vec<(u32, bool)>>,
    /// Rims given by their corners.
    poly: Vec<Vec<DVec3>>,
}

fn face_def(f: &File, id: u32, turned: bool, u: Units) -> Option<FaceDef> {
    let e = f.ent(id)?;
    if let Some(a) = e.part("ORIENTED_FACE") {
        return face_def(f, a.get(2)?.id()?, turned == a.get(3)?.yes(), u);
    }
    let a = e.first().1;
    let same = a.last()?.yes();
    let mut d = FaceDef {
        id,
        surface: a.get(2)?.id()?,
        same: same != turned,
        rims: Vec::new(),
        poly: Vec::new(),
    };
    for b in a.get(1)?.ids() {
        let b = f.ent(b)?;
        let b = b.first().1;
        let forward = b.get(2)?.yes();
        let l = f.ent(b.get(1)?.id()?)?;
        let (name, la) = l.first();
        match name {
            "EDGE_LOOP" => {
                let mut r = Vec::new();
                for o in la.get(1)?.ids() {
                    let o = f.ent(o)?;
                    let o = o.part("ORIENTED_EDGE")?;
                    r.push((o.get(3)?.id()?, o.get(4)?.yes() != forward));
                }
                if !forward {
                    r.reverse();
                }
                d.rims.push(r);
            }
            "POLY_LOOP" => {
                let mut p: Vec<DVec3> = la
                    .get(1)?
                    .ids()
                    .map(|i| curve::point(f, i, u.mm))
                    .collect::<Option<_>>()?;
                if !forward {
                    p.reverse();
                }
                d.poly.push(p);
            }
            // A single point: the tip of a cone, the pole of a ball.
            _ => {}
        }
    }
    Some(d)
}

/// The points of an edge from its first to its second end.
fn edge(f: &File, id: u32, u: Units, tol: Tol) -> Option<Vec<DVec3>> {
    let e = f.ent(id)?;
    let a = e.part("EDGE_CURVE")?;
    let end = |i: usize| {
        let v = f.ent(a.get(i)?.id()?)?;
        curve::point(f, v.part("VERTEX_POINT")?.get(1)?.id()?, u.mm)
    };
    let (p, q) = (end(1)?, end(2)?);
    let same = a.get(4)?.yes();
    let Some((c, back)) = a.get(3)?.id().and_then(|i| curve::curve(f, i, u)) else {
        return Some(vec![p, q]);
    };
    Some(c.points(p, q, back == same, tol))
}

fn draw_face(
    f: &File,
    d: &FaceDef,
    edges: &FxHashMap<u32, Vec<DVec3>>,
    u: Units,
    tol: Tol,
) -> Option<FaceMesh> {
    let mut loops = d.poly.clone();
    for r in &d.rims {
        let mut l: Vec<DVec3> = Vec::new();
        for (i, back) in r {
            let e = edges.get(i)?;
            // The end of an edge is the start of the next one.
            if *back {
                l.extend(e[1..].iter().rev());
            } else {
                l.extend(&e[..e.len() - 1]);
            }
        }
        l.dedup();
        if l.len() > 1 && l.first() == l.last() {
            l.pop();
        }
        loops.push(l);
    }
    // The triangulation library stops on some broken input: leave out that face only.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        face::mesh(&surface::surface(f, d.surface, u)?, &loops, d.same, tol)
    }))
    .ok()
    .flatten()
}

/// The triangles of a body, and how many of its faces could not be drawn.
fn draw(f: &File, b: &Body, colors: &FxHashMap<u32, Color>, tol: Tol) -> (Looks, usize) {
    let own = colors.get(&b.id).copied();
    let mut faces: Vec<(FaceDef, Color)> = Vec::new();
    let mut failed = 0;
    for &(s, turned) in &b.shells {
        let base = colors.get(&s).copied().or(own).unwrap_or(PLAIN);
        for i in list(f, s, 1) {
            match face_def(f, i, turned, b.units) {
                Some(d) => {
                    let c = colors.get(&d.id).copied().unwrap_or(base);
                    faces.push((d, c));
                }
                None => failed += 1,
            }
        }
    }
    // Edges of faces whose rims cross when drawn as straight pieces are drawn finer.
    let mut fine: FxHashMap<u32, i32> = faces
        .iter()
        .flat_map(|(d, _)| d.rims.iter().flatten().map(|e| (e.0, 0)))
        .collect();
    let mut edges: FxHashMap<u32, Vec<DVec3>> = FxHashMap::default();
    let mut drawn: Vec<Option<FaceMesh>> = Vec::new();
    drawn.resize_with(faces.len(), || None);
    let mut todo: Vec<u32> = fine.keys().copied().collect();
    let mut again: Vec<usize> = (0..faces.len()).collect();
    for round in 0..4 {
        edges.par_extend(todo.par_iter().filter_map(|&i| {
            let k = fine[&i];
            let tol = Tol {
                dist: tol.dist / 4f64.powi(k),
                angle: tol.angle / 2f64.powi(k),
            };
            Some((i, edge(f, i, b.units, tol)?))
        }));
        let new: Vec<(usize, Option<FaceMesh>)> = again
            .par_iter()
            .map(|&i| (i, draw_face(f, &faces[i].0, &edges, b.units, tol)))
            .collect();
        for (i, m) in new {
            drawn[i] = m;
        }
        let rough: FxHashSet<u32> = drawn
            .iter()
            .zip(&faces)
            .filter(|(m, _)| m.as_ref().is_some_and(|m| !m.clean))
            .flat_map(|(_, (d, _))| d.rims.iter().flatten().map(|e| e.0))
            .collect();
        if rough.is_empty() || round == 3 {
            break;
        }
        for i in &rough {
            *fine.get_mut(i).unwrap() += 1;
        }
        again = (0..faces.len())
            .filter(|&i| {
                let mut e = faces[i].0.rims.iter().flatten();
                e.any(|e| rough.contains(&e.0))
            })
            .collect();
        todo = rough.into_iter().collect();
    }
    let mut looks = Looks {
        edges: edges.into_values().collect(),
        ..Default::default()
    };
    for ((_, c), m) in faces.iter().zip(drawn) {
        let Some(m) = m else {
            failed += 1;
            continue;
        };
        match looks.faces.iter_mut().find(|(k, _)| k == c) {
            Some((_, v)) => v.push(m),
            None => looks.faces.push((*c, vec![m])),
        }
    }
    (looks, failed)
}

/// How the representations, products and assemblies of the file hang together.
struct Tree<'f, 'a> {
    f: &'f File<'a>,
    /// Representations that stand for the same thing.
    same: FxHashMap<u32, Vec<u32>>,
    /// Representations of each product definition.
    reps: FxHashMap<u32, Vec<u32>>,
    /// Parts of an assembly: product definition and place.
    parts: FxHashMap<u32, Vec<(u32, DAffine3)>>,
    units: FxHashMap<u32, Units>,
    /// Bodies and where they stand.
    out: Vec<(u32, DAffine3)>,
    bodies: FxHashMap<u32, Body>,
}

fn affine(f: &File, id: u32, u: Units) -> Option<DAffine3> {
    let e = f.ent(id)?;
    if let Some(a) = e.part("CARTESIAN_TRANSFORMATION_OPERATOR_3D") {
        // Name, description, axis1, axis2, origin, scale, axis3 (without the names in a
        // complex entity, where they are parts of their own).
        let a = if a.len() > 1 {
            a
        } else {
            let o = e.part("CARTESIAN_TRANSFORMATION_OPERATOR")?;
            return operator(f, o, a.first(), u);
        };
        let k = a.len().checked_sub(5)?;
        return operator(f, &a[k..], a.last(), u);
    }
    let fr = curve::frame(f, id, u)?;
    Some(DAffine3::from_mat3_translation(
        DMat3::from_cols(fr.x, fr.y, fr.z),
        fr.o,
    ))
}

fn operator(f: &File, a: &[V], axis3: Option<&V>, u: Units) -> Option<DAffine3> {
    let dir = |v: Option<&V>| v.and_then(V::id).and_then(|i| curve::direction(f, i));
    let x = dir(a.first()).unwrap_or(DVec3::X);
    let y = dir(a.get(1)).unwrap_or(DVec3::Y);
    let z = dir(axis3).unwrap_or_else(|| x.cross(y));
    let o = curve::point(f, a.get(2)?.id()?, u.mm)?;
    let s = a.get(3).and_then(V::num).unwrap_or(1.0);
    Some(DAffine3::from_mat3_translation(
        DMat3::from_cols(x, y, z) * s,
        o,
    ))
}

impl<'f, 'a> Tree<'f, 'a> {
    fn new(f: &'f File<'a>) -> Self {
        let mut t = Tree {
            f,
            same: FxHashMap::default(),
            reps: FxHashMap::default(),
            parts: FxHashMap::default(),
            units: FxHashMap::default(),
            out: Vec::new(),
            bodies: FxHashMap::default(),
        };
        for (_, e) in f.all(&["SHAPE_REPRESENTATION_RELATIONSHIP"]) {
            if e.0.len() == 1 {
                let a = e.first().1;
                if let (Some(x), Some(y)) = (a.get(2).and_then(V::id), a.get(3).and_then(V::id)) {
                    t.same.entry(x).or_default().push(y);
                    t.same.entry(y).or_default().push(x);
                }
            }
        }
        for (_, e) in f.all(&["SHAPE_DEFINITION_REPRESENTATION"]) {
            let a = e.first().1;
            if let (Some(s), Some(r)) = (a.first().and_then(V::id), a.get(1).and_then(V::id))
                && let Some(pd) = arg(f, s, 2)
            {
                t.reps.entry(pd).or_default().push(r);
            }
        }
        // Where each use of a part stands.
        let mut place: FxHashMap<u32, u32> = FxHashMap::default();
        for (_, e) in f.all(&["CONTEXT_DEPENDENT_SHAPE_REPRESENTATION"]) {
            let a = e.first().1;
            if let (Some(r), Some(s)) = (a.first().and_then(V::id), a.get(1).and_then(V::id))
                && let Some(use_) = arg(f, s, 2)
            {
                place.insert(use_, r);
            }
        }
        for (id, e) in f.all(&["NEXT_ASSEMBLY_USAGE_OCCURRENCE"]) {
            let a = e.first().1;
            let (Some(up), Some(part)) = (a.get(3).and_then(V::id), a.get(4).and_then(V::id))
            else {
                continue;
            };
            let at = place
                .get(&id)
                .and_then(|&r| t.placement(r, part))
                .unwrap_or(DAffine3::IDENTITY);
            t.parts.entry(up).or_default().push((part, at));
        }
        t
    }

    fn unit(&mut self, rep: u32) -> Units {
        let f = self.f;
        *self.units.entry(rep).or_insert_with(|| units_of(f, rep))
    }

    /// A representation and all that stand for the same thing.
    fn alike(&self, reps: &[u32]) -> Vec<u32> {
        let mut out = reps.to_vec();
        let mut i = 0;
        while i < out.len() {
            for &r in self.same.get(&out[i]).into_iter().flatten() {
                if !out.contains(&r) {
                    out.push(r);
                }
            }
            i += 1;
        }
        out
    }

    /// The move that takes `part` to its place in the assembly.
    fn placement(&mut self, rel: u32, part: u32) -> Option<DAffine3> {
        let e = self.f.ent(rel)?;
        let r = e.part("REPRESENTATION_RELATIONSHIP")?;
        let (r1, r2) = (r.get(2)?.id()?, r.get(3)?.id()?);
        let t = e
            .part("REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION")?
            .first()?
            .id()?;
        let (u1, u2) = (self.unit(r1), self.unit(r2));
        let t = self.f.ent(t)?;
        let t = t.part("ITEM_DEFINED_TRANSFORMATION")?;
        let from = affine(self.f, t.get(2)?.id()?, u1)?;
        let to = affine(self.f, t.get(3)?.id()?, u2)?;
        let m = to * from.inverse();
        // Some programs write the two the other way round.
        let mine = self.alike(self.reps.get(&part).map_or(&[][..], Vec::as_slice));
        Some(if !mine.contains(&r1) && mine.contains(&r2) {
            m.inverse()
        } else {
            m
        })
    }

    fn rep(&mut self, rep: u32, at: DAffine3, depth: usize) {
        if depth > 32 || self.out.len() >= MAX_COPIES {
            return;
        }
        let u = self.unit(rep);
        for i in list(self.f, rep, 1) {
            let Some(e) = self.f.ent(i) else { continue };
            if let Some(a) = e.part("MAPPED_ITEM") {
                let m = || {
                    let map = self.f.ent(a.get(1)?.id()?)?;
                    let map = map.part("REPRESENTATION_MAP")?;
                    let r = map.get(1)?.id()?;
                    let from = affine(self.f, map.first()?.id()?, units_of(self.f, r))?;
                    let to = affine(self.f, a.get(2)?.id()?, u)?;
                    Some((r, to * from.inverse()))
                };
                if let Some((r, m)) = m() {
                    self.rep(r, at * m, depth + 1);
                }
            } else if self.bodies.contains_key(&i) {
                self.out.push((i, at));
            } else if let Some(b) = body(self.f, i, u) {
                self.bodies.insert(i, b);
                self.out.push((i, at));
            }
        }
    }

    fn product(&mut self, pd: u32, at: DAffine3, depth: usize) {
        if depth > 32 || self.out.len() >= MAX_COPIES {
            return;
        }
        for r in self.alike(self.reps.get(&pd).map_or(&[][..], Vec::as_slice)) {
            self.rep(r, at, 0);
        }
        for (part, m) in self.parts.get(&pd).cloned().unwrap_or_default() {
            self.product(part, at * m, depth + 1);
        }
    }

    fn walk(&mut self) {
        let used: FxHashSet<u32> = self.parts.values().flatten().map(|p| p.0).collect();
        let mut top: Vec<u32> = self
            .reps
            .keys()
            .chain(self.parts.keys())
            .copied()
            .filter(|p| !used.contains(p))
            .collect();
        top.sort_unstable();
        top.dedup();
        for p in top {
            self.product(p, DAffine3::IDENTITY, 0);
        }
        // What no product leads to is shown where it is.
        let reps: Vec<u32> = self
            .f
            .all(&[
                "ADVANCED_BREP_SHAPE_REPRESENTATION",
                "MANIFOLD_SURFACE_SHAPE_REPRESENTATION",
                "FACETED_BREP_SHAPE_REPRESENTATION",
                "SHAPE_REPRESENTATION",
            ])
            .into_iter()
            .map(|r| r.0)
            .collect();
        let seen: FxHashSet<u32> = self.out.iter().map(|b| b.0).collect();
        for r in reps {
            let u = self.unit(r);
            for i in list(self.f, r, 1) {
                if !seen.contains(&i)
                    && let Some(b) = body(self.f, i, u)
                {
                    self.bodies.insert(i, b);
                    self.out.push((i, DAffine3::IDENTITY));
                }
            }
        }
        if self.out.is_empty() {
            let u = Units { mm: 1.0, rad: 1.0 };
            for (i, _) in self.f.all(&[
                "MANIFOLD_SOLID_BREP",
                "BREP_WITH_VOIDS",
                "FACETED_BREP",
                "SHELL_BASED_SURFACE_MODEL",
            ]) {
                if let Some(b) = body(self.f, i, u) {
                    self.bodies.insert(i, b);
                    self.out.push((i, DAffine3::IDENTITY));
                }
            }
        }
    }
}

/// Largest extent of the bodies' corners.
fn extent(f: &File, b: &Body) -> f64 {
    let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
    for &(s, _) in &b.shells {
        for d in list(f, s, 1) {
            let Some(d) = face_def(f, d, false, b.units) else {
                continue;
            };
            let ends = d.rims.iter().flatten().filter_map(|&(e, _)| {
                let v = f.ent(arg(f, e, 1)?)?;
                curve::point(f, v.part("VERTEX_POINT")?.get(1)?.id()?, b.units.mm)
            });
            for p in ends.chain(d.poly.iter().flatten().copied()) {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
    }
    if lo.x <= hi.x {
        (hi - lo).length()
    } else {
        0.0
    }
}

pub fn load(path: &Path, status: &(dyn Fn(String) + Sync)) -> Result<Model, String> {
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    status("reading STEP".into());
    let f = File::new(&raw);
    if f.is_empty() {
        return Err("not a STEP file".into());
    }
    let mut t = Tree::new(&f);
    t.walk();
    let (out, mut bodies) = (t.out, t.bodies);
    if out.is_empty() {
        return Err("this STEP file holds no solid bodies or surfaces".into());
    }
    let colors = colors(&f);
    let mut order: Vec<Body> = bodies.drain().map(|b| b.1).collect();
    order.sort_by_key(|b| b.id);
    let size = order
        .par_iter()
        .map(|b| extent(&f, b))
        .reduce(|| 0.0, f64::max);
    let tol = Tol {
        dist: (size / 3000.0).clamp(0.005, 0.1),
        angle: 0.26,
    };
    status(format!("drawing {} bodies", order.len()));
    // Panics in the triangulation are caught; keep their messages off the terminal.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let drawn: HashMap<u32, (Looks, usize)> = order
        .par_iter()
        .map(|b| (b.id, draw(&f, b, &colors, tol)))
        .collect();
    std::panic::set_hook(hook);

    let mut m = Model::new("STEP");
    let mut mats: Vec<(Color, usize)> = Vec::new();
    for (id, at) in &out {
        let flip = at.matrix3.determinant() < 0.0;
        let turn = at.matrix3.inverse().transpose();
        for l in &drawn[id].0.edges {
            let p = |p: DVec3| at.transform_point3(p).as_vec3().to_array();
            m.lines.extend(l.windows(2).map(|w| [p(w[0]), p(w[1])]));
        }
        for (c, faces) in &drawn[id].0.faces {
            let mat = match mats.iter().find(|(k, _)| k == c) {
                Some(&(_, i)) => i,
                None => {
                    let i = m.material(Material {
                        color: *c,
                        ..Default::default()
                    });
                    mats.push((*c, i));
                    i
                }
            };
            m.begin_part(mat);
            for g in faces {
                let base = m.verts.len() as u32;
                m.verts.extend(g.pos.iter().zip(&g.nrm).map(|(p, n)| Vtx {
                    pos: at.transform_point3(*p).as_vec3().into(),
                    normal: (turn * *n).normalize_or_zero().as_vec3().into(),
                    color: [255; 4],
                    ..Default::default()
                }));
                for &[a, b, c] in &g.idx {
                    let t = if flip { [a, c, b] } else { [a, b, c] };
                    m.indices.extend(t.map(|i| i + base));
                }
            }
        }
    }
    let failed: usize = drawn.values().map(|d| d.1).sum();
    if failed > 0 {
        m.notes.push(if failed == 1 {
            "1 face could not be drawn".into()
        } else {
            format!("{failed} faces could not be drawn")
        });
    }
    if out.len() > 1 {
        m.notes.push(format!("{} bodies", out.len()));
    }
    if m.indices.is_empty() {
        return Err("no face of this STEP file could be drawn".into());
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use crate::analysis::analyze;

    /// An assembly in inches: a solid cylinder (radius 1, height 2) used twice, once turned
    /// on its side; its top is red.
    const CYLINDERS: &str = "ISO-10303-21;HEADER;ENDSEC;DATA;
#1=CARTESIAN_POINT('',(0.,0.,0.));#2=CARTESIAN_POINT('',(0.,0.,2.));
#3=DIRECTION('',(0.,0.,1.));#4=DIRECTION('',(1.,0.,0.));
#5=AXIS2_PLACEMENT_3D('',#1,#3,#4);#6=AXIS2_PLACEMENT_3D('',#2,#3,#4);
#7=CARTESIAN_POINT('',(1.,0.,0.));#8=CARTESIAN_POINT('',(1.,0.,2.));
#9=VERTEX_POINT('',#7);#10=VERTEX_POINT('',#8);
#11=CIRCLE('',#5,1.);#12=CIRCLE('',#6,1.);
#13=EDGE_CURVE('',#9,#9,#11,.T.);#14=EDGE_CURVE('',#10,#10,#12,.T.);
#15=ORIENTED_EDGE('',*,*,#13,.T.);#16=ORIENTED_EDGE('',*,*,#14,.F.);
#17=ORIENTED_EDGE('',*,*,#13,.F.);#18=ORIENTED_EDGE('',*,*,#14,.T.);
#19=EDGE_LOOP('',(#15));#20=EDGE_LOOP('',(#16));#21=EDGE_LOOP('',(#17));#22=EDGE_LOOP('',(#18));
#23=FACE_BOUND('',#19,.T.);#24=FACE_BOUND('',#20,.T.);
#25=FACE_OUTER_BOUND('',#21,.T.);#26=FACE_OUTER_BOUND('',#22,.T.);
#27=CYLINDRICAL_SURFACE('',#5,1.);#28=PLANE('',#5);#29=PLANE('',#6);
#30=ADVANCED_FACE('',(#23,#24),#27,.T.);#31=ADVANCED_FACE('',(#25),#28,.F.);
#32=ADVANCED_FACE('',(#26),#29,.T.);
#33=CLOSED_SHELL('',(#30,#31,#32));#34=MANIFOLD_SOLID_BREP('it''s one',#33);
#40=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));
#41=LENGTH_MEASURE_WITH_UNIT(LENGTH_MEASURE(25.4),#40);
#42=(CONVERSION_BASED_UNIT('INCH',#41)LENGTH_UNIT()NAMED_UNIT(#43));
#44=(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.));
#45=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#42,#44))REPRESENTATION_CONTEXT('',''));
#50=ADVANCED_BREP_SHAPE_REPRESENTATION('',(#5,#34),#45);
#51=PRODUCT_DEFINITION_SHAPE('','',#52);#53=SHAPE_DEFINITION_REPRESENTATION(#51,#50);
#60=DIRECTION('',(0.,1.,0.));#61=CARTESIAN_POINT('',(10.,0.,0.));
#62=AXIS2_PLACEMENT_3D('',#61,#4,#60);#63=SHAPE_REPRESENTATION('',(#5,#62),#45);
#64=PRODUCT_DEFINITION_SHAPE('','',#65);#66=SHAPE_DEFINITION_REPRESENTATION(#64,#63);
#70=NEXT_ASSEMBLY_USAGE_OCCURRENCE('1','','',#65,#52,$);
#71=NEXT_ASSEMBLY_USAGE_OCCURRENCE('2','','',#65,#52,$);
#72=PRODUCT_DEFINITION_SHAPE('','',#70);#73=PRODUCT_DEFINITION_SHAPE('','',#71);
#74=ITEM_DEFINED_TRANSFORMATION('','',#5,#5);#75=ITEM_DEFINED_TRANSFORMATION('','',#5,#62);
#76=(REPRESENTATION_RELATIONSHIP('','',#50,#63)REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#74)SHAPE_REPRESENTATION_RELATIONSHIP());
#77=(REPRESENTATION_RELATIONSHIP('','',#50,#63)REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION(#75)SHAPE_REPRESENTATION_RELATIONSHIP());
#78=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#76,#72);#79=CONTEXT_DEPENDENT_SHAPE_REPRESENTATION(#77,#73);
#80=COLOUR_RGB('',1.,0.,0.);#81=FILL_AREA_STYLE_COLOUR('',#80);#82=FILL_AREA_STYLE('',(#81));
#83=SURFACE_STYLE_FILL_AREA(#82);#84=SURFACE_SIDE_STYLE('',(#83));#85=SURFACE_STYLE_USAGE(.BOTH.,#84);
#86=PRESENTATION_STYLE_ASSIGNMENT((#85));#87=STYLED_ITEM('',(#86),#32);
ENDSEC;END-ISO-10303-21;";

    #[test]
    fn assembly_in_inches_with_a_colour() {
        let p = crate::load::tests::tmp("cylinders.step", CYLINDERS.as_bytes());
        let mut m = super::load(&p, &|_| {}).unwrap();
        m.finish();
        let a = analyze(&m);
        assert!(a.watertight() && a.shells == 2, "{a:?}");
        let want = 2.0 * std::f64::consts::PI * 2.0 * 25.4f64.powi(3);
        assert!(
            (a.volume - want).abs() < 0.005 * want,
            "{} {want}",
            a.volume
        );
        let (lo, hi) = m.bounds();
        // One stands at the origin, the other lies along x from x = 10.
        assert!(
            (lo.x + 25.4).abs() < 0.2 && (hi.x - 12.0 * 25.4).abs() < 1e-3,
            "{lo} {hi}"
        );
        assert!(
            (hi.z - 50.8).abs() < 1e-3 && (lo.z + 25.4).abs() < 0.2,
            "{lo} {hi}"
        );
        assert_eq!(m.materials.len(), 2);
        assert!(m.materials.iter().any(|c| c.color == [1.0, 0.0, 0.0, 1.0]));
    }

    #[test]
    fn broken_files_are_told() {
        let t = |s: &str| {
            let p = crate::load::tests::tmp("broken.step", s.as_bytes());
            super::load(&p, &|_| {}).err().unwrap()
        };
        assert!(t("hello").contains("not a STEP"));
        assert!(t("#1=PLANE('',#2);").contains("no solid"));
        // A face without its surface.
        let cut = CYLINDERS.replace("#27=CYLINDRICAL_SURFACE('',#5,1.);", "");
        let p = crate::load::tests::tmp("cut.step", cut.as_bytes());
        let m = super::load(&p, &|_| {}).unwrap();
        assert!(
            m.notes.iter().any(|n| n.contains("1 face")),
            "{:?}",
            m.notes
        );
    }
}
