//! EE timers (T0-T3): 16-bit counters on BUSCLK (EE clock / 2).
//!
//! Counts are computed lazily from the cycle counter instead of ticking —
//! reads reconstruct the value from (now - base). Compare (CMPE/EQUF) and
//! overflow (OVFE/OVFF) interrupts are wired to INTC (cause 9+t, see
//! [`Timers::check_irqs`]) and are edge-triggered: an interrupt is raised
//! only when its flag goes from 0 to 1. Hardware gating (MODE's
//! GATE/GATS/GATM) is not modeled. MODE's interrupt flags are
//! write-1-to-clear.

use crate::Region;
use tracing::trace;
use serde::{Deserialize, Serialize};

const MODE_ZRET: u32 = 1 << 6;
const MODE_CUE: u32 = 1 << 7;
const MODE_CMPE: u32 = 1 << 8;
const MODE_OVFE: u32 = 1 << 9;
const MODE_EQUF: u32 = 1 << 10;
const MODE_OVFF: u32 = 1 << 11;

/// BUSCLK runs at half the EE clock.
const BUSCLK_SHIFT: u64 = 1;

#[derive(Serialize, Deserialize)]
#[derive(Default, Clone, Copy)]
struct Timer {
    /// COUNT value at `base_cycle`.
    base: u16,
    /// EE cycle when COUNT was last written.
    base_cycle: u64,
    mode: u32,
    comp: u16,
    hold: u16,
    /// Cycle stamp of the last interrupt check, for edge detection.
    last_check: u64,
}

impl Timer {
    /// EE cycles per COUNT tick for the selected clock.
    fn cycles_per_tick(&self, region: Region) -> u64 {
        (match self.mode & 3 {
            0 => 1,
            1 => 16,
            2 => 256,
            _ => region.ee_hblank_div(),
        }) << BUSCLK_SHIFT
    }

