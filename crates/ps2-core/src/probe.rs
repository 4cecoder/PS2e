//! Instrumentation for recompilation and decompilation work: a function
//! oracle, block coverage and a call trace.
//!
//! Probes observe the EE one interpreter step at a time and never write to
//! the machine, so an armed probe changes nothing the guest can see: the
//! cycle count, memory and registers match an unarmed run. They cost
//! nothing when off: [`crate::Ps2System`] holds `None` and takes its normal
//! path. While one is armed the EE runs on the interpreter, because the
//! recompiler chains blocks without returning to a place where entries,
//! returns and block starts could be seen at an instruction boundary.
//!
//! Everything here is plain data. Writing files and formatting JSON is the
//! front-end's job: it drains the buffers between slices of emulation.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::bus::Bus;
use crate::ee::Cpu;

/// Records buffered before a probe asks the caller to drain it by halting
/// [`crate::Ps2System::run`].
const FLUSH_AT: usize = 4096;
/// Open (entered, not yet returned) calls kept per oracle; the oldest is
/// dropped as incomplete past this.
const MAX_OPEN: usize = 4096;
/// Largest memory range one oracle spec may capture.
pub const MAX_RANGE: u32 = 1 << 20;

/// Multiplicative hasher for the block tables: the keys are code addresses,
/// and SipHash would dominate a probe that runs per instruction.
#[derive(Default)]
pub struct AddrHasher(u64);

impl Hasher for AddrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn write_u32(&mut self, v: u32) {
        self.0 = u64::from(v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

pub type AddrMap<V> = HashMap<u32, V, BuildHasherDefault<AddrHasher>>;

/// What a memory range is relative to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// `offset` is the address.
    Abs,
    /// The low 32 bits of this GPR at function entry, plus `offset`.
    Reg(u8),
}

/// A memory range an oracle captures on entry and at return.
#[derive(Clone, Debug)]
pub struct MemSpec {
    pub base: Base,
    pub offset: i64,
    pub len: u32,
}

impl MemSpec {
    pub fn abs(addr: u32, len: u32) -> Self {
        Self { base: Base::Abs, offset: i64::from(addr), len }
    }

    pub fn reg(reg: u8, offset: i64, len: u32) -> Self {
        Self { base: Base::Reg(reg), offset, len }
    }

    fn resolve(&self, gpr: &[[u64; 2]; 32]) -> u32 {
        match self.base {
            Base::Abs => self.offset as u32,
            Base::Reg(r) => (gpr[r as usize & 31][0] as u32).wrapping_add(self.offset as u32),
        }
    }
}

/// Bytes of one captured range; `None` when part of it was not readable.
#[derive(Clone, Debug)]
pub struct MemBlob {
    pub addr: u32,
    pub data: Option<Vec<u8>>,
}

/// The machine as an oracle saw it at one instant.
#[derive(Clone, Debug)]
pub struct Frame {
    pub cycle: u64,
    /// All 32 GPRs, 128 bits each, low half first.
    pub gpr: [[u64; 2]; 32],
    /// FPR bit patterns.
    pub fpr: [u32; 32],
    pub fcr31: u32,
    pub mem: Vec<MemBlob>,
}

/// One call of the watched function.
#[derive(Clone, Debug)]
pub struct CallRecord {
    /// Entry order, from 0 since the oracle was armed.
    pub idx: u64,
    /// Open calls of the function when this one entered (0 = outermost).
    pub depth: u32,
    pub entry: Frame,
    /// `None` for a call that never returned while watched.
    pub ret: Option<Frame>,
}

struct Open {
    idx: u64,
    depth: u32,
    entry: Frame,
    ra: u32,
    sp: u32,
    ranges: Vec<(u32, u32)>,
}

/// Function oracle: records arguments and memory on entry and results and
/// memory at the matching return, which is where control reaches the
/// entry's `ra` with `sp` back at its entry value. That identifies the
/// right return under recursion and nested calls.
pub struct Oracle {
    pub entry: u32,
    pub specs: Vec<MemSpec>,
    goal: u64,
    completed: u64,
    next_idx: u64,
    open: Vec<Open>,
    done: Vec<CallRecord>,
}

fn read_bytes(bus: &mut Bus, addr: u32, len: u32) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(len as usize);
    let (mut a, mut left) = (addr, len);
    while left > 0 {
        if let Some(phys) = bus.ram_phys_of(a) {
            // A TLB page need not continue into the next physical page.
            let n = left.min(0x1000 - (phys & 0xFFF));
            out.extend_from_slice(&bus.ram[phys as usize..(phys + n) as usize]);
            a = a.wrapping_add(n);
            left -= n;
        } else {
            out.push(bus.peek8(a)?);
            a = a.wrapping_add(1);
            left -= 1;
        }
    }
    Some(out)
}

