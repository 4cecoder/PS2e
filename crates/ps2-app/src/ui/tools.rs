//! The debug panel: memory and the value scanner, both register files, and
//! the console output.

use super::App;
use crate::emu::{Command, DebuggerState, MemoryView, PANEL_MEMORY, PANEL_REGS, Status};
use crate::scan;
use crate::theme::{self, Icon};
use eframe::egui;
use std::sync::atomic::Ordering;

/// MIPS GPR names, index-aligned with `Cpu::gpr` (shared by EE and IOP).
const REG_NAMES: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", //
    "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", //
    "s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", //
    "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra",
];

/// An address as typed into the memory page: always hex, with or
/// without a `0x` prefix.
pub(super) fn parse_addr(text: &str) -> Option<u32> {
    let t = text.trim();
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    u32::from_str_radix(t, 16).ok()
}

#[cfg(test)]
mod number_tests {
    use super::*;
    use crate::scan::parse_value;

    #[test]
    fn addresses_are_hex_and_values_are_decimal_unless_prefixed() {
        assert_eq!(parse_addr("1000"), Some(0x1000));
        assert_eq!(parse_addr("0x00100000"), Some(0x10_0000));
        assert_eq!(parse_addr("zz"), None);
        assert_eq!(parse_value("12345"), Some(12345));
        assert_eq!(parse_value("65535"), Some(65535));
        assert_eq!(parse_value("0x10"), Some(16));
        assert_eq!(parse_value(""), None);
    }
}

// Standard MIPS COP0 register numbers; identical on the EE (see
// ps2_core::ee::cop0) and the IOP's private constants of the same values.
const COP0_STATUS: usize = 12;
const COP0_CAUSE: usize = 13;
const COP0_EPC: usize = 14;

/// One page of the panel. Exactly one is drawn at a time, and only that
/// one's data is published by the worker.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Memory,
    Registers,
    Console,
}

