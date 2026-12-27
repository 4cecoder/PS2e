//! egui shell: a thin client over the emulator worker thread.
//!
//! All emulation (and audio) lives in [`crate::emu`]; this module only sends
//! commands, reads published snapshots and draws. Keeping it presentation-only
//! is deliberate — a wasm frontend could reuse the same snapshot types.
//!
//! The window shows one of two screens: the game list ([`home`]) or the
//! game, which has the window to itself. The pause menu and the settings
//! ([`menu`]) open over either, and the debug tools ([`tools`]) take a side
//! panel only when asked for.

mod home;
mod menu;
mod shots;
mod tools;

use crate::cheatfile;
use crate::config::Config;
use crate::emu::{Command, Disc, DiscInfo, Emu, PANEL_MEMORY, Status};
use crate::gamepad::Gamepad;
use crate::keymap;
use crate::library::{self, Library};
use crate::scan;
use crate::theme::{self, Icon};
use eframe::egui;
use ps2_core::cheats::Group;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Resolve the configured key names to egui keys once at startup. An
/// unknown name falls back to the default for that button rather than
/// leaving it unbound.
fn resolve_keymap(keys: &crate::config::KeyBindings) -> Vec<(egui::Key, u16)> {
    let fallback = crate::config::KeyBindings::default();
    keys.pairs()
        .into_iter()
        .zip(fallback.pairs())
        .filter_map(|((name, bit), (default_name, _))| match egui::Key::from_name(name) {
            Some(key) => Some((key, bit)),
            None => {
                tracing::warn!("unknown key name '{name}'; using '{default_name}'");
                egui::Key::from_name(default_name).map(|key| (key, bit))
            }
        })
        .collect()
}

/// Window title with no disc in the drive; an inserted one is appended.
pub const WINDOW_TITLE: &str = "PS2e";

/// How long the bar over the game stays after the pointer last moved.
const BAR_LINGER: f32 = 2.0;
/// How long a message stays on screen.
const TOAST_TIME: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Home,
    Play,
}

struct Toast {
    text: String,
    failed: bool,
    since: Instant,
}

/// Pad state as the menus use it, on top of what the game gets.
#[derive(Default)]
struct PadMenu {
    /// Buttons held last frame, to act once per press.
    before: u16,
    guide_before: bool,
    /// Key presses to hand egui at the start of the next frame.
    keys: Vec<egui::Key>,
    /// The button that closed a menu is still down; the game must not see it.
    hold: bool,
}

pub struct App {
    emu: Emu,
    screen: Screen,
    menu: bool,
    /// The settings page that is open, if any.
    settings: Option<menu::Tab>,
    /// Give the keyboard focus to the first item drawn next frame, which is
    /// where the arrow keys and the d-pad start from.
    focus_first: bool,
    pad_menu: PadMenu,
    toast: Option<Toast>,
    library: Library,
    covers: home::Covers,
    /// The image in the drive.
    disc_path: Option<PathBuf>,
    scale_mode: crate::display::ScaleMode,
    aspect: crate::config::AspectSetting,
    deinterlace: crate::config::DeinterlaceSetting,
    swap_fields: bool,
    /// Master cheat switch, mirrored into [`crate::emu::Shared::cheats`].
    cheats_on: bool,
    /// Cheats for the disc in the drive and the pnach they were read
    /// from. The list is the UI's: the worker gets it through
    /// [`Command::SetCheats`].
    cheats: Vec<Group>,
    cheat_file: Option<PathBuf>,
    /// The `cheats.toml` key the current list is keyed under. It starts
    /// as the pnach's file stem and becomes the boot serial as soon as
    /// the worker has read one off the disc, which is a frame or two
    /// after the disc goes in.
    cheat_key: Option<String>,
    cheat_store: cheatfile::Store,
    cheats_toml: PathBuf,
    internal_2x: bool,
    /// Master volume applied on top of the SPU2 output (0..=1).
    volume: f32,
    config: Config,
    config_path: Option<PathBuf>,
    /// The debug panel, and which of its pages is showing. The width is kept
    /// here rather than left to egui: the persistence feature is not
    /// compiled in, so egui would forget it at exit.
    show_tools: bool,
    page: tools::Page,
    tools_width: f32,
    /// The space the game had last frame, and the shape it is drawn in: what
    /// [`Self::resize_to`] needs to size the window by the picture.
    central_size: egui::Vec2,
    display_aspect: f32,
    /// Window size as of the last windowed frame, for the config. Read
    /// back from egui rather than tracked through resize events, and only
    /// while not fullscreen, where it would be the whole monitor.
    window_size: egui::Vec2,
    /// Pending "window size" request: the height in physical pixels the
    /// picture should be resized to.
    resize_to: Option<u32>,
    /// Memory page state: the viewer's target and address (as typed),
    /// the scanner's width and value (as typed).
    mem_target: scan::Target,
    mem_addr: String,
    scan_width: u8,
    scan_value: String,
    fullscreen: bool,
    /// A text field had the keyboard last frame, so this frame's Esc was
    /// for leaving it.
    was_typing: bool,
    /// Key -> pad bit, resolved from `keys` whenever it changes.
    keymap: Vec<(egui::Key, u16)>,
    /// The live keyboard bindings. Kept out of `config` so `Drop` can see
    /// that they changed, the way every other UI-owned setting works.
    keys: crate::config::KeyBindings,
    /// The binding dialog, while it is open.
    binder: Option<keymap::Binder>,
    /// Absent when no gamepad backend is available.
    gamepad: Option<Gamepad>,
    hotkey_save: Option<egui::Key>,
    hotkey_load: Option<egui::Key>,
    /// Window title last sent to the viewport, so it is only pushed on a
    /// change rather than every frame.
    title: String,
    shots: Option<shots::Shots>,
}

