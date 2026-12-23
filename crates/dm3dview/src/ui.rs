//! The window around the picture: tool bar, menus, status line, start page, the strips of the
//! section and measuring tools, the axes that turn the view, help.

use std::f32::consts::{FRAC_PI_2, PI};

use eframe::egui::{self, Align2, Color32, FontId, RichText, vec2};
use eframe::egui_wgpu;
use glam::Vec3;
use view_nav::Move;

use crate::model::Up;
use crate::theme::{self, FAINT, MUTED, TEXT, WARN, check, segmented, strip, tool};
use crate::{App, Camera, Measure, Section, Shade, group, load};

/// Units a file without one may be in, and their length in mm.
pub const UNITS: [(&str, f32); 4] = [("mm", 1.0), ("cm", 10.0), ("m", 1000.0), ("inch", 25.4)];

/// Yaw and pitch of the six standard views.
const VIEWS: [(&str, &str, f32, f32); 6] = [
    ("Front", "1", 0.0, 0.0),
    ("Right", "3", FRAC_PI_2, 0.0),
    ("Top", "7", 0.0, 1.5699),
    ("Back", "Ctrl+1", PI, 0.0),
    ("Left", "Ctrl+3", -FRAC_PI_2, 0.0),
    ("Bottom", "Ctrl+7", 0.0, -1.5699),
];

