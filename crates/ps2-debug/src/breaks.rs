//! Breakpoints, write watchpoints and the checked single-step loop.
//!
//! Shared by the gdb stub (which owns one [`CoreBreaks`] per target and
//! reports hits as stop replies) and the control port's [`Session`] (which
//! reports them as text). Keeping one implementation means a breakpoint
//! behaves identically whichever front end set it.

use crate::watch;
use crate::{Target, Watchpoint, canonical, ee_canonical, iop_canonical, peek, take_pending_interrupt};
use ps2_core::{EE_PER_IOP, Ps2System};
use std::collections::BTreeMap;

/// One DMA run that overlapped a watched range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DmaWrite {
    pub channel: &'static str,
    /// RAM offset the run started at, and its length in bytes.
    pub start: u32,
    pub bytes: u32,
    pub cycle: u64,
}

/// A watched range whose bytes changed.
#[derive(Clone, Debug)]
pub struct WatchHit {
    /// Address and length the watch was registered with.
    pub addr: u32,
    pub len: u32,
    /// The registered range's bytes before and after the change.
    pub old: Vec<u8>,
    pub new: Vec<u8>,
    /// DMA runs that wrote the range during the step; empty when a core did.
    pub dma: Vec<DmaWrite>,
}

impl WatchHit {
    /// Address of the first changed byte.
    pub fn changed_at(&self) -> u32 {
        let i = self.old.iter().zip(&self.new).position(|(a, b)| a != b).unwrap_or(0);
        self.addr.wrapping_add(i as u32)
    }
}

/// What stopped a checked step.
#[derive(Clone, Debug)]
pub enum Hit {
    /// `target`'s pc is on a breakpoint and has not executed it yet.
    Break { target: Target },
    /// A watched range changed during the step. `pc_before` is the watched
    /// core's pc before the step, which is the writing instruction when the
    /// core itself stored (`dma` empty).
    Watch { target: Target, hit: WatchHit, pc_before: u32 },
}

/// Breakpoints and watchpoints of one core.
pub struct CoreBreaks {
    target: Target,
    /// Keyed by the segment-folded address so a breakpoint set through one
    /// alias hits the others; the value is the address as it was given.
    breakpoints: BTreeMap<u32, u32>,
    watchpoints: Vec<Watchpoint>,
    /// Skip the breakpoint check for the next pc so resuming from a
    /// breakpointed pc makes progress.
    resume_skip: bool,
}

impl CoreBreaks {
    pub fn new(target: Target) -> Self {
        Self { target, breakpoints: BTreeMap::new(), watchpoints: Vec::new(), resume_skip: false }
    }

    pub fn target(&self) -> Target {
        self.target
    }

    /// Returns false when the address already had a breakpoint.
    pub fn add_break(&mut self, addr: u32) -> bool {
        self.breakpoints.insert(canonical(self.target, addr), addr).is_none()
    }

    /// Returns false when there was no breakpoint to remove.
    pub fn del_break(&mut self, addr: u32) -> bool {
        self.breakpoints.remove(&canonical(self.target, addr)).is_some()
    }

    /// Breakpoint addresses as they were given, in folded-address order.
    pub fn breaks(&self) -> Vec<u32> {
        self.breakpoints.values().copied().collect()
    }

    pub fn has_break_at(&self, pc: u32) -> bool {
        self.breakpoints.contains_key(&canonical(self.target, pc))
    }

    /// Watch `len` bytes at `addr`, snapshotting them now and arming the
    /// bus's DMA recording for the range.
    pub fn add_watch(&mut self, sys: &mut Ps2System, addr: u32, len: u32) {
        let t = self.target;
        let old = (0..len).map(|i| peek(sys, t, addr.wrapping_add(i)).unwrap_or(0)).collect();
        self.watchpoints.push(Watchpoint { addr, len, old });
        watch::arm_dma(sys, t, addr, len);
    }

