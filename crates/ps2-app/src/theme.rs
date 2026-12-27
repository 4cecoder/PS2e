//! The window's look: colours, type, icons and the few widgets egui does
//! not have. Everything the front-end draws takes its colours from here.

use eframe::egui::{self, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};

pub const BG: Color32 = Color32::from_rgb(8, 13, 24);
pub const SURFACE: Color32 = Color32::from_rgb(14, 22, 38);
pub const RAISED: Color32 = Color32::from_rgb(25, 37, 59);
pub const LINE: Color32 = Color32::from_rgb(38, 53, 80);
pub const TEXT: Color32 = Color32::from_rgb(228, 236, 246);
pub const DIM: Color32 = Color32::from_rgb(141, 157, 181);
pub const ACCENT: Color32 = Color32::from_rgb(45, 204, 224);
pub const ON_ACCENT: Color32 = Color32::from_rgb(4, 22, 30);
pub const WARN: Color32 = Color32::from_rgb(247, 183, 86);
pub const BAD: Color32 = Color32::from_rgb(248, 118, 118);

const RADIUS: CornerRadius = CornerRadius::same(8);

pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let semibold = egui::FontFamily::Name("semibold".into());
    for (name, bytes, family) in [
        ("inter", include_bytes!("../assets/inter/Inter-Regular.ttf").as_slice(), egui::FontFamily::Proportional),
        ("inter-semibold", include_bytes!("../assets/inter/Inter-SemiBold.ttf").as_slice(), semibold.clone()),
    ] {
        fonts.font_data.insert(name.into(), std::sync::Arc::new(egui::FontData::from_static(bytes)));
        // The default fonts stay behind Inter for the scripts it lacks.
        let fallback = fonts.families[&egui::FontFamily::Proportional].clone();
        let chain = fonts.families.entry(family).or_insert(fallback);
        chain.insert(0, name.into());
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.global_style_mut(|style| {
        use egui::TextStyle::{Body, Button, Heading, Monospace, Small};
        style.text_styles = [
            (Small, FontId::proportional(12.0)),
            (Body, FontId::proportional(14.0)),
            (Button, FontId::proportional(14.0)),
            (Heading, FontId::new(18.0, semibold.clone())),
            (Monospace, FontId::monospace(12.5)),
        ]
        .into();
        let s = &mut style.spacing;
        s.item_spacing = vec2(8.0, 8.0);
        s.button_padding = vec2(12.0, 7.0);
        s.interact_size.y = 30.0;
        s.slider_width = 220.0;
        s.combo_width = 190.0;
        let v = &mut style.visuals;
        v.panel_fill = SURFACE;
        v.window_fill = SURFACE;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = RADIUS;
        v.extreme_bg_color = BG;
        v.faint_bg_color = Color32::from_rgb(18, 28, 46);
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = Color32::from_rgb(18, 88, 108);
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.slider_trailing_fill = true;
        for (w, fill, line, ink) in [
            (&mut v.widgets.noninteractive, SURFACE, LINE, TEXT),
            (&mut v.widgets.inactive, RAISED, RAISED, TEXT),
            (&mut v.widgets.hovered, Color32::from_rgb(34, 50, 78), LINE, TEXT),
            (&mut v.widgets.active, Color32::from_rgb(34, 50, 78), ACCENT, TEXT),
            (&mut v.widgets.open, RAISED, ACCENT, TEXT),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.0, ink);
            w.corner_radius = RADIUS;
            w.expansion = 0.0;
        }
    });
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, egui::FontFamily::Name("semibold".into()))
}

