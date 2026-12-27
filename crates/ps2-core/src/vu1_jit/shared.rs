//! What both VU1 recompiler backends share: field offsets, instruction
//! decoding and the shapes of the FMAC families. Nothing here depends on the
//! host processor.

use std::mem::offset_of;

use crate::vu1::Vu1;

// --- state offsets -------------------------------------------------------

pub fn i_off() -> i32 {
    offset_of!(Vu1, i) as i32
}
pub fn mac_off() -> i32 {
    offset_of!(Vu1, mac) as i32
}
pub fn status_off() -> i32 {
    offset_of!(Vu1, status) as i32
}
pub fn mac_seen_off() -> i32 {
    offset_of!(Vu1, mac_seen) as i32
}
pub fn status_seen_off() -> i32 {
    offset_of!(Vu1, status_seen) as i32
}
pub fn flag_pipe_off() -> i32 {
    offset_of!(Vu1, flag_pipe) as i32
}
pub fn flag_cycle_off() -> i32 {
    offset_of!(Vu1, flag_cycle) as i32
}
#[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
pub fn clip_off() -> i32 {
    offset_of!(Vu1, clip) as i32
}
pub fn next_pc_off() -> i32 {
    offset_of!(Vu1, next_pc) as i32
}
pub fn jit_target_off() -> i32 {
    offset_of!(Vu1, jit_target) as i32
}
pub fn vi_off(r: u32) -> i32 {
    (offset_of!(Vu1, vi) + (r as usize & 0xF) * 2) as i32
}

pub fn vi_written_reg_off() -> i32 {
    offset_of!(Vu1, vi_written_reg) as i32
}

pub fn vi_hazard_reg_off() -> i32 {
    offset_of!(Vu1, vi_hazard_reg) as i32
}

pub fn vi_hazard_val_off() -> i32 {
    offset_of!(Vu1, vi_hazard_val) as i32
}

/// Bring-up bisection knob, the EE recompiler's `PS2E_JIT_NATIVE` for VU1.
/// Unset translates everything it can; otherwise only the named groups are
/// emitted natively and the rest fall back to the interpreter, which is how
/// a single wrong opcode gets found when a gate image moves.
pub fn native(group: &str) -> bool {
    static GROUPS: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();
    match GROUPS.get_or_init(|| {
        std::env::var("PS2E_VU1_JIT_NATIVE")
            .ok()
            .map(|v| v.split(',').map(|s| s.trim().to_string()).collect())
    }) {
        None => true,
        Some(list) => list.iter().any(|g| g == group),
    }
}

/// Whether the lower slot's opcode diverts control.
pub fn is_branch(lower: u32) -> bool {
    matches!(lower >> 25, 0x20 | 0x21 | 0x24 | 0x25 | 0x28 | 0x29 | 0x2C..=0x2F)
}

/// The upper slot's second opcode table, shared by every `0x3C..=0x3F`
/// encoding in both pipelines.
pub fn op2(instr: u32) -> u32 {
    (instr & 3) | ((instr >> 4) & 0x7C)
}

/// An upper slot that provably changes nothing. Two thirds of the pairs a
/// mission runs are these, so translating them into a call would spend
/// most of the recompiler's budget on doing nothing.
pub fn upper_is_nop(instr: u32) -> bool {
    (0x3C..=0x3F).contains(&(instr & 0x3F)) && op2(instr) == 0x2F
}

/// The same for the lower slot. The canonical VU1 lower nop is a MOVE into
/// vf00, whose write the register file discards; WAITQ and WAITP have
/// nothing to wait for here.
pub fn lower_is_nop(instr: u32) -> bool {
    if instr >> 25 != 0x40 || !(0x3C..=0x3F).contains(&(instr & 0x3F)) {
        return false;
    }
    let it = (instr >> 16) & 0x1F;
    match op2(instr) {
        0x30 | 0x31 => it == 0, // MOVE, MR32
        0x3B | 0x7B => true,    // WAITQ, WAITP
        _ => false,
    }
}