fn snapshot(ee: &Cpu, bus: &mut Bus, cycle: u64, ranges: &[(u32, u32)]) -> Frame {
    Frame {
        cycle,
        gpr: ee.gpr,
        fpr: std::array::from_fn(|i| ee.fpu.regs[i].to_bits()),
        fcr31: ee.fpu.fcr31,
        mem: ranges
            .iter()
            .map(|&(addr, len)| MemBlob { addr, data: read_bytes(bus, addr, len) })
            .collect(),
    }
}

impl Oracle {
    /// Watch `entry`; once `goal` calls have returned the run halts.
    pub fn new(entry: u32, specs: Vec<MemSpec>, goal: u64) -> Self {
        Self { entry, specs, goal, completed: 0, next_idx: 0, open: Vec::new(), done: Vec::new() }
    }

    pub fn set_goal(&mut self, goal: u64) {
        self.goal = goal;
    }

    /// Calls that have returned so far.
    pub fn completed(&self) -> u64 {
        self.completed
    }

    /// Records finished since the last call, in completion order.
    pub fn take_done(&mut self) -> Vec<CallRecord> {
        std::mem::take(&mut self.done)
    }

    /// Move calls still open (never returned) to the finished list.
    pub fn finish(&mut self) {
        for o in self.open.drain(..) {
            self.done.push(CallRecord { idx: o.idx, depth: o.depth, entry: o.entry, ret: None });
        }
    }

    fn drop_open(&mut self, o: Open) {
        self.done.push(CallRecord { idx: o.idx, depth: o.depth, entry: o.entry, ret: None });
    }

    /// Called before the instruction at `ee.pc` runs, never for a delay
    /// slot. Returns true when the caller should be told to drain.
    fn check(&mut self, ee: &Cpu, bus: &mut Bus, cycle: u64) -> bool {
        let pc = ee.pc;
        let sp = ee.gpr[29][0] as u32;
        let mut returned = false;
        while self.open.last().is_some_and(|o| o.ra == pc && o.sp == sp) {
            let o = self.open.pop().expect("checked above");
            let ret = snapshot(ee, bus, cycle, &o.ranges);
            self.done.push(CallRecord { idx: o.idx, depth: o.depth, entry: o.entry, ret: Some(ret) });
            self.completed += 1;
            returned = true;
        }
        let flush = returned && (self.completed >= self.goal || self.done.len() >= FLUSH_AT);
        if pc == self.entry {
            // A frame whose sp is at or below ours cannot be an ancestor:
            // its return was skipped (longjmp, tail jump, noreturn).
            while self.open.last().is_some_and(|o| o.sp <= sp) {
                let o = self.open.pop().expect("checked above");
                self.drop_open(o);
            }
            if self.open.len() >= MAX_OPEN {
                let o = self.open.remove(0);
                self.drop_open(o);
            }
            let ranges: Vec<(u32, u32)> =
                self.specs.iter().map(|s| (s.resolve(&ee.gpr), s.len.min(MAX_RANGE))).collect();
            let entry = snapshot(ee, bus, cycle, &ranges);
            self.open.push(Open {
                idx: self.next_idx,
                depth: self.open.len() as u32,
                entry,
                ra: ee.gpr[31][0] as u32,
                sp,
                ranges,
            });
            self.next_idx += 1;
        }
        flush
    }
}