/// Colour for a speed readout, `1.0` being the console's own speed.
pub fn speed_color(speed: f64) -> Color32 {
    match speed {
        s if s >= 0.95 => ACCENT,
        s if s >= 0.7 => WARN,
        _ => BAD,
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Pause,
    Home,
    Save,
    Load,
    Camera,
    Gear,
    Expand,
    Disc,
    Restart,
    Step,
    Code,
    Plus,
}

/// Draw `icon` in the middle of `rect`, `size` points across.
pub fn paint_icon(p: &egui::Painter, rect: Rect, size: f32, icon: Icon, color: Color32) {
    let c = rect.center();
    // Icons are laid out on a -1..1 square.
    let at = |x: f32, y: f32| c + vec2(x, y) * (size / 2.0);
    let line = Stroke::new((size / 10.0).max(1.4), color);
    let path = |pts: &[(f32, f32)]| {
        p.add(egui::Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), line));
    };
    let solid = |pts: &[(f32, f32)]| {
        p.add(egui::Shape::convex_polygon(pts.iter().map(|&(x, y)| at(x, y)).collect(), color, Stroke::NONE));
    };
    let arrow = |down: f32| {
        path(&[(0.0, -0.9 * down), (0.0, 0.35 * down)]);
        path(&[(-0.45, -0.1 * down), (0.0, 0.35 * down), (0.45, -0.1 * down)]);
        path(&[(-0.85, 0.35), (-0.85, 0.9), (0.85, 0.9), (0.85, 0.35)]);
    };
    match icon {
        Icon::Play => solid(&[(-0.55, -0.85), (0.85, 0.0), (-0.55, 0.85)]),
        Icon::Pause => {
            for x in [-0.65, 0.2] {
                p.rect_filled(Rect::from_min_max(at(x, -0.8), at(x + 0.45, 0.8)), 1.5, color);
            }
        }
        Icon::Home => {
            path(&[(-0.95, 0.0), (0.0, -0.85), (0.95, 0.0)]);
            path(&[(-0.65, -0.2), (-0.65, 0.85), (0.65, 0.85), (0.65, -0.2)]);
        }
        Icon::Save => arrow(1.0),
        Icon::Load => {
            path(&[(0.0, 0.4), (0.0, -0.85)]);
            path(&[(-0.45, -0.4), (0.0, -0.85), (0.45, -0.4)]);
            path(&[(-0.85, 0.35), (-0.85, 0.9), (0.85, 0.9), (0.85, 0.35)]);
        }
        Icon::Camera => {
            p.rect_stroke(Rect::from_min_max(at(-0.95, -0.55), at(0.95, 0.8)), 2.5, line, egui::StrokeKind::Middle);
            path(&[(-0.4, -0.55), (-0.25, -0.85), (0.25, -0.85), (0.4, -0.55)]);
            p.circle_stroke(at(0.0, 0.12), size * 0.18, line);
        }
        Icon::Gear => {
            p.circle_stroke(c, size * 0.31, line);
            p.circle_stroke(c, size * 0.12, line);
            for i in 0..8 {
                let (s, k) = (i as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                p.line_segment([at(k * 0.68, s * 0.68), at(k * 0.98, s * 0.98)], line);
            }
        }
        Icon::Expand => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                path(&[(x * 0.8, y * 0.3), (x * 0.8, y * 0.8), (x * 0.3, y * 0.8)]);
            }
        }
        Icon::Disc => {
            p.circle_stroke(c, size * 0.45, line);
            p.circle_stroke(c, size * 0.12, line);
        }
        Icon::Restart => {
            let arc: Vec<(f32, f32)> = (0..=20)
                .map(|i| {
                    let (s, k) = (-0.6 + i as f32 * 0.25).sin_cos();
                    (k * 0.8, s * 0.8)
                })
                .collect();
            path(&arc);
            path(&[(0.25, -0.5), (0.68, -0.45), (0.8, -0.95)]);
        }
        Icon::Step => {
            solid(&[(-0.75, -0.8), (0.35, 0.0), (-0.75, 0.8)]);
            p.rect_filled(Rect::from_min_max(at(0.45, -0.8), at(0.75, 0.8)), 1.0, color);
        }
        Icon::Code => {
            path(&[(-0.4, -0.65), (-0.95, 0.0), (-0.4, 0.65)]);
            path(&[(0.4, -0.65), (0.95, 0.0), (0.4, 0.65)]);
        }
        Icon::Plus => {
            path(&[(-0.75, 0.0), (0.75, 0.0)]);
            path(&[(0.0, -0.75), (0.0, 0.75)]);
        }
    }
}

/// A square button that is only an icon; `tip` names it.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    let lit = resp.hovered() || resp.has_focus();
    if lit {
        ui.painter().rect_filled(rect, RADIUS, Color32::from_white_alpha(26));
    }
    paint_icon(ui.painter(), rect, 16.0, icon, if lit { ACCENT } else { TEXT });
    resp.on_hover_text(tip)
}