impl App {
    /// `disc` is the image `--disc` put in the drive, if any. `playing`
    /// starts on the game rather than on the game list.
    pub fn new(
        emu: Emu,
        config: Config,
        config_path: Option<PathBuf>,
        disc: Option<&Path>,
        playing: bool,
        shots: Option<PathBuf>,
    ) -> Self {
        let keys = config.keys.clone();
        let cheats_toml = Config::cheats_path(config_path.as_ref());
        let cheat_file = disc.map(cheatfile::path_for);
        let dir = config_path.as_deref().and_then(Path::parent).unwrap_or(Path::new("."));
        let mut library = Library::load(dir);
        let disc_path = disc.map(absolute);
        if let Some(path) = &disc_path {
            library.played(path);
        }
        Self {
            emu,
            screen: if playing { Screen::Play } else { Screen::Home },
            menu: false,
            settings: None,
            focus_first: false,
            pad_menu: PadMenu::default(),
            toast: None,
            library,
            covers: home::Covers::default(),
            disc_path,
            scale_mode: config.scaler,
            aspect: config.aspect,
            deinterlace: config.deinterlace,
            swap_fields: config.swap_fields,
            cheats_on: config.cheats,
            cheats: cheat_file.as_deref().map(cheatfile::load).unwrap_or_default(),
            cheat_file,
            cheat_key: None,
            cheat_store: cheatfile::Store::load(&cheats_toml),
            cheats_toml,
            internal_2x: config.internal_2x,
            volume: config.volume.clamp(0.0, 1.0),
            show_tools: config.tools,
            page: tools::Page::Memory,
            tools_width: config.tools_width,
            central_size: egui::Vec2::ZERO,
            display_aspect: 4.0 / 3.0,
            window_size: egui::vec2(config.window_width, config.window_height),
            resize_to: None,
            mem_target: scan::Target::Ee,
            mem_addr: "00100000".into(),
            scan_width: 4,
            scan_value: String::new(),
            fullscreen: false,
            was_typing: false,
            keymap: resolve_keymap(&keys),
            keys,
            binder: None,
            gamepad: Gamepad::new(&config.pad),
            hotkey_save: egui::Key::from_name(&config.hotkeys.save_state),
            hotkey_load: egui::Key::from_name(&config.hotkeys.load_state),
            title: WINDOW_TITLE.to_string(),
            shots: shots.map(shots::Shots::new),
            config,
            config_path,
        }
    }

    /// The game has the pad and the keyboard: nothing is open over it.
    fn in_game(&self) -> bool {
        self.screen == Screen::Play && !self.menu && self.settings.is_none() && self.binder.is_none()
    }

