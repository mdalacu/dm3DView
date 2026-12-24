//! The model information panel (key I): size as it stands on the plate, area, volume,
//! weight when printed, whether it is a closed solid, mesh counts, colour, file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use eframe::egui::{self, Color32, RichText};
use glam::{Vec3, Vec4Swizzles};

use crate::analysis::{self, Analysis};
use crate::model::Up;
use crate::ui::UNITS;
use crate::{App, count, gpu, group, load, repair, sys, theme};

/// Density (g/cm³) of common filaments, for the weight of a solid (100 % infill) print.
const FILAMENTS: [(&str, f64); 4] = [("PLA", 1.24), ("PETG", 1.27), ("ABS", 1.04), ("TPU", 1.21)];

const OK: Color32 = Color32::from_rgb(61, 214, 140);
const WARN: Color32 = theme::WARN;

/// One row: label, value, optional colour.
type Row = (String, String, Option<Color32>);

fn row(k: &str, v: impl Into<String>) -> Row {
    (k.to_string(), v.into(), None)
}

fn colored(k: &str, v: impl Into<String>, c: Color32) -> Row {
    (k.to_string(), v.into(), Some(c))
}

/// "12.5 mm"-style numbers with a sensible number of decimals.
fn mm(v: f32) -> String {
    if v.abs() >= 100.0 {
        format!("{v:.1} mm")
    } else {
        format!("{v:.2} mm")
    }
}

/// The same text with spaces that do not end a line between a number and what it counts
/// ("50 %"), and inside the short items of a list ("PLA 9 g").
fn unbroken(s: &str) -> String {
    const FIXED: &str = "\u{a0}";
    let items: Vec<String> = s
        .split(" · ")
        .map(|item| {
            if s.contains(" · ") && item.chars().count() <= 14 {
                return item.replace(' ', FIXED);
            }
            let mut out = String::with_capacity(item.len() + 8);
            let mut chars = item.chars().peekable();
            let mut last = ' ';
            while let Some(c) = chars.next() {
                let unit = |n: &char| *n == '%' || n.is_alphabetic();
                if c == ' ' && last.is_ascii_digit() && chars.peek().is_some_and(unit) {
                    out.push_str(FIXED);
                } else {
                    out.push(c);
                }
                last = c;
            }
            out
        })
        .collect();
    items.join(&format!("{FIXED}· "))
}

/// "2026-12-23 18:40", in the time zone of the computer.
fn local_time(t: std::time::SystemTime) -> Option<String> {
    let s = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let tm = sys::local_tm(s.try_into().ok()?)?;
    Some(format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    ))
}

/// NAME.stl, which may take the place of one this program wrote before, but of no other file:
/// then NAME-2.stl and so on.
fn free_name(dir: &Path, name: &str) -> Option<PathBuf> {
    let ours = |p: &Path| {
        let mut head = [0u8; 8];
        std::fs::File::open(p)
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
            .is_ok()
            && &head == b"dm3DView"
    };
    (1..1000)
        .map(|i| match i {
            1 => dir.join(format!("{name}.stl")),
            _ => dir.join(format!("{name}-{i}.stl")),
        })
        .find(|p| !p.exists() || ours(p))
}

impl App {
    /// The model's box as it sits on the plate (up axis and turn applied): lowest corner in the
    /// world, and size.
    pub(crate) fn plate_box(&mut self) -> (Vec3, Vec3) {
        let key = (self.turn, self.up, self.gen_);
        if let Some((k, b)) = self.extent_cache
            && k == key
        {
            return b;
        }
        let Some(l) = &self.loaded else {
            return (Vec3::ZERO, Vec3::ZERO);
        };
        let mm = self.model_matrix();
        let at = mm.w_axis.xyz();
        let lo = at + Vec3::from_array([0, 1, 2].map(|i| l.model.min_along(mm.row(i).xyz())));
        let hi = at - Vec3::from_array([0, 1, 2].map(|i| l.model.min_along(-mm.row(i).xyz())));
        let b = (lo, hi - lo);
        self.extent_cache = Some((key, b));
        b
    }