/// A button with an icon. `primary` is for the one action a screen is for.
pub fn button(ui: &mut Ui, icon: Icon, text: &str, primary: bool) -> Response {
    let galley = ui.painter().layout_no_wrap(text.into(), semibold(14.0), Color32::PLACEHOLDER);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 54.0, 38.0), Sense::click());
    let lit = resp.hovered() || resp.has_focus();
    let (fill, ink) = match (primary, lit) {
        (true, false) => (ACCENT, ON_ACCENT),
        (true, true) => (Color32::from_rgb(112, 226, 240), ON_ACCENT),
        (false, false) => (RAISED, TEXT),
        (false, true) => (Color32::from_rgb(34, 50, 78), ACCENT),
    };
    ui.painter().rect_filled(rect, RADIUS, fill);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 10.0, Stroke::new(2.0, TEXT), egui::StrokeKind::Outside);
    }
    let icon_at = Rect::from_center_size(rect.left_center() + vec2(23.0, 0.0), Vec2::splat(16.0));
    paint_icon(ui.painter(), icon_at, 14.0, icon, ink);
    ui.painter().galley(rect.left_center() + vec2(38.0, -galley.size().y / 2.0), galley, ink);
    resp
}

/// One line of a menu: icon, name, and the shortcut for it on the right.
pub fn menu_item(ui: &mut Ui, icon: Icon, text: &str, shortcut: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    // The pointer takes the highlight with it, so only one line is ever lit.
    if resp.hovered() && ui.input(|i| i.pointer.is_moving()) {
        resp.request_focus();
    }
    let lit = resp.has_focus();
    if lit {
        ui.painter().rect_filled(rect, RADIUS, RAISED);
    }
    let ink = if lit { ACCENT } else { TEXT };
    let mid = rect.center().y;
    let icon_at = Rect::from_center_size(pos2(rect.left() + 22.0, mid), Vec2::splat(16.0));
    paint_icon(ui.painter(), icon_at, 15.0, icon, ink);
    text_at(ui, pos2(rect.left() + 44.0, mid), egui::Align2::LEFT_CENTER, text, FontId::proportional(15.0), ink);
    text_at(ui, pos2(rect.right() - 14.0, mid), egui::Align2::RIGHT_CENTER, shortcut, FontId::proportional(12.0), DIM);
    resp
}

fn text_at(ui: &Ui, pos: Pos2, align: egui::Align2, text: &str, font: FontId, color: Color32) {
    ui.painter().text(pos, align, text, font, color);
}

pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(42.0, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let fill = egui::lerp(egui::Rgba::from(LINE)..=egui::Rgba::from(ACCENT), t);
    ui.painter().rect_filled(rect, 12.0, fill);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), 14.0, Stroke::new(1.5, TEXT), egui::StrokeKind::Outside);
    }
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    ui.painter().circle_filled(pos2(x, rect.center().y), 8.5, if *on { ON_ACCENT } else { TEXT });
    resp
}

/// A choice between a few values, all of them visible.
pub fn segmented<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, choices: &[(T, &str)]) {
    let font = FontId::proportional(13.0);
    let galleys: Vec<_> = choices
        .iter()
        .map(|(_, label)| ui.painter().layout_no_wrap((*label).into(), font.clone(), Color32::PLACEHOLDER))
        .collect();
    let width: f32 = galleys.iter().map(|g| g.size().x + 26.0).sum();
    let (rect, group) = ui.allocate_exact_size(vec2(width + 6.0, 32.0), Sense::hover());
    ui.painter().rect_filled(rect, RADIUS, BG);
    let mut x = rect.left() + 3.0;
    for ((value, _), galley) in choices.iter().zip(galleys) {
        let cell = Rect::from_min_size(pos2(x, rect.top() + 3.0), vec2(galley.size().x + 26.0, 26.0));
        x = cell.right();
        let resp = ui.interact(cell, group.id.with(x as i32), Sense::click());
        if resp.clicked() {
            *current = *value;
        }
        let on = *current == *value;
        if on {
            ui.painter().rect_filled(cell, 6.0, ACCENT);
        } else if resp.hovered() {
            ui.painter().rect_filled(cell, 6.0, RAISED);
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(cell, 6.0, Stroke::new(1.5, TEXT), egui::StrokeKind::Inside);
        }
        let ink = if on { ON_ACCENT } else { TEXT };
        ui.painter().galley(cell.center() - galley.size() / 2.0, galley, ink);
    }
}

/// One setting: its name, an optional line under it, and the control on the
/// right.
pub fn row(ui: &mut Ui, name: &str, note: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(44.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add_space(if note.is_empty() { 13.0 } else { 4.0 });
            ui.label(name);
            if !note.is_empty() {
                ui.label(egui::RichText::new(note).small().color(DIM));
            }
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
    });
}