impl Page {
    pub(super) const ALL: [(Page, &'static str); 3] =
        [(Page::Memory, "Memory"), (Page::Registers, "Registers"), (Page::Console, "Console")];

    /// What the worker has to publish for this page, as `PANEL_*` bits.
    pub(super) fn panels(self) -> u8 {
        match self {
            Page::Memory => PANEL_MEMORY,
            Page::Registers => PANEL_REGS,
            Page::Console => 0,
        }
    }
}

impl App {
    pub(super) fn tools(&mut self, ui: &mut egui::Ui, status: &Status) {
        let panel = egui::Panel::right("tools").resizable(true).min_size(300.0).default_size(self.tools_width);
        let panel = panel.show(ui, |ui| {
            // Claimed before the content so the pages' own widgets sit on
            // top of it: a click that lands here is a click on empty panel,
            // which drops text focus and gives the keyboard back to the game.
            let background = ui.interact(ui.max_rect(), ui.id().with("background"), egui::Sense::click());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                theme::segmented(ui, &mut self.page, &Page::ALL);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.run_control(ui, status));
            });
            ui.label(egui::RichText::new(details(status)).small().color(theme::DIM));
            ui.separator();
            match self.page {
                Page::Memory => self.memory_page(ui),
                Page::Registers => registers_page(ui, status),
                Page::Console => self.console_page(ui),
            }
            if background.clicked() {
                ui.memory_mut(|m| m.stop_text_input());
            }
        });
        // Follow the drag handle so the width survives to the config.
        self.tools_width = panel.response.rect.width();
    }

    /// Pause and step without the menu covering the tools.
    fn run_control(&mut self, ui: &mut egui::Ui, status: &Status) {
        // An attached debugger owns this instead.
        ui.add_enabled_ui(!self.emu.shared.debugger_active.load(Ordering::Relaxed), |ui| {
            if theme::icon_button(ui, Icon::Step, "Step one instruction").clicked() {
                self.emu.send(Command::Step);
            }
            let (icon, tip) = if status.running { (Icon::Pause, "Pause") } else { (Icon::Play, "Run") };
            if theme::icon_button(ui, icon, tip).clicked() {
                self.emu.send(Command::SetRunning(!status.running));
            }
        });
    }

    /// Kernel and game text output.
    fn console_page(&mut self, ui: &mut egui::Ui) {
        if ui.button("Clear").clicked() {
            self.emu.shared.tty.lock().unwrap().clear();
        }
        egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
            let tty = self.emu.shared.tty.lock().unwrap().clone();
            ui.add(
                egui::TextEdit::multiline(&mut tty.as_str())
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .interactive(false),
            );
        });
    }

    /// The memory viewer (one window of RAM, refreshed with the frame)
    /// and the scanner (find a value, narrow it down as it moves).
    fn memory_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.mem_target, scan::Target::Ee, "EE");
            ui.radio_value(&mut self.mem_target, scan::Target::Iop, "IOP");
            ui.label("Address");
            ui.add(egui::TextEdit::singleline(&mut self.mem_addr).desired_width(90.0).font(egui::TextStyle::Monospace));
        });
        let view: MemoryView = self.emu.shared.memory.lock().unwrap().clone();
        if view.target == Some(self.mem_target) && !view.bytes.is_empty() {
            let mut text = String::new();
            for (row, chunk) in view.bytes.chunks(16).enumerate() {
                let addr = view.base + row as u32 * 16;
                text.push_str(&format!("{addr:08x} "));
                for (i, b) in chunk.iter().enumerate() {
                    text.push_str(&format!(" {b:02x}"));
                    if i == 7 {
                        text.push(' ');
                    }
                }
                text.push_str("  ");
                text.extend(chunk.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }));
                text.push('\n');
            }
            // A 16-byte row is wider than the pane's default width, which
            // is sized for the Settings page; let it scroll rather than clip.
            egui::ScrollArea::horizontal().id_salt("hex").show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(text).monospace())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            });
        } else {
            ui.label("Reading memory...");
        }

        ui.separator();
        ui.heading("Find a value");
        ui.horizontal(|ui| {
            ui.label("Bytes");
            for w in [1u8, 2, 4] {
                ui.radio_value(&mut self.scan_width, w, w.to_string());
            }
            ui.label("Value");
            ui.add(egui::TextEdit::singleline(&mut self.scan_value).desired_width(110.0).font(egui::TextStyle::Monospace))
                .on_hover_text("Decimal, or hex with 0x in front");
        });
        let value = scan::parse_value(&self.scan_value);
        let mut request = None;
        ui.horizontal(|ui| {
            ui.label("Start");
            if ui.add_enabled(value.is_some(), egui::Button::new("Equals value")).clicked() {
                request = Some((scan::Filter::Exact(value.unwrap()), true));
            }
            if ui.button("Unknown value").clicked() {
                request = Some((scan::Filter::Unknown, true));
            }
        });
        let result = self.emu.shared.scan.lock().unwrap().clone();
        let live = result.target == Some(self.mem_target) && result.width == self.scan_width;
        ui.horizontal(|ui| {
            ui.label("Narrow");
            ui.add_enabled_ui(live, |ui| {
                if ui.add_enabled(value.is_some(), egui::Button::new("Equals value")).clicked() {
                    request = Some((scan::Filter::Exact(value.unwrap()), false));
                }
                for (label, filter) in [
                    ("Changed", scan::Filter::Changed),
                    ("Same", scan::Filter::Unchanged),
                    ("Up", scan::Filter::Increased),
                    ("Down", scan::Filter::Decreased),
                ] {
                    if ui.button(label).clicked() {
                        request = Some((filter, false));
                    }
                }
            });
        });
        if let Some((filter, restart)) = request {
            self.emu.send(Command::Scan(scan::Request {
                target: self.mem_target,
                width: self.scan_width,
                filter,
                restart,
            }));
        }
        if live {
            ui.label(format!("{} candidate{}", result.count, if result.count == 1 { "" } else { "s" }));
            let digits = usize::from(result.width) * 2;
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                let can_keep = self.cheat_file.is_some();
                let mut keep = None;
                for &(addr, value) in &result.hits {
                    let line = format!("{addr:08x}  {value:0digits$x}  {value}");
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(can_keep, egui::Button::new("+").small())
                            .on_hover_text("Keep this value: adds a cheat for this disc")
                            .clicked()
                        {
                            keep = Some((addr, value));
                        }
                        if ui
                            .add(egui::Label::new(egui::RichText::new(line).monospace()).sense(egui::Sense::click()))
                            .on_hover_text("Show in memory")
                            .clicked()
                        {
                            self.mem_addr = format!("{:08x}", addr & !0xF);
                        }
                    });
                }
                if let Some((addr, value)) = keep {
                    self.keep_value(addr, value, result.width);
                }
                if result.count > result.hits.len() {
                    ui.label(format!("... and {} more", result.count - result.hits.len()));
                }
            });
        }
    }
}