    fn count(&self, now: u64, region: Region) -> u16 {
        let busclk = (now.saturating_sub(self.base_cycle)) >> BUSCLK_SHIFT;
        let ticks = match self.mode & 3 {
            0 => busclk,
            1 => busclk / 16,
            2 => busclk / 256,
            _ => busclk / region.ee_hblank_div(),
        };
        self.base.wrapping_add(ticks as u16)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Timers {
    timers: [Timer; 4],
}

impl Default for Timers {
    fn default() -> Self {
        Self::new()
    }
}

impl Timers {
    pub fn new() -> Self {
        Self {
            timers: [Timer::default(); 4],
        }
    }

    /// `addr` is the physical address in 0x1000_0000..0x1000_1FFF.
    pub fn read(&self, addr: u32, now: u64, region: Region) -> u32 {
        let (t, reg) = Self::decode(addr);
        let timer = &self.timers[t];
        let v = match reg {
            0x00 => timer.count(now, region) as u32,
            0x10 => timer.mode,
            0x20 => timer.comp as u32,
            0x30 => timer.hold as u32,
            _ => 0,
        };
        trace!(target: "ps2_core::timers", t, reg, value = format_args!("{v:#x}"), "read");
        v
    }

    pub fn write(&mut self, addr: u32, v: u32, now: u64) {
        let (t, reg) = Self::decode(addr);
        trace!(target: "ps2_core::timers", t, reg, value = format_args!("{v:#x}"), "write");
        let timer = &mut self.timers[t];
        match reg {
            0x00 => {
                timer.base = v as u16;
                timer.base_cycle = now;
            }
            0x10 => {
                // Bits 10/11 (equal/overflow flags) are write-1-to-clear.
                let flags = timer.mode & 0xC00 & !(v & 0xC00);
                timer.mode = (v & !0xC00) | flags;
                // Writing MODE clears the counter, as on hardware.
                timer.base = 0;
                timer.base_cycle = now;
                timer.last_check = now;
            }
            0x20 => timer.comp = v as u16,
            0x30 => timer.hold = v as u16,
            _ => {}
        }
    }

    fn decode(addr: u32) -> (usize, u32) {
        let t = ((addr >> 11) & 3) as usize;
        (t, addr & 0x30)
    }

    /// Restart every count from where it stands, so a change of clock rate
    /// does not reinterpret the span already elapsed.
    pub fn rebase(&mut self, now: u64, region: Region) {
        for timer in &mut self.timers {
            timer.base = timer.count(now, region);
            timer.base_cycle = now;
        }
    }

    /// Earliest cycle at which [`Timers::check_irqs`] has something to find,
    /// or `u64::MAX`: the next compare match or counter wrap that would set
    /// an enabled flag that is still clear (or, for a compare with ZRET, restart the
    /// count). A check before that cycle finds nothing.
    pub fn next_event(&self, now: u64, region: Region) -> u64 {
        let mut due = u64::MAX;
        for timer in &self.timers {
            if timer.mode & MODE_CUE == 0 {
                continue;
            }
            let p = timer.cycles_per_tick(region);
            let cnt = timer.count(now, region);
            let phase = now.saturating_sub(timer.base_cycle) % p;
            if timer.mode & (MODE_CMPE | MODE_EQUF) == MODE_CMPE || timer.mode & MODE_ZRET != 0 {
                let ticks = u64::from(timer.comp.wrapping_sub(cnt));
                // Equal right now: the crossing (if any) is found by this
                // check; the next one is a full wrap away.
                let ticks = if ticks == 0 { 0x1_0000 } else { ticks };
                due = due.min(now + ticks * p - phase);
            }
            if timer.mode & (MODE_OVFE | MODE_OVFF) == MODE_OVFE {
                let ticks = 0x1_0000 - u64::from(cnt);
                due = due.min(now + ticks * p - phase);
            }
        }
        due
    }

    /// Find the compare matches and counter wraps since the last call and
    /// return an INTC bit mask (bit 9+t per timer). EQUF and OVFF are set
    /// only when their interrupt is enabled.
    ///
    /// The INTC line is edge-triggered: it is raised only when the flag goes
    /// from 0 to 1 (ps2tek, "EE Timers"). A flag left set by software that
    /// never acknowledged it therefore blocks the next interrupt of that kind
    /// until it is cleared with a write-1 to MODE.
    pub fn check_irqs(&mut self, now: u64, region: Region) -> u32 {
        let mut intc = 0;
        for (t, timer) in self.timers.iter_mut().enumerate() {
            // CUE (bit 7) gates counting.
            if timer.mode & MODE_CUE == 0 {
                continue;
            }
            let last = timer.last_check;
            timer.last_check = now;
            let p = timer.cycles_per_tick(region);
            let prev_ticks = last.saturating_sub(timer.base_cycle) / p;
            let curr_ticks = now.saturating_sub(timer.base_cycle) / p;
            let delta = curr_ticks.saturating_sub(prev_ticks);
            if delta == 0 {
                continue;
            }
            let before = timer.base.wrapping_add(prev_ticks as u16);
            let after = timer.base.wrapping_add(curr_ticks as u16);

            // Overflow: the count went from 0xFFFF to 0x0000.
            if delta >= 0x1_0000 - u64::from(before)
                && timer.mode & (MODE_OVFE | MODE_OVFF) == MODE_OVFE
            {
                timer.mode |= MODE_OVFF;
                intc |= 1 << (9 + t);
            }

            let crossed = delta >= 0x1_0000
                || if before <= after {
                    before < timer.comp && timer.comp <= after
                } else {
                    // 16-bit wraparound between checks.
                    timer.comp > before || timer.comp <= after
                };
            if crossed {
                if timer.mode & MODE_ZRET != 0 {
                    // ZRET: restart counting from zero on compare.
                    timer.base = 0;
                    timer.base_cycle = now;
                }
                // CMPE gates the flag as well as the interrupt. If the flag
                // were set with CMPE off, a game that enables CMPE later
                // without clearing it would never get its interrupt
                // (007 Nightfire waits forever at LOADING).
                if timer.mode & (MODE_CMPE | MODE_EQUF) == MODE_CMPE {
                    timer.mode |= MODE_EQUF;
                    intc |= 1 << (9 + t);
                }
            }
        }
        intc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Region = Region::Ntsc;

    #[test]
    fn count_follows_busclk() {
        let mut t = Timers::new();
        t.write(0x1000_0000, 0, 1000);
        // 2000 EE cycles later = 1000 BUSCLK ticks.
        assert_eq!(t.read(0x1000_0000, 3000, R), 1000);
    }

    #[test]
    fn prescaler_divides() {
        let mut t = Timers::new();
        t.write(0x1000_0010, 2, 0); // /256
        t.write(0x1000_0000, 0, 0);
        assert_eq!(t.read(0x1000_0000, 512 * 256 * 2, R), 512);
    }

    #[test]
    fn count_write_resets_base() {
        let mut t = Timers::new();
        t.write(0x1000_0000, 100, 0);
        assert_eq!(t.read(0x1000_0000, 200, R), 200);
    }

    #[test]
    fn compare_without_cmpe_does_nothing() {
        let mut t = Timers::new();
        // T3 as the kernel inits it: CUE on, hblank clock, CMPE clear.
        t.write(0x1000_1810, 0xC83, 0);
        t.write(0x1000_1820, 0xFFFF, 0);
        let at_comp = 0xFFFF * R.ee_hblank_div() * 2;
        assert_eq!(t.check_irqs(at_comp, R), 0);
        assert_eq!(t.read(0x1000_1810, at_comp, R) & (1 << 10), 0);
        assert_eq!(t.next_event(at_comp, R), u64::MAX);
    }

    /// 007 Nightfire: a movie leaves T1 running past its compare value with
    /// CMPE off; the game then sets CMPE without clearing flags and waits
    /// for the interrupt.
    #[test]
    fn a_match_while_disabled_does_not_block_the_next_interrupt() {
        let mut t = Timers::new();
        t.write(0x1000_0810, 0x82, 0);
        t.write(0x1000_0820, 100, 0);
        let past = 200 * 256 * 2;
        assert_eq!(t.check_irqs(past, R), 0);
        t.write(0x1000_0810, 0x182, past);
        assert_eq!(t.check_irqs(past * 2, R), 1 << 10);
    }

    #[test]
    fn compare_with_cmpe_fires_once() {
        let mut t = Timers::new();
        // T3 as the dispatcher arms it: CMPE set.
        t.write(0x1000_1810, 0x583, 0);
        t.write(0x1000_1820, 100, 0);
        let past = 200 * R.ee_hblank_div() * 2;
        assert_eq!(t.check_irqs(past, R), 1 << 12);
        // Latched until rearmed by a MODE write with bit 10.
        assert_eq!(t.check_irqs(past * 2, R), 0);
        t.write(0x1000_1810, 0x583, past * 2);
        assert_eq!(t.check_irqs(past * 3, R), 1 << 12);
    }

    /// One timer wrap in EE cycles at /1 BUSCLK.
    const WRAP: u64 = 0x1_0000 * 2;

    #[test]
    fn overflow_with_ovfe_sets_ovff_and_raises_intc() {
        let mut t = Timers::new();
        // T1: CUE + OVFE, BUSCLK/1.
        t.write(0x1000_0810, 0x280, 0);
        assert_eq!(t.next_event(0, R), WRAP);
        assert_eq!(t.check_irqs(WRAP, R), 1 << 10);
        assert_ne!(t.read(0x1000_0810, WRAP, R) & (1 << 11), 0);
        assert_eq!(t.check_irqs(WRAP + 1000, R), 0);
    }

    #[test]
    fn overflow_is_edge_triggered() {
        let mut t = Timers::new();
        t.write(0x1000_0810, 0x280, 0);
        assert_eq!(t.check_irqs(WRAP, R), 1 << 10);
        // OVFF never acknowledged: the second wrap raises nothing.
        assert_eq!(t.check_irqs(WRAP * 2, R), 0);
        // Nothing left to find while the flag stays set.
        assert_eq!(t.next_event(WRAP * 2, R), u64::MAX);
        // Writing 1 to bit 11 clears the flag (and restarts the count).
        t.write(0x1000_0810, 0x280 | (1 << 11), WRAP * 2);
        assert_eq!(t.read(0x1000_0810, WRAP * 2, R) & (1 << 11), 0);
        assert_eq!(t.check_irqs(WRAP * 3, R), 1 << 10);
    }

    #[test]
    fn overflow_without_ovfe_does_nothing() {
        let mut t = Timers::new();
        t.write(0x1000_0810, 0x80, 0);
        assert_eq!(t.check_irqs(WRAP, R), 0);
        assert_eq!(t.read(0x1000_0810, WRAP, R) & (1 << 11), 0);
    }

    #[test]
    fn stale_equf_blocks_compare_interrupt() {
        let mut t = Timers::new();
        t.write(0x1000_1810, 0x583, 0);
        t.write(0x1000_1820, 100, 0);
        let past = 200 * R.ee_hblank_div() * 2;
        assert_eq!(t.check_irqs(past, R), 1 << 12);
        // MODE rewritten without bit 10 set: the flag stays set, so the
        // next match is not a 0 -> 1 transition.
        t.write(0x1000_1810, 0x183, past);
        assert_ne!(t.read(0x1000_1810, past, R) & (1 << 10), 0);
        assert_eq!(t.check_irqs(past * 2, R), 0);
        // Acknowledging with bit 10 re-arms it.
        t.write(0x1000_1810, 0x583, past * 2);
        assert_eq!(t.check_irqs(past * 3, R), 1 << 12);
    }

    #[test]
    fn overflow_is_found_while_equf_is_set() {
        let mut t = Timers::new();
        // CUE + CMPE + OVFE, COMP 10, BUSCLK/1.
        t.write(0x1000_0810, 0x380, 0);
        t.write(0x1000_0820, 10, 0);
        assert_eq!(t.check_irqs(100, R), 1 << 10);
        // EQUF is set; the wrap is still the next event and still raises.
        assert_eq!(t.next_event(100, R), WRAP);
        assert_eq!(t.check_irqs(WRAP, R), 1 << 10);
    }

    #[test]
    fn zret_restarts_the_count_even_with_equf_set() {
        let mut t = Timers::new();
        // CUE + CMPE + ZRET, COMP 100, BUSCLK/1.
        t.write(0x1000_0810, 0x1C0, 0);
        t.write(0x1000_0820, 100, 0);
        assert_eq!(t.check_irqs(400, R), 1 << 10);
        // Second match with EQUF still set: no interrupt, count restarts.
        assert_eq!(t.next_event(400, R), 400 + 200);
        assert_eq!(t.check_irqs(700, R), 0);
        assert_eq!(t.read(0x1000_0800, 700, R), 0);
    }
}