/// A straight-line run of instructions entered at one address.
#[derive(Clone, Copy, Debug, Default)]
pub struct Block {
    pub first_cycle: u64,
    pub hits: u64,
    /// Address of the last instruction executed in the block (a delay
    /// slot included); the largest seen when a block was entered with
    /// different lengths.
    pub end: u32,
}

/// A call target.
#[derive(Clone, Copy, Debug, Default)]
pub struct Func {
    pub first_cycle: u64,
    pub hits: u64,
}

/// Coverage: executed blocks and called functions.
///
/// A block starts where control arrived by something other than falling
/// through: after a delay slot, after an exception, or at a jump target.
/// Functions are the targets of `jal`/`jalr` seen at run time; code only
/// ever reached by a plain jump or a computed `jr` shows as blocks only.
#[derive(Default)]
pub struct Cov {
    pub blocks: AddrMap<Block>,
    pub funcs: AddrMap<Func>,
    cur: Option<u32>,
    last: u32,
}

impl Cov {
    /// Close the block in progress so its end is final. Idempotent.
    pub fn finish(&mut self) {
        if let Some(b) = self.cur.and_then(|c| self.blocks.get_mut(&c)) {
            b.end = b.end.max(self.last);
        }
    }

    fn on_block(&mut self, pc: u32, prev_last: u32, cycle: u64) {
        if let Some(b) = self.cur.and_then(|c| self.blocks.get_mut(&c)) {
            b.end = b.end.max(prev_last);
        }
        let b = self.blocks.entry(pc).or_insert(Block { first_cycle: cycle, hits: 0, end: pc });
        b.hits += 1;
        self.cur = Some(pc);
    }

    fn on_call(&mut self, callee: u32, cycle: u64) {
        let f = self.funcs.entry(callee).or_insert(Func { first_cycle: cycle, hits: 0 });
        f.hits += 1;
    }
}

/// One event of the call trace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallEvent {
    /// Recorded when the callee's first instruction is about to run, so a
    /// delay slot that sets an argument is reflected.
    Call { cycle: u64, caller: u32, callee: u32, ra: u32, sp: u32, a: [u64; 4] },
    /// A `jr ra`, recorded when control reaches its target.
    Ret { cycle: u64, site: u32, to: u32, v: [u64; 2] },
}

/// `jal`/`jalr`/`jr ra` trace with filters and a hard event cap.
pub struct CallTrace {
    /// Keep calls whose callee, and returns whose `jr`, lie in `[lo, hi)`.
    pub callee_range: Option<(u32, u32)>,
    /// Keep calls whose call site, and returns whose target, lie in
    /// `[lo, hi)`.
    pub caller_range: Option<(u32, u32)>,
    /// Events kept in total; later ones are dropped and `truncated` set.
    pub cap: u64,
    pub truncated: bool,
    pub recorded: u64,
    events: Vec<CallEvent>,
}

impl Default for CallTrace {
    fn default() -> Self {
        Self {
            callee_range: None,
            caller_range: None,
            cap: 1_000_000,
            truncated: false,
            recorded: 0,
            events: Vec::new(),
        }
    }
}

fn within(r: Option<(u32, u32)>, a: u32) -> bool {
    r.is_none_or(|(lo, hi)| a >= lo && a < hi)
}

impl CallTrace {
    pub fn take_events(&mut self) -> Vec<CallEvent> {
        std::mem::take(&mut self.events)
    }

    /// Whether the trace still accepts events.
    pub fn open(&self) -> bool {
        !self.truncated
    }

    fn push(&mut self, e: CallEvent) -> bool {
        if self.recorded >= self.cap {
            self.truncated = true;
            return false;
        }
        self.recorded += 1;
        self.events.push(e);
        self.events.len() >= FLUSH_AT * 16
    }
}

#[derive(Clone, Copy)]
struct PendingCall {
    caller: u32,
    callee: u32,
    ra: u32,
}

/// The armed probes, plus the bookkeeping they share.
#[derive(Default)]
pub struct Probe {
    pub oracle: Option<Oracle>,
    pub cov: Option<Cov>,
    pub calls: Option<CallTrace>,
    /// Set by a probe that wants its buffers drained; ends the current
    /// [`crate::Ps2System::run`] early.
    pub(crate) halt: bool,
    pending_call: Option<PendingCall>,
    pending_ret: Option<(u32, u32)>,
}

