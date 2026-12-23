//! 3MF (zip of XML): objects, components (also in other model files, as Bambu/Orca/Prusa
//! projects write them), build transforms, units, colours from base materials and colour
//! groups, textures, and the filament colours of slicer projects (Bambu, Orca, Prusa: per
//! object extruder and painted triangles). Helper volumes (modifiers, supports) are left out.

use std::io::Read;
use std::path::Path;

use glam::{Mat4, Vec3};
use quick_xml::events::{BytesStart, Event};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::model::{Material, Model, Vtx, hex_color};

#[derive(Default)]
struct Mesh {
    verts: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    /// Per triangle: property group and indices (p1, p2, p3), if any.
    props: Vec<Option<(u32, [u32; 3])>>,
    /// Per triangle: painted filament state (0 = the object's own), if painted.
    paint: Vec<u8>,
}

#[derive(Default)]
struct Object {
    mesh: Option<Mesh>,
    comps: Vec<Comp>,
    pid: Option<u32>,
    pindex: u32,
}

#[derive(Clone)]
struct Comp {
    path: Option<String>,
    id: u32,
    transform: Mat4,
}

#[derive(Default)]
struct ModelFile {
    objects: FxHashMap<u32, Object>,
    /// Colour of each property group's entries (base materials, colour groups).
    colors: FxHashMap<u32, Vec<[f32; 4]>>,
    /// Images, by their name in the package.
    images: FxHashMap<u32, String>,
    /// Texture coordinate groups: image, coordinates.
    coords: FxHashMap<u32, (u32, Vec<[f32; 2]>)>,
    unit: f32,
    build: Vec<Comp>,
}

pub fn attr(e: &BytesStart, name: &str) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        (a.key.local_name().as_ref() == name.as_bytes())
            .then(|| String::from_utf8_lossy(&a.value).into_owned())
    })
}

pub fn num<T: std::str::FromStr>(e: &BytesStart, name: &str) -> Option<T> {
    attr(e, name).and_then(|s| s.trim().parse().ok())
}

/// Names (without prefix) and values of the attributes of a tag, straight from its text: the
/// vertices and triangles are most of the file.
fn raw_attrs(mut d: &[u8]) -> impl Iterator<Item = (&[u8], &str)> {
    std::iter::from_fn(move || {
        let eq = d.iter().position(|b| *b == b'=')?;
        let name = d[..eq].trim_ascii();
        let name = name.rsplit(|b| *b == b':').next().unwrap_or(name);
        let rest = d[eq + 1..].trim_ascii_start();
        let quote = *rest.first()?;
        let end = rest[1..].iter().position(|b| *b == quote)? + 1;
        d = &rest[end + 1..];
        Some((
            name,
            std::str::from_utf8(&rest[1..end]).unwrap_or("").trim(),
        ))
    })
}

/// Reads the attributes of every `tag` in a piece of XML, on all cores, in order.
fn each<T: Send>(body: &[u8], tag: &[u8], read: impl Fn(&[u8]) -> T + Sync) -> Vec<T> {
    let step = (body.len() / (4 * rayon::current_num_threads())).max(1 << 16);
    // Pieces begin at a tag.
    let mut cuts = vec![0];
    while let Some(at) = cuts.last().map(|c| c + step).filter(|c| *c < body.len()) {
        match memchr::memchr(b'<', &body[at..]) {
            Some(i) => cuts.push(at + i),
            None => break,
        }
    }
    cuts.push(body.len());
    let read = &read;
    let parts: Vec<Vec<T>> = cuts
        .par_windows(2)
        .map(|w| {
            let mut d = &body[w[0]..w[1]];
            let mut out = Vec::with_capacity(d.len() / 40);
            while let Some(i) = memchr::memchr(b'<', d) {
                d = &d[i + 1..];
                let end = memchr::memchr(b'>', d).unwrap_or(d.len());
                let name = d[..end]
                    .iter()
                    .position(|b| b.is_ascii_whitespace() || *b == b'/')
                    .unwrap_or(end);
                if &d[..name] == tag {
                    out.push(read(&d[name..end]));
                }
                d = &d[end..];
            }
            out
        })
        .collect();
    parts.into_iter().flatten().collect()
}

