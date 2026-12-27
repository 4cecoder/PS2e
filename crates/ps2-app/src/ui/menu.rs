//! The pause menu and the settings window.

use super::App;
use crate::config::{AspectSetting, DeinterlaceSetting};
use crate::display::ScaleMode;
use crate::emu::{Command, DiscInfo};
use crate::keymap::{self, BUTTON_NAMES};
use crate::theme::{self, Icon};
use eframe::egui;
use std::sync::atomic::Ordering;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Display,
    Sound,
    Controls,
    Cheats,
}

impl Tab {
    pub(super) const ALL: [(Tab, &'static str); 4] =
        [(Tab::Display, "Display"), (Tab::Sound, "Sound"), (Tab::Controls, "Controls"), (Tab::Cheats, "Cheats")];
}

fn window() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::LINE))
        .corner_radius(16)
        .inner_margin(16)
}

fn modal(name: &str) -> egui::Modal {
    egui::Modal::new(egui::Id::new(name)).frame(window()).backdrop_color(theme::BG.gamma_multiply(0.7))
}

impl App {
    pub(super) fn pause_menu(&mut self, ctx: &egui::Context) {
        let debugger = self.emu.shared.debugger_active.load(Ordering::Relaxed);
        let modal = modal("pause").show(ctx, |ui| {
            ui.set_width(300.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            let first = theme::menu_item(ui, Icon::Play, "Resume", "Esc");
            if std::mem::take(&mut self.focus_first) {
                first.request_focus();
            }
            if first.clicked() {
                self.set_menu(false);
            }
            // The debugger owns the machine while attached.
            ui.add_enabled_ui(!debugger, |ui| {
                let keys = &self.config.hotkeys;
                if theme::menu_item(ui, Icon::Save, "Save state", &keys.save_state).clicked() {
                    self.emu.send(Command::SaveState);
                }
                if theme::menu_item(ui, Icon::Load, "Load state", &keys.load_state).clicked() {
                    self.emu.send(Command::LoadState);
                    self.set_menu(false);
                }
                ui.separator();
                if theme::menu_item(ui, Icon::Disc, "Change disc", "").clicked() {
                    self.insert_disc();
                    self.set_menu(false);
                }
                if theme::menu_item(ui, Icon::Restart, "Restart", "").clicked() {
                    self.emu.send(Command::Reset);
                    self.set_menu(false);
                }
            });
            ui.separator();
            if theme::menu_item(ui, Icon::Gear, "Settings", "").clicked() {
                self.settings = Some(Tab::Display);
                self.focus_first = true;
            }
            if theme::menu_item(ui, Icon::Expand, "Fullscreen", "F11").clicked() {
                self.set_fullscreen(ctx, !self.fullscreen);
            }
            if theme::menu_item(ui, Icon::Home, "Games", "").clicked() {
                self.go_home();
            }
        });
        if modal.backdrop_response.clicked() && self.menu {
            self.set_menu(false);
        }
    }

    pub(super) fn settings_window(&mut self, ctx: &egui::Context, disc: Option<&DiscInfo>) {
        let Some(mut tab) = self.settings else { return };
        let mut close = false;
        let modal = modal("settings").show(ctx, |ui| {
            let size = egui::vec2(620.0, 340.0).min(ctx.viewport_rect().size() - egui::vec2(64.0, 64.0));
            ui.set_min_size(size);
            ui.set_max_size(size);
            ui.horizontal(|ui| {
                for (value, name) in Tab::ALL {
                    let on = tab == value;
                    let text = egui::RichText::new(name).font(theme::semibold(14.0));
                    let button = egui::Button::new(text.color(if on { theme::ACCENT } else { theme::DIM }))
                        .stroke(egui::Stroke::NONE);
                    let resp = ui.add(button.fill(if on { theme::RAISED } else { egui::Color32::TRANSPARENT }));
                    if on && std::mem::take(&mut self.focus_first) {
                        resp.request_focus();
                    }
                    if resp.clicked() {
                        tab = value;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.button("Done").clicked();
                });
            });
            ui.separator();
            match tab {
                Tab::Display => self.display_settings(ui),
                Tab::Sound => self.sound_settings(ui),
                Tab::Controls => self.control_settings(ui),
                Tab::Cheats => self.cheats_page(ui, disc),
            }
        });
        self.settings = Some(tab);
        if close || modal.backdrop_response.clicked() {
            self.step_back();
        }
    }

    fn display_settings(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing.y = 2.0;
        theme::row(ui, "Shape", "", |ui| {
            let choices = [
                (AspectSetting::Ratio4x3, "4:3"),
                (AspectSetting::Ratio16x9, "16:9"),
                (AspectSetting::Native, "Square pixels"),
            ];
            theme::segmented(ui, &mut self.aspect, &choices);
        });
        theme::row(ui, "Scaling", "", |ui| {
            theme::segmented(ui, &mut self.scale_mode, &ScaleMode::ALL.map(|m| (m, m.label())));
        });
        theme::row(ui, "Interlacing", "", |ui| {
            egui::ComboBox::from_id_salt("deinterlace").selected_text(self.deinterlace.label()).show_ui(ui, |ui| {
                for mode in DeinterlaceSetting::ALL {
                    ui.selectable_value(&mut self.deinterlace, mode, mode.label());
                }
            });
        });
        theme::row(ui, "Swap field order", "If lines look swapped or the picture shakes", |ui| {
            theme::toggle(ui, &mut self.swap_fields);
        });
        theme::row(ui, "Sharper 3D", "Draws at twice the resolution. Much slower", |ui| {
            theme::toggle(ui, &mut self.internal_2x);
        });
        if self.screen == super::Screen::Play && !self.fullscreen {
            theme::row(ui, "Window size", "", |ui| {
                for (label, height) in [("1080p", 1080u32), ("720p", 720)] {
                    if ui.button(label).clicked() {
                        self.resize_to = Some(height);
                    }
                }
            });
        }
    }

    fn sound_settings(&mut self, ui: &mut egui::Ui) {
        theme::row(ui, "Volume", "", |ui| {
            ui.add(
                egui::Slider::new(&mut self.volume, 0.0..=1.0)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                    .custom_parser(|s| s.trim().trim_end_matches('%').parse::<f64>().ok().map(|v| v / 100.0)),
            );
        });
    }

    /// What every button is bound to, and the way to change it.
    fn control_settings(&mut self, ui: &mut egui::Ui) {
        theme::row(ui, "Keyboard and gamepad", "Gamepad buttons are set in config.toml", |ui| {
            if ui.button("Change keys").clicked() {
                self.binder = Some(keymap::Binder::new(&self.keys));
            }
        });
        ui.add_space(4.0);
        let keys = self.keys.pairs();
        let pads = self.config.pad.pairs();
        ui.spacing_mut().interact_size.y = 18.0;
        egui::Grid::new("bindings").num_columns(6).spacing([20.0, 8.0]).show(ui, |ui| {
            for row in 0..8 {
                for i in [row, row + 8] {
                    ui.label(egui::RichText::new(BUTTON_NAMES[i]).color(theme::DIM));
                    ui.label(egui::RichText::new(keys[i].0).font(theme::semibold(14.0)));
                    ui.label(pads[i].0);
                }
                ui.end_row();
            }
        });
    }

    /// Cheats page: the master switch, then one checkbox per section of the
    /// disc's pnach.
    pub(super) fn cheats_page(&mut self, ui: &mut egui::Ui, disc: Option<&DiscInfo>) {
        theme::row(ui, "Apply cheats", "", |ui| {
            theme::toggle(ui, &mut self.cheats_on);
        });
        let (Some(path), true) = (self.cheat_file.clone(), disc.is_some()) else {
            ui.label("No disc in the drive.");
            return;
        };
        if self.cheats.is_empty() {
            ui.label("No cheats for this disc.");
            self.cheat_footer(ui, &path);
            return;
        }

        // The per-cheat boxes stay usable while the master switch is off:
        // setting a list up before switching it on is the normal order.
        let mut changed = None;
        egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
            for cheat in &mut self.cheats {
                let name = if cheat.name.is_empty() { "(unnamed)" } else { cheat.name.as_str() };
                if ui.checkbox(&mut cheat.enabled, name).changed() {
                    changed = Some((cheat.name.clone(), cheat.enabled));
                }
                for w in &cheat.warnings {
                    ui.label(egui::RichText::new(format!("      skipped {w}")).weak().small());
                }
            }
        });
        if let Some((name, on)) = changed {
            // A pnach may open the same section twice. The core switches
            // every group of that name together, so the list has to as
            // well, or what gets written out is half on and half off.
            for g in self.cheats.iter_mut().filter(|g| g.name == name) {
                g.enabled = on;
            }
            self.emu.send(Command::SetCheatEnabled(name, on));
            self.save_cheat_state();
        }
        ui.separator();
        self.cheat_footer(ui, &path);
    }

    fn cheat_footer(&mut self, ui: &mut egui::Ui, path: &std::path::Path) {
        ui.horizontal(|ui| {
            if ui.button("Reload").on_hover_text("Read the pnach again").clicked() {
                self.reload_cheats();
            }
            let path = egui::RichText::new(path.display().to_string()).small().color(theme::DIM);
            ui.add(egui::Label::new(path).truncate());
        });
    }
}