    /// Open or close the pause menu. The game stands still behind it.
    fn set_menu(&mut self, open: bool) {
        self.menu = open;
        self.focus_first = open;
        self.pad_menu.hold = !open;
        self.emu.send(Command::SetRunning(!open));
    }

    /// Start a disc from power-on.
    fn play(&mut self, path: &Path) {
        self.keep_cover();
        if let Some(disc) = self.open_disc(path) {
            self.emu.send(Command::BootDisc(Some(disc)));
            self.enter_game();
        }
    }

    /// Start the console with the drive empty: the BIOS's own browser.
    fn play_without_disc(&mut self) {
        self.keep_cover();
        self.disc_path = None;
        self.cheats.clear();
        self.cheat_file = None;
        self.cheat_key = None;
        self.emu.send(Command::BootDisc(None));
        self.enter_game();
    }

    fn enter_game(&mut self) {
        self.screen = Screen::Play;
        self.settings = None;
        self.set_menu(false);
    }

    /// Back to the game list, with the game held where it is.
    fn go_home(&mut self) {
        self.keep_cover();
        self.set_menu(false);
        self.emu.send(Command::SetRunning(false));
        self.screen = Screen::Home;
    }

    /// Swap the disc the way the console does: the drive opens, the file
    /// picker comes up, and the drive closes on whatever was picked —
    /// cancelling puts the old disc back. The machine is not reset, so a
    /// multi-disc title can change discs where it asks you to.
    fn insert_disc(&mut self) {
        self.emu.send(Command::OpenTray);
        let disc = pick_disc().and_then(|path| self.open_disc(&path));
        self.emu.send(Command::CloseTray(disc));
    }

    /// Open an image for the drive, with the cheats that belong to it.
    fn open_disc(&mut self, path: &Path) -> Option<Disc> {
        let path = absolute(path);
        let pnach = cheatfile::path_for(&path);
        let cheats = cheatfile::load(&pnach);
        match Disc::open(&path, cheats.clone()) {
            Ok(disc) => {
                tracing::info!(path = %path.display(), "disc loaded");
                // The disc's own list replaces whatever was showing. It stays
                // keyed by the pnach stem until the worker reports a boot
                // serial; `sync_cheat_key` takes it from there.
                self.cheats = cheats;
                self.cheat_file = Some(pnach);
                self.cheat_key = None;
                self.library.played(&path);
                self.disc_path = Some(path);
                Some(disc)
            }
            Err(e) => {
                self.notify(format!("Cannot open {}: {e}", path.display()), true);
                None
            }
        }
    }

    /// Settle which `cheats.toml` entry the current disc uses. The boot
    /// serial only arrives once the worker has read the disc, so the list
    /// runs under the pnach's file stem for the frame or two before that,
    /// then switches over and is re-sent.
    fn sync_cheat_key(&mut self, disc: Option<&DiscInfo>) {
        let (Some(path), Some(disc)) = (&self.cheat_file, disc) else { return };
        let key = cheatfile::key(disc.serial.as_deref(), path);
        if self.cheat_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.cheat_store.apply(&key, &mut self.cheats);
        self.cheat_key = Some(key);
        self.emu.send(Command::SetCheats(self.cheats.clone()));
    }

    /// Re-read the pnach and install it. This re-arms every one-shot
    /// command, which is what a reload is for.
    fn reload_cheats(&mut self) {
        let Some(path) = self.cheat_file.clone() else { return };
        self.cheats = cheatfile::load(&path);
        if let Some(key) = &self.cheat_key {
            self.cheat_store.apply(key, &mut self.cheats);
        }
        self.emu.send(Command::SetCheats(self.cheats.clone()));
    }

    fn save_cheat_state(&mut self) {
        let Some(key) = &self.cheat_key else { return };
        self.cheat_store.update(key, &self.cheats);
        self.cheat_store.save(&self.cheats_toml);
    }