/// The XML without the lists of vertices and triangles, and these, in order.
fn split_lists(xml: &[u8]) -> (Vec<u8>, Vec<&[u8]>) {
    let (mut short, mut lists) = (Vec::new(), Vec::new());
    let mut rest = xml;
    loop {
        let next = [
            (&b"<vertices>"[..], &b"</vertices>"[..]),
            (b"<triangles>", b"</triangles>"),
        ]
        .into_iter()
        .filter_map(|(a, b)| {
            // The first of them only as far as the other one was found would do, but the
            // two take turns: neither search goes far.
            let s = memchr::memmem::find(rest, a)? + a.len();
            let e = s + memchr::memmem::find(&rest[s..], b)?;
            Some((s, e))
        })
        .min();
        let Some((s, e)) = next else {
            short.extend_from_slice(rest);
            return (short, lists);
        };
        short.extend_from_slice(&rest[..s]);
        lists.push(&rest[s..e]);
        rest = &rest[e..];
    }
}

/// 3MF matrix "m00 m01 m02 m10 … m32" (row vectors: p' = p·M).
fn transform(s: Option<String>) -> Mat4 {
    let v: Vec<f32> = s
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    if v.len() != 12 {
        return Mat4::IDENTITY;
    }
    Mat4::from_cols_array(&[
        v[0], v[1], v[2], 0.0, v[3], v[4], v[5], 0.0, v[6], v[7], v[8], 0.0, v[9], v[10], v[11],
        1.0,
    ])
}

/// Most common leaf state of a PrusaSlicer/Bambu painted-triangle code (hex nibbles read from
/// the end; a nibble with low bits 0 is a leaf whose state is the high bits, 3 = "read one
/// more nibble and add 3").
fn paint_state(code: &str) -> u8 {
    let nib: Vec<u8> = code
        .bytes()
        .rev()
        .filter_map(|c| (c as char).to_digit(16).map(|d| d as u8))
        .collect();
    let mut count = [0u32; 32];
    let mut i = 0;
    while i < nib.len() {
        let c = nib[i];
        i += 1;
        if c & 3 != 0 {
            continue; // split node
        }
        let mut s = c >> 2;
        if s == 3 {
            s = nib.get(i).copied().unwrap_or(0) + 3;
            i += 1;
        }
        count[s as usize % 32] += 1;
    }
    count
        .iter()
        .enumerate()
        .max_by_key(|(_, n)| **n)
        .map_or(0, |(s, _)| s as u8)
}

