//! dm3DView: a fast viewer for 3D models. Opens OBJ (with its texture), PLY, STL, 3MF
//! (slicer projects too), glTF/GLB, FBX, STEP, AMF, OFF and point clouds.
//!
//! Mouse: left drag orbits, the middle and right button do as in the CAD program chosen in
//! Ferret Studio or with `--nav` (standard: middle orbits, right pans), wheel zooms towards the
//! cursor, double click centres on the point under the cursor (on empty space: whole model),
//! Ctrl + drag turns the model itself on the reference plate (1 cm grid), which stays put.

// On Windows: no black console window beside ours (see `sys::console`).
#![cfg_attr(windows, windows_subsystem = "windows")]

mod analysis;
mod gpu;
mod info;
mod load;
mod model;
mod prefs;
mod repair;
mod sys;
mod theme;
mod ui;

use std::f32::consts::FRAC_PI_2;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32};
use eframe::egui_wgpu::{self, wgpu};
use glam::{Mat4, Vec3, Vec4Swizzles};
use view_nav::{Held, Move, Nav, Style};

use prefs::Prefs;

use model::{Model, Up};

const FOV: f32 = 0.7; // vertical, radians (~40°)

#[derive(Clone, Copy, PartialEq)]
struct Camera {
    target: Vec3,
    yaw: f32,
    pitch: f32,
    dist: f32,
}