    /// Turn a scanner hit into a cheat that writes the value back every
    /// frame. The section is named after the address and width, so a second
    /// press on the same hit rewrites it with the current value rather than
    /// stacking another section: the list has no delete, and pressing again
    /// is what a user does when the value has moved on.
    fn keep_value(&mut self, addr: u32, value: u64, width: u8) {
        let Some(path) = self.cheat_file.clone() else { return };
        let target = self.mem_target.into();
        let name = cheatfile::scan_name(target, addr, width);
        let span = self.cheats.iter().find(|g| g.name == name).map(|g| g.span);
        let body = cheatfile::constant_write(&name, target, addr, value, width);
        if let Err(e) = cheatfile::write_section(&path, span, &body) {
            self.notify(format!("Cannot write {}: {e}", path.display()), true);
            return;
        }
        // Re-read rather than patch the model: the edit moved the spans of
        // everything after it.
        self.reload_cheats();
        let note = match self.cheats_on {
            true => format!("Added '{name}'"),
            // The new cheat is in the file and doing nothing, which is easy
            // to mistake for the write having failed.
            false => format!("Added '{name}'. 'Apply cheats' is off"),
        };
        self.notify(note, false);
    }

    fn notify(&mut self, text: String, failed: bool) {
        self.toast = Some(Toast { text, failed, since: Instant::now() });
    }

    /// Remember what the game looks like now, for its tile on the home
    /// screen.
    fn keep_cover(&mut self) {
        if self.screen != Screen::Play {
            return;
        }
        let Some(path) = &self.disc_path else { return };
        let cover = self.library.cover(path);
        let frame = self.emu.shared.frame.lock().unwrap();
        if frame.width == 0 || frame.height == 0 || !library::worth_keeping(&frame.rgba) {
            return;
        }
        let dir = cover.parent().expect("covers live in a directory");
        let written = std::fs::create_dir_all(dir)
            .and_then(|()| crate::write_png(&cover.to_string_lossy(), frame.width, frame.height, &frame.rgba));
        match written {
            Ok(()) => self.covers.forget(&cover),
            Err(e) => tracing::warn!("cannot save {}: {e}", cover.display()),
        }
    }