fn parse_model(xml: &[u8]) -> Result<ModelFile, String> {
    let (short, lists) = split_lists(xml);
    let mut lists = lists.into_iter();
    let mut r = quick_xml::Reader::from_reader(short.as_slice());
    r.config_mut().trim_text(true);
    let mut f = ModelFile {
        unit: 1.0,
        ..Default::default()
    };
    let mut buf = Vec::new();
    let mut cur: Option<(u32, Object)> = None;
    let mut group: Option<u32> = None;
    let mut in_build = false;
    loop {
        let ev = r
            .read_event_into(&mut buf)
            .map_err(|e| format!("XML: {e}"))?;
        match &ev {
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                b"model" => {
                    f.unit = match attr(e, "unit").as_deref() {
                        Some("micron") => 0.001,
                        Some("centimeter") => 10.0,
                        Some("inch") => 25.4,
                        Some("foot") => 304.8,
                        Some("meter") => 1000.0,
                        _ => 1.0,
                    }
                }
                b"object" => {
                    let id = num(e, "id").unwrap_or(0);
                    cur = Some((
                        id,
                        Object {
                            pid: num(e, "pid"),
                            pindex: num(e, "pindex").unwrap_or(0),
                            ..Default::default()
                        },
                    ));
                }
                b"mesh" => {
                    if let Some((_, o)) = &mut cur {
                        o.mesh = Some(Mesh::default());
                    }
                }
                b"vertices" => {
                    let list = lists.next().unwrap_or_default();
                    if let Some(m) = cur.as_mut().and_then(|c| c.1.mesh.as_mut()) {
                        m.verts = each(list, b"vertex", |d| {
                            let mut p = Vec3::ZERO;
                            for (n, v) in raw_attrs(d) {
                                if let [c @ b'x'..=b'z'] = n {
                                    p[usize::from(c - b'x')] = v.parse().unwrap_or(0.0);
                                }
                            }
                            p
                        });
                    }
                }
                b"triangles" => {
                    let list = lists.next().unwrap_or_default();
                    if let Some((_, o)) = &mut cur {
                        let (opid, oidx) = (o.pid, o.pindex);
                        let all = each(list, b"triangle", |d| {
                            let (mut v, mut p) = ([0; 3], [None; 3]);
                            let (mut pid, mut paint) = (opid, 0);
                            for (n, x) in raw_attrs(d) {
                                match n {
                                    [b'v', c @ b'1'..=b'3'] => {
                                        v[usize::from(c - b'1')] = x.parse().unwrap_or(0);
                                    }
                                    [b'p', c @ b'1'..=b'3'] => {
                                        p[usize::from(c - b'1')] = x.parse().ok();
                                    }
                                    b"pid" => pid = x.parse().ok().or(opid),
                                    b"paint_color" | b"mmu_segmentation" => {
                                        paint = paint_state(x);
                                    }
                                    _ => {}
                                }
                            }
                            let prop = pid.map(|pid| {
                                let p1 = p[0].unwrap_or(oidx);
                                (pid, [p1, p[1].unwrap_or(p1), p[2].unwrap_or(p1)])
                            });
                            (v, prop, paint)
                        });
                        if let Some(m) = o.mesh.as_mut() {
                            m.tris = all.iter().map(|t| t.0).collect();
                            m.props = all.iter().map(|t| t.1).collect();
                            m.paint = all.iter().map(|t| t.2).collect();
                        }
                    }
                }
                b"component" => {
                    if let Some((_, o)) = &mut cur {
                        o.comps.push(Comp {
                            path: attr(e, "path"),
                            id: num(e, "objectid").unwrap_or(0),
                            transform: transform(attr(e, "transform")),
                        });
                    }
                }
                b"basematerials" | b"colorgroup" => {
                    let id = num(e, "id").unwrap_or(0);
                    f.colors.insert(id, Vec::new());
                    group = Some(id);
                }
                b"base" | b"color" => {
                    let c = attr(e, "displaycolor")
                        .or_else(|| attr(e, "color"))
                        .and_then(|s| hex_color(&s))
                        .unwrap_or([0.8, 0.8, 0.8, 1.0]);
                    if let Some(v) = group.and_then(|g| f.colors.get_mut(&g)) {
                        v.push(c);
                    }
                }
                b"texture2d" => {
                    if let (Some(id), Some(p)) = (num(e, "id"), attr(e, "path")) {
                        f.images.insert(id, p.trim_start_matches('/').to_string());
                    }
                }
                b"texture2dgroup" => {
                    let id = num(e, "id").unwrap_or(0);
                    f.coords
                        .insert(id, (num(e, "texid").unwrap_or(0), Vec::new()));
                    group = Some(id);
                }
                b"tex2coord" => {
                    let g = |n| num::<f32>(e, n).unwrap_or(0.0);
                    if let Some((_, v)) = group.and_then(|g| f.coords.get_mut(&g)) {
                        v.push([g("u"), 1.0 - g("v")]);
                    }
                }
                b"build" => in_build = true,
                b"item" if in_build => f.build.push(Comp {
                    path: attr(e, "path"),
                    id: num(e, "objectid").unwrap_or(0),
                    transform: transform(attr(e, "transform")),
                }),
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                b"object" => {
                    if let Some((id, o)) = cur.take() {
                        f.objects.insert(id, o);
                    }
                }
                b"basematerials" | b"colorgroup" | b"texture2dgroup" => group = None,
                b"build" => in_build = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(f)
}

/// Bambu/Orca/Snapmaker project: filament colours and which filament each object (and part)
/// uses.
#[derive(Default)]
struct Slicer {
    filaments: Vec<[f32; 4]>,
    object_extruder: FxHashMap<u32, usize>,
    part_extruder: FxHashMap<u32, usize>,
    /// Parts that only change settings or place supports: not something to look at.
    helpers: FxHashSet<u32>,
    /// PrusaSlicer keeps the volumes of an object as ranges of its triangles: first, last,
    /// extruder (0: the object's), helper.
    ranges: FxHashMap<u32, Vec<(usize, usize, usize, bool)>>,
}

fn slicer_settings(zip: &mut zip::ZipArchive<std::fs::File>) -> Slicer {
    let mut s = Slicer::default();
    let mut read = |name: &str| -> Option<Vec<u8>> {
        let mut f = zip.by_name(name).ok()?;
        let mut v = Vec::new();
        f.read_to_end(&mut v).ok()?;
        Some(v)
    };
    if let Some(j) = read("Metadata/project_settings.config")
        .and_then(|d| serde_json::from_slice::<serde_json::Value>(&d).ok())
    {
        if let Some(a) = j.get("filament_colour").and_then(|v| v.as_array()) {
            s.filaments = a
                .iter()
                .map(|c| {
                    c.as_str()
                        .and_then(hex_color)
                        .unwrap_or([0.8, 0.8, 0.8, 1.0])
                })
                .collect();
        }
    }
    if let Some(x) = read("Metadata/model_settings.config") {
        let mut r = quick_xml::Reader::from_reader(x.as_slice());
        let mut buf = Vec::new();
        let (mut obj, mut part) = (None::<u32>, None::<u32>);
        while let Ok(ev) = r.read_event_into(&mut buf) {
            match &ev {
                Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                    b"object" => obj = num(e, "id"),
                    b"part" => {
                        part = num(e, "id");
                        let kind = attr(e, "subtype").unwrap_or_default();
                        if let (Some(p), false) = (part, matches!(&*kind, "" | "normal_part")) {
                            s.helpers.insert(p);
                        }
                    }
                    b"metadata" if attr(e, "key").as_deref() == Some("extruder") => {
                        if let Some(x) = num::<usize>(e, "value").filter(|x| *x > 0) {
                            match (part, obj) {
                                (Some(p), _) => {
                                    s.part_extruder.insert(p, x);
                                }
                                (None, Some(o)) => {
                                    s.object_extruder.insert(o, x);
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                },
                Event::End(e) => match e.local_name().as_ref() {
                    b"object" => obj = None,
                    b"part" => part = None,
                    _ => {}
                },
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
    }
    prusa_settings(&mut read, &mut s);
    s
}

/// The same from PrusaSlicer and SuperSlicer.
fn prusa_settings(read: &mut dyn FnMut(&str) -> Option<Vec<u8>>, s: &mut Slicer) {
    if let (Some(c), true) = (read("Metadata/Slic3r_PE.config"), s.filaments.is_empty()) {
        let c = String::from_utf8_lossy(&c);
        let list = |key: &str| -> Vec<Option<[f32; 4]>> {
            c.lines()
                .filter_map(|l| l.trim_start_matches([';', ' ']).split_once('='))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, v)| {
                    v.split(';')
                        .map(|c| hex_color(c.trim_matches(['"', ' '])))
                        .collect()
                })
                .unwrap_or_default()
        };
        // The colour of the extruder counts, unless it is left empty.
        let (e, f) = (list("extruder_colour"), list("filament_colour"));
        s.filaments = (0..e.len().max(f.len()))
            .map(|i| {
                let at = |l: &[Option<[f32; 4]>]| l.get(i).copied().flatten();
                at(&e).or(at(&f)).unwrap_or([0.8, 0.8, 0.8, 1.0])
            })
            .collect();
    }
    let Some(x) = read("Metadata/Slic3r_PE_model.config") else {
        return;
    };
    let mut r = quick_xml::Reader::from_reader(x.as_slice());
    let mut buf = Vec::new();
    let mut obj = 0u32;
    let mut volume = false;
    while let Ok(ev) = r.read_event_into(&mut buf) {
        match &ev {
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                b"object" => obj = num(e, "id").unwrap_or(0),
                b"volume" => {
                    volume = true;
                    let g = |n| num::<usize>(e, n).unwrap_or(0);
                    let v = (g("firstid"), g("lastid"), 0, false);
                    s.ranges.entry(obj).or_default().push(v);
                }
                b"metadata" => {
                    let value = attr(e, "value").unwrap_or_default();
                    let last = s.ranges.get_mut(&obj).and_then(|r| r.last_mut());
                    match (attr(e, "key").as_deref(), last) {
                        (Some("extruder"), Some(l)) if volume => {
                            l.2 = value.parse().unwrap_or(0);
                        }
                        (Some("extruder"), _) => {
                            if let Some(x) = value.parse().ok().filter(|x| *x > 0) {
                                s.object_extruder.insert(obj, x);
                            }
                        }
                        (Some("volume_type"), Some(l)) if volume => l.3 = value != "ModelPart",
                        (Some("modifier"), Some(l)) if volume => l.3 |= value == "1",
                        _ => {}
                    }
                }
                _ => {}
            },
            Event::End(e) if e.local_name().as_ref() == b"volume" => volume = false,
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
}

/// Soft colours to tell objects apart when the file says nothing about colour.
const PALETTE: [[f32; 4]; 6] = [
    [0.80, 0.80, 0.78, 1.0],
    [0.55, 0.72, 0.90, 1.0],
    [0.95, 0.70, 0.45, 1.0],
    [0.60, 0.85, 0.60, 1.0],
    [0.90, 0.60, 0.70, 1.0],
    [0.80, 0.75, 0.50, 1.0],
];

struct Ctx<'a> {
    zip: &'a mut zip::ZipArchive<std::fs::File>,
    files: FxHashMap<String, ModelFile>,
    main: String,
    slicer: Slicer,
    out: Model,
    /// Material per colour (bit pattern).
    mats: FxHashMap<[u32; 4], usize>,
    /// Material per image of the package; none for one that cannot be read.
    images: FxHashMap<String, Option<usize>>,
    /// Helper volumes left out.
    helpers: usize,
    depth: usize,
}

impl Ctx<'_> {
    fn file(&mut self, name: &str) -> Result<(), String> {
        if self.files.contains_key(name) {
            return Ok(());
        }
        let mut data = Vec::new();
        self.zip
            .by_name(name)
            .map_err(|e| format!("{name}: {e}"))?
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        let f = parse_model(&data)?;
        self.files.insert(name.to_string(), f);
        Ok(())
    }

    fn material(&mut self, c: [f32; 4], vcolor: bool) -> usize {
        let key = [c[0], c[1], c[2], if vcolor { -1.0 } else { c[3] }].map(f32::to_bits);
        if let Some(&m) = self.mats.get(&key) {
            return m;
        }
        let m = self.out.material(Material {
            color: if vcolor { [1.0; 4] } else { c },
            vcolor,
            ..Default::default()
        });
        self.mats.insert(key, m);
        m
    }

    /// The material that shows an image of the package.
    fn image(&mut self, name: &str) -> Option<usize> {
        if let Some(m) = self.images.get(name) {
            return *m;
        }
        let mut data = Vec::new();
        let read = self
            .zip
            .by_name(name)
            .map_err(|e| e.to_string())
            .and_then(|mut f| f.read_to_end(&mut data).map_err(|e| e.to_string()))
            .and_then(|_| super::decode_texture(&data));
        let m = match read {
            Ok(t) => {
                self.out.textures.push(t);
                let texture = Some(self.out.textures.len() - 1);
                Some(self.out.material(Material {
                    texture,
                    ..Default::default()
                }))
            }
            Err(e) => {
                self.out
                    .notes
                    .push(format!("cannot read texture {name}: {e}"));
                None
            }
        };
        self.images.insert(name.to_string(), m);
        m
    }

    /// Emits object `id` of model file `file` with transform `t`; `extruder` is the filament
    /// of the enclosing build object (1-based, 0 = unknown).
    fn emit(
        &mut self,
        file: &str,
        id: u32,
        t: Mat4,
        extruder: usize,
        top: u32,
    ) -> Result<(), String> {
        self.depth += 1;
        if self.depth > 32 {
            return Err("3MF: components nested too deeply".into());
        }
        self.file(file)?;
        let f = &self.files[file];
        let Some(o) = f.objects.get(&id) else {
            self.out.notes.push(format!("missing object {id}"));
            self.depth -= 1;
            return Ok(());
        };
        let comps = o.comps.clone();
        if o.mesh.is_some() && self.slicer.helpers.contains(&id) {
            self.helpers += 1;
        } else if o.mesh.is_some() {
            let ext = self
                .slicer
                .part_extruder
                .get(&id)
                .copied()
                .unwrap_or(extruder);
            self.emit_mesh(file, id, t, ext, top);
        }
        for c in comps {
            let path = c
                .path
                .as_deref()
                .map_or(file.to_string(), |p| p.trim_start_matches('/').to_string());
            self.emit(&path, c.id, t * c.transform, extruder, top)?;
        }
        self.depth -= 1;
        Ok(())
    }

    fn emit_mesh(&mut self, file: &str, id: u32, t: Mat4, extruder: usize, top: u32) {
        let filament = |s: &Slicer, e: usize| s.filaments.get(e.wrapping_sub(1)).copied();
        let base = filament(&self.slicer, extruder).unwrap_or_else(|| {
            if self.files[&self.main].build.len() > 1 || self.out.parts.len() > 1 {
                PALETTE[top as usize % PALETTE.len()]
            } else {
                PALETTE[0]
            }
        });
        // The images of the texture groups the mesh uses, as materials.
        let images: Vec<(u32, String)> = {
            let f = &self.files[file];
            let m = f.objects[&id].mesh.as_ref().unwrap();
            let used: FxHashSet<u32> = m.props.iter().flatten().map(|p| p.0).collect();
            used.iter()
                .filter_map(|g| Some((*g, f.images.get(&f.coords.get(g)?.0)?.clone())))
                .collect()
        };
        let images: FxHashMap<u32, usize> = images
            .into_iter()
            .filter_map(|(g, n)| Some((g, self.image(&n)?)))
            .collect();
        let f = &self.files[file];
        let m = f.objects[&id].mesh.as_ref().unwrap();
        let ranges = self.slicer.ranges.get(&id).map_or(&[][..], Vec::as_slice);
        self.helpers += ranges.iter().filter(|r| r.3).count();
        let flip = t.determinant() < 0.0;
        let colors = &f.colors;
        let per_tri = m
            .props
            .iter()
            .any(|p| p.is_some_and(|(g, _)| colors.contains_key(&g)))
            || m.paint.iter().any(|&s| s != 0)
            || ranges.iter().any(|r| r.2 != 0);
        let pos: Vec<Vec3> = m.verts.iter().map(|&p| t.transform_point3(p)).collect();
        let mut verts: Vec<Vtx> = Vec::new();
        let mut idx = Vec::with_capacity(m.tris.len() * 3);
        // Triangles with a texture: per material, corners and coordinates.
        let mut pictured: Vec<(usize, Vec<Vtx>)> = Vec::new();
        let n = pos.len() as u32;
        if per_tri || !images.is_empty() || ranges.iter().any(|r| r.3) {
            let to8 = |c: [f32; 4]| c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
            // A corner is one vertex for every colour it is seen in.
            // Nearly all have one colour only: that is looked up first.
            let mut one: Vec<([u8; 4], u32)> = vec![([0; 4], u32::MAX); pos.len()];
            let mut seen: FxHashMap<(u32, [u8; 4]), u32> = FxHashMap::default();
            for (k, tri) in m.tris.iter().enumerate() {
                if tri.iter().any(|&i| i >= n) {
                    continue;
                }
                let range = ranges.iter().find(|r| (r.0..=r.1).contains(&k));
                if range.is_some_and(|r| r.3) {
                    continue;
                }
                let order = if flip { [0, 2, 1] } else { [0, 1, 2] };
                let own = range
                    .and_then(|r| filament(&self.slicer, r.2))
                    .unwrap_or(base);
                let paint = m.paint.get(k).copied().unwrap_or(0);
                if let (Some((g, p)), 0) = (m.props[k], paint)
                    && let Some(&mat) = images.get(&g)
                {
                    let uv = &f.coords[&g].1;
                    let i = match pictured.iter().position(|x| x.0 == mat) {
                        Some(i) => i,
                        None => {
                            pictured.push((mat, Vec::new()));
                            pictured.len() - 1
                        }
                    };
                    pictured[i].1.extend(order.map(|c| Vtx {
                        pos: pos[tri[c] as usize].into(),
                        uv: uv.get(p[c] as usize).copied().unwrap_or([0.0; 2]),
                        color: [255; 4],
                        ..Default::default()
                    }));
                    continue;
                }
                let cols: [[f32; 4]; 3] = if paint != 0 {
                    [filament(&self.slicer, paint as usize).unwrap_or(own); 3]
                } else if let Some((g, p)) = m.props[k] {
                    p.map(|i| {
                        colors
                            .get(&g)
                            .and_then(|c| c.get(i as usize))
                            .copied()
                            .unwrap_or(own)
                    })
                } else {
                    [own; 3]
                };
                for c in order {
                    let color = if per_tri { to8(cols[c]) } else { [255; 4] };
                    let mut new = || {
                        verts.push(Vtx {
                            pos: pos[tri[c] as usize].into(),
                            color,
                            ..Default::default()
                        });
                        verts.len() as u32 - 1
                    };
                    let o = &mut one[tri[c] as usize];
                    if o.1 == u32::MAX {
                        *o = (color, new());
                    }
                    idx.push(if o.0 == color {
                        o.1
                    } else {
                        *seen.entry((tri[c], color)).or_insert_with(new)
                    });
                }
            }
        } else {
            verts = pos
                .iter()
                .map(|p| Vtx {
                    pos: (*p).into(),
                    color: [255; 4],
                    ..Default::default()
                })
                .collect();
            for tri in &m.tris {
                if tri.iter().all(|&i| i < n) {
                    if flip {
                        idx.extend_from_slice(&[tri[0], tri[2], tri[1]]);
                    } else {
                        idx.extend_from_slice(tri);
                    }
                }
            }
        }
        let mat = self.material(base, per_tri);
        let out = &mut self.out;
        out.has_vcolor |= per_tri;
        out.begin_part(mat);
        let off = out.verts.len() as u32;
        out.verts.extend(verts);
        out.indices.extend(idx.iter().map(|i| i + off));
        for (mat, v) in pictured {
            out.begin_part(mat);
            let off = out.verts.len() as u32;
            out.indices.extend(off..off + v.len() as u32);
            out.verts.extend(v);
        }
    }
}

pub fn load(path: &Path, status: &(dyn Fn(String) + Sync)) -> Result<Model, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| "not a 3MF file, or a damaged one")?;
    // The start part, from the package relationships.
    let mut main = "3D/3dmodel.model".to_string();
    if let Ok(mut rels) = zip.by_name("_rels/.rels") {
        let mut s = String::new();
        let _ = rels.read_to_string(&mut s);
        if let Some(t) = s
            .split("<Relationship")
            .find(|r| r.contains("3dmodel"))
            .and_then(|r| r.split("Target=\"").nth(1))
            .and_then(|r| r.split('"').next())
        {
            main = t.trim_start_matches('/').to_string();
        }
    }
    let slicer = slicer_settings(&mut zip);
    status("reading the 3MF model".into());
    let mut cx = Ctx {
        zip: &mut zip,
        files: FxHashMap::default(),
        main: main.clone(),
        slicer,
        out: Model::new("3MF"),
        mats: FxHashMap::default(),
        images: FxHashMap::default(),
        helpers: 0,
        depth: 0,
    };
    cx.file(&main)?;
    let build = cx.files[&main].build.clone();
    for item in &build {
        let ext = cx
            .slicer
            .object_extruder
            .get(&item.id)
            .copied()
            .unwrap_or(1);
        let file = item
            .path
            .as_deref()
            .map_or(main.clone(), |p| p.trim_start_matches('/').to_string());
        cx.emit(&file, item.id, item.transform, ext, item.id)?;
    }
    let unit = cx.files[&main].unit;
    let helpers = cx.helpers;
    let mut out = cx.out;
    out.scale(unit);
    if out.indices.is_empty() {
        let gcode = zip.file_names().any(|n| n.ends_with(".gcode"));
        return Err(if gcode {
            "this 3MF holds only G-code (sliced plates), no 3D model".into()
        } else {
            "this 3MF contains no objects".into()
        });
    }
    if build.len() > 1 {
        out.notes.push(format!("{} objects", build.len()));
    }
    if helpers > 0 {
        out.notes.push(if helpers == 1 {
            "1 helper volume (modifier or support) is not shown".into()
        } else {
            format!("{helpers} helper volumes (modifiers, supports) are not shown")
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paint_codes() {
        assert_eq!(paint_state("4"), 1);
        assert_eq!(paint_state("8"), 2);
        assert_eq!(paint_state("0C"), 3);
        assert_eq!(paint_state("1C"), 4);
    }

    #[test]
    fn transform_rows() {
        let t = transform(Some("1 0 0 0 1 0 0 0 1 10 20 30".into()));
        assert_eq!(
            t.transform_point3(Vec3::new(1.0, 2.0, 3.0)),
            Vec3::new(11.0, 22.0, 33.0)
        );
        let r = transform(Some("0 1 0 -1 0 0 0 0 1 0 0 0".into()));
        // Row vectors: x' = x·m00 + y·m10 → (1,0,0) → (0,1,0).
        assert!((r.transform_point3(Vec3::X) - Vec3::Y).length() < 1e-6);
    }

    #[test]
    fn model_with_colors() {
        let xml = br##"<model unit="centimeter"><resources>
            <basematerials id="5"><base name="r" displaycolor="#FF0000"/></basematerials>
            <object id="1" pid="5" pindex="0"><mesh><vertices>
              <vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/>
            </vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>
          </resources><build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 0 0 5"/></build></model>"##;
        let f = parse_model(xml).unwrap();
        assert_eq!(f.unit, 10.0);
        assert_eq!(f.colors[&5][0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(f.objects[&1].mesh.as_ref().unwrap().tris.len(), 1);
        assert_eq!(
            f.objects[&1].mesh.as_ref().unwrap().props[0],
            Some((5, [0, 0, 0]))
        );
        assert_eq!(f.build[0].transform.w_axis.z, 5.0);
    }

    /// The lists are read in pieces: long ones must come out whole and in order.
    #[test]
    fn long_lists() {
        use std::fmt::Write;
        let mut x = String::from("<model><resources><object id=\"1\"><mesh><vertices>");
        for i in 0..20_000 {
            writeln!(x, "<vertex x=\"{i}\" y='1' z=\"-2.5e-1\" />").unwrap();
        }
        x += "</vertices><triangles>";
        for i in 0..19_998 {
            let paint = if i == 777 { " paint_color=\"8\"" } else { "" };
            write!(x, "<triangle v1=\"{i}\" v2=\"{}\" v3=\"0\"{paint}/>", i + 1).unwrap();
        }
        x += "</triangles></mesh></object><object id=\"2\"><mesh><vertices/><triangles/></mesh></object></resources></model>";
        let f = parse_model(x.as_bytes()).unwrap();
        let m = f.objects[&1].mesh.as_ref().unwrap();
        assert_eq!((m.verts.len(), m.tris.len()), (20_000, 19_998));
        assert!((0..20_000).all(|i| m.verts[i] == Vec3::new(i as f32, 1.0, -0.25)));
        assert!((0..19_998u32).all(|i| m.tris[i as usize] == [i, i + 1, 0]));
        assert_eq!(m.paint.iter().position(|p| *p == 2), Some(777));
        assert!(f.objects[&2].mesh.as_ref().unwrap().tris.is_empty());
    }

    fn package(name: &str, files: &[(&str, &[u8])]) -> Model {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (n, d) in files {
            z.start_file(*n, zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(d).unwrap();
        }
        let p = crate::load::tests::tmp(name, z.finish().unwrap().get_ref());
        let mut m = load(&p, &|_| {}).unwrap();
        m.finish();
        m
    }

    const TRI: &str = r#"<vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices>"#;

    #[test]
    fn textures_and_helper_volumes() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([9, 8, 7, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let xml = format!(
            r#"<model unit="millimeter" xmlns:m="m"><resources>
<m:texture2d id="1" path="/3D/Textures/a.png" contenttype="image/png"/>
<m:texture2dgroup id="2" texid="1"><m:tex2coord u="0" v="0"/><m:tex2coord u="1" v="0"/><m:tex2coord u="0" v="1"/></m:texture2dgroup>
<object id="3"><mesh>{TRI}<triangles><triangle v1="0" v2="1" v3="2" pid="2" p1="0" p2="1" p3="2"/><triangle v1="0" v2="2" v3="1"/></triangles></mesh></object>
<object id="4"><mesh>{TRI}<triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>
<object id="5"><components><component objectid="3"/><component objectid="4"/></components></object>
</resources><build><item objectid="5"/></build></model>"#
        );
        let set = br#"<config><object id="5"><part id="3" subtype="normal_part"/><part id="4" subtype="modifier_part"/></object></config>"#;
        let m = package(
            "tex.3mf",
            &[
                ("3D/3dmodel.model", xml.as_bytes()),
                ("3D/Textures/a.png", png.get_ref()),
                ("Metadata/model_settings.config", set),
            ],
        );
        assert_eq!((m.triangles(), m.textures.len(), m.parts.len()), (2, 1, 2));
        let p = m
            .parts
            .iter()
            .find(|p| m.materials[p.material].texture.is_some());
        let uv: Vec<_> = m.indices[p.unwrap().start as usize..][..3]
            .iter()
            .map(|&i| m.verts[i as usize].uv)
            .collect();
        assert_eq!(uv, [[0.0, 1.0], [1.0, 1.0], [0.0, 0.0]]);
        assert!(m.notes.iter().any(|n| n.contains("helper")));
    }

    #[test]
    fn prusa_projects() {
        let xml = format!(
            r#"<model unit="millimeter"><resources><object id="1"><mesh>{TRI}<triangles>
<triangle v1="0" v2="1" v3="2"/><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>
</resources><build><item objectid="1"/></build></model>"#
        );
        let set = br#"<config><object id="1"><metadata type="object" key="extruder" value="1"/>
<volume firstid="0" lastid="0"><metadata type="volume" key="volume_type" value="ModelPart"/><metadata type="volume" key="extruder" value="0"/></volume>
<volume firstid="1" lastid="1"><metadata type="volume" key="volume_type" value="ModelPart"/><metadata type="volume" key="extruder" value="2"/></volume>
<volume firstid="2" lastid="2"><metadata type="volume" key="volume_type" value="SupportBlocker"/></volume></object></config>"#;
        let ini = b"; extruder_colour = \"\";#00FF00\n; filament_colour = #FF0000;#0000FF\n";
        let m = package(
            "prusa.3mf",
            &[
                ("3D/3dmodel.model", xml.as_bytes()),
                ("Metadata/Slic3r_PE_model.config", set),
                ("Metadata/Slic3r_PE.config", ini),
            ],
        );
        assert_eq!(m.triangles(), 2);
        let c = |t: usize| m.verts[m.indices[3 * t] as usize].color;
        assert_eq!((c(0), c(1)), ([255, 0, 0, 255], [0, 255, 0, 255]));
    }
}