/// Whether the lower slot reads the aged MAC/status flags. Kept as the
/// whole flag-op family rather than just FSAND and FMAND: it costs nothing
/// (they are 2% of executed lower slots) and does not go stale.
pub fn lower_reads_flags(instr: u32) -> bool {
    (0x10..=0x1F).contains(&(instr >> 25))
}

/// Whether the lower slot sees the MAC or status flags the pipeline aged.
/// The clip flags (the rest of [`lower_reads_flags`]) do not go through it.
pub fn lower_reads_pipe(instr: u32) -> bool {
    (0x14..=0x1B).contains(&(instr >> 25))
}

/// Whether an upper instruction sets the MAC and status flags.
pub fn sets_flags(upper: u32) -> bool {
    let op = upper & 0x3F;
    let slot = if op >= 0x3C { op2(upper) } else { op };
    slot == 0x2E || fmac_op(slot).is_some()
}

/// What of the flags a pair has to leave behind for others to see.
#[derive(Clone, Copy)]
pub struct FlagUse {
    /// Its pipeline slot is read, by an instruction four pairs later or
    /// after the block, which hands over the last four.
    pub store: bool,
    /// The flags its upper sets reach such a slot. When not, only their
    /// sticky copies matter.
    pub exact: bool,
}

impl Default for FlagUse {
    fn default() -> Self {
        Self { store: true, exact: true }
    }
}

/// [`FlagUse`] for each pair of a block, given as `(lower, upper)`.
pub fn flag_uses(pairs: &[(u32, u32)]) -> Vec<FlagUse> {
    let n = pairs.len();
    let store = |k: usize| match pairs.get(k + 4) {
        Some(&(lower, upper)) => upper & (1 << 31) == 0 && lower_reads_pipe(lower),
        None => true,
    };
    // Backwards: does a slot at or after this pair, and before the next
    // instruction that sets the flags, get read?
    let mut seen = false;
    let mut out = vec![FlagUse::default(); n];
    for k in (0..n).rev() {
        seen |= store(k);
        out[k] = FlagUse { store: store(k), exact: seen };
        if sets_flags(pairs[k].1) {
            seen = false;
        }
    }
    out
}

/// What the translator knows at one point of a block, carried from pair to
/// pair. The x86 backend keeps all of it in memory and ignores this.
#[derive(Default)]
pub struct State {
    /// Pairs translated so far.
    pub n: u32,
    pub flags: FlagUse,
    /// Sticky flags are waiting in vector registers.
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    pub sticky: bool,
    /// The result clamp's constants are in their registers.
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    pub consts: bool,
}

/// The VI register a lower instruction writes with ALU timing, if any:
/// the write a branch straight after it does not yet see. vi00 and a
/// field of 16, which the register file discards, count as none, and so
/// do the loads (ILW, ILWR, which the branch waits for) and the flag
/// readers (FSAND, FMAND, FCAND ..., whose result the branch does see, as
/// the BIOS's own microcode relies on).
pub fn lower_vi_dest(lower: u32) -> Option<u32> {
    let it = (lower >> 16) & 0xF;
    let is = (lower >> 11) & 0xF;
    let id = (lower >> 6) & 0xF;
    let r = match lower >> 25 {
        0x08 | 0x09 => it, // IADDIU, ISUBIU
        0x21 | 0x25 => it, // BAL, JALR
        0x40 => match lower & 0x3F {
            0x30 | 0x31 | 0x34 | 0x35 => id, // IADD, ISUB, IAND, IOR
            0x32 => it,                      // IADDI
            0x3C..=0x3F => match op2(lower) {
                0x34 | 0x36 => is,               // LQI, LQD
                0x35 | 0x37 => it,               // SQI, SQD
                0x3C | 0x68 | 0x69 => it,        // MTIR, XTOP, XITOP
                _ => 0,
            },
            _ => 0,
        },
        _ => 0,
    };
    (r != 0).then_some(r)
}

/// The VI registers a branch reads, masked to the file: `is` for the
/// jumps and the compares against zero, `it` too for IBEQ/IBNE.
pub fn branch_vi_reads(lower: u32) -> [Option<u32>; 2] {
    let it = (lower >> 16) & 0xF;
    let is = (lower >> 11) & 0xF;
    let some = |r: u32| (r != 0).then_some(r);
    match lower >> 25 {
        0x24 | 0x25 | 0x2C..=0x2F => [some(is), None],
        0x28 | 0x29 => [some(it), some(is)],
        _ => [None, None],
    }
}

