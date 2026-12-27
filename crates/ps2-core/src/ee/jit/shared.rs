//! What every EE backend shares: field offsets and the shape of a
//! translated instruction. Nothing here depends on the host processor.

use std::mem::offset_of;

use super::super::Cpu;
use super::super::fpu::Fpu;
use crate::bus::Bus;
use crate::vu1::Vu1;

/// Bring-up knob: `PS2E_JIT_NATIVE` = comma list of groups to translate
/// natively (`imm,special,branch,load,store,quad,cmov`); unset = all.
pub fn native(group: &str) -> bool {
    use std::sync::OnceLock;
    static ALLOW: OnceLock<Option<Vec<String>>> = OnceLock::new();
    match ALLOW.get_or_init(|| {
        std::env::var("PS2E_JIT_NATIVE").ok().map(|v| v.split(',').map(str::to_string).collect())
    }) {
        None => true,
        Some(list) => list.iter().any(|g| g == group),
    }
}

/// Byte offset of `gpr[i]` (low half) from the Cpu base.
#[inline]
pub fn gpr(i: u32) -> i32 {
    (offset_of!(Cpu, gpr) + i as usize * 16) as i32
}
pub fn lo(pipe: usize) -> i32 {
    (offset_of!(Cpu, lo) + pipe * 8) as i32
}
pub fn hi(pipe: usize) -> i32 {
    (offset_of!(Cpu, hi) + pipe * 8) as i32
}
pub fn fpr(i: u32) -> i32 {
    (offset_of!(Cpu, fpu) + offset_of!(Fpu, regs) + i as usize * 4) as i32
}
pub fn pc_off() -> i32 {
    offset_of!(Cpu, pc) as i32
}
pub fn next_pc_off() -> i32 {
    offset_of!(Cpu, next_pc) as i32
}
pub fn idle_off() -> i32 {
    offset_of!(Cpu, idle) as i32
}
pub fn sa_off() -> i32 {
    offset_of!(Cpu, sa) as i32
}
pub fn fpu_cond_off() -> i32 {
    (offset_of!(Cpu, fpu) + offset_of!(Fpu, condition)) as i32
}
pub fn fpu_acc_off() -> i32 {
    (offset_of!(Cpu, fpu) + offset_of!(Fpu, acc)) as i32
}
/// Byte offset of VU0 `vf[i]` from the Bus base.
pub fn vu0_vf(i: u32) -> i32 {
    (offset_of!(Bus, vu0) + offset_of!(Vu1, vf) + i as usize * 16) as i32
}

/// What a decoded instruction turned into.
pub enum Emitted {
    /// Plain instruction, control falls through.
    Plain,
    /// The instruction was not translated (caller emits the interpreter call).
    Interp,
    /// A branch/jump: the condition and target registers and any link
    /// register are set; the caller emits the delay slot and then
    /// [`emit_branch_end`].
    Branch(BranchKind),
}

#[derive(Clone, Copy)]
pub enum BranchKind {
    /// Unconditional to a constant target.
    Jump(u32),
    /// Unconditional to the address in the target register.
    JumpReg,
    /// Conditional (condition register != 0 -> taken) to a constant target; `likely`
    /// skips the delay slot when not taken.
    Cond { target: u32, likely: bool },
}

/// Offset of the running chain's remaining-cycle budget, which the block
/// entry test re-reads so a mid-chain reschedule can shorten it.
pub fn chain_budget_off() -> i32 {
    offset_of!(Bus, chain_budget) as i32
}