    /// Save the frame on show as `screenshots/<title>_<time>.png` next to
    /// the config file.
    fn take_screenshot(&mut self) {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let dir = self.config_path.as_deref().and_then(Path::parent).unwrap_or(Path::new(".")).join("screenshots");
        let name = self.disc_path.as_deref().map_or("PS2e".into(), |p| library::title(&crate::emu::disc_name(p)));
        let path = dir.join(format!("{name}_{epoch}.png"));
        let written = {
            let frame = self.emu.shared.frame.lock().unwrap();
            if frame.width == 0 || frame.height == 0 {
                return;
            }
            std::fs::create_dir_all(&dir)
                .and_then(|()| crate::write_png(&path.to_string_lossy(), frame.width, frame.height, &frame.rgba))
        };
        match written {
            Ok(()) => self.notify(format!("Saved {}", path.display()), false),
            Err(e) => self.notify(format!("Screenshot failed: {e}"), true),
        }
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    /// Read the pad. The game gets it while it is on show; otherwise presses
    /// move around the menus.
    fn read_pad(&mut self, ctx: &egui::Context) -> (u16, [u8; 4]) {
        use crate::pad;
        let Some(gamepad) = &mut self.gamepad else { return (0, crate::emu::STICKS_CENTRED) };
        let (held, sticks) = gamepad.poll();
        let guide = gamepad.guide();
        if guide && !self.pad_menu.guide_before && self.screen == Screen::Play && self.settings.is_none() {
            self.set_menu(!self.menu);
        }
        self.pad_menu.guide_before = guide;
        let pressed = held & !self.pad_menu.before;
        self.pad_menu.before = held;
        if self.in_game() {
            self.pad_menu.hold &= held != 0;
            return if self.pad_menu.hold { (0, crate::emu::STICKS_CENTRED) } else { (held, sticks) };
        }
        for (bit, key) in [
            (pad::UP, egui::Key::ArrowUp),
            (pad::DOWN, egui::Key::ArrowDown),
            (pad::LEFT, egui::Key::ArrowLeft),
            (pad::RIGHT, egui::Key::ArrowRight),
            (pad::CROSS, egui::Key::Enter),
            (pad::CIRCLE, egui::Key::Escape),
        ] {
            if pressed & bit != 0 {
                self.pad_menu.keys.push(key);
            }
        }
        if pressed != 0 && ctx.memory(|m| m.focused().is_none()) {
            self.focus_first = true;
        }
        (0, crate::emu::STICKS_CENTRED)
    }

    /// Esc closes whatever is on top; with nothing open it opens the menu.
    fn step_back(&mut self) {
        if self.settings.take().is_some() {
            self.focus_first = true;
        } else if self.screen == Screen::Play {
            self.set_menu(!self.menu);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let pressed = |k: egui::Key| ctx.input(|i| i.key_pressed(k));
        if pressed(egui::Key::F11) {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        if pressed(egui::Key::Escape) && !self.was_typing && !egui::Popup::is_any_open(ctx) {
            self.step_back();
        }
        if self.screen != Screen::Play {
            return;
        }
        if pressed(egui::Key::F12) {
            self.take_screenshot();
        }
        // The debugger owns execution while attached.
        if !self.emu.shared.debugger_active.load(Ordering::Relaxed) {
            if self.hotkey_save.is_some_and(pressed) {
                self.emu.send(Command::SaveState);
            }
            if self.hotkey_load.is_some_and(pressed) {
                self.emu.send(Command::LoadState);
            }
        }
    }

    /// The picture, on black, as large as its shape allows.
    fn picture(&mut self, ui: &mut egui::Ui) {
        let area = ui.max_rect();
        self.central_size = area.size();
        let (width, height, rgba, seq) = {
            let frame = self.emu.shared.frame.lock().unwrap();
            (frame.width, frame.height, frame.rgba.clone(), frame.seq)
        };
        let click = ui.interact(area, ui.id().with("picture"), egui::Sense::click());
        if click.clicked() {
            ui.memory_mut(|m| m.stop_text_input());
        }
        if click.double_clicked() {
            self.set_fullscreen(ui.ctx(), !self.fullscreen);
        }
        if width == 0 || height == 0 {
            return;
        }
        // Not the framebuffer's shape: PS2 pixels are non-square, so a
        // 512x448 buffer and a 640x448 one both fill the same 4:3 raster.
        let aspect = self.aspect.ratio(width, height);
        self.display_aspect = aspect;
        let scale = (area.width() / aspect).min(area.height());
        let size = egui::Vec2::new(scale * aspect, scale);
        let ppp = ui.ctx().pixels_per_point();
        ui.painter().add(eframe::egui_wgpu::Callback::new_paint_callback(
            egui::Rect::from_center_size(area.center(), size),
            crate::display::DisplayCallback {
                rgba,
                width,
                height,
                seq,
                mode: self.scale_mode,
                dst_size: [size.x * ppp, size.y * ppp],
            },
        ));
    }

    /// The bar along the top of the game. It shows while the pointer moves
    /// and gets out of the way when it stops.
    fn bar(&mut self, ui: &mut egui::Ui, status: &Status) {
        let area = ui.max_rect();
        let rect = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), 52.0));
        let ctx = ui.ctx().clone();
        let awake = ctx.input(|i| {
            i.pointer.has_pointer()
                && (i.pointer.time_since_last_movement() < BAR_LINGER
                    || i.pointer.hover_pos().is_some_and(|p| rect.contains(p)))
        }) || self.shots.is_some();
        let alpha = ctx.animate_bool(egui::Id::new("bar"), awake);
        if alpha == 0.0 {
            if self.fullscreen {
                ctx.set_cursor_icon(egui::CursorIcon::None);
            }
            return;
        }
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(10.0, 9.0))), |ui| {
            ui.set_opacity(alpha);
            ui.painter().with_clip_rect(rect).rect_filled(rect, 0.0, theme::BG.gamma_multiply(0.88));
            ui.horizontal(|ui| {
                if theme::icon_button(ui, Icon::Home, "Games").clicked() {
                    self.go_home();
                }
                if theme::icon_button(ui, Icon::Pause, "Pause (Esc)").clicked() {
                    self.set_menu(true);
                }
                let name = self
                    .disc_path
                    .as_deref()
                    .map_or("No disc".into(), |p| library::title(&crate::emu::disc_name(p)));
                ui.add_space(4.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::icon_button(ui, Icon::Expand, "Fullscreen (F11)").clicked() {
                        self.set_fullscreen(&ctx, !self.fullscreen);
                    }
                    if theme::icon_button(ui, Icon::Gear, "Settings").clicked() {
                        self.set_menu(true);
                        self.settings = Some(menu::Tab::Display);
                    }
                    if theme::icon_button(ui, Icon::Code, "Debug tools").clicked() {
                        self.show_tools = !self.show_tools;
                    }
                    if theme::icon_button(ui, Icon::Camera, "Screenshot (F12)").clicked() {
                        self.take_screenshot();
                    }
                    ui.add_space(6.0);
                    let (text, color) = match status.running {
                        true => (speed_text(status), theme::speed_color(status.speed)),
                        false => ("Paused".into(), theme::DIM),
                    };
                    ui.label(egui::RichText::new(text).font(theme::semibold(13.0)).color(color))
                    .on_hover_text(format!("{:.0}% of full speed", status.speed * 100.0));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(name).font(theme::semibold(14.0))).truncate());
                    });
                });
            });
        });
    }

    /// The latest message, near the bottom of the window.
    fn toast(&mut self, ctx: &egui::Context) {
        if let Some((text, failed)) = self.emu.shared.notice.lock().unwrap().take() {
            self.toast = Some(Toast { text, failed, since: Instant::now() });
        }
        let Some(toast) = &self.toast else { return };
        let Some(left) = TOAST_TIME.checked_sub(toast.since.elapsed()) else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left);
        egui::Area::new(egui::Id::new("toast"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -28.0))
            .interactable(false)
            .show(ctx, |ui| {
                let line = if toast.failed { theme::BAD } else { theme::LINE };
                egui::Frame::new()
                    .fill(theme::RAISED)
                    .stroke(egui::Stroke::new(1.0, line))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| ui.label(&toast.text));
            });
    }
}