fn details(status: &Status) -> String {
    let state = match status.debugger {
        DebuggerState::Halted => "Debugger: halted",
        DebuggerState::Running => "Debugger: running",
        DebuggerState::Waiting => "Waiting for debugger",
        DebuggerState::Listening => "Debugger: listening",
        DebuggerState::None if status.running => "Running",
        DebuggerState::None => "Paused",
    };
    let audio = status.audio_buffered * 1000 / 48_000;
    let mut text = format!("{state}  ·  {:.0}%  ·  cycle {}  ·  audio {audio} ms", status.speed * 100.0, status.cycles);
    if status.audio_underruns > 0 {
        text.push_str(&format!("  ·  {} underruns", status.audio_underruns));
    }
    text
}

/// Both register files, as last published by the worker. The snapshot is
/// only refreshed while this page is the one showing.
fn registers_page(ui: &mut egui::Ui, status: &Status) {
    ui.spacing_mut().interact_size.y = 16.0;
    ui.spacing_mut().item_spacing.y = 4.0;
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.heading("EE");
        ui.monospace(format!("pc {:08x}", status.ee_pc));
        egui::Grid::new("ee_regs").striped(true).show(ui, |ui| {
            for (i, name) in REG_NAMES.iter().enumerate() {
                let [lo, hi] = status.ee_gpr[i];
                ui.monospace(format!("{name:>4}"));
                ui.monospace(if hi != 0 {
                    format!("{lo:016x}\n  hi:{hi:016x}")
                } else {
                    format!("{lo:016x}")
                });
                ui.end_row();
            }
            ui.monospace("  hi");
            ui.monospace(format!("{:016x}:{:016x}", status.ee_hi[1], status.ee_hi[0]));
            ui.end_row();
            ui.monospace("  lo");
            ui.monospace(format!("{:016x}:{:016x}", status.ee_lo[1], status.ee_lo[0]));
            ui.end_row();
            ui.monospace("status");
            ui.monospace(format!("{:08x}", status.ee_cop0[COP0_STATUS]));
            ui.end_row();
            ui.monospace(" cause");
            ui.monospace(format!("{:08x}", status.ee_cop0[COP0_CAUSE]));
            ui.end_row();
            ui.monospace("   epc");
            ui.monospace(format!("{:08x}", status.ee_cop0[COP0_EPC]));
            ui.end_row();
        });

        ui.separator();
        ui.heading("IOP");
        ui.monospace(format!("pc {:08x}", status.iop_pc));
        egui::Grid::new("iop_regs").striped(true).show(ui, |ui| {
            for (i, name) in REG_NAMES.iter().enumerate() {
                ui.monospace(format!("{name:>4}"));
                ui.monospace(format!("{:08x}", status.iop_gpr[i]));
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
            ui.monospace("  hi");
            ui.monospace(format!("{:08x}", status.iop_hi));
            ui.monospace("  lo");
            ui.monospace(format!("{:08x}", status.iop_lo));
            ui.end_row();
            ui.monospace("status");
            ui.monospace(format!("{:08x}", status.iop_cop0[COP0_STATUS]));
            ui.monospace(" cause");
            ui.monospace(format!("{:08x}", status.iop_cop0[COP0_CAUSE]));
            ui.end_row();
            ui.monospace("   epc");
            ui.monospace(format!("{:08x}", status.iop_cop0[COP0_EPC]));
            ui.end_row();
        });
    });
}