    /// Returns false when no such watch was registered.
    pub fn del_watch(&mut self, sys: &mut Ps2System, addr: u32, len: u32) -> bool {
        let before = self.watchpoints.len();
        self.watchpoints.retain(|w| !(w.addr == addr && w.len == len));
        watch::disarm_dma(sys, self.target, addr, len);
        self.watchpoints.len() != before
    }

    pub fn watches(&self) -> Vec<(u32, u32)> {
        self.watchpoints.iter().map(|w| (w.addr, w.len)).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.breakpoints.is_empty() && self.watchpoints.is_empty()
    }

    pub fn has_watches(&self) -> bool {
        !self.watchpoints.is_empty()
    }

    /// Drop everything without touching the bus; the caller disarms DMA.
    pub fn clear(&mut self) {
        self.breakpoints.clear();
        self.watchpoints.clear();
    }

    /// Do not stop on the breakpoint at the pc execution resumes from.
    pub fn skip_next_break(&mut self) {
        self.resume_skip = true;
    }

    /// Re-snapshot all watchpoints: memory edited while halted must not
    /// read as a program write.
    pub fn refresh(&mut self, sys: &mut Ps2System) {
        let t = self.target;
        for wp in &mut self.watchpoints {
            for i in 0..wp.len {
                wp.old[i as usize] = peek(sys, t, wp.addr.wrapping_add(i)).unwrap_or(0);
            }
        }
    }

    /// Compare watched bytes against their snapshot; on a change, re-snapshot
    /// everything and describe the first changed range.
    pub fn poll_watch(&mut self, sys: &mut Ps2System) -> Option<WatchHit> {
        if self.watchpoints.is_empty() {
            return None;
        }
        let t = self.target;
        let idx = self.watchpoints.iter().position(|wp| {
            (0..wp.len)
                .any(|i| peek(sys, t, wp.addr.wrapping_add(i)).unwrap_or(0) != wp.old[i as usize])
        })?;
        let (addr, len) = (self.watchpoints[idx].addr, self.watchpoints[idx].len);
        let old = self.watchpoints[idx].old.clone();
        let new = (0..len).map(|i| peek(sys, t, addr.wrapping_add(i)).unwrap_or(0)).collect();
        self.refresh(sys);
        let dma = watch::dma_writes(sys, t, addr, len);
        Some(WatchHit { addr, len, old, new, dma })
    }

    /// Pre-step pc check. `entered` is true when an interrupt handler was
    /// just entered, which makes its first instruction a new pc even when a
    /// resume skip is pending.
    fn pc_hit(&mut self, pc: u32, entered: bool) -> bool {
        let skip = std::mem::take(&mut self.resume_skip) && !entered;
        let key = match self.target {
            Target::Ee => ee_canonical(pc),
            Target::Iop => iop_canonical(pc),
        };
        !skip && self.breakpoints.contains_key(&key)
    }
}

/// Execute exactly one instruction of `target`. For the IOP that means
/// running the interleave until its next 1-of-8 slot. Entering a due
/// interrupt handler counts as a step of its own, as it does on hardware.
pub fn step_core(sys: &mut Ps2System, target: Target) {
    if take_pending_interrupt(sys, target) {
        return;
    }
    match target {
        Target::Ee => sys.step(),
        Target::Iop => loop {
            let iop_slot = sys.cycles.is_multiple_of(EE_PER_IOP);
            sys.step();
            if iop_slot {
                break;
            }
        },
    }
    // Nothing polls a watch here, so a record kept would be blamed for the
    // next change that is.
    sys.bus.dma_hits.clear();
}