/// How a pair takes part in the integer branch hazard (see the fields on
/// [`Vu1`]). The translator decides statically. A pair whose lower writes
/// the register that the next lower branches on, or writes again, copies
/// the old value aside (`set`). Further writes in the same run leave that
/// copy alone, and the branch reads it (`read`).
///
/// A block's first pair cannot know what ran before it, so it checks at run
/// time against what the previous block's exit left: a branch with
/// `dynamic`, a write with `set_unless_running`. A pair that does not
/// continue the run drops the copy (`clear_before`).
#[derive(Clone, Copy, Default)]
pub struct Hazard {
    pub set: Option<u32>,
    pub set_unless_running: Option<u32>,
    pub read: Option<u32>,
    pub dynamic: bool,
    pub clear_before: bool,
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
pub fn vf_off(r: u32) -> i32 {
    (offset_of!(Vu1, vf) + (r as usize & 0x1F) * 16) as i32
}
pub fn acc_off() -> i32 {
    offset_of!(Vu1, acc) as i32
}
pub fn q_next_off() -> i32 {
    offset_of!(Vu1, q_next) as i32
}
pub fn q_ready_off() -> i32 {
    offset_of!(Vu1, q_ready) as i32
}
pub fn q_pending_off() -> i32 {
    offset_of!(Vu1, q_pending) as i32
}

/// Whether an upper instruction reads Q: the same five table slots in the
/// plain table and in the A-suffixed one.
pub fn reads_q(upper: u32) -> bool {
    let op = upper & 0x3F;
    let slot = if op >= 0x3C { (upper & 3) | ((upper >> 4) & 0x7C) } else { op };
    matches!(slot, 0x1C | 0x20 | 0x21 | 0x24 | 0x25)
}
pub fn q_off() -> i32 {
    offset_of!(Vu1, q) as i32
}

/// The second operand of an FMAC: a broadcast field of ft, the whole of ft,
/// or one of the scalar registers.
#[derive(Clone, Copy)]
pub enum BSrc {
    Bc(u32),
    T,
    Q,
    I,
}

#[derive(Clone, Copy)]
pub enum Fmac {
    Add,
    Sub,
    Mul,
    Madd,
    Msub,
}

pub fn fmac_op(op: u32) -> Option<(Fmac, BSrc)> {
    use BSrc::*;
    use Fmac::*;
    Some(match op {
        0x00..=0x03 => (Add, Bc(op & 3)),
        0x04..=0x07 => (Sub, Bc(op & 3)),
        0x08..=0x0B => (Madd, Bc(op & 3)),
        0x0C..=0x0F => (Msub, Bc(op & 3)),
        0x18..=0x1B => (Mul, Bc(op & 3)),
        0x1C => (Mul, Q),
        0x1E => (Mul, I),
        0x20 => (Add, Q),
        0x21 => (Madd, Q),
        0x22 => (Add, I),
        0x23 => (Madd, I),
        0x24 => (Sub, Q),
        0x25 => (Msub, Q),
        0x26 => (Sub, I),
        0x27 => (Msub, I),
        0x28 => (Add, T),
        0x29 => (Madd, T),
        0x2A => (Mul, T),
        0x2C => (Sub, T),
        0x2D => (Msub, T),
        _ => return None,
    })
}

/// VU1's data memory holds this many quadwords. The recompiler only ever
/// runs VU1, whose decode keeps 14 address bits; [`super::run`] checks it.
pub const DATA_QW_MASK: i32 = 16 * 1024 / 16 - 1;

pub fn data_ptr_off() -> i32 {
    offset_of!(Vu1, data_ptr) as i32
}

/// Map a single-field dest mask to its field index, the same way the
/// interpreter's `field_index` does.
pub fn field_index(dest: u32) -> i32 {
    match dest {
        8 => 0,
        4 => 1,
        2 => 2,
        _ => 3,
    }
}