impl App {
    pub(crate) fn toolbar(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        let ctx = ui.ctx().clone();
        // Wrapped: on a narrow window the buttons go on a second row instead of off the edge.
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("📂 Open")
                .on_hover_text("open a model (Ctrl+O), or drop it on the window")
                .clicked()
            {
                self.open_dialog(&ctx);
            }
            if self.loaded.is_none() {
                return;
            }
            let (at, n) = self.place_in_folder();
            if n > 1 {
                ui.spacing_mut().item_spacing.x = 3.0;
                if ui
                    .button("◀")
                    .on_hover_text("previous file in the folder (←)")
                    .clicked()
                {
                    self.step_file(-1);
                }
                if ui
                    .button("▶")
                    .on_hover_text("next file in the folder (→)")
                    .clicked()
                {
                    self.step_file(1);
                }
                if let Some(i) = at {
                    ui.label(RichText::new(format!("{} / {n}", i + 1)).color(MUTED));
                }
                ui.spacing_mut().item_spacing.x = 6.0;
            }
            ui.separator();
            segmented(
                ui,
                &mut self.shade,
                &[
                    (
                        Shade::Color,
                        "Colours",
                        "the model's colours and texture (C)",
                    ),
                    (Shade::Clay, "Clay", "plain grey, to see the shape (C)"),
                    (
                        Shade::Normals,
                        "Normals",
                        "which way the surface faces, as colours (C)",
                    ),
                ],
            );
            ui.separator();
            if tool(
                ui,
                "📏 Measure",
                self.measure,
                "distances, hole diameters and angles between points you click (M)",
            ) {
                self.toggle_measure();
            }
            if tool(
                ui,
                "✂ Section",
                self.section.is_some(),
                "cut the model open to look inside (X)",
            ) {
                self.toggle_section();
            }
            if tool(
                ui,
                "⬇ Lay flat",
                self.lay_flat,
                "click a face of the model: it is turned so that face lies on the plate, e.g. to \
                 choose how it will be printed (D)",
            ) {
                self.toggle_lay_flat();
            }
            if self.turn != glam::Quat::IDENTITY
                && ui
                    .button("↺ Undo turn")
                    .on_hover_text("stand the model as it is in the file (R)")
                    .clicked()
            {
                self.turn = glam::Quat::IDENTITY;
                self.points.clear();
            }
            ui.separator();
            ui.menu_button("View ⏷", |ui| self.view_menu(ui));
            ui.menu_button("Save ⏷", |ui| self.save_menu(ui, rs));
            if tool(
                ui,
                "ℹ Info",
                self.info,
                "size, volume, weight, whether it is ready to print (I)",
            ) {
                self.info = !self.info;
            }
            if ui
                .button("?")
                .on_hover_text("all mouse moves and keys (H)")
                .clicked()
            {
                self.help = !self.help;
            }
        });
    }

    fn view_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_width(280.0);
        egui::Grid::new("views").spacing([6.0, 6.0]).show(ui, |ui| {
            for (i, (name, key, yaw, pitch)) in VIEWS.into_iter().enumerate() {
                let b = egui::Button::new(name).min_size(vec2(84.0, 0.0));
                if ui.add(b).on_hover_text(key).clicked() {
                    let c = self.framed(Some((yaw, pitch)));
                    self.go(c);
                }
                if i % 3 == 2 {
                    ui.end_row();
                }
            }
        });
        if ui
            .button("Show the whole model")
            .on_hover_text("Home; or double click beside the model")
            .clicked()
        {
            let c = self.framed(None);
            self.go(c);
        }
        ui.separator();
        check(
            ui,
            &mut self.ortho,
            "Parallel view",
            "P",
            "no perspective: equal lengths look equal near and far",
        );
        check(
            ui,
            &mut self.plate,
            "Reference plate",
            "G",
            "1 cm squares, thick lines every 10 cm; Ctrl + drag turns the model on it",
        );
        if self.renderer.as_ref().is_some_and(|r| r.has_wireframe()) {
            check(ui, &mut self.wire, "Triangles", "W", "draw their edges");
        }
        if self
            .loaded
            .as_ref()
            .is_some_and(|l| !l.model.lines.is_empty())
        {
            check(
                ui,
                &mut self.lines,
                "Edges",
                "E",
                "draw the edges of the part, as in a CAD program",
            );
        }
        check(
            ui,
            &mut self.flat,
            "Facets",
            "T",
            "every triangle flat, without smoothing",
        );
        check(
            ui,
            &mut self.light,
            "Light",
            "L",
            "off: the colours exactly as they are in the file",
        );
        check(
            ui,
            &mut self.backs,
            "Blue inside",
            "B",
            "tint the back of the surface, seen through holes",
        );
        check(
            ui,
            &mut self.spin,
            "Turn by itself",
            "Space",
            "like on a turntable",
        );
        if self.loaded.as_ref().is_some_and(|l| l.model.points) {
            ui.add(egui::Slider::new(&mut self.point, 1.0..=12.0).text("Point size"));
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Up in the file:")
                .on_hover_text("printing and scans use Z, games and glTF use Y (U)");
            let mut up = self.up;
            if segmented(ui, &mut up, &[(Up::Z, "Z", "U"), (Up::Y, "Y", "U")]) {
                self.toggle_up();
            }
        });
        check(
            ui,
            &mut self.stats,
            "Statistics",
            "F",
            "frames per second, graphics memory, the point under the mouse",
        );
    }

    fn save_menu(&mut self, ui: &mut egui::Ui, rs: Option<&egui_wgpu::RenderState>) {
        ui.set_min_width(230.0);
        if ui
            .button("💾 Model as STL")
            .on_hover_text(
                "as it stands on the plate (turned, Z up, resting on z = 0, in mm), as \
                 NAME-oriented.stl next to the file (Ctrl+S)",
            )
            .clicked()
        {
            self.save_oriented();
            ui.close();
        }
        if ui
            .button("📷 Picture as PNG")
            .on_hover_text("what you see, with a transparent background, next to the file (S)")
            .clicked()
        {
            self.save_picture(rs);
            ui.close();
        }
    }

    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        let size = self.loaded.is_some().then(|| self.plate_box().1);
        ui.horizontal_wrapped(|ui| {
            let (Some(l), Some(size)) = (&self.loaded, size) else {
                ui.label(RichText::new("no model open").color(FAINT));
                return;
            };
            let m = &l.model;
            let dim = |s: String| RichText::new(s).color(MUTED);
            ui.label(RichText::new(crate::file_name(&l.path)).strong());
            ui.label(dim(m.format.clone()));
            ui.separator();
            ui.label(format!("{:.1} × {:.1} × {:.1} mm", size.x, size.y, size.z))
                .on_hover_text("width × depth × height, as it stands on the plate");
            ui.separator();
            if m.points {
                ui.label(dim(format!("{} points", group(m.verts.len()))));
            } else {
                ui.label(dim(format!("{} triangles", group(m.triangles()))));
            }
            if let Some(t) = m.textures.first() {
                ui.label(dim(format!("· texture {}×{}", t.w, t.h)));
            }
            ui.label(dim(format!(
                "· {:.1} MB, opened in {:.2} s",
                l.file_size as f64 / 1e6,
                l.load_time.as_secs_f64()
            )));
            for n in &m.notes {
                ui.label(RichText::new(format!("⚠ {n}")).color(WARN));
            }
        });
    }

    /// Nothing open: what to do, and the files opened last.
    pub(crate) fn start_page(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let mut open = None;
        let mut dialog = false;
        let w = 560.0f32.min(rect.width() - 40.0);
        let area = egui::Rect::from_center_size(rect.center(), vec2(w, rect.height() - 40.0));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let recent: Vec<_> = self
            .prefs
            .recent
            .iter()
            .filter(|p| p.is_file())
            .take(8)
            .cloned()
            .collect();
        let tall = 190.0 + if recent.is_empty() { 0.0 } else { 40.0 } + 36.0 * recent.len() as f32;
        ui.add_space(((area.height() - tall) / 2.0).max(0.0));
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("Drop a 3D model here").size(24.0).color(TEXT));
            ui.add_space(6.0);
            let b = egui::Button::new(
                RichText::new("📂  Open a file…")
                    .size(16.0)
                    .color(Color32::WHITE),
            )
            .fill(theme::ACCENT)
            .min_size(vec2(200.0, 40.0));
            dialog = ui.add(b).on_hover_text("Ctrl+O").clicked();
            ui.add_space(6.0);
            ui.label(RichText::new(load::NAMES).color(FAINT));
            if let Some(e) = &self.error {
                ui.add_space(6.0);
                ui.label(RichText::new(e).color(theme::BAD));
            }
        });
        if !recent.is_empty() {
            ui.add_space(16.0);
            ui.label(RichText::new("Opened last").color(MUTED));
            for p in recent {
                let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), egui::Sense::click());
                let c = if resp.hovered() {
                    theme::CARD_HOVER
                } else {
                    theme::CARD
                };
                let painter = ui.painter_at(r);
                painter.rect_filled(r, 8.0, c);
                let name = painter.text(
                    r.left_center() + vec2(12.0, 0.0),
                    Align2::LEFT_CENTER,
                    crate::file_name(&p),
                    FontId::proportional(14.0),
                    TEXT,
                );
                let dir = p.parent().map(|d| d.display().to_string());
                painter.text(
                    egui::pos2(name.right() + 14.0, r.center().y),
                    Align2::LEFT_CENTER,
                    dir.unwrap_or_default(),
                    FontId::proportional(12.0),
                    FAINT,
                );
                if resp.on_hover_text(p.display().to_string()).clicked() {
                    open = Some(p);
                }
            }
        }
        if dialog {
            self.open_dialog(&ui.ctx().clone());
        }
        if let Some(p) = open {
            self.open(p);
        }
    }

    /// The controls of the section, at the bottom of the picture.
    pub(crate) fn section_strip(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        if self.section.is_none() {
            return;
        }
        let ext = self.plate_box().1;
        let Some(s) = &mut self.section else { return };
        let mut close = false;
        let at = rect.center_bottom() - vec2(0.0, 26.0);
        strip(ctx, "section", at, Align2::CENTER_BOTTOM, |ui| {
            ui.label("Cut across");
            segmented(
                ui,
                &mut s.axis,
                &[
                    (0, "X", "from left to right"),
                    (1, "Y", "from front to back"),
                    (2, "Z", "from the bottom to the top, as it is printed"),
                ],
            );
            ui.spacing_mut().slider_width = (rect.width() - 480.0).clamp(100.0, 420.0);
            let long = ext[s.axis].max(1e-6);
            let mut mm = s.at * long;
            let r = ui
                .add(
                    egui::Slider::new(&mut mm, 0.0..=long)
                        .suffix(" mm")
                        .fixed_decimals(if long < 10.0 { 2 } else { 1 }),
                )
                .on_hover_text(if s.axis == 2 {
                    "height above the plate"
                } else {
                    "distance from the side of the model"
                });
            // The keys belong to the view again once the slider is let go.
            if r.drag_stopped() || r.clicked() {
                r.surrender_focus();
            }
            s.at = (mm / long).clamp(0.0, 1.0);
            if ui
                .button("Flip")
                .on_hover_text("keep the other half")
                .clicked()
            {
                s.flip = !s.flip;
            }
            if ui
                .button("✖")
                .on_hover_text("close the section (X, Esc)")
                .clicked()
            {
                close = true;
            }
        });
        if close {
            self.section = None;
        }
    }

    /// What to click, at the top of the picture.
    pub(crate) fn tool_strip(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        let at = rect.center_top() + vec2(0.0, 12.0);
        let mut close = false;
        if self.measure {
            let need = if self.kind == Measure::Distance { 2 } else { 3 };
            let hint = match (self.kind, self.points.len()) {
                (_, n) if n >= need => "click to measure anew",
                (Measure::Distance, 0) => "click the first point",
                (Measure::Distance, _) => "click the second point",
                (Measure::Circle, 0) => "click three points on the rim of a hole, or a corner",
                (Measure::Circle, 1) => "second point (for an angle: the corner)",
                (Measure::Circle, _) => "third point",
            };
            strip(ctx, "measure", at, Align2::CENTER_TOP, |ui| {
                if segmented(
                    ui,
                    &mut self.kind,
                    &[
                        (Measure::Distance, "Distance", "between two points"),
                        (
                            Measure::Circle,
                            "Diameter · angle",
                            "of the circle through three points, and the angle at the second",
                        ),
                    ],
                ) {
                    self.points.clear();
                }
                ui.label(RichText::new(hint).color(MUTED));
                close = ui.button("✖").on_hover_text("Esc").clicked();
            });
            if close {
                self.toggle_measure();
            }
        } else if self.lay_flat {
            strip(ctx, "lay", at, Align2::CENTER_TOP, |ui| {
                ui.label("Click the face that should lie on the plate");
                close = ui.button("✖").on_hover_text("Esc").clicked();
            });
            if close {
                self.lay_flat = false;
            }
        } else if self.ask_unit() {
            let size = self.plate_box().1.max_element();
            strip(ctx, "unit", at, Align2::CENTER_TOP, |ui| {
                ui.label(format!("Only {size:.2} mm large. The file is in"));
                for (name, k) in UNITS {
                    if ui.button(name).clicked() {
                        self.unit_asked = true;
                        self.set_unit(k);
                    }
                }
            });
        }
    }

    /// The six ends of the file's axes in the lower left corner: where they are drawn, which
    /// way they point in the world, colour, name, and how near they are.
    fn axes(&self, rect: egui::Rect) -> [(egui::Pos2, Vec3, Color32, &'static str, f32); 6] {
        let c = rect.left_bottom() + vec2(56.0, -56.0);
        let mm = self.model_matrix();
        let view = self.cam.view();
        let one = |a: Vec3, col: Color32, name: &'static str| {
            let w = mm.transform_vector3(a).normalize();
            let v = view.transform_vector3(w);
            (c + vec2(v.x, -v.y) * 36.0, w, col, name, v.z)
        };
        let (r, g, b) = (
            Color32::from_rgb(235, 87, 87),
            Color32::from_rgb(96, 200, 110),
            Color32::from_rgb(84, 146, 255),
        );
        [
            one(Vec3::X, r, "X"),
            one(Vec3::Y, g, "Y"),
            one(Vec3::Z, b, "Z"),
            one(-Vec3::X, r, ""),
            one(-Vec3::Y, g, ""),
            one(-Vec3::Z, b, ""),
        ]
    }

    /// The view along the axis whose end is under the mouse.
    pub(crate) fn axis_view(&self, rect: egui::Rect, at: egui::Pos2) -> Option<Camera> {
        let a = self
            .axes(rect)
            .into_iter()
            .filter(|a| a.0.distance(at) < 11.0)
            .max_by(|a, b| a.4.total_cmp(&b.4))?;
        let d = a.1;
        let pitch = d.z.clamp(-1.0, 1.0).asin().clamp(-1.5699, 1.5699);
        let yaw = if d.z.abs() > 0.999 {
            0.0
        } else {
            d.x.atan2(-d.y)
        };
        Some(self.framed(Some((yaw, pitch))))
    }

    pub(crate) fn draw_axes(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        mouse: Option<egui::Pos2>,
    ) {
        let c = rect.left_bottom() + vec2(56.0, -56.0);
        if mouse.is_some_and(|m| m.distance(c) < 50.0) {
            painter.circle_filled(c, 50.0, Color32::from_white_alpha(12));
        }
        let mut a = self.axes(rect);
        // Far ends first.
        a.sort_by(|a, b| a.4.total_cmp(&b.4));
        for (p, _, col, name, _) in a {
            let hot = mouse.is_some_and(|m| m.distance(p) < 11.0);
            let r = if hot { 11.0 } else { 9.0 };
            if name.is_empty() {
                painter.circle(
                    p,
                    r - 3.0,
                    col.gamma_multiply(if hot { 1.0 } else { 0.35 }),
                    egui::Stroke::new(1.0, col),
                );
            } else {
                painter.line_segment([c, p], egui::Stroke::new(2.5, col));
                painter.circle_filled(p, r, col);
                painter.text(
                    p,
                    Align2::CENTER_CENTER,
                    name,
                    FontId::proportional(11.5),
                    Color32::BLACK,
                );
            }
        }
    }

    pub(crate) fn help_window(&mut self, ctx: &egui::Context) {
        if !self.help {
            return;
        }
        let mut rows = vec![(
            "Left drag",
            "turn the view around the model (with Shift: move it)",
        )];
        rows.extend(self.nav.nav.keys().iter().map(|&(keys, what)| {
            let does = match what {
                Move::Turn => "drag: turn the view",
                Move::Pan => "drag: move the view",
                Move::Zoom => "drag: zoom (up is nearer)",
            };
            (keys, does)
        }));
        rows.extend([
            ("Wheel", "zoom towards the point under the mouse"),
            (
                "Double click",
                "centre on that point (beside the model: show all of it)",
            ),
            ("Ctrl + drag", "turn the model itself on the plate"),
            ("Axes, lower left", "click one: look along it"),
            ("", ""),
            ("M", "measure: distances, diameters, angles"),
            ("X", "section: cut the model open"),
            ("D", "lay the model on a face you click"),
            ("I", "info: size, volume, weight, holes, repair"),
            ("", ""),
            (
                "1 / 3 / 7",
                "front / right / top (Ctrl: back / left / bottom)",
            ),
            ("Home", "show the whole model"),
            ("R", "first view (also undoes the model's turn)"),
            ("P  G  Space", "parallel view · plate · turn by itself"),
            (
                "C  L  W  T  E  B",
                "colours · light · triangles · facets · edges · blue inside",
            ),
            ("U  F", "up axis of the file · statistics"),
            ("", ""),
            ("← / →", "previous / next file in the folder"),
            (
                "Ctrl+O  F5",
                "open · read the file again (a change is seen by itself)",
            ),
            (
                "Ctrl+S  S",
                "save the model as STL as it stands · save a picture",
            ),
            ("F11  Esc  Q", "full screen · back, then quit · quit"),
        ]);
        let mut open = true;
        egui::Window::new("Mouse and keys")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(ctx.content_rect().height() - 120.0)
                    .show(ui, |ui| {
                        egui::Grid::new("help")
                            .num_columns(2)
                            .spacing([24.0, 5.0])
                            .min_row_height(0.0)
                            .show(ui, |ui| {
                                for (k, v) in rows {
                                    ui.label(RichText::new(k).color(theme::ACCENT));
                                    ui.label(v);
                                    ui.end_row();
                                }
                            });
                    });
            });
        self.help = open;
    }

    pub(crate) fn toggle_measure(&mut self) {
        self.measure = !self.measure;
        self.lay_flat = false;
        self.points.clear();
        self.snap = None;
    }

    pub(crate) fn toggle_lay_flat(&mut self) {
        self.lay_flat = !self.lay_flat;
        self.measure = false;
        self.points.clear();
    }

    /// Opens a cut through the middle, facing the viewer, or closes it.
    pub(crate) fn toggle_section(&mut self) {
        if self.section.take().is_some() {
            return;
        }
        let d = (self.cam.eye() - self.cam.target).normalize_or_zero();
        // From above mostly the inside of walls is of interest: a height only if looking down.
        let axis = if d.z.abs() > 0.85 {
            2
        } else if d.x.abs() > d.y.abs() {
            0
        } else {
            1
        };
        self.section = Some(Section {
            axis,
            at: 0.5,
            flip: d[axis] < 0.0,
        });
    }
}