/// Frames per second as the console would count them.
fn speed_text(status: &Status) -> String {
    format!("{:.0} fps", status.speed * status.region.refresh_hz())
}

/// File picker; `None` on cancel.
fn pick_disc() -> Option<PathBuf> {
    rfd::FileDialog::new().add_filter("PlayStation 2 disc image", &["iso", "img", "bin"]).pick_file()
}

/// The library keeps whole paths, so that a game started from one directory
/// can be started again from another.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

impl Drop for App {
    /// Persist settings changed from the UI. (The worker flushes the memory
    /// card itself when it stops.) Comparing whole configs rather than
    /// field by field means a new setting only has to be copied in here,
    /// not also added to a condition that is easy to forget.
    fn drop(&mut self) {
        self.keep_cover();
        // A tour of the screens is not somebody choosing settings.
        if self.shots.is_some() {
            return;
        }
        let Some(path) = &self.config_path else { return };
        let mut cfg = self.config.clone();
        cfg.volume = self.volume;
        cfg.scaler = self.scale_mode;
        cfg.aspect = self.aspect;
        cfg.deinterlace = self.deinterlace;
        cfg.swap_fields = self.swap_fields;
        cfg.cheats = self.cheats_on;
        cfg.internal_2x = self.internal_2x;
        cfg.tools = self.show_tools;
        cfg.tools_width = self.tools_width;
        cfg.window_width = self.window_size.x;
        cfg.window_height = self.window_size.y;
        cfg.keys = self.keys.clone();
        if cfg != self.config {
            cfg.save(path);
        }
    }
}