impl Camera {
    fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        self.target + self.dist * Vec3::new(cp * sy, -cp * cy, sp)
    }

    fn view(&self) -> Mat4 {
        glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Z)
    }

    fn lerp(&self, o: &Camera, t: f32) -> Camera {
        let mut dy = o.yaw - self.yaw;
        while dy > std::f32::consts::PI {
            dy -= std::f32::consts::TAU;
        }
        while dy < -std::f32::consts::PI {
            dy += std::f32::consts::TAU;
        }
        Camera {
            target: self.target.lerp(o.target, t),
            yaw: self.yaw + dy * t,
            pitch: self.pitch + (o.pitch - self.pitch) * t,
            dist: self.dist * (o.dist / self.dist).powf(t),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Shade {
    Color,
    Clay,
    Normals,
}

/// What is measured between the points clicked.
#[derive(Clone, Copy, PartialEq)]
enum Measure {
    Distance,
    /// The circle through three points and the angle at the second.
    Circle,
}

/// The model cut open across one axis of the plate.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Section {
    axis: usize,
    /// Where, as a part of the model's size along the axis.
    at: f32,
    /// Keep the far half instead of the near one.
    flip: bool,
}

/// Looks after the open file: tells when it was written anew.
#[derive(Default)]
struct Watch {
    /// Changes when another file is opened; the thread of the old one stops then.
    turn: AtomicU64,
    changed: AtomicBool,
}

struct Loading {
    path: PathBuf,
    /// The file already open, read again: the view stays.
    again: bool,
    started: Instant,
    status: Arc<Mutex<String>>,
    rx: mpsc::Receiver<Result<Model, String>>,
}

/// What the model's box on the plate depends on: the turn, the up axis, the model.
type ViewKey = (glam::Quat, Up, u64);

struct Loaded {
    model: Arc<Model>,
    path: PathBuf,
    /// Bounds in file coordinates.
    lo: Vec3,
    hi: Vec3,
    load_time: Duration,
    file_size: u64,
    modified: Option<std::time::SystemTime>,
    /// Millimetres per unit of the file, for the formats that do not say.
    unit: f32,
}

struct App {
    renderer: Option<gpu::Renderer>,
    loading: Option<Loading>,
    loaded: Option<Loaded>,
    error: Option<String>,
    gen_: u64,
    uploaded: u64,
    cam: Camera,
    anim: Option<(Camera, Camera, Instant)>,
    radius: f32,
    /// Width / height of the 3D view.
    aspect: f32,
    up: Up,
    /// The user's turn of the model about its centre (Ctrl + drag).
    turn: glam::Quat,
    /// How the mouse moves the view.
    nav: Nav,
    /// Reference plate with a 1 cm grid under the model.
    plate: bool,
    /// Half size of the plate last drawn (mm), for the far clipping plane.
    plate_half: f32,
    /// Lowest world z of the model for (turn, up, model generation).
    floor: Option<((glam::Quat, Up, u64), f32)>,
    shade: Shade,
    light: bool,
    flat: bool,
    wire: bool,
    /// Draw the edges a CAD file has.
    lines: bool,
    backs: bool,
    spin: bool,
    measure: bool,
    points: Vec<Vec3>,
    /// What the clicks of the measuring tool give.
    kind: Measure,
    /// The point the next click would take, and whether it is a corner of the model.
    snap: Option<(egui::Pos2, Option<(Vec3, bool)>)>,
    section: Option<Section>,
    /// The user has been asked (or has told) in which unit the file is.
    unit_asked: bool,
    /// Size of the points of a cloud (logical pixels).
    point: f32,
    prefs: Prefs,
    /// Where they are kept; none while testing.
    prefs_file: Option<PathBuf>,
    watch: Arc<Watch>,
    /// `--unit`, `--section`: for the first file.
    start_unit: Option<f32>,
    start_section: Option<Section>,
    /// The file opened last, also if it could not be read.
    last: Option<PathBuf>,
    /// The models in its folder.
    folder: Vec<PathBuf>,
    help: bool,
    toast: Option<(String, Instant)>,
    dialog: Option<mpsc::Receiver<Option<PathBuf>>>,
    last_frame: Instant,
    /// `--screenshot OUT`: save a picture once the model is shown, then quit (testing).
    shot_and_quit: Option<PathBuf>,
    shown_frames: u32,
    started: Instant,
    timing: bool,
    /// Statistics panel (F): frame rate, GPU time, memory, scale, point under the mouse.
    stats: bool,
    /// Frame times of the last second.
    frames: std::collections::VecDeque<Instant>,
    /// GPU time of one drawing, smoothed (ms).
    gpu_ms: Option<f32>,
    /// Model point under the mouse (screen position it was picked at).
    hover: Option<(egui::Pos2, Option<Vec3>)>,
    /// Size of the 3D image in pixels.
    px: [u32; 2],
    /// Model information panel (I).
    info: bool,
    analysis: Option<(u64, analysis::Analysis)>,
    analysis_rx: Option<(u64, mpsc::Receiver<analysis::Analysis>)>,
    /// Extent along the world axes for (turn, up, model generation).
    extent_cache: Option<(ViewKey, (Vec3, Vec3))>,
    /// Mesh repair running for the model of generation `.0`.
    repair_rx: Option<(u64, mpsc::Receiver<repair::Fixed>)>,
    /// What the last repair did, for the model of generation `.0` it produced.
    repaired: Option<(u64, repair::Report)>,
    /// `--repair`: repair every model as soon as it is open.
    auto_repair: bool,
    /// With the info panel open, draw the open edges (red) and the over-shared ones (yellow)
    /// on the model.
    show_defects: bool,
    /// All of them, however many there are.
    all_defects: bool,
    /// Model generation whose defect edges the renderer holds, whether all, and how many.
    edges_for: Option<(u64, bool)>,
    edges_drawn: usize,
    /// Parallel projection (no perspective): equal lengths look equal wherever they are.
    ortho: bool,
    /// Lay-flat tool: the next click on the model puts that face down on the plate.
    lay_flat: bool,
    /// `--lay X,Y`: lay the model on the face at that place of the view (fractions of its
    /// width and height) as soon as it is shown, and with `--save-stl` save it so (testing).
    auto_lay: Option<(f32, f32)>,
    auto_save: bool,
    /// The UI context, for loader threads to wake the window (set once it exists).
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
}

impl App {
    fn new(file: Option<PathBuf>, shot: Option<PathBuf>, timing: bool, started: Instant) -> App {
        let mut a = App {
            renderer: None,
            loading: None,
            loaded: None,
            error: None,
            gen_: 0,
            uploaded: u64::MAX,
            cam: Camera {
                target: Vec3::ZERO,
                yaw: 30f32.to_radians(),
                pitch: 25f32.to_radians(),
                dist: 300.0,
            },
            anim: None,
            radius: 100.0,
            aspect: 1.6,
            up: Up::Z,
            turn: glam::Quat::IDENTITY,
            nav: Nav::load(),
            plate: true,
            plate_half: 0.0,
            floor: None,
            shade: Shade::Color,
            light: true,
            flat: false,
            wire: false,
            lines: true,
            backs: true,
            spin: false,
            measure: false,
            points: Vec::new(),
            kind: Measure::Distance,
            snap: None,
            section: None,
            unit_asked: false,
            point: 3.0,
            prefs: Prefs::default(),
            prefs_file: None,
            watch: Arc::default(),
            start_unit: None,
            start_section: None,
            last: None,
            folder: Vec::new(),
            help: false,
            toast: None,
            dialog: None,
            last_frame: Instant::now(),
            shot_and_quit: shot,
            shown_frames: 0,
            started,
            timing,
            stats: false,
            frames: std::collections::VecDeque::new(),
            gpu_ms: None,
            hover: None,
            px: [0, 0],
            info: false,
            analysis: None,
            analysis_rx: None,
            extent_cache: None,
            repair_rx: None,
            repaired: None,
            auto_repair: false,
            show_defects: true,
            all_defects: false,
            edges_for: None,
            edges_drawn: 0,
            ortho: false,
            lay_flat: false,
            auto_lay: None,
            auto_save: false,
            ctx_slot: Arc::new(Mutex::new(None)),
        };
        if let Some(f) = file {
            a.open(f);
        }
        a
    }

    fn open(&mut self, path: PathBuf) {
        // From a relative path the folder could not be told.
        let path = std::path::absolute(&path).unwrap_or(path);
        self.folder = siblings(&path);
        self.last = Some(path.clone());
        self.start_loading(path, false);
    }

    /// Reads the open file again, keeping the view.
    fn reload(&mut self) {
        if let (Some(l), None) = (&self.loaded, &self.loading) {
            self.start_loading(l.path.clone(), true);
        }
    }

    fn start_loading(&mut self, path: PathBuf, again: bool) {
        self.watch.turn.fetch_add(1, Ordering::Relaxed);
        let status = Arc::new(Mutex::new(String::from("reading the file")));
        let (tx, rx) = mpsc::channel();
        let (p, st, slot) = (path.clone(), status.clone(), self.ctx_slot.clone());
        std::thread::spawn(move || {
            let wake = || {
                if let Some(c) = slot.lock().ok().and_then(|c| c.clone()) {
                    c.request_repaint();
                }
            };
            let report = |s: String| {
                if let Ok(mut g) = st.lock() {
                    *g = s;
                }
                wake();
            };
            let r = load::load(&p, &report);
            let _ = tx.send(r);
            wake();
        });
        self.error = None;
        self.loading = Some(Loading {
            path,
            again,
            started: Instant::now(),
            status,
            rx,
        });
    }

    fn model_matrix(&self) -> Mat4 {
        let up = match self.up {
            Up::Z => Mat4::IDENTITY,
            // File Y up → view Z up.
            Up::Y => Mat4::from_rotation_x(FRAC_PI_2),
        };
        if self.turn == glam::Quat::IDENTITY {
            return up;
        }
        // Turn about the model's centre.
        let c = self
            .loaded
            .as_ref()
            .map_or(Vec3::ZERO, |l| up.transform_point3((l.lo + l.hi) / 2.0));
        Mat4::from_translation(c) * Mat4::from_quat(self.turn) * Mat4::from_translation(-c) * up
    }

    /// Lowest point of the model in world z: where the plate goes.
    fn floor(&mut self) -> f32 {
        let key = (self.turn, self.up, self.gen_);
        if let Some((k, z)) = self.floor
            && k == key
        {
            return z;
        }
        let Some(l) = &self.loaded else { return 0.0 };
        let m = self.model_matrix();
        let row = m.row(2);
        let z = l.model.min_along(row.xyz()) + row.w;
        self.floor = Some((key, z));
        z
    }

    /// World-space bounds (after the up-axis rotation).
    fn world_bounds(&self) -> Option<(Vec3, Vec3)> {
        let l = self.loaded.as_ref()?;
        let m = self.model_matrix();
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 { l.lo.x } else { l.hi.x },
                if i & 2 == 0 { l.lo.y } else { l.hi.y },
                if i & 4 == 0 { l.lo.z } else { l.hi.z },
            );
            let w = m.transform_point3(c);
            lo = lo.min(w);
            hi = hi.max(w);
        }
        Some((lo, hi))
    }

    /// Camera that shows the whole model from the current angle (or `yaw`/`pitch`).
    fn framed(&self, angles: Option<(f32, f32)>) -> Camera {
        let mut c = self.cam;
        if let Some((y, p)) = angles {
            c.yaw = y;
            c.pitch = p;
        }
        if let Some((lo, hi)) = self.world_bounds() {
            c.target = (lo + hi) / 2.0;
            // Closest distance at which all 8 corners of the box fit, with a margin.
            c.dist = 1.0;
            let view = c.view();
            let t = (FOV / 2.0).tan() * 0.88;
            let mut d = self.radius * 0.1;
            for i in 0..8 {
                let corner = Vec3::new(
                    if i & 1 == 0 { lo.x } else { hi.x },
                    if i & 2 == 0 { lo.y } else { hi.y },
                    if i & 4 == 0 { lo.z } else { hi.z },
                );
                let v = view.transform_vector3(corner - c.target);
                d = d
                    .max(v.z + v.y.abs() / t)
                    .max(v.z + v.x.abs() / (t * self.aspect));
            }
            c.dist = d;
        }
        c
    }

    fn go(&mut self, to: Camera) {
        self.anim = Some((self.cam, to, Instant::now()));
    }

    fn projection(&self, aspect: f32) -> Mat4 {
        // Far enough for the whole plate (it reaches past the model).
        let reach = if self.plate {
            3.0 * self.radius + 2.0 * self.plate_half
        } else {
            3.0 * self.radius
        };
        let far = self.cam.dist + reach;
        if self.ortho {
            // As large as the perspective view shows things at the centre of the view.
            let h = self.cam.dist * (FOV / 2.0).tan();
            return glam::camera::rh::proj::directx::orthographic(
                -h * aspect,
                h * aspect,
                -h,
                h,
                self.cam.dist - reach,
                far,
            );
        }
        let near = (self.cam.dist - 3.0 * self.radius).max(self.cam.dist * 0.002);
        glam::camera::rh::proj::directx::perspective(FOV, aspect, near, far)
    }

    /// World ray under a screen position.
    fn ray(&self, rect: egui::Rect, pos: egui::Pos2) -> (Vec3, Vec3) {
        let x = (pos.x - rect.min.x) / rect.width() * 2.0 - 1.0;
        let y = 1.0 - (pos.y - rect.min.y) / rect.height() * 2.0;
        let inv = (self.projection(rect.aspect_ratio()) * self.cam.view()).inverse();
        let a = inv * glam::Vec4::new(x, y, 0.0, 1.0);
        let b = inv * glam::Vec4::new(x, y, 1.0, 1.0);
        let (a, b) = (a.xyz() / a.w, b.xyz() / b.w);
        (a, (b - a).normalize())
    }

    /// The section plane in the world: what has `dot(n, p) > w` is cut away.
    fn cut_plane(&mut self) -> Option<(Vec3, f32)> {
        let s = self.section?;
        let (lo, ext) = self.plate_box();
        let mut n = Vec3::ZERO;
        n[s.axis] = if s.flip { -1.0 } else { 1.0 };
        // A hair beyond the ends, so that the first and the last face are not lost.
        let at = lo[s.axis] + ext[s.axis] * (s.at * 1.0002 - 0.0001);
        Some((n, at * n[s.axis]))
    }

    /// Whether one looks through the cut at what is left, not from behind.
    fn through(&self, n: Vec3, w: f32) -> bool {
        if self.ortho {
            n.dot(self.cam.eye() - self.cam.target) > 0.0
        } else {
            n.dot(self.cam.eye()) > w
        }
    }

    /// What is under a screen position: the distance along the ray in file coordinates (origin
    /// and direction given), and the triangle.
    fn hit(&mut self, rect: egui::Rect, pos: egui::Pos2) -> Option<(Vec3, Option<usize>)> {
        let cut = self.cut_plane();
        let l = self.loaded.as_ref()?;
        let (o, d) = self.ray(rect, pos);
        let mm = self.model_matrix();
        let inv = mm.inverse();
        let (mo, md) = (inv.transform_point3(o), inv.transform_vector3(d));
        let shown = |p: Vec3| cut.is_none_or(|(n, w)| n.dot(mm.transform_point3(p)) <= w);
        if l.model.points {
            // A point within ~6 pixels of the cursor.
            let spread = 12.0 * (FOV / 2.0).tan() / rect.height();
            let t = l.model.raycast_points(mo, md, spread, shown)?;
            Some((mo + md * t, None))
        } else {
            // On the painted cut itself?
            if let Some((n, w)) = cut.filter(|(n, w)| self.through(*n, *w)) {
                let den = n.dot(d);
                let t = (w - n.dot(o)) / den;
                if den.abs() > 1e-6 && t > 0.0 && l.model.depth_along(mo, md, shown) > 0 {
                    return Some((mo + md * t, None));
                }
            }
            let (t, k) = l.model.raycast(mo, md, shown)?;
            Some((mo + md * t, Some(k)))
        }
    }

    /// The model point under a screen position (world coordinates).
    fn pick(&mut self, rect: egui::Rect, pos: egui::Pos2) -> Option<Vec3> {
        let p = self.hit(rect, pos)?.0;
        Some(self.model_matrix().transform_point3(p))
    }

    /// Like [`App::pick`], but takes a corner of the triangle there if one is close to the
    /// mouse: corners of a part are what one wants to measure from. True for a corner.
    fn pick_corner(&mut self, rect: egui::Rect, pos: egui::Pos2) -> Option<(Vec3, bool)> {
        let mm = self.model_matrix();
        // The rim of the cut first: from there one measures how thick a wall is.
        if let Some((n, w)) = self.cut_plane().filter(|(n, w)| self.through(*n, *w)) {
            let l = self.loaded.as_ref().filter(|l| !l.model.points)?;
            // The plane in the numbers of the file.
            let (fnrm, at) = (mm.transpose().transform_vector3(n), n.dot(mm.w_axis.xyz()));
            let to = self.projection(rect.aspect_ratio()) * self.cam.view() * mm;
            let near = l.model.nearest_cut(fnrm, w - at, 9.0, |a, b| {
                let (pa, pb) = (on_screen(&to, rect, a)?, on_screen(&to, rect, b)?);
                let d = pb - pa;
                let t = ((pos - pa).dot(d) / d.length_sq().max(1e-9)).clamp(0.0, 1.0);
                Some((pos.distance(pa + d * t), a.lerp(b, t)))
            });
            if let Some(p) = near {
                return Some((mm.transform_point3(p), true));
            }
        }
        let (p, face) = self.hit(rect, pos)?;
        let l = self.loaded.as_ref()?;
        let corner = face.and_then(|k| {
            l.model.indices[3 * k..3 * k + 3]
                .iter()
                .map(|&i| mm.transform_point3(l.model.verts[i as usize].pos.into()))
                .filter_map(|c| Some((self.project(rect, c)?.distance(pos), c)))
                .filter(|(d, _)| *d < 9.0)
                .min_by(|a, b| a.0.total_cmp(&b.0))
        });
        Some(match corner {
            Some((_, c)) => (c, true),
            None => (mm.transform_point3(p), false),
        })
    }

    /// Turns the model so the face under a screen position lies on the plate (the side that
    /// was clicked goes down). False if there is no face there.
    fn lay_on_face(&mut self, rect: egui::Rect, pos: egui::Pos2) -> bool {
        let Some((_, Some(face))) = self.hit(rect, pos) else {
            return false;
        };
        let Some(l) = &self.loaded else { return false };
        let mm = self.model_matrix();
        let md = mm.inverse().transform_vector3(self.ray(rect, pos).1);
        let mut n = l.model.region_normal(face, self.radius * 0.05);
        if n.dot(md) > 0.0 {
            n = -n;
        }
        let down = mm.transform_vector3(n).normalize_or_zero();
        if down == Vec3::ZERO {
            return false;
        }
        self.turn = (glam::Quat::from_rotation_arc(down, -Vec3::Z) * self.turn).normalize();
        self.points.clear();
        true
    }

    fn project(&self, rect: egui::Rect, p: Vec3) -> Option<egui::Pos2> {
        on_screen(
            &(self.projection(rect.aspect_ratio()) * self.cam.view()),
            rect,
            p,
        )
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }

    /// Which of the models in the folder is open, and how many there are.
    fn place_in_folder(&self) -> (Option<usize>, usize) {
        let at = |l: &PathBuf| self.folder.iter().position(|p| p == l);
        (self.last.as_ref().and_then(at), self.folder.len())
    }

    fn step_file(&mut self, d: i32) {
        // Files may have come and gone since.
        let Some(last) = self.last.clone() else {
            return;
        };
        let v = siblings(&last);
        if v.is_empty() {
            return;
        }
        let n = v.len() as i32;
        let next = match v.iter().position(|p| *p == last) {
            Some(i) => (i as i32 + d).rem_euclid(n),
            None => 0,
        };
        let next = v[next as usize].clone();
        if next != last {
            self.open(next);
        }
    }

    /// Whether to ask in which unit the file is: such a size is hardly one to print.
    fn ask_unit(&self) -> bool {
        !self.unit_asked
            && self.loading.is_none()
            && self.loaded.as_ref().is_some_and(|l| {
                l.unit == 1.0 && load::unitless(&l.path) && (l.hi - l.lo).max_element() < 5.0
            })
    }

    /// Takes the numbers of the file as this many millimetres each.
    fn set_unit(&mut self, unit: f32) {
        let Some(l) = &mut self.loaded else { return };
        let k = unit / l.unit;
        if k == 1.0 {
            return;
        }
        Arc::make_mut(&mut l.model).scale(k);
        l.unit = unit;
        l.lo *= k;
        l.hi *= k;
        self.radius *= k;
        self.points.clear();
        self.gen_ += 1;
        self.cam = self.framed(None);
        self.anim = None;
    }

    /// Has a thread look every second whether the open file was written anew.
    fn watch_file(&self, path: &Path) {
        let (w, slot) = (self.watch.clone(), self.ctx_slot.clone());
        let turn = w.turn.load(Ordering::Relaxed);
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            let look = || {
                let m = std::fs::metadata(&path).ok()?;
                Some((m.modified().ok()?, m.len()))
            };
            let first = look();
            let mut last = first;
            loop {
                std::thread::sleep(Duration::from_millis(800));
                if w.turn.load(Ordering::Relaxed) != turn {
                    return;
                }
                let now = look();
                // Changed, and no longer being written.
                if now.is_some_and(|n| n.1 > 0) && now != first && now == last {
                    w.changed.store(true, Ordering::Relaxed);
                    if let Some(c) = slot.lock().ok().and_then(|c| c.clone()) {
                        c.request_repaint();
                    }
                    return;
                }
                last = now;
            }
        });
    }

    fn remember(&mut self) {
        let p = &mut self.prefs;
        (p.plate, p.light, p.ortho, p.point) = (self.plate, self.light, self.ortho, self.point);
        if let Some(f) = &self.prefs_file {
            self.prefs.save(f);
        }
    }

    fn open_dialog(&mut self, ctx: &egui::Context) {
        let dir = self
            .loaded
            .as_ref()
            .and_then(|l| l.path.parent().map(Path::to_path_buf))
            .or_else(sys::home)
            .unwrap_or_else(|| PathBuf::from("."));
        let (tx, rx) = mpsc::channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let p = sys::pick_file(&dir, load::EXTENSIONS);
            let _ = tx.send(p);
            c.request_repaint();
        });
        self.dialog = Some(rx);
    }

    fn save_picture(&mut self, rs: Option<&egui_wgpu::RenderState>) {
        match rs.and_then(|rs| self.screenshot(rs, None)) {
            Some(p) => self.toast(format!("picture saved: {}", p.display())),
            None => self.toast("could not save the picture"),
        }
    }

    fn screenshot(&mut self, rs: &egui_wgpu::RenderState, out: Option<PathBuf>) -> Option<PathBuf> {
        let (w, h, px) = self.renderer.as_ref()?.read_image(rs)?;
        let path = out.or_else(|| {
            let l = self.loaded.as_ref()?;
            let stem = l.path.file_stem()?.to_string_lossy().into_owned();
            let dirs = [
                l.path.parent().map(Path::to_path_buf),
                sys::home().map(|h| h.join("Pictures")),
            ];
            dirs.into_iter().flatten().find_map(|d| {
                let p = (1..1000)
                    .map(|i| d.join(format!("{stem}-view-{i}.png")))
                    .find(|p| !p.exists())?;
                std::fs::File::create(&p).ok().map(|_| p)
            })
        })?;
        image::RgbaImage::from_raw(w, h, px)?.save(&path).ok()?;
        Some(path)
    }

    fn take_loaded(&mut self, ctx: &egui::Context) {
        let Some(l) = &self.loading else { return };
        let r = match l.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("loading stopped unexpectedly".into()),
        };
        let l = self.loading.take().unwrap();
        match r {
            Ok(mut m) => {
                let old = self.loaded.as_ref().filter(|_| l.again);
                let unit = old.map_or(1.0, |o| o.unit);
                m.scale(unit);
                let (lo, hi) = m.bounds();
                let up = m.up;
                let meta = std::fs::metadata(&l.path).ok();
                let size = meta.as_ref().map_or(0, |m| m.len());
                if self.timing {
                    eprintln!(
                        "dm3DView: {} loaded in {:.0} ms ({} triangles), {:.0} ms after start",
                        l.path.display(),
                        l.started.elapsed().as_secs_f64() * 1e3,
                        m.triangles(),
                        self.started.elapsed().as_secs_f64() * 1e3
                    );
                }
                let first = self.loaded.is_none();
                self.loaded = Some(Loaded {
                    model: Arc::new(m),
                    path: l.path.clone(),
                    lo,
                    hi,
                    load_time: l.started.elapsed(),
                    file_size: size,
                    modified: meta.and_then(|m| m.modified().ok()),
                    unit,
                });
                self.radius = ((hi - lo).length() / 2.0).max(1e-6);
                self.points.clear();
                self.snap = None;
                self.gen_ += 1;
                self.watch.changed.store(false, Ordering::Relaxed);
                self.watch_file(&l.path);
                if l.again {
                    self.toast("the file has changed: read again");
                    return;
                }
                self.up = up;
                self.turn = glam::Quat::IDENTITY;
                self.section = None;
                self.unit_asked = false;
                self.all_defects = false;
                let angles = first.then_some((30f32.to_radians(), 25f32.to_radians()));
                self.cam = self.framed(angles);
                self.anim = None;
                if let Some(u) = self.start_unit.take() {
                    self.set_unit(u);
                }
                self.section = self.start_section.take();
                self.prefs.opened(&l.path);
                self.remember();
                let name = file_name(&l.path);
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{name} — dm3DView")));
            }
            Err(e) => {
                self.error = Some(format!("{}: {e}", file_name(&l.path)));
                // The model shown stays, and so does the look at its file.
                if let Some(o) = &self.loaded {
                    self.watch_file(&o.path);
                }
            }
        }
    }

    fn keys(&mut self, ctx: &egui::Context, rs: Option<&egui_wgpu::RenderState>) {
        use egui::Key;
        let (pressed, ctrl, shift) = ctx.input(|i| {
            let keys: Vec<Key> = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key, pressed: true, ..
                    } => Some(*key),
                    _ => None,
                })
                .collect();
            (keys, i.modifiers.command, i.modifiers.shift)
        });
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        for k in pressed {
            let has = self.loaded.is_some();
            // With Ctrl held a letter is not the plain key.
            let own = matches!(
                k,
                Key::O | Key::S | Key::Q | Key::W | Key::Num1 | Key::Num3 | Key::Num7
            );
            if ctrl && !own {
                continue;
            }
            match k {
                Key::O if ctrl => self.open_dialog(ctx),
                Key::W if ctrl => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Key::F5 => self.reload(),
                Key::Q => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Key::Escape => {
                    if egui::Popup::is_any_open(ctx) {
                        // Closes the menu, no more.
                    } else if self.help {
                        self.help = false;
                    } else if self.lay_flat {
                        self.lay_flat = false;
                    } else if self.measure || !self.points.is_empty() {
                        self.measure = false;
                        self.points.clear();
                    } else if self.section.is_some() {
                        self.section = None;
                    } else if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    } else {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Key::F11 => {
                    let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
                }
                Key::H | Key::F1 => self.help = !self.help,
                Key::ArrowRight | Key::PageDown => self.step_file(1),
                Key::ArrowLeft | Key::PageUp => self.step_file(-1),
                _ if !has => {}
                Key::F => {
                    self.stats = !self.stats;
                    self.gpu_ms = None;
                    self.frames.clear();
                }
                Key::Home | Key::Period => {
                    let c = self.framed(None);
                    self.go(c);
                }
                Key::R => {
                    self.turn = glam::Quat::IDENTITY;
                    let c = self.framed(Some((30f32.to_radians(), 25f32.to_radians())));
                    self.go(c);
                }
                Key::Num1 | Key::Num3 | Key::Num7 => {
                    let back = if ctrl { std::f32::consts::PI } else { 0.0 };
                    let (y, p) = match k {
                        Key::Num1 => (back, 0.0),
                        Key::Num3 => (FRAC_PI_2 + back, 0.0),
                        _ => (0.0, if ctrl { -1.5699 } else { 1.5699 }),
                    };
                    let c = self.framed(Some((y, p)));
                    self.go(c);
                }
                Key::C => {
                    self.shade = match self.shade {
                        Shade::Color => Shade::Clay,
                        Shade::Clay => Shade::Normals,
                        Shade::Normals => Shade::Color,
                    }
                }
                Key::W => self.wire = !self.wire,
                Key::E => self.lines = !self.lines,
                Key::L => self.light = !self.light,
                Key::T => self.flat = !self.flat,
                Key::B => self.backs = !self.backs,
                Key::G => self.plate = !self.plate,
                Key::I => self.info = !self.info,
                Key::Space => self.spin = !self.spin,
                Key::U => self.toggle_up(),
                Key::M => self.toggle_measure(),
                Key::D => self.toggle_lay_flat(),
                Key::X => self.toggle_section(),
                Key::P | Key::Num5 => self.ortho = !self.ortho,
                Key::S if ctrl => self.save_oriented(),
                Key::S if !shift => self.save_picture(rs),
                _ => {}
            }
        }
    }

    fn toggle_up(&mut self) {
        self.up = match self.up {
            Up::Z => Up::Y,
            Up::Y => Up::Z,
        };
        self.turn = glam::Quat::IDENTITY;
        self.points.clear();
        let c = self.framed(None);
        self.cam = c;
        self.anim = None;
    }

    fn view(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        let size = ui.available_size().max(egui::vec2(64.0, 64.0));
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let ctx = ui.ctx().clone();
        background(&painter, rect);
        let new_aspect = rect.aspect_ratio();
        if (new_aspect - self.aspect).abs() > 1e-3
            && self.loaded.is_some()
            && self.shown_frames == 0
        {
            // First layout: frame again for the real window shape.
            self.aspect = new_aspect;
            self.cam = self.framed(None);
        }
        self.aspect = new_aspect;

        // Drop files.
        let dropped: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if let Some(p) = dropped.into_iter().next() {
            self.open(p);
        }
        let hovering_file = ui.input(|i| !i.raw.hovered_files.is_empty());

        if self.loaded.is_some() {
            if let Some((fx, fy)) = self.auto_lay.take() {
                let at = rect.min + egui::vec2(fx * rect.width(), fy * rect.height());
                if self.lay_on_face(rect, at) {
                    self.cam = self.framed(None);
                }
            }
            if std::mem::take(&mut self.auto_save) {
                self.save_oriented();
            }
            // The axes in the corner come before what is behind them.
            let mouse = resp.hover_pos();
            let axis = mouse.and_then(|p| self.axis_view(rect, p));
            if let (Some(c), true) = (axis, resp.clicked()) {
                self.go(c);
            }
            if axis.is_some() {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            self.navigate(ui, rect, &resp, axis.is_none());
            let cut = self.cut_plane();
            let through = cut.is_some_and(|(n, w)| self.through(n, w));
            let mid = {
                let (lo, ext) = self.plate_box();
                lo + ext / 2.0
            };
            let mv = self.cam.view() * self.model_matrix();
            let grid = self.plate_params();
            let proj = self.projection(rect.aspect_ratio());
            let vp = proj * self.cam.view();
            if let (Some(rs), Some(l)) = (rs, &self.loaded) {
                let r = self
                    .renderer
                    .get_or_insert_with(|| gpu::Renderer::new(&rs.device));
                if self.uploaded != self.gen_ {
                    if let Err(e) = r.upload(&rs.device, &rs.queue, &l.model) {
                        self.error = Some(e);
                    }
                    self.uploaded = self.gen_;
                    self.edges_for = None;
                }
                // The defect edges, once the analysis of this model is there.
                let defects = self.info && self.show_defects;
                if defects
                    && self.edges_for != Some((self.gen_, self.all_defects))
                    && let Some((_, a)) = self.analysis.as_ref().filter(|(g, _)| *g == self.gen_)
                {
                    let most = match self.all_defects {
                        true => usize::MAX,
                        false => analysis::DEFECTS_DRAWN,
                    };
                    self.edges_drawn = r.set_edges(&rs.device, &a.defects_to_draw(most));
                    self.edges_for = Some((self.gen_, self.all_defects));
                }
                let ppp = ui.ctx().pixels_per_point();
                let px = [
                    ((rect.width() * ppp) as u32).clamp(16, 8192),
                    ((rect.height() * ppp) as u32).clamp(16, 8192),
                ];
                let g = gpu::Globals {
                    mvp: gpu::mat(proj * mv),
                    mv: gpu::mat(mv),
                    opts: [
                        match self.shade {
                            Shade::Color => 0.0,
                            Shade::Clay => 1.0,
                            Shade::Normals => 2.0,
                        },
                        f32::from(u8::from(self.light)),
                        f32::from(u8::from(self.flat)),
                        f32::from(u8::from(self.backs)),
                    ],
                    wire: {
                        let s = f32::from(u8::from(l.model.sharp));
                        if self.shade == Shade::Clay {
                            [0.15, 0.25, 0.45, s]
                        } else {
                            [0.05, 0.05, 0.05, s]
                        }
                    },
                    vp: gpu::mat(vp),
                    grid: grid.0,
                    grid2: [grid.1[0], grid.1[1], px[0] as f32, px[1] as f32],
                    cut: cut.map_or([0.0; 4], |(n, w)| {
                        let v = self.cam.view();
                        let n = v.transform_vector3(n);
                        n.extend(w + n.dot(v.w_axis.xyz())).into()
                    }),
                    more: [
                        f32::from(u8::from(cut.is_some())),
                        self.point * ppp,
                        f32::from(u8::from(through)),
                        0.0,
                    ],
                    proj: gpu::mat(proj),
                    cap: cut.map_or([0.0; 4], |(n, w)| {
                        // The model's middle, moved onto the plane.
                        let c = mid + n * (w - n.dot(mid));
                        let c = self.cam.view().transform_point3(c);
                        c.extend(self.radius * 1.5).into()
                    }),
                };
                let edges = defects && self.edges_for.is_some_and(|e| e.0 == self.gen_);
                let over = gpu::Overlays {
                    wire: self.wire,
                    lines: self.lines,
                    edges,
                };
                if let Some(d) = r.render(rs, px, g, over, self.gen_, self.stats) {
                    let ms = d.as_secs_f32() * 1e3;
                    self.gpu_ms = Some(self.gpu_ms.map_or(ms, |a| a * 0.9 + ms * 0.1));
                }
                self.px = px;
                if let Some(id) = r.texture_id {
                    painter.image(
                        id,
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
            }
            self.overlay_measure(&painter, rect);
            self.draw_axes(&painter, rect, mouse);
            if self.plate {
                plate_legend(&painter, rect);
            }
            if self.stats {
                self.stats_overlay(&painter, rect, &resp, rs);
            }
            self.tool_strip(&ctx, rect);
            self.section_strip(&ctx, rect);
        } else if self.loading.is_none() {
            self.start_page(ui, rect);
        }
        if self.loaded.is_some()
            && let Some(e) = &self.error
        {
            let g = painter.layout_no_wrap(
                e.clone(),
                egui::FontId::proportional(15.0),
                Color32::from_rgb(255, 170, 160),
            );
            let at = rect.center_top() + egui::vec2(0.0, 70.0);
            let r = egui::Rect::from_center_size(at, g.size() + egui::vec2(24.0, 14.0));
            painter.rect_filled(r, 8.0, Color32::from_rgb(70, 24, 24));
            painter.galley(r.min + egui::vec2(12.0, 7.0), g, Color32::WHITE);
        }
        if let Some(l) = &self.loading {
            let st = l.status.lock().map(|s| s.clone()).unwrap_or_default();
            let name = file_name(&l.path);
            let r = egui::Rect::from_center_size(rect.center(), egui::vec2(420.0, 70.0));
            painter.rect_filled(r, 8.0, Color32::from_black_alpha(170));
            painter.text(
                r.center() - egui::vec2(0.0, 12.0),
                egui::Align2::CENTER_CENTER,
                format!("Opening {name}"),
                egui::FontId::proportional(16.0),
                Color32::WHITE,
            );
            painter.text(
                r.center() + egui::vec2(0.0, 14.0),
                egui::Align2::CENTER_CENTER,
                format!("{st} … {:.1} s", l.started.elapsed().as_secs_f32()),
                egui::FontId::proportional(13.0),
                Color32::from_gray(190),
            );
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if hovering_file {
            painter.rect_stroke(
                rect.shrink(6.0),
                8.0,
                egui::Stroke::new(3.0, Color32::from_rgb(90, 160, 255)),
                egui::StrokeKind::Inside,
            );
        }
        if let Some((t, at)) = &self.toast {
            if at.elapsed() < Duration::from_secs(4) {
                let up = if self.section.is_some() { 100.0 } else { 40.0 };
                let p = rect.center_bottom() - egui::vec2(0.0, up);
                let g = painter.layout_no_wrap(
                    t.clone(),
                    egui::FontId::proportional(14.0),
                    Color32::WHITE,
                );
                let r = egui::Rect::from_center_size(p, g.size() + egui::vec2(20.0, 10.0));
                painter.rect_filled(r, 6.0, Color32::from_black_alpha(190));
                painter.galley(r.min + egui::vec2(10.0, 5.0), g, Color32::WHITE);
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            } else {
                self.toast = None;
            }
        }
        self.help_window(&ctx);
    }

    /// Plate centre/height/size and flags for the shader.
    fn plate_params(&mut self) -> ([f32; 4], [f32; 4]) {
        let Some((lo, hi)) = self.world_bounds() else {
            return ([0.0; 4], [0.0; 4]);
        };
        let floor = self.floor();
        let ext = (hi - lo).truncate().max_element();
        // At least 60 × 60 cm, else 12× the model, in whole centimetres (it fades out well
        // before its edge).
        let half = ((ext * 6.0).max(300.0) / 10.0).ceil() * 10.0;
        self.plate_half = half;
        let c = (lo + hi) / 2.0;
        // Just under the model, so its flat bottom does not flicker with the plate.
        let z = floor - self.radius * 2e-4;
        let above = if self.cam.eye().z >= z { 1.0 } else { -1.0 };
        (
            [c.x, c.y, z, half],
            [f32::from(u8::from(self.plate)), above, 0.0, 0.0],
        )
    }

    /// `free`: a click is meant for the model, not for something drawn over it.
    fn navigate(&mut self, ui: &egui::Ui, rect: egui::Rect, resp: &egui::Response, free: bool) {
        let (shift, ctrl) = ui.input(|i| (i.modifiers.shift, i.modifiers.ctrl));
        let mid = resp.dragged_by(egui::PointerButton::Middle);
        let left = resp.dragged_by(egui::PointerButton::Primary);
        let right = resp.dragged_by(egui::PointerButton::Secondary);
        let d = resp.drag_delta();
        // Left does the same in every style; the others as in the chosen CAD program.
        let standard = self.nav.nav == Style::Standard;
        let what = if left {
            Some(if shift { Move::Pan } else { Move::Turn })
        } else {
            self.nav.nav.by(Held {
                middle: mid,
                right,
                shift,
                ctrl,
            })
        };
        let what = what.filter(|_| d != egui::Vec2::ZERO);
        if what.is_some() && ctrl && (left || (mid && standard)) {
            // Ctrl + drag turns the model itself (the plate and the camera stay).
            let right_axis = self.cam.view().row(0).xyz();
            self.turn = (glam::Quat::from_axis_angle(Vec3::Z, d.x * 0.01)
                * glam::Quat::from_axis_angle(right_axis, d.y * 0.01)
                * self.turn)
                .normalize();
            self.points.clear();
        } else if let Some(m) = what {
            self.anim = None;
            match m {
                Move::Turn => {
                    self.cam.yaw -= d.x * 0.008;
                    self.cam.pitch = (self.cam.pitch + d.y * 0.008).clamp(-1.5699, 1.5699);
                }
                Move::Pan => {
                    let v = self.cam.view();
                    let r = v.row(0).xyz();
                    let u = v.row(1).xyz();
                    let k = 2.0 * self.cam.dist * (FOV / 2.0).tan() / rect.height();
                    self.cam.target += (-d.x * r + d.y * u) * k;
                }
                Move::Zoom => {
                    self.cam.dist = (self.cam.dist * (d.y * 0.008).exp())
                        .clamp(self.radius * 0.004, self.radius * 50.0);
                }
            }
        }
        if resp.hovered() {
            let scroll = self.nav.wheel(ui.input(|i| i.smooth_scroll_delta.y));
            if scroll != 0.0 {
                self.anim = None;
                let f = (-scroll * 0.0025).exp();
                let nd = (self.cam.dist * f).clamp(self.radius * 0.004, self.radius * 50.0);
                let f = nd / self.cam.dist;
                // Zoom towards the point under the cursor (on the plane through the target).
                if let Some(pos) = resp.hover_pos() {
                    let (o, dir) = self.ray(rect, pos);
                    let n = (self.cam.eye() - self.cam.target).normalize();
                    let den = dir.dot(n);
                    if den.abs() > 1e-6 {
                        let p = o + dir * ((self.cam.target - o).dot(n) / den);
                        self.cam.target += (p - self.cam.target) * (1.0 - f);
                    }
                }
                self.cam.dist = nd;
            }
        }
        if !free {
            // Taken by the axes.
        } else if resp.double_clicked() && !self.measure {
            let to = match resp.interact_pointer_pos().and_then(|p| self.pick(rect, p)) {
                Some(p) => Camera {
                    target: p,
                    ..self.cam
                },
                None => self.framed(None),
            };
            self.go(to);
        } else if resp.clicked() && self.lay_flat {
            match resp.interact_pointer_pos() {
                Some(p) if self.lay_on_face(rect, p) => {
                    self.lay_flat = false;
                    let c = self.framed(None);
                    self.go(c);
                    self.toast("laid on that face · R undoes it · Ctrl+S saves it as STL");
                }
                _ => self.toast("click on the model: the face that should lie on the plate"),
            }
        } else if resp.clicked() && self.measure {
            let p = resp
                .interact_pointer_pos()
                .and_then(|p| self.pick_corner(rect, p));
            if let Some((p, _)) = p {
                let need = if self.kind == Measure::Distance { 2 } else { 3 };
                if self.points.len() >= need {
                    self.points.clear();
                }
                self.points.push(p);
            }
        }
        // Where the next click would measure from (looked up when the mouse or the view moves).
        if let (true, Some(p)) = (self.measure && free, resp.hover_pos()) {
            if self.snap.is_none_or(|(at, _)| at != p) {
                self.snap = Some((p, self.pick_corner(rect, p)));
            }
        } else {
            self.snap = None;
        }
        // Animation and spin.
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        if let Some((a, b, t0)) = self.anim {
            let t = (t0.elapsed().as_secs_f32() / 0.25).min(1.0);
            let e = 1.0 - (1.0 - t).powi(3);
            self.cam = a.lerp(&b, e);
            if t >= 1.0 {
                self.anim = None;
            }
            ui.ctx().request_repaint();
        }
        if self.spin {
            self.cam.yaw += dt * 0.6;
            ui.ctx().request_repaint();
        }
    }

    fn overlay_measure(&self, painter: &egui::Painter, rect: egui::Rect) {
        let col = Color32::from_rgb(255, 200, 40);
        if let Some((_, Some((p, corner)))) = self.snap
            && let Some(p) = self.project(rect, p)
        {
            let ring = egui::Stroke::new(1.5, col);
            if corner {
                let r = egui::Rect::from_center_size(p, egui::vec2(11.0, 11.0));
                painter.rect_stroke(r, 0.0, ring, egui::StrokeKind::Middle);
            } else {
                painter.circle_stroke(p, 4.0, ring);
            }
        }
        let label = |at: egui::Pos2, text: String, more: String| {
            let g = painter.layout_no_wrap(text, egui::FontId::proportional(17.0), Color32::BLACK);
            let r = egui::Rect::from_center_size(at, g.size() + egui::vec2(12.0, 6.0));
            painter.rect_filled(r, 4.0, col);
            painter.galley(r.min + egui::vec2(6.0, 3.0), g, Color32::BLACK);
            let g = painter.layout_no_wrap(more, egui::FontId::proportional(13.0), Color32::WHITE);
            let r2 = egui::Rect::from_center_size(
                egui::pos2(at.x, r.bottom() + 4.0 + g.size().y / 2.0 + 3.0),
                g.size() + egui::vec2(12.0, 6.0),
            );
            painter.rect_filled(r2, 4.0, Color32::from_black_alpha(190));
            painter.galley(r2.min + egui::vec2(6.0, 3.0), g, Color32::WHITE);
        };
        let pts: Vec<Option<egui::Pos2>> =
            self.points.iter().map(|p| self.project(rect, *p)).collect();
        for w in pts.windows(2) {
            if let [Some(a), Some(b)] = w {
                painter.line_segment([*a, *b], egui::Stroke::new(2.5, col));
            }
        }
        if let ([a, b], [Some(pa), Some(pb)]) = (&self.points[..], &pts[..])
            && self.kind == Measure::Distance
        {
            // The same distance along the plate's axes (Z = height above the plate).
            let v = (*b - *a).abs();
            label(
                *pa + (*pb - *pa) / 2.0 + egui::vec2(0.0, -16.0),
                format!("{:.2} mm", a.distance(*b)),
                format!("across X {:.2} · Y {:.2} · height {:.2} mm", v.x, v.y, v.z),
            );
        }
        if let [a, b, c] = self.points[..] {
            let angle = (a - b).angle_between(c - b).to_degrees();
            let sides = format!(
                "angle {angle:.1}° · sides {:.2} and {:.2} mm",
                a.distance(b),
                b.distance(c)
            );
            match circle(a, b, c) {
                Some((m, r, x, y)) => {
                    let ring: Vec<egui::Pos2> = (0..=96)
                        .filter_map(|i| {
                            let (s, k) = (i as f32 * std::f32::consts::TAU / 96.0).sin_cos();
                            self.project(rect, m + r * (k * x + s * y))
                        })
                        .collect();
                    painter.add(egui::Shape::line(ring, egui::Stroke::new(1.5, col)));
                    if let Some(at) = self.project(rect, m) {
                        label(at, format!("Ø {:.2} mm", 2.0 * r), sides);
                    }
                }
                None => {
                    if let Some(at) = pts[1] {
                        let at = at - egui::vec2(0.0, 28.0);
                        label(at, "in one line".into(), sides);
                    }
                }
            }
        }
        for p in pts.iter().flatten() {
            painter.circle(*p, 5.0, col, egui::Stroke::new(1.5, Color32::BLACK));
        }
    }

    /// Frame rate, GPU time, memory and scale in the upper left corner (F).
    fn stats_overlay(
        &mut self,
        painter: &egui::Painter,
        rect: egui::Rect,
        resp: &egui::Response,
        rs: Option<&egui_wgpu::RenderState>,
    ) {
        // Draw continuously while the panel is open, so the numbers mean something.
        let now = Instant::now();
        self.frames.push_back(now);
        while self
            .frames
            .front()
            .is_some_and(|t| now - *t > Duration::from_secs(1))
        {
            self.frames.pop_front();
        }
        painter.ctx().request_repaint();
        // The model point under the mouse (picked again only when the mouse moves).
        if let Some(p) = resp.hover_pos() {
            if self.hover.is_none_or(|(at, _)| at != p) {
                self.hover = Some((p, self.pick(rect, p)));
            }
        } else {
            self.hover = None;
        }
        let floor_z = self.floor();
        let Some(l) = &self.loaded else { return };
        let m = &l.model;
        let fps = self.frames.len().saturating_sub(1);
        let mut lines: Vec<(String, String)> = Vec::new();
        lines.push((
            "Frames/s".into(),
            format!(
                "{fps}  ({:.1} ms; capped at the monitor refresh rate)",
                1000.0 / fps.max(1) as f32
            ),
        ));
        if let Some(g) = self.gpu_ms {
            lines.push((
                "GPU".into(),
                format!(
                    "{g:.2} ms per frame  ({}×{} px, 4× MSAA) → max ~{:.0} frames/s",
                    self.px[0],
                    self.px[1],
                    1000.0 / g.max(0.01)
                ),
            ));
        }
        if let Some(rs) = rs {
            let i = rs.adapter.get_info();
            lines.push((
                "Graphics card".into(),
                format!("{} ({:?}, {})", i.name, i.backend, i.driver),
            ));
        }
        let r = self.renderer.as_ref();
        let mb = |b: u64| b as f64 / 1e6;
        lines.push((
            "GPU memory".into(),
            format!(
                "{:.1} MB model + {:.1} MB image",
                mb(r.map_or(0, |r| r.model_bytes)),
                mb(r.map_or(0, |r| r.target_bytes()))
            ),
        ));
        lines.push((
            "Model".into(),
            format!(
                "{} {}, {} vertices, {}, {}, {}",
                group(if m.points {
                    m.verts.len()
                } else {
                    m.triangles()
                }),
                if m.points { "points" } else { "triangles" },
                group(m.verts.len()),
                count(m.parts.len(), "part", "parts"),
                count(m.materials.len(), "material", "materials"),
                count(m.textures.len(), "texture", "textures")
            ),
        ));
        let mm_px = 2.0 * self.cam.dist * (FOV / 2.0).tan() / rect.height();
        lines.push((
            "Scale".into(),
            format!(
                "1 pixel ≈ {} at the centre of the view",
                if mm_px < 1.0 {
                    format!("{:.0} µm", mm_px * 1000.0)
                } else {
                    format!("{mm_px:.2} mm")
                }
            ),
        ));
        lines.push((
            "Camera".into(),
            format!(
                "{:.0} mm from the centre, yaw {:.0}°, pitch {:.0}°",
                self.cam.dist,
                self.cam.yaw.to_degrees().rem_euclid(360.0),
                self.cam.pitch.to_degrees()
            ),
        ));
        if let Some((_, hit)) = self.hover {
            let txt = match hit {
                Some(p) => {
                    // In the file's own coordinates (before the up axis and the turn).
                    let f = self.model_matrix().inverse().transform_point3(p);
                    let floor = p.z - floor_z;
                    format!(
                        "x {:.2}  y {:.2}  z {:.2} mm  ({:.2} mm above the plate)",
                        f.x, f.y, f.z, floor
                    )
                }
                None => "—".into(),
            };
            lines.push(("Under the mouse".into(), txt));
        }
        lines.push((
            "File".into(),
            format!(
                "{} · {:.1} MB · opened in {:.2} s",
                m.format,
                l.file_size as f64 / 1e6,
                l.load_time.as_secs_f64()
            ),
        ));

        let font = egui::FontId::monospace(12.5);
        let galleys: Vec<_> = lines
            .into_iter()
            .map(|(k, v)| {
                (
                    painter.layout_no_wrap(k, font.clone(), Color32::from_rgb(255, 210, 90)),
                    painter.layout_no_wrap(v, font.clone(), Color32::from_gray(230)),
                )
            })
            .collect();
        let key_w = galleys.iter().map(|(k, _)| k.size().x).fold(0.0, f32::max) + 12.0;
        let w = galleys.iter().map(|(_, v)| v.size().x).fold(0.0, f32::max) + key_w + 24.0;
        let h = galleys.len() as f32 * 18.0 + 16.0;
        let bg = egui::Rect::from_min_size(rect.min + egui::vec2(10.0, 10.0), egui::vec2(w, h));
        painter.rect_filled(bg, 8.0, Color32::from_black_alpha(185));
        for (i, (k, v)) in galleys.into_iter().enumerate() {
            let y = bg.top() + 8.0 + i as f32 * 18.0;
            painter.galley(egui::pos2(bg.left() + 12.0, y), k, Color32::WHITE);
            painter.galley(egui::pos2(bg.left() + 12.0 + key_w, y), v, Color32::WHITE);
        }
    }
}

/// "1 part", "3 parts".
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn group(n: usize) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}

/// "1 cm" scale note in the lower right corner.
fn plate_legend(painter: &egui::Painter, rect: egui::Rect) {
    painter.text(
        rect.right_bottom() + egui::vec2(-14.0, -12.0),
        egui::Align2::RIGHT_BOTTOM,
        "1 cm squares",
        egui::FontId::proportional(12.0),
        theme::FAINT,
    );
}

fn background(painter: &egui::Painter, rect: egui::Rect) {
    let mut mesh = egui::Mesh::default();
    let top = Color32::from_rgb(56, 62, 78);
    let bottom = Color32::from_rgb(20, 23, 31);
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}

/// Where a point is seen; nowhere if it is behind the viewer.
fn on_screen(m: &Mat4, rect: egui::Rect, p: Vec3) -> Option<egui::Pos2> {
    let c = *m * p.extend(1.0);
    (c.w > 0.0).then(|| {
        egui::pos2(
            rect.min.x + (c.x / c.w + 1.0) / 2.0 * rect.width(),
            rect.min.y + (1.0 - c.y / c.w) / 2.0 * rect.height(),
        )
    })
}

/// The circle through three points: centre, radius, and two unit vectors across its plane.
fn circle(a: Vec3, b: Vec3, c: Vec3) -> Option<(Vec3, f32, Vec3, Vec3)> {
    let (u, v) = ((b - a).as_dvec3(), (c - a).as_dvec3());
    let n = u.cross(v);
    let d = 2.0 * n.length_squared();
    // Points in one line are on no circle.
    if n.length() < 1e-4 * u.length() * v.length() || d == 0.0 {
        return None;
    }
    let m = (n.cross(u) * v.length_squared() + v.cross(n) * u.length_squared()) / d;
    let x = (-m).normalize();
    let y = n.normalize().cross(x);
    Some((a + m.as_vec3(), m.length() as f32, x.as_vec3(), y.as_vec3()))
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The models in the folder of a file, sorted by name.
fn siblings(path: &Path) -> Vec<PathBuf> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| load::supported(p))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| file_name(p).to_lowercase());
    v
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let rs = frame.wgpu_render_state().cloned();
        self.take_loaded(&ctx);
        self.poll_repair();
        if self.loading.is_none() && self.watch.changed.swap(false, Ordering::Relaxed) {
            self.reload();
        }
        if let Some(r) = ctx.input(|i| i.viewport().inner_rect) {
            let full = ctx.input(|i| {
                let v = i.viewport();
                v.maximized.unwrap_or(false) || v.fullscreen.unwrap_or(false)
            });
            if !full {
                self.prefs.window = r.size().into();
            }
        }
        if let Some(rx) = &self.dialog
            && let Ok(r) = rx.try_recv()
        {
            self.dialog = None;
            if let Some(p) = r {
                self.open(p);
            }
        }
        self.keys(&ctx, rs.as_ref());
        egui::Panel::top("bar")
            .frame(
                egui::Frame::new()
                    .fill(theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(10, 7)),
            )
            .show(ui, |ui| self.toolbar(ui, rs.as_ref()));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        if self.info && self.loaded.is_some() {
            egui::Panel::right("info")
                .exact_size(360.0)
                .show(ui, |ui| self.info_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.view(ui, rs.as_ref()));

        if self.loaded.is_some() && self.loading.is_none() {
            self.shown_frames += 1;
        }
        if self.timing && self.shown_frames == 2 {
            eprintln!(
                "dm3DView: first frame with the model {:.0} ms after start",
                self.started.elapsed().as_secs_f64() * 1e3
            );
        }
        if let Some(out) = self.shot_and_quit.clone() {
            if self.error.is_some() && self.loaded.is_none() {
                eprintln!("dm3DView: {}", self.error.as_deref().unwrap_or(""));
                std::process::exit(1);
            }
            if self.shown_frames >= 3
                && let Some(rs) = &rs
            {
                match self.screenshot(rs, Some(out.clone())) {
                    Some(_) => eprintln!("dm3DView: screenshot {}", out.display()),
                    None => eprintln!("dm3DView: screenshot failed"),
                }
                self.shot_and_quit = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self) {
        self.remember();
    }
}

fn main() -> eframe::Result<()> {
    let done = run();
    #[cfg(windows)]
    if let Err(e) = &done {
        if sys::other_graphics() {
            return Ok(());
        }
        sys::complain(e);
    }
    done
}

fn run() -> eframe::Result<()> {
    let started = Instant::now();
    sys::console();
    let raw: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // Options are plain text; a file name need not be.
    let args: Vec<String> = raw
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "dm3DView [FILE]\n\nFast 3D model viewer: {}.\n\
             Left drag = orbit, wheel = zoom, H in the window = all controls.\n\n\
             --shade clay|normals   start in another display mode\n\
             --screenshot OUT.png   save an image and quit\n\
             --size WxH             window size (default 1280x800)\n\
             --nav STYLE            mouse as in: standard, onshape, fusion, solidworks, blender\n\
             \x20                      (default: as chosen in Ferret Studio)\n\
             --stats                start with the stats panel open (key F)\n\
             --info                 start with the info panel open (key I)\n\
             --ortho                start in the parallel view (key P)\n\
             --lay X,Y              lay the model on the face at that place of the view\n\
             \x20                      (fractions of its width and height, e.g. 0.5,0.5)\n\
             --save-stl             save it as NAME-oriented.stl as it stands on the plate\n\
             --repair               repair the mesh as soon as it is open\n\
             --time                 print load timings\n\
             --section X|Y|Z[,AT]   start with the model cut open across that axis, AT of the way (0-1)\n\
             --unit mm|cm|m|inch    unit of a file that does not say\n\
             --check FILE...        without a window: open each file, print one line about it",
            load::NAMES
        );
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--check") {
        check(&args[i + 1..]);
        return Ok(());
    }
    let opt = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let shot = opt("--screenshot").map(PathBuf::from);
    let timing = args.iter().any(|a| a == "--time");
    let shade = opt("--shade");
    let size = opt("--size").and_then(|s| {
        let (w, h) = s.split_once('x')?;
        Some([w.parse().ok()?, h.parse().ok()?])
    });
    let valued = [
        "--screenshot",
        "--shade",
        "--size",
        "--lay",
        "--nav",
        "--section",
        "--unit",
    ];
    let file = (0..args.len())
        .find(|&i| {
            let after_option = i > 0 && valued.contains(&args[i - 1].as_str());
            (!args[i].starts_with("--") && !after_option) || (i > 0 && args[i - 1] == "--")
        })
        .map(|i| match args[i].strip_prefix("file://") {
            // The desktop may pass an address; a plain name is taken as it is.
            Some(a) => PathBuf::from(percent_decode(a)),
            None => PathBuf::from(&raw[i]),
        });

    let title = file
        .as_ref()
        .and_then(|f| f.file_name())
        .map(|n| format!("{} — dm3DView", n.to_string_lossy()))
        .unwrap_or_else(|| "dm3DView".into());
    // Pictures for tests look the same whatever the user likes.
    let prefs_file = shot.is_none().then(prefs::file).flatten();
    let prefs = prefs_file
        .as_deref()
        .map_or_else(Prefs::default, Prefs::load);
    let size = size.unwrap_or(prefs.window);
    let mut app = App::new(file, shot, timing, started);
    (app.plate, app.light, app.ortho, app.point) =
        (prefs.plate, prefs.light, prefs.ortho, prefs.point);
    (app.prefs, app.prefs_file) = (prefs, prefs_file);
    app.start_unit = opt("--unit").and_then(|u| {
        ui::UNITS
            .into_iter()
            .find(|k| k.0 == u.to_lowercase())
            .map(|k| k.1)
    });
    app.start_section = opt("--section").and_then(|s| {
        let (axis, at) = s.split_once(',').unwrap_or((&s, "0.5"));
        let axis = "xyz".find(&axis.to_lowercase())?;
        Some(Section {
            axis,
            at: at.parse().ok()?,
            flip: false,
        })
    });
    if let Some(n) = opt("--nav") {
        match Style::named(&n) {
            Some(s) => app.nav.nav = s,
            None => eprintln!("--nav {n}: unknown style, see --help"),
        }
    }
    app.stats = args.iter().any(|a| a == "--stats");
    app.info = args.iter().any(|a| a == "--info");
    app.ortho |= args.iter().any(|a| a == "--ortho");
    app.auto_lay = opt("--lay").and_then(|s| {
        let (x, y) = s.split_once(',')?;
        Some((x.parse().ok()?, y.parse().ok()?))
    });
    app.auto_save = args.iter().any(|a| a == "--save-stl");
    app.auto_repair = args.iter().any(|a| a == "--repair");
    match shade.as_deref() {
        Some("clay") => app.shade = Shade::Clay,
        Some("normals") => app.shade = Shade::Normals,
        _ => {}
    }
    let mut wgpu_options = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(c) = &mut wgpu_options.wgpu_setup {
        c.power_preference = wgpu::PowerPreference::HighPerformance;
        // Wireframe needs polygon line mode; big scans need the largest textures the GPU has.
        c.device_descriptor = Arc::new(|adapter| {
            let f = adapter.features() & wgpu::Features::POLYGON_MODE_LINE;
            let l = adapter.limits();
            wgpu::DeviceDescriptor {
                label: Some("dm3DView"),
                required_features: f,
                required_limits: wgpu::Limits {
                    max_texture_dimension_2d: l.max_texture_dimension_2d,
                    max_buffer_size: l.max_buffer_size,
                    ..wgpu::Limits::default()
                },
                ..Default::default()
            }
        });
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title(&title)
        .with_app_id("dm3dview")
        .with_inner_size(size)
        .with_drag_and_drop(true);
    // On Linux the desktop finds the icon by the name of the program.
    #[cfg(windows)]
    let viewport = match eframe::icon_data::from_png_bytes(include_bytes!(
        "../../../tools/windows/dm3dview.png"
    )) {
        Ok(icon) => viewport.with_icon(icon),
        Err(_) => viewport,
    };
    let options = eframe::NativeOptions {
        viewport,
        wgpu_options,
        ..Default::default()
    };
    eframe::run_native(
        "dm3DView",
        options,
        Box::new(move |cc| {
            // The first file started loading before the window existed.
            if let Ok(mut c) = app.ctx_slot.lock() {
                *c = Some(cc.egui_ctx.clone());
            }
            theme::install(&cc.egui_ctx);
            cc.egui_ctx.request_repaint();
            Ok(Box::new(app))
        }),
    )
}

/// `--check FILE...`: opens each file without a window and prints one line about it.
fn check(files: &[String]) {
    for f in files {
        let p = Path::new(f);
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let t = Instant::now();
        let r = std::panic::catch_unwind(|| load::load(p, &|_| {}));
        let open = t.elapsed().as_secs_f64();
        match r {
            Ok(Ok(m)) => {
                let a = analysis::analyze(&m);
                let (lo, hi) = m.bounds();
                let s = hi - lo;
                println!(
                    "ok    {open:6.2}s +{:5.2}s  {:>9} tri {:>8} vtx {:>4} parts {:>3} mat {:>2} tex  {:.2} x {:.2} x {:.2} mm  vol {:.2} cm3  open {} shared {} shells {}  {}  {name}  {}",
                    a.seconds,
                    m.triangles(),
                    m.verts.len(),
                    m.parts.len(),
                    m.materials.len(),
                    m.textures.len(),
                    s.x,
                    s.y,
                    s.z,
                    a.volume / 1000.0,
                    a.open_edges,
                    a.nonmanifold_edges,
                    a.shells,
                    m.format,
                    m.notes.join("; "),
                );
            }
            Ok(Err(e)) => println!("error {open:6.2}s  {name}: {e}"),
            Err(_) => println!("PANIC {open:6.2}s  {name}"),
        }
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(group(12), "12");
        assert_eq!(percent_decode("/a%20b/%C8%9B.stl"), "/a b/ț.stl");
        let c = Camera {
            target: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            dist: 10.0,
        };
        // Yaw 0, pitch 0: looking along +Y from the front.
        assert!((c.eye() - Vec3::new(0.0, -10.0, 0.0)).length() < 1e-5);
        let p = c.view().transform_point3(Vec3::ZERO);
        assert!((p - Vec3::new(0.0, 0.0, -10.0)).length() < 1e-5);
    }

    /// The plate follows the lowest point of the model after the user turns it.
    #[test]
    fn floor_follows_turn() {
        let mut m = Model::new("test");
        // A 10 × 20 × 40 mm box (two corners are enough for its extent).
        for p in [[0.0, 0.0, 0.0], [10.0, 20.0, 40.0], [10.0, 0.0, 0.0]] {
            m.verts.push(model::Vtx {
                pos: p,
                ..Default::default()
            });
        }
        m.indices = vec![0, 1, 2];
        m.finish();
        let (lo, hi) = m.bounds();
        let mut a = App::new(None, None, false, Instant::now());
        a.loaded = Some(Loaded {
            model: Arc::new(m),
            path: PathBuf::from("x.stl"),
            lo,
            hi,
            load_time: Duration::ZERO,
            file_size: 0,
            modified: None,
            unit: 1.0,
        });
        assert!(a.floor().abs() < 1e-4);
        // Lay it on its side: 90° about X through the centre (5, 10, 20).
        a.turn = glam::Quat::from_rotation_x(FRAC_PI_2);
        // The 20 mm (y) extent becomes vertical: lowest z = 20 - 10 = 10.
        assert!((a.floor() - 10.0).abs() < 1e-3, "{}", a.floor());
    }

    /// A 10 × 20 × 40 mm closed box, opened in an `App`.
    fn app_with_box() -> App {
        let mut m = Model::new("test");
        let c = |x: f32, y: f32, z: f32| [x * 10.0, y * 20.0, z * 40.0];
        let quads = [
            [c(0., 0., 0.), c(0., 1., 0.), c(1., 1., 0.), c(1., 0., 0.)],
            [c(0., 0., 1.), c(1., 0., 1.), c(1., 1., 1.), c(0., 1., 1.)],
            [c(0., 0., 0.), c(1., 0., 0.), c(1., 0., 1.), c(0., 0., 1.)],
            [c(0., 1., 0.), c(0., 1., 1.), c(1., 1., 1.), c(1., 1., 0.)],
            [c(0., 0., 0.), c(0., 0., 1.), c(0., 1., 1.), c(0., 1., 0.)],
            [c(1., 0., 0.), c(1., 1., 0.), c(1., 1., 1.), c(1., 0., 1.)],
        ];
        for q in quads {
            let b = m.verts.len() as u32;
            for p in q {
                m.verts.push(model::Vtx {
                    pos: p,
                    ..Default::default()
                });
            }
            m.indices
                .extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }
        m.finish();
        let (lo, hi) = m.bounds();
        let mut a = App::new(None, None, false, Instant::now());
        a.loaded = Some(Loaded {
            model: Arc::new(m),
            path: PathBuf::from("x.stl"),
            lo,
            hi,
            load_time: Duration::ZERO,
            file_size: 0,
            modified: None,
            unit: 1.0,
        });
        a.radius = (hi - lo).length() / 2.0;
        a
    }

    #[test]
    fn lay_flat_puts_the_clicked_face_down() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        for (ortho, yaw) in [(false, 0.0f32), (true, FRAC_PI_2), (false, 2.0)] {
            let mut a = app_with_box();
            a.ortho = ortho;
            a.aspect = rect.aspect_ratio();
            // Look level at one side of the box; the centre of the view is on that side.
            a.cam = a.framed(Some((yaw, 0.0)));
            let centre = rect.center();
            let seen = a
                .pick(rect, centre)
                .expect("the box is in the middle of the view");
            assert!(a.lay_on_face(rect, centre));
            // The point that was clicked is now at the lowest height of the model: on the plate.
            // (Before the turn, file and world coordinates were the same.)
            let now = a.model_matrix().transform_point3(seen);
            let floor = a.floor();
            let l = a.loaded.as_ref().unwrap();
            assert!(
                (now.z - floor).abs() < 1e-3,
                "yaw {yaw}: {} vs {floor}",
                now.z
            );
            // And the box stands as tall as it was deep along the view before.
            let mm = a.model_matrix();
            let top = -l.model.min_along(-mm.row(2).xyz()) + mm.row(2).w;
            let tall = top - floor;
            assert!(
                [10.0f32, 20.0, 40.0]
                    .iter()
                    .any(|d| (tall - d).abs() < 1e-2),
                "yaw {yaw}: height {tall}"
            );
        }
        // A click beside the model changes nothing.
        let mut a = app_with_box();
        a.cam = a.framed(Some((0.0, 0.0)));
        assert!(!a.lay_on_face(rect, egui::pos2(2.0, 2.0)));
        assert_eq!(a.turn, glam::Quat::IDENTITY);
    }

    #[test]
    fn a_section_hides_what_is_cut_away() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mut a = app_with_box();
        a.aspect = rect.aspect_ratio();
        // From the front: the front face (y = 0) is met first.
        a.cam = a.framed(Some((0.0, 0.0)));
        assert!(a.pick(rect, rect.center()).unwrap().y.abs() < 1e-3);
        // The front half cut away.
        a.toggle_section();
        assert_eq!(
            a.section,
            Some(Section {
                axis: 1,
                at: 0.5,
                flip: true
            })
        );
        // A solid box is met at the cut itself, not at the wall behind it.
        let p = a.pick_corner(rect, rect.center()).unwrap();
        assert!((p.0.y - 10.0).abs() < 1e-2 && !p.1, "{p:?}");
        // Close to its rim the rim is taken: x = 10 at the cut.
        let c = a.project(rect, Vec3::new(10.0, 10.0, 20.0)).unwrap();
        let p = a.pick_corner(rect, c + egui::vec2(4.0, 0.0)).unwrap();
        assert!(
            (p.0.x - 10.0).abs() < 1e-3 && (p.0.y - 10.0).abs() < 1e-2 && p.1,
            "{p:?}"
        );
        // Also when the model has been turned about its centre.
        a.turn = glam::Quat::from_rotation_z(FRAC_PI_2);
        let (lo, ext) = a.plate_box();
        assert!((lo - Vec3::new(-5.0, 5.0, 0.0)).length() < 1e-3, "{lo}");
        assert!((ext - Vec3::new(20.0, 10.0, 40.0)).length() < 1e-3, "{ext}");
        assert!((a.pick(rect, rect.center()).unwrap().y - 10.0).abs() < 1e-2);
    }

    #[test]
    fn measuring_takes_the_corner_nearby() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mut a = app_with_box();
        a.aspect = rect.aspect_ratio();
        a.cam = a.framed(Some((0.0, 0.0)));
        let c = a.project(rect, Vec3::new(10.0, 0.0, 40.0)).unwrap();
        let (p, corner) = a.pick_corner(rect, c + egui::vec2(-4.0, 4.0)).unwrap();
        assert!(
            corner && p.distance(Vec3::new(10.0, 0.0, 40.0)) < 1e-4,
            "{p}"
        );
        assert!(
            !a.pick_corner(rect, rect.center() + egui::vec2(20.0, 0.0))
                .unwrap()
                .1
        );
    }

    #[test]
    fn circle_through_three_points() {
        let m = Vec3::new(3.0, -2.0, 7.0);
        let at = |a: f32| m + 4.0 * Vec3::new(a.cos(), 0.6 * a.sin(), 0.8 * a.sin());
        let (c, r, x, y) = circle(at(0.3), at(1.0), at(4.0)).unwrap();
        assert!(c.distance(m) < 1e-4 && (r - 4.0).abs() < 1e-4, "{c} {r}");
        assert!(x.dot(y).abs() < 1e-5);
        assert!(circle(Vec3::ZERO, Vec3::X, Vec3::X * 3.0).is_none());
    }

    #[test]
    fn a_click_on_an_axis_looks_along_it() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mut a = app_with_box();
        a.cam = a.framed(Some((0.5, 0.4)));
        let c = rect.left_bottom() + egui::vec2(56.0, -56.0);
        // Up on the screen is the end of Z: from above.
        let up = a.axis_view(rect, c - egui::vec2(0.0, 36.0 * 0.4f32.cos()));
        assert!(up.unwrap().pitch > 1.5);
        assert!(a.axis_view(rect, c + egui::vec2(200.0, 0.0)).is_none());
        // With Y up in the file, its Y axis points up.
        a.up = Up::Y;
        let up = a.axis_view(rect, c - egui::vec2(0.0, 36.0 * 0.4f32.cos()));
        assert!(up.unwrap().pitch > 1.5);
    }

    #[test]
    fn unit_of_the_file() {
        let mut a = app_with_box();
        a.set_unit(25.4);
        assert!((a.plate_box().1 - Vec3::new(254.0, 508.0, 1016.0)).length() < 1e-2);
        a.set_unit(1.0);
        assert!((a.plate_box().1 - Vec3::new(10.0, 20.0, 40.0)).length() < 1e-3);
    }

    /// A file that cannot be read must not stop the walk through its folder.
    #[test]
    fn stepping_over_a_broken_file() {
        let d = std::env::temp_dir().join(format!("dm3dview-step-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for n in ["a.off", "b.off", "c.off", "notes.txt"] {
            std::fs::write(d.join(n), b"rubbish").unwrap();
        }
        let mut a = App::new(Some(d.join("a.off")), None, false, Instant::now());
        a.step_file(1);
        // It fails to load: the next step goes on from it all the same.
        a.loading = None;
        assert_eq!(a.place_in_folder(), (Some(1), 3));
        a.step_file(1);
        assert_eq!(a.last, Some(d.join("c.off")));
        a.step_file(1);
        assert_eq!(a.last, Some(d.join("a.off")));
        std::fs::remove_dir_all(d).ok();
    }
}