    /// Starts the mesh analysis in the background for the current model, once.
    fn analysis(&mut self) -> Option<&Analysis> {
        if let Some((g, rx)) = &self.analysis_rx {
            if let Ok(a) = rx.try_recv() {
                self.analysis = Some((*g, a));
                self.analysis_rx = None;
            }
        }
        let current = self.analysis.as_ref().is_some_and(|(g, _)| *g == self.gen_);
        let running = self
            .analysis_rx
            .as_ref()
            .is_some_and(|(g, _)| *g == self.gen_);
        if !current && !running {
            if let Some(l) = &self.loaded {
                let m = Arc::clone(&l.model);
                let (tx, rx) = mpsc::channel();
                let slot = self.ctx_slot.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(analysis::analyze(&m));
                    if let Some(c) = slot.lock().ok().and_then(|c| c.clone()) {
                        c.request_repaint();
                    }
                });
                self.analysis_rx = Some((self.gen_, rx));
            }
        }
        self.analysis
            .as_ref()
            .filter(|(g, _)| *g == self.gen_)
            .map(|(_, a)| a)
    }

    fn info_sections(&mut self) -> Vec<(&'static str, Vec<Row>)> {
        let (lo, ext) = self.plate_box();
        let rot = self.model_matrix();
        let a = self.analysis().cloned();
        let Some(l) = &self.loaded else {
            return Vec::new();
        };
        let m = &l.model;
        let mut out = Vec::new();

        let mut size = vec![
            row("Width (X)", mm(ext.x)),
            row("Depth (Y)", mm(ext.y)),
            row("Height (Z)", mm(ext.z)),
        ];
        size.push(row(
            "Bounding box",
            format!(
                "{:.1} × {:.1} × {:.1} cm = {:.1} cm³",
                ext.x / 10.0,
                ext.y / 10.0,
                ext.z / 10.0,
                f64::from(ext.x * ext.y * ext.z) / 1000.0
            ),
        ));
        if self.turn != glam::Quat::IDENTITY {
            size.push(colored("", "(as it sits now, turned on the plate)", WARN));
        }
        out.push(("Size", size));

        if m.points {
            out.push((
                "Point cloud",
                vec![
                    row("Points", group(m.verts.len())),
                    row("", "no faces: no surface or volume"),
                ],
            ));
        } else if let Some(a) = &a {
            let vol = a.volume.abs();
            let closed = a.watertight();
            // No open edges: the volume is exact even if some edges are shared by more than
            // two faces (parts that touch, as in multi-colour 3MF files).
            let sealed = a.triangles > 0 && a.open_edges == 0;
            let mut solid = vec![row("Surface area", format!("{:.2} cm²", a.area / 100.0))];
            if sealed {
                solid.push(row("Volume", format!("{:.2} cm³", vol / 1000.0)));
            } else {
                solid.push(colored(
                    "Volume",
                    format!(
                        "≈ {:.2} cm³ (approximate: the surface is not closed)",
                        vol / 1000.0
                    ),
                    WARN,
                ));
            }
            let w: Vec<String> = FILAMENTS
                .iter()
                .map(|(n, d)| format!("{n} {:.0} g", vol / 1000.0 * d))
                .collect();
            solid.push(row("Weight (solid)", w.join(" · ")));
            let len_m = vol / (std::f64::consts::PI * 0.875 * 0.875) / 1000.0;
            solid.push(row(
                "Filament 1.75 mm",
                format!("{len_m:.1} m (100 % infill)"),
            ));
            if vol > 1e-6 {
                // File coordinates can be anywhere (a 3MF keeps the object's place on the
                // print bed), so measure from the box's lowest corner, as it sits on the plate.
                let c = rot.transform_point3(a.centroid) - lo;
                let pct = c / ext.max(Vec3::splat(1e-6)) * 100.0;
                solid.push(row(
                    "Centre of mass",
                    format!("x {:.1}  y {:.1}  z {:.1} mm", c.x, c.y, c.z),
                ));
                solid.push(row(
                    "",
                    format!(
                        "from the box's lowest corner ({:.0} % · {:.0} % · {:.0} % of the size)",
                        pct.x, pct.y, pct.z
                    ),
                ));
            }
            out.push(("Volume and weight", solid));

            let mut mesh = vec![
                row("Triangles", group(a.triangles)),
                row("Vertices", format!("{} (unique)", group(a.vertices))),
                row("Edges", group(a.edges)),
                row("Separate bodies", a.shells.to_string()),
            ];
            if let Some(g) = a.genus() {
                mesh.push(row(
                    "Tunnels",
                    format!("{g} (holes through the object, like a mug's handle)"),
                ));
            }
            if closed {
                mesh.push(colored("Watertight", "yes", OK));
            } else if sealed {
                mesh.push(colored(
                    "Watertight",
                    "no holes, but some edges join more than 2 faces",
                    WARN,
                ));
            } else {
                mesh.push(colored(
                    "Holes",
                    format!("{} ({} open edges)", a.holes, group(a.open_edges)),
                    WARN,
                ));
            }
            if a.nonmanifold_edges > 0 {
                mesh.push(colored(
                    "Non-manifold edges",
                    format!(
                        "{} (shared by more than 2 faces)",
                        group(a.nonmanifold_edges)
                    ),
                    WARN,
                ));
            }
            if a.degenerate > 0 {
                mesh.push(colored(
                    "Degenerate faces",
                    format!("{} (zero area)", group(a.degenerate)),
                    WARN,
                ));
            }
            if sealed {
                if a.volume < 0.0 {
                    mesh.push(colored("Orientation", "faces point inwards", WARN));
                } else {
                    mesh.push(colored("Orientation", "faces point outwards", OK));
                }
            }
            let printable = closed && a.volume > 0.0 && a.degenerate == 0;
            mesh.push(if printable {
                colored("For printing", "✔ closed solid, ready to slice", OK)
            } else if sealed {
                colored(
                    "For printing",
                    "usable, with small defects (the slicer repairs them)",
                    WARN,
                )
            } else {
                colored(
                    "For printing",
                    "⚠ not closed: repair it (e.g. fill the holes) before slicing",
                    WARN,
                )
            });
            mesh.push(row("", format!("analysed in {:.2} s", a.seconds)));
            out.push(("Mesh", mesh));
        } else {
            out.push(("Mesh", vec![row("", "analysing…")]));
        }

        let mut col = Vec::new();
        if m.textures.is_empty() {
            col.push(row(
                "Colour",
                if m.has_vcolor {
                    "vertex colours".to_string()
                } else if m.materials.len() > 1 {
                    format!("{} material colours", m.materials.len())
                } else {
                    "no colour".to_string()
                },
            ));
        } else {
            let t: Vec<String> = m
                .textures
                .iter()
                .map(|t| format!("{}×{}", t.w, t.h))
                .collect();
            col.push(row("Texture", t.join(", ")));
        }
        col.push(row(
            "Parts",
            format!(
                "{}, {}",
                count(m.parts.len(), "part", "parts"),
                count(m.materials.len(), "material", "materials")
            ),
        ));
        col.push(row(
            "Up axis",
            match self.up {
                Up::Z => "Z",
                Up::Y => "Y",
            },
        ));
        for n in &m.notes {
            col.push(colored("Note", n.clone(), WARN));
        }
        out.push(("Appearance", col));

        let mut file = vec![
            row(
                "Name",
                l.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            row(
                "Folder",
                l.path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            ),
            row(
                "Format",
                format!("{} · {:.2} MB", m.format, l.file_size as f64 / 1e6),
            ),
        ];
        if let Some(t) = l.modified.and_then(local_time) {
            file.push(row("Modified", t));
        }
        file.push(row(
            "Opened in",
            format!("{:.2} s", l.load_time.as_secs_f64()),
        ));
        out.push(("File", file));
        out
    }

    /// Repairs the open model on a background thread (`poll_repair` takes the result).
    pub(crate) fn start_repair(&mut self) {
        let Some(l) = &self.loaded else { return };
        if self.repair_rx.is_some() || l.model.points {
            return;
        }
        let m = Arc::clone(&l.model);
        let (tx, rx) = mpsc::channel();
        let slot = self.ctx_slot.clone();
        std::thread::spawn(move || {
            let _ = tx.send(repair::repair(&m));
            if let Some(c) = slot.lock().ok().and_then(|c| c.clone()) {
                c.request_repaint();
            }
        });
        self.repair_rx = Some((self.gen_, rx));
    }

    /// Puts a finished repair in place of the model (only if the same model is still open).
    pub(crate) fn poll_repair(&mut self) {
        if self.auto_repair
            && self.repair_rx.is_none()
            && self.loaded.is_some()
            && !self.repaired.as_ref().is_some_and(|(g, _)| *g == self.gen_)
        {
            self.start_repair();
        }
        let Some((g, rx)) = &self.repair_rx else {
            return;
        };
        let fixed = match rx.try_recv() {
            Ok(f) => f,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.repair_rx = None;
                return;
            }
        };
        let g = *g;
        self.repair_rx = None;
        let Some(l) = self.loaded.as_mut().filter(|_| g == self.gen_) else {
            return;
        };
        let r = fixed.apply(Arc::make_mut(&mut l.model));
        self.gen_ += 1;
        self.toast(format!("repaired: {}", r.summary()));
        self.repaired = Some((self.gen_, r));
    }

    /// Writes NAME-repaired.stl next to the file (or in the home folder if that fails).
    fn save_repaired(&mut self) {
        self.save_stl("repaired", glam::Mat4::IDENTITY);
    }

    /// Saves the model as it stands on the plate: turned as shown, Z up, resting on z = 0.
    pub(crate) fn save_oriented(&mut self) {
        let floor = self.floor();
        let to = glam::Mat4::from_translation(Vec3::new(0.0, 0.0, -floor)) * self.model_matrix();
        self.save_stl("oriented", to);
    }

    /// Writes NAME-`suffix`.stl next to the file (or in the home folder if that fails), every
    /// point moved by `to`.
    fn save_stl(&mut self, suffix: &str, to: glam::Mat4) {
        let Some(l) = &self.loaded else { return };
        if l.model.points {
            self.toast("a point cloud has no surface to save as STL");
            return;
        }
        let stem = l
            .path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "model".into());
        // Beside the file; in the home folder if one may not write there.
        let mut dirs = vec![l.path.parent().map(Path::to_path_buf).unwrap_or_default()];
        dirs.extend(sys::home());
        let mut msg = format!("could not save {stem}-{suffix}.stl");
        for d in dirs {
            let Some(p) = free_name(&d, &format!("{stem}-{suffix}")) else {
                continue;
            };
            // Whole or not at all: a full disk must not leave half a model behind.
            let tmp = p.with_extension("stl.part");
            let done = repair::write_stl_moved(&l.model, &to, &tmp)
                .and_then(|()| std::fs::rename(&tmp, &p));
            if done.is_ok() {
                msg = format!("saved: {}", p.display());
                break;
            }
            let _ = std::fs::remove_file(&tmp);
        }
        self.toast(msg);
    }

    /// The unit of a file that does not say, to choose.
    fn unit_ui(&mut self, ui: &mut egui::Ui) {
        let Some(l) = self.loaded.as_ref().filter(|l| load::unitless(&l.path)) else {
            return;
        };
        let mut unit = l.unit;
        ui.horizontal(|ui| {
            ui.label("Unit of the file").on_hover_text(
                "this format does not say in which unit its numbers are; printing uses mm",
            );
            let all = UNITS.map(|(n, k)| (k, n, ""));
            theme::segmented(ui, &mut unit, &all);
        });
        if unit != l.unit {
            self.unit_asked = true;
            self.set_unit(unit);
        }
    }

    /// The switch that shows the open and over-shared edges on the model.
    fn defects_ui(&mut self, ui: &mut egui::Ui) {
        let Some((open, shared)) = self
            .analysis
            .as_ref()
            .filter(|(g, _)| *g == self.gen_)
            .map(|(_, a)| (a.open_edges, a.nonmanifold_edges))
        else {
            return;
        };
        if open + shared == 0 {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.show_defects, "Show on the model:");
            // A swatch of the line colour, then what it marks.
            let key = |ui: &mut egui::Ui, c: egui::Color32, what: &str| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 4.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 1.0, c);
                ui.label(what);
            };
            if open > 0 {
                key(
                    ui,
                    egui::Color32::from_rgb(255, 70, 50),
                    "open edges (holes)",
                );
            }
            if shared > 0 {
                key(
                    ui,
                    egui::Color32::from_rgb(255, 205, 40),
                    "edges of more than 2 faces",
                );
            }
        });
        let n = open + shared;
        if self.show_defects && n > analysis::DEFECTS_DRAWN {
            ui.checkbox(&mut self.all_defects, format!("Draw all {}", group(n)))
                .on_hover_text(format!(
                    "takes {} MB of the graphics card's memory, and turning the model may get slower",
                    group((n * gpu::LINE_BYTES).div_ceil(1_000_000))
                ));
            // Always a line, or the switch would move away from the mouse that clicks it.
            let t = match self.edges_drawn {
                d if d < n => format!("now {}, spread over the whole model", group(d)),
                _ => "now all of them".into(),
            };
            ui.label(RichText::new(t).weak());
        }
    }

    /// The repair button under the mesh details, or what the repair did.
    fn repair_ui(&mut self, ui: &mut egui::Ui) {
        let Some(a) = self
            .analysis
            .as_ref()
            .filter(|(g, _)| *g == self.gen_)
            .map(|(_, a)| a.clone())
        else {
            return;
        };
        if a.triangles == 0 {
            return;
        }
        let done = self
            .repaired
            .as_ref()
            .filter(|(g, _)| *g == self.gen_)
            .map(|(_, r)| r.clone());
        if let Some(r) = done {
            ui.label(RichText::new(format!("🔧 Repaired: {}.", r.summary())).color(OK));
            if a.nonmanifold_edges > 0 {
                ui.label(
                    RichText::new(
                        "Edges joining more than 2 faces stay (touching parts); slicers handle them.",
                    )
                    .weak(),
                );
            }
            if ui
                .button("💾 Save repaired copy (STL)")
                .on_hover_text(
                    "Writes NAME-repaired.stl next to the file; the original is not changed. \
                     STL keeps the shape only, not the colours.",
                )
                .clicked()
            {
                self.save_repaired();
            }
        } else if self.repair_rx.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("repairing…");
            });
        } else if !(a.watertight() && a.volume > 0.0 && a.degenerate == 0)
            && ui
                .button("🔧 Repair mesh")
                .on_hover_text(
                    "Removes degenerate and duplicate faces, turns every face outwards and fills \
                     the holes. The file is not changed: save a repaired copy afterwards.",
                )
                .clicked()
        {
            self.start_repair();
        }
    }

    /// The side panel itself.
    pub(crate) fn info_panel(&mut self, ui: &mut egui::Ui) {
        let sections = self.info_sections();
        ui.horizontal(|ui| {
            ui.heading("Information");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("✖").on_hover_text("close (I)").clicked() {
                    self.info = false;
                }
                if ui
                    .button("📋 Copy")
                    .on_hover_text("copy all the information as text")
                    .clicked()
                {
                    let mut t = String::new();
                    for (s, rows) in &sections {
                        t.push_str(&format!("{s}\n"));
                        for (k, v, _) in rows {
                            t.push_str(&format!(
                                "  {k}{}{v}\n",
                                if k.is_empty() { "" } else { ": " }
                            ));
                        }
                    }
                    ui.ctx().copy_text(t);
                    self.toast("information copied");
                }
            });
        });
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (s, rows) in &sections {
                ui.add_space(4.0);
                ui.label(RichText::new(*s).strong().size(15.0));
                egui::Grid::new(*s)
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .show(ui, |ui| {
                        for (k, v, c) in rows {
                            ui.label(RichText::new(k).weak());
                            let mut t = RichText::new(unbroken(v));
                            if let Some(c) = c {
                                t = t.color(*c);
                            }
                            ui.add(egui::Label::new(t).wrap());
                            ui.end_row();
                        }
                    });
                if *s == "Size" {
                    self.unit_ui(ui);
                }
                if *s == "Mesh" {
                    self.defects_ui(ui);
                    self.repair_ui(ui);
                }
                ui.add_space(6.0);
            }
        });
        // The analysis finishes on its own thread: keep looking for it.
        if self.analysis_rx.is_some() || self.repair_rx.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_keep_their_units() {
        assert_eq!(
            unbroken("PLA 9 g · PETG 10 g").replace('\u{a0}', "_"),
            "PLA_9_g_· PETG_10_g"
        );
        assert_eq!(
            unbroken("from the lowest corner (50 % · 23 % of the size)").replace('\u{a0}', "_"),
            "from the lowest corner (50_%_· 23_% of the size)"
        );
        assert_eq!(unbroken("x 1.5  y 2"), "x 1.5  y 2");
    }

    #[test]
    fn dates() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_767_225_600 + 43_200);
        // Noon in Greenwich is the same day nearly everywhere.
        assert!(
            local_time(t).unwrap().starts_with("2026-01-0"),
            "{:?}",
            local_time(t)
        );
    }

    #[test]
    fn other_files_are_not_overwritten() {
        let d = std::env::temp_dir().join(format!("dm3dview-names-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(free_name(&d, "a"), Some(d.join("a.stl")));
        std::fs::write(d.join("a.stl"), b"dm3DView and so on").unwrap();
        assert_eq!(free_name(&d, "a"), Some(d.join("a.stl")));
        std::fs::write(d.join("a.stl"), b"solid of someone else").unwrap();
        assert_eq!(free_name(&d, "a"), Some(d.join("a-2.stl")));
        std::fs::remove_dir_all(d).ok();
    }
}
