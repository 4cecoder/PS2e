//! `--ui-shots`: open every screen in turn, save a picture of each, exit.
//! It is how the window is checked without anybody clicking through it.

use super::{App, Screen, menu::Tab, tools::Page};
use crate::keymap;
use eframe::egui;
use std::path::PathBuf;

/// Frames each screen gets to settle: fades and layout are done by then.
const SETTLE: u32 = 40;

pub(super) struct Shots {
    dir: PathBuf,
    step: usize,
    frames: u32,
    asked: bool,
}

impl Shots {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir, step: 0, frames: 0, asked: false }
    }
}

const STEPS: [&str; 11] = [
    "game", "menu", "display", "sound", "controls", "keys", "cheats", "memory", "registers", "console", "home",
];

impl App {
    fn show_step(&mut self, step: usize) {
        self.set_menu(false);
        self.settings = None;
        self.binder = None;
        self.show_tools = false;
        match STEPS[step] {
            "game" => {}
            "menu" => self.set_menu(true),
            "display" => self.settings = Some(Tab::Display),
            "sound" => self.settings = Some(Tab::Sound),
            "controls" => self.settings = Some(Tab::Controls),
            "cheats" => self.settings = Some(Tab::Cheats),
            "keys" => self.binder = Some(keymap::Binder::new(&self.keys)),
            "home" => self.go_home(),
            page => {
                self.show_tools = true;
                self.page = Page::ALL.into_iter().find(|(_, n)| n.eq_ignore_ascii_case(page)).expect("a page").0;
            }
        }
    }

    pub(super) fn tour(&mut self, ctx: &egui::Context) {
        let Some(shots) = &mut self.shots else { return };
        ctx.request_repaint();
        let taken = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = taken {
            let path = shots.dir.join(format!("{}.png", STEPS[shots.step]));
            let [w, h] = image.size;
            let written = std::fs::create_dir_all(&shots.dir)
                .and_then(|()| crate::write_png(&path.to_string_lossy(), w as u32, h as u32, image.as_raw()));
            match written {
                Ok(()) => println!("{}", path.display()),
                Err(e) => eprintln!("error: cannot write {}: {e}", path.display()),
            }
            shots.step += 1;
            shots.frames = 0;
            shots.asked = false;
            match shots.step {
                s if s < STEPS.len() => self.show_step(s),
                _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
            return;
        }
        // With a disc, the first picture waits for the game to draw.
        if shots.step == 0 && self.screen == Screen::Play {
            let frame = self.emu.shared.frame.lock().unwrap();
            if !crate::library::worth_keeping(&frame.rgba) {
                return;
            }
        }
        shots.frames += 1;
        if shots.frames > SETTLE && !shots.asked && shots.step < STEPS.len() {
            shots.asked = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
    }
}
