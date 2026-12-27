//! What both IOP backends share: field offsets and the translator's state.
//! Nothing here depends on the host processor.

use std::mem::offset_of;

use dynasmrt::DynamicLabel;

use super::super::Cpu;
use crate::bus::Bus;

pub const STATUS: u32 = 12;
pub const STATUS_ISC: i32 = 1 << 16;

#[inline]
pub fn gpr(i: u32) -> i32 {
    (offset_of!(Cpu, gpr) + i as usize * 4) as i32
}
pub fn cop0(i: u32) -> i32 {
    (offset_of!(Cpu, cop0) + i as usize * 4) as i32
}
pub fn hi_off() -> i32 {
    offset_of!(Cpu, hi) as i32
}
pub fn lo_off() -> i32 {
    offset_of!(Cpu, lo) as i32
}
pub fn pc_off() -> i32 {
    offset_of!(Cpu, pc) as i32
}
pub fn next_pc_off() -> i32 {
    offset_of!(Cpu, next_pc) as i32
}
pub fn current_pc_off() -> i32 {
    offset_of!(Cpu, current_pc) as i32
}
pub fn idle_off() -> i32 {
    offset_of!(Cpu, idle) as i32
}
pub fn next_is_delay_off() -> i32 {
    offset_of!(Cpu, next_is_delay) as i32
}
pub fn chain_start_off() -> i32 {
    offset_of!(Bus, iop_chain_start) as i32
}
pub fn now_off() -> i32 {
    offset_of!(Bus, now) as i32
}
pub fn ram_ptr_off() -> i32 {
    offset_of!(Bus, iop_ram_ptr) as i32
}
pub fn code_pages_ptr_off() -> i32 {
    offset_of!(Bus, iop_code_pages_ptr) as i32
}

/// What a decoded instruction turned into.
pub enum Emitted {
    /// Translated; control falls through to the next instruction.
    Plain,
    /// Not translated: the caller emits the interpreter call.
    Interp,
    /// A branch or jump; the caller emits the delay slot and then
    /// `emit_branch_end`.
    Branch(BranchKind),
}

#[derive(Clone, Copy)]
pub enum BranchKind {
    /// Unconditional, to a constant target.
    Jump(u32),
    /// Unconditional, to the address held in the branch register.
    JumpReg,
    /// Taken when the branch register != 0, to a constant target.
    Cond(u32),
}

/// Translation state carried across the instructions of one block.
pub struct State {
    /// Register whose load result waits in the load register for the next
    /// instruction to retire. `None` between blocks.
    pub pend: Option<u32>,
    /// Instructions emitted in this block so far; the chain's retired count
    /// before the block plus this is the count at the instruction being
    /// translated.
    pub local: u32,
    /// Exits taken when a bus access left IOP RAM.
    pub mem_exits: Vec<MemExit>,
    /// Set when a delay slot's own bus access may end the block, so its
    /// branch must not take a link.
    pub no_link: Option<DynamicLabel>,
}

/// A block exit forced by an access outside IOP RAM.
pub struct MemExit {
    pub label: DynamicLabel,
    /// Where execution resumes; the instruction that diverted has retired.
    pub pc: u32,
    /// Address of that instruction.
    pub last: u32,
    /// Load still in flight there, to hand back to the interpreter.
    pub pend: Option<u32>,
    pub retired: u32,
}

impl State {
    pub fn new() -> Self {
        Self { pend: None, local: 0, mem_exits: Vec::new(), no_link: None }
    }
}
