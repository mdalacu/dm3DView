//! The look of the window, the same as Ferret Studio's: colours, font, spacing and a few
//! widgets.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, FontFamily, FontId, Margin, Response, RichText, Sense, Stroke, Ui, vec2,
};

pub const PANEL: Color32 = Color32::from_rgb(20, 23, 31);
pub const CARD: Color32 = Color32::from_rgb(27, 31, 42);
pub const CARD_HOVER: Color32 = Color32::from_rgb(35, 40, 55);
pub const BORDER: Color32 = Color32::from_rgb(44, 50, 67);
pub const TEXT: Color32 = Color32::from_rgb(222, 226, 235);
pub const MUTED: Color32 = Color32::from_rgb(150, 159, 177);
pub const FAINT: Color32 = Color32::from_rgb(103, 112, 132);
pub const ACCENT: Color32 = Color32::from_rgb(79, 140, 255);
pub const WARN: Color32 = Color32::from_rgb(245, 166, 35);
pub const BAD: Color32 = Color32::from_rgb(240, 84, 84);

/// Tried in this order; egui's own font is used when none is installed.
#[cfg(not(windows))]
const FONTS: [&str; 7] = [
    "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
    "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
    "/usr/share/fonts/truetype/roboto/unhinted/RobotoTTF/Roboto-Regular.ttf",
    "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
];
#[cfg(windows)]
const FONTS: [&str; 2] = [
    r"C:\Windows\Fonts\segoeui.ttf",
    r"C:\Windows\Fonts\arial.ttf",
];

pub fn install(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::default();
    if let Some(d) = FONTS.iter().find_map(|p| std::fs::read(p).ok()) {
        f.font_data
            .insert("ui".into(), Arc::new(egui::FontData::from_owned(d)));
        if let Some(p) = f.families.get_mut(&FontFamily::Proportional) {
            p.insert(0, "ui".into());
        }
    }
    ctx.set_fonts(f);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        use egui::TextStyle as T;
        s.text_styles = [
            (T::Small, FontId::proportional(12.0)),
            (T::Body, FontId::proportional(14.0)),
            (T::Button, FontId::proportional(14.0)),
            (T::Heading, FontId::proportional(20.0)),
            (T::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.interaction.selectable_labels = false;
        let sp = &mut s.spacing;
        sp.item_spacing = vec2(6.0, 6.0);
        sp.button_padding = vec2(10.0, 5.0);
        // As tall as `segmented`, so that a row of both is straight.
        sp.interact_size = vec2(36.0, 30.0);
        sp.menu_margin = Margin::same(8);
        sp.slider_width = 240.0;
        sp.slider_rail_height = 6.0;
        sp.scroll = egui::style::ScrollStyle::floating();
        sp.scroll.floating_allocated_width = 8.0;
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = 12.into();
        v.menu_corner_radius = 10.into();
        v.extreme_bg_color = Color32::from_rgb(11, 13, 18);
        v.hyperlink_color = ACCENT;
        v.warn_fg_color = WARN;
        v.error_fg_color = BAD;
        v.slider_trailing_fill = true;
        v.selection.bg_fill = Color32::from_rgb(40, 66, 122);
        v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(170, 200, 255));
        let w = &mut v.widgets;
        for x in [
            &mut w.noninteractive,
            &mut w.inactive,
            &mut w.hovered,
            &mut w.active,
            &mut w.open,
        ] {
            x.corner_radius = 8.into();
            x.expansion = 0.0;
        }
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.weak_bg_fill = Color32::from_rgb(38, 44, 60);
        w.inactive.bg_fill = Color32::from_rgb(46, 53, 72);
        w.hovered.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        w.hovered.weak_bg_fill = Color32::from_rgb(48, 55, 75);
        w.hovered.bg_fill = Color32::from_rgb(58, 66, 90);
        w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(74, 84, 112));
        w.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
        w.active.weak_bg_fill = Color32::from_rgb(58, 66, 90);
        w.active.bg_fill = ACCENT;
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
        w.open = w.hovered;
    });
}

/// Exactly one of a few choices, side by side. True when the choice changed.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    value: &mut T,
    options: &[(T, &str, &str)],
) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(Color32::from_rgb(11, 13, 18))
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(8)
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().interact_size.y = 24.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (v, name, tip) in options {
                    let on = *value == *v;
                    let r = tab(ui, name, on);
                    if r.on_hover_text(*tip).clicked() && !on {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

fn tab(ui: &mut Ui, name: &str, on: bool) -> Response {
    let g = ui.painter().layout_no_wrap(
        name.to_string(),
        FontId::proportional(13.5),
        Color32::PLACEHOLDER,
    );
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 18.0, 24.0), Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
    if on {
        ui.painter().rect_filled(rect, 6.0, ACCENT);
    } else if r.hovered() {
        ui.painter().rect_filled(rect, 6.0, CARD_HOVER);
    }
    let c = if on { Color32::WHITE } else { MUTED };
    ui.painter().galley(rect.center() - g.size() / 2.0, g, c);
    r
}

/// A tool of the bar: lit while it is on.
pub fn tool(ui: &mut Ui, name: &str, on: bool, tip: &str) -> bool {
    let mut b =
        egui::Button::new(RichText::new(name).color(if on { Color32::WHITE } else { TEXT }));
    if on {
        b = b.fill(ACCENT);
    }
    ui.add(b).on_hover_text(tip).clicked()
}

/// A line of a menu that is on or off, with its key at the right.
pub fn check(ui: &mut Ui, on: &mut bool, name: &str, key: &str, tip: &str) -> bool {
    ui.horizontal(|ui| {
        let r = ui.checkbox(on, name).on_hover_text(tip);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(key).color(FAINT).monospace());
        });
        r.changed()
    })
    .inner
}

/// A floating strip over the picture; what is under it does not get the mouse.
pub fn strip(
    ctx: &egui::Context,
    id: &str,
    at: egui::Pos2,
    pivot: egui::Align2,
    add: impl FnOnce(&mut Ui),
) {
    egui::Area::new(egui::Id::unique(id))
        .fixed_pos(at)
        .pivot(pivot)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(CARD.gamma_multiply(0.96))
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(12)
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| ui.horizontal(add));
        });
}