impl eframe::App for App {
    /// Everything the emulator thread reads. eframe calls this before every
    /// `ui`, and also while the window is hidden, so a minimised window keeps
    /// feeding the pad and the volume.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // A text field in the tools (an address, a scan value) owns the
        // keyboard while it has focus: without this, typing "1000" also
        // presses whatever pad buttons those keys are bound to.
        let keys = if self.in_game() && !ctx.egui_wants_keyboard_input() {
            ctx.input(|i| self.keymap.iter().filter(|(k, _)| i.key_down(*k)).fold(0u16, |acc, (_, b)| acc | b))
        } else {
            0
        };
        let (pad_buttons, sticks) = self.read_pad(ctx);
        let shared = &self.emu.shared;
        shared.pad.store(crate::emu::pack_pad(keys | pad_buttons, sticks), Ordering::Relaxed);
        shared.volume.store(self.volume.to_bits(), Ordering::Relaxed);
        shared.deinterlace.store(self.deinterlace.index(), Ordering::Relaxed);
        shared.swap_fields.store(self.swap_fields, Ordering::Relaxed);
        shared.cheats.store(self.cheats_on, Ordering::Relaxed);
        shared.internal_2x.store(self.internal_2x, Ordering::Relaxed);
        // The worker does the work behind a tool only while that tool is the
        // one showing. A switch reaches it on the next frame, so the new page
        // draws one frame of stale data before it catches up.
        let open = self.screen == Screen::Play && self.show_tools;
        let panels = if open { self.page.panels() } else { 0 };
        shared.panels.store(panels, Ordering::Relaxed);
        if panels & PANEL_MEMORY != 0 {
            let base = tools::parse_addr(&self.mem_addr).unwrap_or(0);
            shared.view.store(crate::emu::pack_view(self.mem_target, base), Ordering::Relaxed);
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        for key in self.pad_menu.keys.drain(..) {
            for pressed in [true, false] {
                raw.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // The panels below need `ui` mutably, so take an owned handle to the
        // context (an Arc clone) rather than borrowing it out of `ui`.
        let ctx = &ui.ctx().clone();
        self.tour(ctx);

        let status = self.emu.shared.status.lock().unwrap().clone();
        let disc = self.emu.shared.disc.lock().unwrap().clone();
        self.sync_cheat_key(disc.as_ref());
        if let (Some(path), Some(serial)) = (&self.disc_path, disc.as_ref().and_then(|d| d.serial.as_deref())) {
            self.library.set_serial(path, serial);
        }

        let title = match (&self.disc_path, self.screen) {
            (Some(p), Screen::Play) => format!("{} - {WINDOW_TITLE}", library::title(&crate::emu::disc_name(p))),
            _ => WINDOW_TITLE.to_string(),
        };
        if title != self.title {
            self.title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }

        // The binding dialog takes every key, or binding F12 would also take
        // a screenshot on the way in.
        match self.binder.as_mut().map(|b| b.show(ctx)) {
            Some(keymap::Outcome::Accept(keys)) => {
                self.keys = keys;
                self.keymap = resolve_keymap(&self.keys);
                self.binder = None;
            }
            Some(keymap::Outcome::Cancel) => self.binder = None,
            Some(keymap::Outcome::Open) => {}
            None => self.shortcuts(ctx),
        }

        if !self.fullscreen {
            self.window_size = ctx.viewport_rect().size();
        }

        // Size the window so the picture comes out exactly this tall,
        // measured from the last frame: the tools keep their own size, so
        // the difference lands on the picture. A window the desktop cannot
        // fit is clamped by the window manager.
        if self.central_size.x > 0.0
            && let Some(height) = self.resize_to.take()
        {
            let picture = egui::vec2(height as f32 * self.display_aspect, height as f32) / ctx.pixels_per_point();
            let around = ctx.viewport_rect().size() - self.central_size;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(around + picture));
        }

        match self.screen {
            Screen::Home => self.home(ui),
            Screen::Play => {
                if self.show_tools && !self.fullscreen {
                    self.tools(ui, &status);
                }
                egui::CentralPanel::default().frame(egui::Frame::NONE.fill(egui::Color32::BLACK)).show(ui, |ui| {
                    self.picture(ui);
                    if self.in_game() {
                        self.bar(ui, &status);
                    }
                });
            }
        }
        if self.binder.is_none() {
            if self.settings.is_some() {
                self.settings_window(ctx, disc.as_ref());
            } else if self.menu {
                self.pause_menu(ctx);
            }
        }
        self.toast(ctx);
        self.was_typing = ctx.egui_wants_keyboard_input() && ctx.text_edit_focused();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::BUTTON_NAMES;

    #[test]
    fn every_default_binding_resolves() {
        let keys = crate::config::KeyBindings::default();
        let map = resolve_keymap(&keys);
        assert_eq!(map.len(), BUTTON_NAMES.len());
        // Distinct keys, and every pad bit covered exactly once.
        let bits = map.iter().fold(0u16, |acc, (_, b)| acc | b);
        assert_eq!(bits, u16::MAX);
    }
}
