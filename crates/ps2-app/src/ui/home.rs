//! The game list: what the window opens on.

use super::{App, pick_disc};
use crate::library::Game;
use crate::theme::{self, Icon};
use eframe::egui::{self, Color32, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Narrowest a tile gets before the row holds one fewer.
const TILE: f32 = 210.0;
const GAP: f32 = 20.0;

/// Cover pictures already read, `None` for a game that has none yet.
#[derive(Default)]
pub(super) struct Covers(HashMap<PathBuf, Option<egui::TextureHandle>>);

impl Covers {
    pub(super) fn forget(&mut self, path: &Path) {
        self.0.remove(path);
    }

    fn get(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureId> {
        let entry = self.0.entry(path.to_path_buf()).or_insert_with(|| {
            let image = read_png(path)?;
            Some(ctx.load_texture(path.to_string_lossy(), image, egui::TextureOptions::LINEAR))
        });
        entry.as_ref().map(egui::TextureHandle::id)
    }
}

/// An RGB PNG, which is what the covers are written as.
fn read_png(path: &Path) -> Option<egui::ColorImage> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut reader = png::Decoder::new(file).read_info().ok()?;
    let mut bytes = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut bytes).ok()?;
    let size = [info.width as usize, info.height as usize];
    (info.color_type == png::ColorType::Rgb).then(|| egui::ColorImage::from_rgb(size, &bytes[..info.buffer_size()]))
}

enum Action {
    Play(PathBuf),
    Resume,
    Remove(PathBuf),
}

impl App {
    pub(super) fn home(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::NONE.fill(theme::BG).inner_margin(egui::Margin { left: 32, right: 28, top: 24, bottom: 0 });
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(38.0);
                ui.label(egui::RichText::new("PS2").font(theme::semibold(26.0)));
                ui.add_space(-ui.spacing().item_spacing.x);
                ui.label(egui::RichText::new("e").font(theme::semibold(26.0)).color(theme::ACCENT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, Icon::Gear, "Settings").clicked() {
                        self.settings = Some(super::menu::Tab::Display);
                        self.focus_first = true;
                    }
                    if !self.library.games.is_empty() {
                        self.start_buttons(ui);
                    }
                });
            });
            ui.add_space(18.0);
            if self.library.games.is_empty() {
                self.welcome(ui);
            } else {
                self.tiles(ui);
            }
        });
        self.drop_target(ui.ctx());
    }

    fn start_buttons(&mut self, ui: &mut egui::Ui) {
        if theme::button(ui, Icon::Plus, "Open game", true).clicked()
            && let Some(path) = pick_disc()
        {
            self.play(&path);
        }
        if theme::button(ui, Icon::Disc, "Start without a disc", false).clicked() {
            self.play_without_disc();
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 2.0 - 130.0).max(0.0));
            let (rect, _) = ui.allocate_exact_size(vec2(84.0, 84.0), Sense::hover());
            theme::paint_icon(ui.painter(), rect, 76.0, Icon::Disc, theme::LINE);
            ui.add_space(12.0);
            ui.heading("Play a PlayStation 2 game");
            ui.label(egui::RichText::new("Open a disc image, or drop one here.").color(theme::DIM));
            ui.add_space(12.0);
            self.start_buttons(ui);
        });
    }

    fn tiles(&mut self, ui: &mut egui::Ui) {
        let mut action = None;
        egui::ScrollArea::vertical().auto_shrink(false).content_margin(4.0).show(ui, |ui| {
            let width = ui.available_width();
            let columns = (((width + GAP) / (TILE + GAP)) as usize).max(1);
            let tile = ((width + GAP) / columns as f32 - GAP).min(TILE * 1.5);
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            let games = self.library.games.clone();
            for (r, line) in games.chunks(columns).enumerate() {
                ui.horizontal(|ui| {
                    for (c, game) in line.iter().enumerate() {
                        let first = r + c == 0 && std::mem::take(&mut self.focus_first);
                        action = self.tile(ui, game, tile, first).or(action.take());
                    }
                });
            }
        });
        match action {
            Some(Action::Play(path)) => self.play(&path),
            Some(Action::Resume) => self.enter_game(),
            Some(Action::Remove(path)) => self.library.remove(&path),
            None => {}
        }
    }

    fn tile(&mut self, ui: &mut egui::Ui, game: &Game, width: f32, focus: bool) -> Option<Action> {
        let picture = vec2(width, width * 0.75);
        let (rect, resp) = ui.allocate_exact_size(picture + vec2(0.0, 48.0), Sense::click());
        if focus {
            resp.request_focus();
        }
        let running = self.disc_path.as_ref() == Some(&game.path);
        let lit = resp.hovered() || resp.has_focus();
        let cover = Rect::from_min_size(rect.min, picture);
        let title = game.title();
        let p = ui.painter();
        p.rect_filled(cover, 12.0, theme::SURFACE);
        match self.covers.get(ui.ctx(), &self.library.cover(&game.path)) {
            Some(texture) => {
                egui::Image::from_texture((texture, picture)).corner_radius(12).paint_at(ui, cover);
            }
            None => theme::paint_icon(p, cover, width * 0.3, Icon::Disc, theme::LINE),
        }
        if lit {
            p.rect_filled(cover, 12.0, Color32::from_black_alpha(90));
            p.circle_filled(cover.center(), 26.0, theme::ACCENT);
            theme::paint_icon(p, cover, 22.0, Icon::Play, theme::ON_ACCENT);
            p.rect_stroke(cover, 12.0, Stroke::new(2.0, theme::ACCENT), StrokeKind::Outside);
        }
        let text = |y: f32, text: String, font, color| {
            let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(width - 4.0);
            let galley = p.layout_job(job);
            p.galley(pos2(rect.left() + 2.0, cover.bottom() + y), galley, color);
        };
        text(8.0, title.clone(), theme::semibold(14.0), theme::TEXT);
        let (note, color) = match (running, &game.serial) {
            (true, _) => ("Paused".to_string(), theme::ACCENT),
            (false, Some(serial)) => (serial.clone(), theme::DIM),
            (false, None) => (String::new(), theme::DIM),
        };
        text(28.0, note, egui::FontId::proportional(12.0), color);

        let mut action = resp.clicked().then(|| match running {
            true => Action::Resume,
            false => Action::Play(game.path.clone()),
        });
        resp.on_hover_text(title).context_menu(|ui| {
            if running && ui.button("Start again").clicked() {
                action = Some(Action::Play(game.path.clone()));
                ui.close();
            }
            if ui.button("Remove from list").clicked() {
                action = Some(Action::Remove(game.path.clone()));
                ui.close();
            }
        });
        action
    }

    /// Play a disc image dropped on the window.
    fn drop_target(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("drop"));
            let p = ctx.layer_painter(layer);
            let rect = ctx.viewport_rect();
            p.rect_filled(rect, 0.0, theme::BG.gamma_multiply(0.85));
            p.rect_stroke(rect.shrink(16.0), 16.0, Stroke::new(2.0, theme::ACCENT), StrokeKind::Inside);
            p.text(rect.center(), egui::Align2::CENTER_CENTER, "Drop to play", theme::semibold(24.0), theme::TEXT);
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(path) = dropped {
            self.play(&path);
        }
    }
}