impl Probe {
    /// Nothing armed: the machine can go back to the recompiler.
    pub fn is_idle(&self) -> bool {
        self.oracle.is_none() && self.cov.is_none() && self.calls.is_none()
    }

    /// One EE step with every armed probe looking on.
    pub(crate) fn step(&mut self, ee: &mut Cpu, bus: &mut Bus, cycle: u64) {
        let (prev_last, prev_in_delay, _) = ee.last_executed();
        // `Cpu::step` would take a pending interrupt first; doing it here
        // makes the handler's first instruction the one observed. It is
        // the same call, so the machine sees no difference.
        ee.take_pending_interrupt(bus);
        let (pc, in_flight) = (ee.pc, ee.last_executed().2);
        if !in_flight {
            self.before(ee, bus, cycle, pc, prev_last, prev_in_delay);
        }
        ee.step(bus);
        if (self.calls.is_some() || self.cov.is_some()) && ee.last_executed().2 {
            self.after_branch(ee, bus);
        }
        if let Some(c) = &mut self.cov {
            c.last = ee.last_executed().0;
        }
    }

    fn before(&mut self, ee: &Cpu, bus: &mut Bus, cycle: u64, pc: u32, prev_last: u32, prev_in_delay: bool) {
        if let Some(c) = &mut self.cov {
            if prev_in_delay || pc != prev_last.wrapping_add(4) || c.cur.is_none() {
                c.on_block(pc, prev_last, cycle);
            }
        }
        if let Some(p) = self.pending_call {
            if p.callee == pc {
                self.pending_call = None;
                if let Some(c) = &mut self.cov {
                    c.on_call(pc, cycle);
                }
                if let Some(t) = &mut self.calls {
                    if within(t.callee_range, p.callee) && within(t.caller_range, p.caller) {
                        let a = [ee.gpr[4][0], ee.gpr[5][0], ee.gpr[6][0], ee.gpr[7][0]];
                        let sp = ee.gpr[29][0] as u32;
                        let full =
                            t.push(CallEvent::Call { cycle, caller: p.caller, callee: p.callee, ra: p.ra, sp, a });
                        self.halt |= full;
                    }
                }
            }
        }
        if let Some((site, to)) = self.pending_ret {
            if to == pc {
                self.pending_ret = None;
                if let Some(t) = &mut self.calls {
                    if within(t.callee_range, site) && within(t.caller_range, to) {
                        let v = [ee.gpr[2][0], ee.gpr[3][0]];
                        let full = t.push(CallEvent::Ret { cycle, site, to, v });
                        self.halt |= full;
                    }
                }
            }
        }
        if let Some(o) = &mut self.oracle {
            if (pc == o.entry || !o.open.is_empty()) && o.check(ee, bus, cycle) {
                self.halt = true;
            }
        }
        if self.oracle.as_ref().is_some_and(|o| o.done.len() >= FLUSH_AT) {
            self.halt = true;
        }
    }

    /// Classify the branch the step just executed (it sits at
    /// `current_pc`, the second slot of a dual-issued couple included).
    fn after_branch(&mut self, ee: &Cpu, bus: &mut Bus) {
        let site = ee.last_executed().0;
        let Some(instr) = bus.peek32(site) else { return };
        let op = instr >> 26;
        let funct = instr & 0x3F;
        if op == 0x03 {
            self.pending_call =
                Some(PendingCall { caller: site, callee: ee.next_pc, ra: ee.gpr[31][0] as u32 });
        } else if op == 0 && funct == 0x09 {
            let rd = ((instr >> 11) & 31) as usize;
            self.pending_call =
                Some(PendingCall { caller: site, callee: ee.next_pc, ra: ee.gpr[rd][0] as u32 });
        } else if op == 0 && funct == 0x08 && (instr >> 21) & 31 == 31 {
            self.pending_ret = Some((site, ee.next_pc));
        }
    }
}