/// One machine step with breakpoint and watchpoint checks for the cores
/// whose break sets are given. Breakpoints are checked before the step (the
/// instruction has not run), watchpoints after it. Returns the hits; empty
/// means the step completed without a stop.
pub fn step_checked(
    sys: &mut Ps2System,
    mut ee: Option<&mut CoreBreaks>,
    mut iop: Option<&mut CoreBreaks>,
) -> Vec<Hit> {
    if let Some(b) = ee.as_deref_mut() {
        // A resume skips the pc it resumes from; a handler entered on the
        // way there is a new pc, and must still be checked.
        let entered = take_pending_interrupt(sys, Target::Ee);
        if b.pc_hit(sys.ee.pc, entered) {
            return vec![Hit::Break { target: Target::Ee }];
        }
    }
    // The IOP only executes on every 8th EE cycle; check its breakpoints
    // (and consume its resume skip) just before those.
    if sys.cycles.is_multiple_of(EE_PER_IOP)
        && let Some(b) = iop.as_deref_mut()
    {
        let entered = take_pending_interrupt(sys, Target::Iop);
        if b.pc_hit(sys.iop.pc, entered) {
            return vec![Hit::Break { target: Target::Iop }];
        }
    }
    let (ee_pc, iop_pc) = (sys.ee.pc, sys.iop.pc);
    sys.step();
    let mut hits = Vec::new();
    if let Some(b) = ee
        && let Some(hit) = b.poll_watch(sys)
    {
        hits.push(Hit::Watch { target: Target::Ee, hit, pc_before: ee_pc });
    }
    if let Some(b) = iop
        && let Some(hit) = b.poll_watch(sys)
    {
        hits.push(Hit::Watch { target: Target::Iop, hit, pc_before: iop_pc });
    }
    // DMA runs recorded for this step have been read by now.
    sys.bus.dma_hits.clear();
    hits
}

/// Why [`Session::run`] returned.
#[derive(Debug)]
pub enum Outcome {
    /// The cycle budget ran out.
    Budget,
    Hits(Vec<Hit>),
    /// The caller's predicate became true.
    Predicate,
}

/// Break state for both cores, driven by the control port.
pub struct Session {
    pub ee: CoreBreaks,
    pub iop: CoreBreaks,
}

impl Default for Session {
    fn default() -> Self {
        Self { ee: CoreBreaks::new(Target::Ee), iop: CoreBreaks::new(Target::Iop) }
    }
}

impl Session {
    pub fn core(&mut self, t: Target) -> &mut CoreBreaks {
        match t {
            Target::Ee => &mut self.ee,
            Target::Iop => &mut self.iop,
        }
    }

    pub fn active(&self) -> bool {
        !self.ee.is_empty() || !self.iop.is_empty()
    }

    /// Call once at the start of each resuming command.
    pub fn begin(&mut self, sys: &mut Ps2System) {
        self.ee.refresh(sys);
        self.iop.refresh(sys);
        self.ee.skip_next_break();
        self.iop.skip_next_break();
    }

    /// Step with checks for up to `budget` EE cycles, stopping at a hit or
    /// when `done` returns true after a step. The EE runs single-issue so
    /// every pc is observable; timing differs from a free run accordingly.
    pub fn run(
        &mut self,
        sys: &mut Ps2System,
        budget: u64,
        done: &mut dyn FnMut(&Ps2System) -> bool,
    ) -> Outcome {
        let saved = std::mem::replace(&mut sys.ee.single_issue, true);
        let end = sys.cycles.saturating_add(budget);
        let outcome = loop {
            if sys.cycles >= end {
                break Outcome::Budget;
            }
            let hits = step_checked(sys, Some(&mut self.ee), Some(&mut self.iop));
            if !hits.is_empty() {
                break Outcome::Hits(hits);
            }
            if done(sys) {
                break Outcome::Predicate;
            }
        };
        sys.ee.single_issue = saved;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps2_core::bus::DmaHit;

    /// A DMA run seen while stepping must not be named as the writer of a
    /// later, unrelated change.
    #[test]
    fn a_step_leaves_no_dma_record_behind() {
        let mut sys = Ps2System::new(vec![0u8; 4 * 1024 * 1024]).unwrap();
        for core in [Target::Ee, Target::Iop] {
            sys.bus.dma_hits.push(DmaHit { iop: false, channel: "SIF0", start: 0x1000, bytes: 16, cycle: 1 });
            step_core(&mut sys, core);
            assert!(sys.bus.dma_hits.is_empty(), "{}", core.name());
        }
    }
}
