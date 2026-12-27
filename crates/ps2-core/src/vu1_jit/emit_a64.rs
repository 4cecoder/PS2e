//! Instruction emission for the VU1 recompiler on 64-bit ARM.
//!
//! The same model as the x86-64 backend: every register lives in [`Vu1`],
//! and a translated pair is loads, an ALU op and stores.
//!
//! Fixed roles (callee-saved, so helper calls keep them):
//!
//! | Register | Holds |
//! |---|---|
//! | x19 | `*mut Vu1` |
//! | x20 | `*mut GsFront` |
//! | x21 | `*mut Gif` |
//! | w22 | the branch target the terminator pair left, if any |
//! | w23 | instruction pairs retired so far, returned in w0 |
//! | x24 | [`CONSTS`] |
//! | x25 | `&Vu1::vf[0]`, so a vf access is always a scaled offset |
//!
//! x0-x17 and v0-v7, v16-v31 are scratch and are clobbered by helper calls;
//! v8-v15 are never used, since only their low halves survive a call.

use dynasm::dynasm;
use dynasmrt::{DynasmApi, DynasmLabelApi, VecAssembler, aarch64::Aarch64Relocation};
use std::mem::offset_of;

use super::helpers::NO_BRANCH;
use super::shared::*;
use crate::vu1::Vu1;

pub type Ops = VecAssembler<Aarch64Relocation>;

macro_rules! a64 {
    ($ops:expr ; $($t:tt)*) => { dynasm!($ops ; .arch aarch64 ; $($t)*) };
}

// --- small pieces ---------------------------------------------------------

/// x`r` = v, in as few instructions as the value needs.
fn imm64(ops: &mut Ops, r: u8, v: u64) {
    if !v <= 0xFFFF {
        a64!(ops ; movn X(r), (!v) as u32);
        return;
    }
    a64!(ops ; movz X(r), (v & 0xFFFF) as u32);
    for (shift, part) in [(16u32, v >> 16), (32, v >> 32), (48, v >> 48)] {
        if part & 0xFFFF != 0 {
            a64!(ops ; movk X(r), (part & 0xFFFF) as u32, lsl shift);
        }
    }
}

/// w`r` = v.
fn imm32(ops: &mut Ops, r: u8, v: u32) {
    if !v <= 0xFFFF {
        a64!(ops ; movn W(r), !v);
        return;
    }
    a64!(ops ; movz W(r), v & 0xFFFF);
    if v >> 16 != 0 {
        a64!(ops ; movk W(r), v >> 16, lsl 16);
    }
}

/// How to address `Vu1 + off` for an access of `size` bytes: the base
/// register, the immediate, and whether it is the unscaled form. An offset
/// the instruction cannot hold is added to x16 first.
fn place(ops: &mut Ops, off: i32, size: i32) -> (u8, i32, bool) {
    if off >= 0 && off % size == 0 && off / size <= 4095 {
        (19, off, false)
    } else if (-256..256).contains(&off) {
        (19, off, true)
    } else {
        imm32(ops, 16, off as u32);
        a64!(ops ; add x16, x19, x16);
        (16, 0, false)
    }
}

fn ldq(ops: &mut Ops, v: u8, off: i32) {
    match place(ops, off, 16) {
        (b, i, false) => a64!(ops ; ldr Q(v), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; ldur Q(v), [X(b), i]),
    }
}
fn stq(ops: &mut Ops, v: u8, off: i32) {
    match place(ops, off, 16) {
        (b, i, false) => a64!(ops ; str Q(v), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; stur Q(v), [X(b), i]),
    }
}
fn lds(ops: &mut Ops, v: u8, off: i32) {
    match place(ops, off, 4) {
        (b, i, false) => a64!(ops ; ldr S(v), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; ldur S(v), [X(b), i]),
    }
}
fn ldw(ops: &mut Ops, r: u8, off: i32) {
    match place(ops, off, 4) {
        (b, i, false) => a64!(ops ; ldr W(r), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; ldur W(r), [X(b), i]),
    }
}
fn stw(ops: &mut Ops, r: u8, off: i32) {
    match place(ops, off, 4) {
        (b, i, false) => a64!(ops ; str W(r), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; stur W(r), [X(b), i]),
    }
}
fn ldx(ops: &mut Ops, r: u8, off: i32) {
    match place(ops, off, 8) {
        (b, i, false) => a64!(ops ; ldr X(r), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; ldur X(r), [X(b), i]),
    }
}
fn ldh(ops: &mut Ops, r: u8, off: i32) {
    match place(ops, off, 2) {
        (b, i, false) => a64!(ops ; ldrh W(r), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; ldurh W(r), [X(b), i]),
    }
}
fn sth(ops: &mut Ops, r: u8, off: i32) {
    match place(ops, off, 2) {
        (b, i, false) => a64!(ops ; strh W(r), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; sturh W(r), [X(b), i]),
    }
}
fn ldb(ops: &mut Ops, r: u8, off: i32) {
    match place(ops, off, 1) {
        (b, i, false) => a64!(ops ; ldrb W(r), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; ldurb W(r), [X(b), i]),
    }
}
fn stb(ops: &mut Ops, r: u8, off: i32) {
    match place(ops, off, 1) {
        (b, i, false) => a64!(ops ; strb W(r), [X(b), i as u32]),
        (b, i, true) => a64!(ops ; sturb W(r), [X(b), i]),
    }
}
fn stb_zero(ops: &mut Ops, off: i32) {
    match place(ops, off, 1) {
        (b, i, false) => a64!(ops ; strb wzr, [X(b), i as u32]),
        (b, i, true) => a64!(ops ; sturb wzr, [X(b), i]),
    }
}

/// Offset of vf register `r` from x25.
fn vf_rel(r: u32) -> u32 {
    (r & 0x1F) * 16
}
fn ld_vf(ops: &mut Ops, v: u8, r: u32) {
    a64!(ops ; ldr Q(v), [x25, vf_rel(r)]);
}

// --- hazard record --------------------------------------------------------

/// Leave the hazard record clean at a block's exit: the delay pair's
/// `set` has already spoken for the next block's first pair, or there was
/// nothing to say.
pub fn exit_hazard(ops: &mut Ops, delay_set: bool) {
    if !delay_set {
        stb_zero(ops, vi_hazard_reg_off());
    }
    clear_written(ops);
}

/// Interpreter fallbacks record their writes in `vi_written_*`; nothing
/// native shifts the record, so it must not outlive the block.
pub fn clear_written(ops: &mut Ops) {
    stb_zero(ops, vi_written_reg_off());
}

/// Load VI register `r` into w9 as a branch sees it.
fn load_vi_for_branch(ops: &mut Ops, r: u32, hz: Hazard) {
    let r = r & 0xF;
    if hz.read == Some(r) {
        ldh(ops, 9, vi_hazard_val_off());
    } else if hz.dynamic && r != 0 {
        ldh(ops, 9, vi_off(r));
        ldb(ops, 10, vi_hazard_reg_off());
        a64!(ops ; cmp w10, r ; b.ne >current);
        ldh(ops, 9, vi_hazard_val_off());
        a64!(ops ; current:);
    } else {
        ldh(ops, 9, vi_off(r));
    }
}

// --- per-pair emission ----------------------------------------------------

/// One instruction pair, in the order the interpreter runs it: age the flag
/// pipeline, upper, then lower or the I bit's constant.
pub fn pair(ops: &mut Ops, st: &mut State, pc: u16, upper: u32, lower: u32, hz: Hazard) {
    let ibit = upper & (1 << 31) != 0;
    if hz.clear_before {
        stb_zero(ops, vi_hazard_reg_off());
    }
    if let Some(r) = hz.set {
        ldh(ops, 9, vi_off(r));
        sth(ops, 9, vi_hazard_val_off());
        imm32(ops, 10, r);
        stb(ops, 10, vi_hazard_reg_off());
    }
    if let Some(r) = hz.set_unless_running {
        ldb(ops, 10, vi_hazard_reg_off());
        a64!(ops ; cmp w10, r ; b.eq >running);
        ldh(ops, 9, vi_off(r));
        sth(ops, 9, vi_hazard_val_off());
        imm32(ops, 10, r);
        stb(ops, 10, vi_hazard_reg_off());
        a64!(ops ; running:);
    }
    let waits = !ibit && crate::vu1::uses_divider(lower);
    if waits || reads_q(upper) {
        q_arrive(ops, st, waits);
    }
    if !upper_is_nop(upper) && !upper_native(ops, st, upper) {
        call_upper(ops, st, pc, upper);
    }
    if ibit {
        // The lower word is the next I; this pair's upper read the old one.
        imm32(ops, 9, lower);
        stw(ops, 9, i_off());
    }
    if !ibit && !lower_is_nop(lower) && !lower_native(ops, st, pc, lower, hz) {
        if lower_reads_flags(lower) {
            flag_load(ops, st);
        }
        call_lower(ops, st, pc, lower);
        if is_branch(lower) {
            // Latch the target before the delay pair can overwrite it: an
            // E-bit pair's delay slot may itself be a branch, whose target
            // the interpreter discards.
            ldw(ops, 22, jit_target_off());
        }
    }
    if hz.read.is_some() || hz.dynamic {
        stb_zero(ops, vi_hazard_reg_off());
    }
    if st.flags.store {
        flag_store(ops, st);
    }
    st.n += 1;
}

/// w`r` = this pair's `flag_cycle`. The block keeps the count it started
/// with in w26; the field itself is stale until the exit or a call.
fn cycle(ops: &mut Ops, st: &State, r: u8) {
    a64!(ops ; add WSP(r), w26, st.n);
}

/// w9 = the pipeline slot of this cycle, an index from x27.
fn flag_slot(ops: &mut Ops, st: &State) {
    cycle(ops, st, 9);
    a64!(ops ; and w9, w9, 3);
}

/// Move the divide in flight into Q: when it is due, or at once with
/// `wait`.
fn q_arrive(ops: &mut Ops, st: &State, wait: bool) {
    ldb(ops, 9, q_pending_off());
    a64!(ops ; cbz w9, >done);
    if !wait {
        cycle(ops, st, 9);
        ldw(ops, 10, q_ready_off());
        a64!(ops ; subs w9, w9, w10 ; b.mi >done);
    }
    ldw(ops, 9, q_next_off());
    stw(ops, 9, q_off());
    stb_zero(ops, q_pending_off());
    a64!(ops ; done:);
}

/// The flag readers see what the pipeline held four pairs ago.
fn flag_load(ops: &mut Ops, st: &State) {
    flag_slot(ops, st);
    a64!(ops ; ldr w11, [x27, w9, uxtw 2]);
    sth(ops, 11, mac_seen_off());
    a64!(ops ; lsr w11, w11, 16);
    sth(ops, 11, status_seen_off());
}

/// Hand the current flags to this pair's pipeline slot.
fn flag_store(ops: &mut Ops, st: &State) {
    flag_slot(ops, st);
    if status_off() == mac_off() + 2 {
        ldw(ops, 11, mac_off());
    } else {
        ldh(ops, 11, mac_off());
        ldh(ops, 12, status_off());
        a64!(ops ; orr w11, w11, w12, lsl 16);
    }
    a64!(ops ; str w11, [x27, w9, uxtw 2]);
}

/// Bring memory up to date for code outside the block, which also destroys
/// the vector registers.
fn before_call(ops: &mut Ops, st: &mut State) {
    settle_sticky(ops, st);
    st.consts = false;
    cycle(ops, st, 9);
    stw(ops, 9, flag_cycle_off());
}

fn call_upper(ops: &mut Ops, st: &mut State, pc: u16, instr: u32) {
    before_call(ops, st);
    let f = super::helpers::upper as *const () as usize;
    a64!(ops ; mov x0, x19);
    imm32(ops, 1, pc as u32);
    imm32(ops, 2, instr);
    imm64(ops, 9, f as u64);
    a64!(ops ; blr x9);
}

fn call_lower(ops: &mut Ops, st: &mut State, pc: u16, instr: u32) {
    before_call(ops, st);
    let f = super::helpers::lower as *const () as usize;
    a64!(ops ; mov x0, x19 ; mov x1, x20 ; mov x2, x21);
    imm32(ops, 3, pc as u32);
    imm32(ops, 4, instr);
    imm64(ops, 9, f as u64);
    a64!(ops ; blr x9);
}

// --- native lower pipeline ------------------------------------------------

/// Translate the lower slot directly, returning false for an encoding this
/// does not cover; the caller then calls the interpreter for it.
///
/// A branch leaves its target in w22 (or leaves the prologue's `NO_BRANCH`
/// alone when it is not taken), which is where the block's exit reads it.
fn lower_native(ops: &mut Ops, st: &State, pc: u16, instr: u32, hz: Hazard) -> bool {
    let opcode = instr >> 25;
    let it = (instr >> 16) & 0x1F;
    let is = (instr >> 11) & 0x1F;
    let imm11 = ((instr & 0x7FF) as i32) << 21 >> 21;
    // Left unmasked, like the interpreter's: the exit masks it.
    let target = (pc as i32 + 1 + imm11) as u16 as u32;
    let link = pc.wrapping_add(2) as u32;

    match opcode {
        // IADDIU / ISUBIU
        0x08 | 0x09 if native("int") => {
            if it & 0xF == 0 {
                return true; // the write goes to vi00 and is discarded
            }
            let imm15 = (instr & 0x7FF) | ((instr >> 10) & 0x7800);
            ldh(ops, 9, vi_off(is));
            imm32(ops, 10, imm15);
            if opcode == 0x08 {
                a64!(ops ; add w9, w9, w10);
            } else {
                a64!(ops ; sub w9, w9, w10);
            }
            sth(ops, 9, vi_off(it));
            true
        }
        0x20 if native("branch") => {
            imm32(ops, 22, target); // B
            true
        }
        0x21 if native("branch") => {
            // BAL: the link points past the delay pair.
            if it & 0xF != 0 {
                imm32(ops, 9, link);
                sth(ops, 9, vi_off(it));
            }
            imm32(ops, 22, target);
            true
        }
        0x24 | 0x25 if native("branch") => {
            // JR / JALR: the target is read before the link is written.
            load_vi_for_branch(ops, is, hz);
            a64!(ops ; mov w22, w9);
            if opcode == 0x25 && it & 0xF != 0 {
                imm32(ops, 9, link);
                sth(ops, 9, vi_off(it));
            }
            true
        }
        // IBEQ / IBNE
        0x28 | 0x29 if native("branch") => {
            load_vi_for_branch(ops, is, hz);
            a64!(ops ; mov w11, w9);
            load_vi_for_branch(ops, it, hz);
            a64!(ops ; cmp w9, w11);
            if opcode == 0x28 {
                a64!(ops ; b.ne >skip);
            } else {
                a64!(ops ; b.eq >skip);
            }
            imm32(ops, 22, target);
            a64!(ops ; skip:);
            true
        }
        // IBLTZ / IBGTZ / IBLEZ / IBGEZ, all against zero and all signed.
        0x2C..=0x2F if native("branch") => {
            load_vi_for_branch(ops, is, hz);
            a64!(ops ; sxth w9, w9 ; cmp w9, 0);
            match opcode {
                0x2C => a64!(ops ; b.pl >skip),
                0x2D => a64!(ops ; b.le >skip),
                0x2E => a64!(ops ; b.gt >skip),
                _ => a64!(ops ; b.mi >skip),
            }
            imm32(ops, 22, target);
            a64!(ops ; skip:);
            true
        }
        // The flag tests. Their result is a write a branch does see, so the
        // hazard record is not involved.
        0x11 if native("flags") => {
            imm32(ops, 9, instr & 0xFF_FFFF); // FCSET
            stw(ops, 9, clip_off());
            true
        }
        0x12 | 0x13 if native("flags") => {
            ldw(ops, 9, clip_off());
            imm32(ops, 10, instr & 0xFF_FFFF);
            if opcode == 0x12 {
                a64!(ops ; tst w9, w10 ; cset w9, ne); // FCAND
            } else {
                a64!(ops ; orr w9, w9, w10); // FCOR
                imm32(ops, 10, 0xFF_FFFF);
                a64!(ops ; cmp w9, w10 ; cset w9, eq);
            }
            sth(ops, 9, vi_off(1));
            true
        }
        0x16 | 0x1A | 0x1C if native("flags") => {
            if it & 0xF == 0 {
                return true;
            }
            if opcode == 0x1C {
                ldw(ops, 11, clip_off()); // FCGET
                a64!(ops ; and w11, w11, 0xFFF);
            } else {
                flag_slot(ops, st);
                a64!(ops ; ldr w11, [x27, w9, uxtw 2]);
                if opcode == 0x16 {
                    // FSAND keeps the top bit of its immediate in bit 21.
                    imm32(ops, 10, (instr & 0x7FF) | ((instr >> 10) & 0x800));
                    a64!(ops ; and w11, w10, w11, lsr 16);
                } else {
                    ldh(ops, 10, vi_off(is)); // FMAND
                    a64!(ops ; and w11, w11, w10);
                }
            }
            sth(ops, 11, vi_off(it));
            true
        }
        _ => lower_mem_native(ops, instr) || (opcode == 0x40 && (lower_special_native(ops, instr) || divide_native(ops, st, instr))),
    }
}

/// DIV, SQRT and the moves between the integer and the vector registers.
fn divide_native(ops: &mut Ops, st: &State, instr: u32) -> bool {
    if !(0x3C..=0x3F).contains(&(instr & 0x3F)) || !native("div") {
        return false;
    }
    let dest = (instr >> 21) & 0xF;
    let it = (instr >> 16) & 0x1F;
    let is = (instr >> 11) & 0x1F;
    let (n, d) = (vf_rel(is) + ((instr >> 21) & 3) * 4, vf_rel(it) + ((instr >> 23) & 3) * 4);
    match op2(instr) {
        id2 @ (0x38 | 0x39) => {
            a64!(ops ; ldr s1, [x25, d]);
            if id2 == 0x38 {
                a64!(ops ; ldr s0, [x25, n] ; fdiv s2, s0, s1);
            } else {
                a64!(ops ; fabs s2, s1 ; fsqrt s2, s2);
            }
            // The result clamp of `vu_num`, on the bits.
            a64!(ops ; fmov w9, s2 ; and w10, w9, 0x7FFF_FFFF);
            imm32(ops, 11, 0x7F7F_FFFF);
            a64!(ops
                ; cmp w10, w11
                ; csel w10, w10, w11, ls
                ; lsr w12, w10, 23
                ; cmp w12, 0
                ; csel w10, wzr, w10, eq
                ; and w9, w9, 0x8000_0000
                ; orr w9, w9, w10
            );
            if id2 == 0x38 {
                // Over zero: the largest value, signed like the quotient.
                a64!(ops
                    ; fmov w10, s0
                    ; fmov w12, s1
                    ; eor w10, w10, w12
                    ; and w10, w10, 0x8000_0000
                    ; orr w10, w10, w11
                    ; fcmp s1, 0.0
                    ; csel w9, w10, w9, eq
                );
            }
            stw(ops, 9, q_next_off());
            a64!(ops ; add w9, w26, st.n + 7 ; movz w10, 1);
            stw(ops, 9, q_ready_off());
            stb(ops, 10, q_pending_off());
            true
        }
        0x3C => {
            // MTIR
            if it & 0xF != 0 {
                a64!(ops ; ldrh w9, [x25, n]);
                sth(ops, 9, vi_off(it));
            }
            true
        }
        0x3D => {
            // MFIR
            if it != 0 {
                ldh(ops, 9, vi_off(is));
                a64!(ops ; sxth w9, w9 ; dup v0.s4, w9);
                store_masked(ops, Target::Vf(it), dest, 0);
            }
            true
        }
        _ => false,
    }
}

fn lower_special_native(ops: &mut Ops, instr: u32) -> bool {
    if !native("int") {
        return false;
    }
    let it = (instr >> 16) & 0x1F;
    let is = (instr >> 11) & 0x1F;
    let id = (instr >> 6) & 0x1F;
    match instr & 0x3F {
        // IADD / ISUB / IAND / IOR, all writing the `id` register.
        funct @ (0x30 | 0x31 | 0x34 | 0x35) => {
            if id & 0xF == 0 {
                return true;
            }
            ldh(ops, 9, vi_off(is));
            ldh(ops, 10, vi_off(it));
            match funct {
                0x30 => a64!(ops ; add w9, w9, w10),
                0x31 => a64!(ops ; sub w9, w9, w10),
                0x34 => a64!(ops ; and w9, w9, w10),
                _ => a64!(ops ; orr w9, w9, w10),
            }
            sth(ops, 9, vi_off(id));
            true
        }
        // IADDI: a 5-bit signed immediate sits in the `id` slot.
        0x32 => {
            if it & 0xF == 0 {
                return true;
            }
            let imm5 = ((id as i32) << 27) >> 27;
            ldh(ops, 9, vi_off(is));
            imm32(ops, 10, imm5 as u32);
            a64!(ops ; add w9, w9, w10);
            sth(ops, 9, vi_off(it));
            true
        }
        _ => false,
    }
}

// --- native upper pipeline ------------------------------------------------

/// Constants the translated code needs as vector operands, addressed
/// through x24 so one is a single load.
#[repr(C, align(16))]
struct Consts {
    abs: [u32; 4],
    sign: [u32; 4],
    max_finite: [u32; 4],
    min_normal: [u32; 4],
    /// One lane mask per dest nibble, x in lane 0.
    dest: [[u32; 4]; 16],
    /// Per dest: the MAC weight of each lane's zero flag, then its sign
    /// flag. Lanes outside dest weigh nothing, so a weighted sum of the
    /// compare masks is the masked MAC value.
    weights: [[[u32; 4]; 2]; 16],
    /// CLIP's bit for each lane above the limit, then below its negative.
    clip: [[u32; 4]; 2],
    /// Byte shuffles for the outer product: y z x of fs, z x y of ft.
    outer: [[u8; 16]; 2],
}

static CONSTS: Consts = {
    let mut dest = [[0u32; 4]; 16];
    let mut weights = [[[0u32; 4]; 2]; 16];
    let mut d = 0;
    while d < 16 {
        let mut f = 0;
        while f < 4 {
            if d & (8 >> f) != 0 {
                dest[d][f] = 0xFFFF_FFFF;
                weights[d][0][f] = 8 >> f;
                weights[d][1][f] = (8 >> f) << 4;
            }
            f += 1;
        }
        d += 1;
    }
    Consts {
        abs: [0x7FFF_FFFF; 4],
        sign: [0x8000_0000; 4],
        max_finite: [0x7F7F_FFFF; 4],
        min_normal: [0x0080_0000; 4],
        dest,
        weights,
        clip: [[1, 4, 16, 0], [2, 8, 32, 0]],
        outer: [
            [4, 5, 6, 7, 8, 9, 10, 11, 0, 1, 2, 3, 12, 13, 14, 15],
            [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15],
        ],
    }
};

const C_ABS: i32 = offset_of!(Consts, abs) as i32;
const C_MAXF: i32 = offset_of!(Consts, max_finite) as i32;
const C_CLIP: i32 = offset_of!(Consts, clip) as i32;
const C_OUTER: i32 = offset_of!(Consts, outer) as i32;
fn c_dest(d: u32) -> u32 {
    offset_of!(Consts, dest) as u32 + (d & 0xF) * 16
}
fn c_weights(d: u32) -> i32 {
    (offset_of!(Consts, weights) as u32 + (d & 0xF) * 32) as i32
}

/// Base address of [`CONSTS`], loaded into x24 by the block prologue.
pub fn consts_addr() -> u64 {
    &CONSTS as *const Consts as u64
}

/// Translate the upper slot, returning false for an encoding this does not
/// cover.
fn upper_native(ops: &mut Ops, st: &mut State, instr: u32) -> bool {
    let op = instr & 0x3F;
    // The A-suffixed table mirrors the plain one and writes the accumulator.
    let (table_op, fd) = if (0x3C..=0x3F).contains(&op) {
        (op2(instr), None)
    } else {
        (op, Some((instr >> 6) & 0x1F))
    };
    if native("fmac") {
        if let Some((kind, b)) = fmac_op(table_op) {
            fmac(ops, st, kind, b, instr, fd, order(table_op, fd.is_none()));
            return true;
        }
        if table_op == 0x2E {
            outer_product(ops, st, instr, fd);
            return true;
        }
    }
    native("convert") && upper_plain(ops, table_op, instr, fd)
}

/// The upper instructions that leave the MAC and status flags alone and
/// write their result as it is.
fn upper_plain(ops: &mut Ops, table_op: u32, instr: u32, fd: Option<u32>) -> bool {
    let dest = (instr >> 21) & 0xF;
    let ft = (instr >> 16) & 0x1F;
    let fs = (instr >> 11) & 0x1F;
    let to = match (fd, table_op) {
        (Some(fd), 0x10..=0x17 | 0x1D | 0x1F | 0x2B | 0x2F) => fd,
        (None, 0x10..=0x17 | 0x1D) => ft,
        (None, 0x1F) => {
            // CLIP: fs.xyz against |ft.w|, shifted into the clip flags.
            ld_vf(ops, 0, fs);
            a64!(ops
                ; ldr s1, [x25, vf_rel(ft) + 12]
                ; ldp q16, q17, [x24, C_CLIP]
                ; fabs s1, s1
                ; dup v1.s4, v1.s[0]
                ; fcmgt v2.s4, v0.s4, v1.s4
                ; fneg v1.s4, v1.s4
                ; fcmgt v3.s4, v1.s4, v0.s4
                ; and v2.b16, v2.b16, v16.b16
                ; and v3.b16, v3.b16, v17.b16
                ; orr v2.b16, v2.b16, v3.b16
                ; addv s2, v2.s4
                ; fmov w9, s2
            );
            ldw(ops, 10, clip_off());
            a64!(ops ; orr w9, w9, w10, lsl 6 ; and w9, w9, 0xFF_FFFF);
            stw(ops, 9, clip_off());
            return true;
        }
        _ => return false,
    };
    if to == 0 {
        return true; // the register file discards a write to vf00
    }
    ld_vf(ops, 0, fs);
    if fd.is_none() {
        match table_op {
            // ITOF0/4/12/15. Dividing by a power of two is exact, so
            // converting with fraction bits rounds just the same.
            0x10 => a64!(ops ; scvtf v0.s4, v0.s4),
            0x11 => a64!(ops ; scvtf v0.s4, v0.s4, 4),
            0x12 => a64!(ops ; scvtf v0.s4, v0.s4, 12),
            0x13 => a64!(ops ; scvtf v0.s4, v0.s4, 15),
            0x1D => a64!(ops ; fabs v0.s4, v0.s4),
            // FTOI0/4/12/15 saturate as the instruction does, but a NaN
            // reads as the largest integer instead of zero.
            _ => {
                a64!(ops ; ldr q3, [x24, C_ABS as u32] ; fcmeq v1.s4, v0.s4, v0.s4);
                match table_op {
                    0x14 => a64!(ops ; fcvtzs v0.s4, v0.s4),
                    0x15 => a64!(ops ; fcvtzs v0.s4, v0.s4, 4),
                    0x16 => a64!(ops ; fcvtzs v0.s4, v0.s4, 12),
                    _ => a64!(ops ; fcvtzs v0.s4, v0.s4, 15),
                }
                a64!(ops ; bif v0.b16, v3.b16, v1.b16);
            }
        }
    } else {
        // MAX and MINI against a field of ft, I or the whole of ft.
        match table_op {
            0x1D | 0x1F => {
                lds(ops, 1, i_off());
                a64!(ops ; dup v1.s4, v1.s[0]);
            }
            0x2B | 0x2F => ld_vf(ops, 1, ft),
            _ => {
                a64!(ops ; ldr s1, [x25, vf_rel(ft) + (table_op & 3) * 4] ; dup v1.s4, v1.s[0]);
            }
        }
        // A signalling NaN would win over a number; Rust's `max` and `min`
        // quiet it first, so that it loses like any other.
        a64!(ops ; fminnm v0.s4, v0.s4, v0.s4 ; fminnm v1.s4, v1.s4, v1.s4);
        if matches!(table_op, 0x10..=0x13 | 0x1D | 0x2B) {
            a64!(ops ; fmaxnm v0.s4, v0.s4, v1.s4);
        } else {
            a64!(ops ; fminnm v0.s4, v0.s4, v1.s4);
        }
    }
    store_masked(ops, Target::Vf(to), dest, 0);
    true
}

/// OPMULA and OPMSUB: `fs.yzx * ft.zxy`, into ACC or subtracted from it.
/// They have no w.
fn outer_product(ops: &mut Ops, st: &mut State, instr: u32, fd: Option<u32>) {
    ld_vf(ops, 0, instr >> 11);
    ld_vf(ops, 1, instr >> 16);
    a64!(ops
        ; ldp q16, q17, [x24, C_OUTER]
        ; tbl v0.b16, {v0.b16}, v16.b16
        ; tbl v1.b16, {v1.b16}, v17.b16
        ; fmul v0.s4, v0.s4, v1.s4
    );
    if fd.is_some() {
        ldq(ops, 1, acc_off());
        a64!(ops ; fsub v0.s4, v1.s4, v0.s4);
    }
    finish_fmac(ops, st, (instr >> 21) & 0xE, fd);
}

/// Which way round the interpreter's compiled code takes the operands of an
/// operation. For ordinary numbers it makes no difference, but when both
/// operands are NaN the CPU returns the first one, and the sign of that NaN
/// survives into the clamped result. Rust leaves the order of a commutative
/// operation to the optimizer, so it is measured rather than assumed.
#[derive(Clone, Copy, Default)]
struct Order {
    /// The broadcast operand comes first in the multiply.
    mul_swap: bool,
    /// The product comes first in the add (MADD), or the second operand
    /// first (ADD).
    add_swap: bool,
}

/// The measured order for upper opcode `table_op` of the plain table, or of
/// the A-suffixed one.
fn order(table_op: u32, acc_form: bool) -> Order {
    static ORDERS: std::sync::OnceLock<Vec<[Order; 2]>> = std::sync::OnceLock::new();
    ORDERS.get_or_init(measure_orders)[table_op as usize][acc_form as usize]
}

fn measure_orders() -> Vec<[Order; 2]> {
    const A: u32 = 0x7F80_0001; // positive signalling NaN
    const B: u32 = 0xFF80_0001; // negative signalling NaN
    const N: u32 = 0xFFC0_0000; // negative quiet NaN
    const ONE: u32 = 0x3F80_0000;
    let mut out = vec![[Order::default(); 2]; 0x30];
    let mut vu = Vu1::new();
    for op in 0..0x30u32 {
        let Some((kind, _)) = fmac_op(op) else { continue };
        for acc_form in [false, true] {
            // The A-suffixed form keeps the table index in the bits the
            // plain form uses for fd.
            let opcode = if acc_form { 0x3C | (op & 3) | ((op & 0x7C) << 4) } else { op | (3 << 6) };
            let instr = opcode | (0xF << 21) | (2 << 16) | (1 << 11);
            // One run: fs = a, the second operand = b, ACC = acc. The
            // result's sign says whose NaN came through.
            let mut run = |a: u32, b: u32, acc: u32| {
                vu.vf[1] = [a; 4];
                vu.vf[2] = [b; 4];
                vu.vf[3] = [0; 4];
                vu.q = f32::from_bits(b);
                vu.i = f32::from_bits(b);
                vu.acc = [acc; 4];
                vu.exec_upper(0, instr);
                let r = if acc_form { vu.acc[0] } else { vu.vf[3][0] };
                r >> 31 != 0
            };
            let mut ord = Order::default();
            match kind {
                Fmac::Add | Fmac::Mul => {
                    let swapped = run(A, B, ONE);
                    if matches!(kind, Fmac::Add) {
                        ord.add_swap = swapped;
                    } else {
                        ord.mul_swap = swapped;
                    }
                }
                Fmac::Sub => {}
                Fmac::Madd | Fmac::Msub => {
                    ord.mul_swap = run(A, B, ONE);
                    // The product is a positive NaN, ACC a negative one.
                    ord.add_swap = matches!(kind, Fmac::Madd) && !run(A, ONE, N);
                }
            }
            out[op as usize][acc_form as usize] = ord;
        }
    }
    out
}

/// `fd` is `Some` for the register-writing form, `None` for the A-suffixed
/// one that writes the accumulator.
fn fmac(ops: &mut Ops, st: &mut State, kind: Fmac, b: BSrc, instr: u32, fd: Option<u32>, ord: Order) {
    let dest = (instr >> 21) & 0xF;
    let ft = (instr >> 16) & 0x1F;
    let fs = (instr >> 11) & 0x1F;

    ld_vf(ops, 0, fs);
    // v1 holds the second operand: whole for ft, or one lane for the
    // broadcast forms and the scalar registers, which the multiplies read
    // by element instead of spreading first.
    let lane = match b {
        BSrc::Bc(k) => {
            ld_vf(ops, 1, ft);
            Some(k)
        }
        BSrc::T => {
            ld_vf(ops, 1, ft);
            None
        }
        BSrc::Q => {
            lds(ops, 1, q_off());
            Some(0)
        }
        BSrc::I => {
            lds(ops, 1, i_off());
            Some(0)
        }
    };
    // Spread the lane across v1 when an operation needs the whole vector.
    let spread = |ops: &mut Ops| match lane {
        Some(0) => a64!(ops ; dup v1.s4, v1.s[0]),
        Some(1) => a64!(ops ; dup v1.s4, v1.s[1]),
        Some(2) => a64!(ops ; dup v1.s4, v1.s[2]),
        Some(_) => a64!(ops ; dup v1.s4, v1.s[3]),
        None => {}
    };
    let mul = |ops: &mut Ops| {
        if ord.mul_swap {
            spread(ops);
            a64!(ops ; fmul v0.s4, v1.s4, v0.s4);
            return;
        }
        match lane {
            Some(0) => a64!(ops ; fmul v0.s4, v0.s4, v1.s[0]),
            Some(1) => a64!(ops ; fmul v0.s4, v0.s4, v1.s[1]),
            Some(2) => a64!(ops ; fmul v0.s4, v0.s4, v1.s[2]),
            Some(_) => a64!(ops ; fmul v0.s4, v0.s4, v1.s[3]),
            None => a64!(ops ; fmul v0.s4, v0.s4, v1.s4),
        }
    };
    match kind {
        Fmac::Mul => mul(ops),
        Fmac::Add | Fmac::Sub => {
            spread(ops);
            if matches!(kind, Fmac::Sub) {
                a64!(ops ; fsub v0.s4, v0.s4, v1.s4);
            } else if ord.add_swap {
                a64!(ops ; fadd v0.s4, v1.s4, v0.s4);
            } else {
                a64!(ops ; fadd v0.s4, v0.s4, v1.s4);
            }
        }
        // The product rounds to f32 before the accumulator is applied, the
        // way the interpreter's two separate Rust operations do; fmla and
        // fmls would fuse them.
        Fmac::Madd | Fmac::Msub => {
            mul(ops);
            ldq(ops, 1, acc_off());
            if matches!(kind, Fmac::Msub) {
                a64!(ops ; fsub v0.s4, v1.s4, v0.s4);
            } else if ord.add_swap {
                a64!(ops ; fadd v0.s4, v0.s4, v1.s4);
            } else {
                a64!(ops ; fadd v0.s4, v1.s4, v0.s4);
            }
        }
    }
    finish_fmac(ops, st, dest, fd);
}

/// Clamp the result in v0, set the flags and store it.
fn finish_fmac(ops: &mut Ops, st: &mut State, dest: u32, fd: Option<u32>) {
    vu_num(ops, st);
    if st.flags.exact {
        update_flags(ops, dest);
        settle_sticky(ops, st);
    } else {
        gather_sticky(ops, st, dest);
    }
    let target = match fd {
        Some(0) => return, // the register file discards a write to vf00
        Some(r) => Target::Vf(r),
        None => Target::Acc,
    };
    store_masked(ops, target, dest, 1);
}

/// Round an FMAC result into the range a VU register can hold: overflow
/// saturates to the largest finite value and a denormal reads back as a
/// signed zero. Works on the magnitude bits, where "exponent all ones" is
/// "above the largest finite value" and "exponent zero" is "below the
/// smallest normal". The result is left in v1; v2 gets the zero-lane mask
/// and v3 the sign-lane mask for the flags.
fn vu_num(ops: &mut Ops, st: &mut State) {
    // v4 abs, v5 sign, v6 largest finite, v7 smallest normal: nothing else
    // in a block writes these.
    if !std::mem::replace(&mut st.consts, true) {
        a64!(ops ; ldp q4, q5, [x24, C_ABS]);
        a64!(ops ; ldp q6, q7, [x24, C_MAXF]);
    }
    a64!(ops
        ; and v1.b16, v0.b16, v4.b16
        // Unsigned min saturates every magnitude above the largest finite
        // one, NaNs included, to exactly that value.
        ; umin v1.s4, v1.s4, v6.s4
        ; cmhi v3.s4, v7.s4, v1.s4
        ; bic v1.b16, v1.b16, v3.b16
        ; cmeq v2.s4, v1.s4, 0
        // Put the original sign back on the magnitude.
        ; bit v1.b16, v0.b16, v5.b16
        ; cmlt v3.s4, v1.s4, 0
    );
}

/// MAC holds one nibble per flag with x in the high bit. The compare masks
/// from [`vu_num`] are weighted by lane and summed across lanes, which is
/// the NEON stand-in for `movmskps`. Status keeps the aggregates in bits
/// 0..5 and their sticky copies above.
fn update_flags(ops: &mut Ops, dest: u32) {
    a64!(ops ; ldp q16, q17, [x24, c_weights(dest)]);
    a64!(ops
        ; and v2.b16, v2.b16, v16.b16
        ; and v3.b16, v3.b16, v17.b16
        ; orr v2.b16, v2.b16, v3.b16
        ; addv s2, v2.s4
        ; fmov w0, s2
    );
    sth(ops, 0, mac_off());
    a64!(ops
        ; tst w0, 0xF
        ; cset w1, ne
        ; tst w0, 0xF0
        ; cset w2, ne
        ; orr w1, w1, w2, lsl 1
    );
    ldh(ops, 2, status_off());
    a64!(ops
        ; and w2, w2, 0xFFFF_FFFCu32
        ; orr w2, w2, w1
        ; and w3, w2, 0x3F
        ; orr w2, w2, w3, lsl 6
    );
    sth(ops, 2, status_off());
}

/// For an FMAC whose flags are replaced before anything can read them: keep
/// only which lanes were ever zero (v18) or negative (v19), for the sticky
/// status bits. [`vu_num`] left both masks in v2 and v3.
fn gather_sticky(ops: &mut Ops, st: &mut State, dest: u32) {
    if dest != 0xF {
        a64!(ops
            ; ldr q16, [x24, c_dest(dest)]
            ; and v2.b16, v2.b16, v16.b16
            ; and v3.b16, v3.b16, v16.b16
        );
    }
    if std::mem::replace(&mut st.sticky, true) {
        a64!(ops ; orr v18.b16, v18.b16, v2.b16 ; orr v19.b16, v19.b16, v3.b16);
    } else {
        a64!(ops ; mov v18.b16, v2.b16 ; mov v19.b16, v3.b16);
    }
}

/// Add what [`gather_sticky`] kept to the status word.
fn settle_sticky(ops: &mut Ops, st: &mut State) {
    if !std::mem::take(&mut st.sticky) {
        return;
    }
    a64!(ops
        ; umaxv s18, v18.s4
        ; umaxv s19, v19.s4
        ; fmov w0, s18
        ; fmov w1, s19
        ; and w0, w0, 0x40
        ; and w1, w1, 0x80
        ; orr w0, w0, w1
    );
    ldh(ops, 2, status_off());
    a64!(ops ; orr w2, w2, w0);
    sth(ops, 2, status_off());
}

// --- native data memory ---------------------------------------------------

/// Where a masked vector store lands.
#[derive(Clone, Copy)]
enum Target {
    Vf(u32),
    Acc,
    /// The quadword x9 points at.
    Mem,
}

/// Blend v`v` into `target` under `dest`, using v2 and v3 as scratch.
fn store_masked(ops: &mut Ops, target: Target, dest: u32, v: u8) {
    if dest == 0xF {
        match target {
            Target::Vf(r) => a64!(ops ; str Q(v), [x25, vf_rel(r)]),
            Target::Acc => stq(ops, v, acc_off()),
            Target::Mem => a64!(ops ; str Q(v), [x9]),
        }
        return;
    }
    a64!(ops ; ldr q2, [x24, c_dest(dest)]);
    match target {
        Target::Vf(r) => a64!(ops ; ldr q3, [x25, vf_rel(r)]),
        Target::Acc => ldq(ops, 3, acc_off()),
        Target::Mem => a64!(ops ; ldr q3, [x9]),
    }
    a64!(ops ; bsl v2.b16, V(v).b16, v3.b16);
    match target {
        Target::Vf(r) => a64!(ops ; str q2, [x25, vf_rel(r)]),
        Target::Acc => stq(ops, 2, acc_off()),
        Target::Mem => a64!(ops ; str q2, [x9]),
    }
}

/// Leave the host address of quadword `vi[r] + imm` in x9. The register is
/// read zero-extended: the interpreter sign-extends it for some encodings
/// and not others, but the mask keeps only low bits, where the two agree.
fn data_addr(ops: &mut Ops, r: u32, imm: i32) {
    ldh(ops, 9, vi_off(r));
    if imm > 0 {
        a64!(ops ; add w9, w9, imm as u32);
    } else if imm < 0 {
        a64!(ops ; sub w9, w9, imm.unsigned_abs());
    }
    finish_data_addr(ops);
}

fn finish_data_addr(ops: &mut Ops) {
    a64!(ops ; and w9, w9, DATA_QW_MASK as u32 ; lsl w9, w9, 4);
    ldx(ops, 10, data_ptr_off());
    a64!(ops ; add x9, x10, x9);
}

/// Pre-decrement form: the address is `vi[r] - 1`, and the register keeps
/// the decremented value, but only if it is not vi00, whose write the
/// register file discards while the address still uses the decrement.
fn data_addr_pre_dec(ops: &mut Ops, r: u32) {
    ldh(ops, 9, vi_off(r));
    a64!(ops ; sub w9, w9, 1);
    if r & 0xF != 0 {
        sth(ops, 9, vi_off(r));
    }
    finish_data_addr(ops);
}

/// Add `delta` to an integer register, discarding a write to vi00.
fn vi_bump(ops: &mut Ops, r: u32, delta: u32) {
    if r & 0xF == 0 {
        return;
    }
    ldh(ops, 10, vi_off(r));
    a64!(ops ; add w10, w10, delta);
    sth(ops, 10, vi_off(r));
}

/// The load/store opcodes of both lower tables. Returns false for anything
/// it does not cover.
fn lower_mem_native(ops: &mut Ops, instr: u32) -> bool {
    if !native("mem") {
        return false;
    }
    let opcode = instr >> 25;
    let dest = (instr >> 21) & 0xF;
    let it = (instr >> 16) & 0x1F;
    let is = (instr >> 11) & 0x1F;
    let imm11 = ((instr & 0x7FF) as i32) << 21 >> 21;

    match opcode {
        0x00 => {
            // LQ vf[it], imm(vi[is])
            if it == 0 {
                return true;
            }
            data_addr(ops, is, imm11);
            a64!(ops ; ldr q0, [x9]);
            store_masked(ops, Target::Vf(it), dest, 0);
            true
        }
        0x01 => {
            // SQ vf[is], imm(vi[it])
            data_addr(ops, it, imm11);
            ld_vf(ops, 0, is);
            store_masked(ops, Target::Mem, dest, 0);
            true
        }
        0x04 => {
            // ILW: the low half of the named field.
            if it & 0xF == 0 {
                return true;
            }
            data_addr(ops, is, imm11);
            a64!(ops ; ldrh w10, [x9, (field_index(dest) * 4) as u32]);
            sth(ops, 10, vi_off(it));
            true
        }
        0x05 => {
            // ISW: the whole 32-bit field, from the register `it` names.
            data_addr(ops, is, imm11);
            ldh(ops, 10, vi_off(it));
            a64!(ops ; str w10, [x9, (field_index(dest) * 4) as u32]);
            true
        }
        0x40 => lower_mem_special(ops, instr, dest, it, is),
        _ => false,
    }
}

fn lower_mem_special(ops: &mut Ops, instr: u32, dest: u32, it: u32, is: u32) -> bool {
    if !(0x3C..=0x3F).contains(&(instr & 0x3F)) {
        return false;
    }
    match op2(instr) {
        // MOVE / MR32. A write to vf00 is discarded.
        id2 @ (0x30 | 0x31) => {
            if it == 0 {
                return true;
            }
            ld_vf(ops, 0, is);
            if id2 == 0x31 {
                // x<-y, y<-z, z<-w, w<-x.
                a64!(ops ; ext v0.b16, v0.b16, v0.b16, 4);
            }
            store_masked(ops, Target::Vf(it), dest, 0);
            true
        }
        0x34 => {
            // LQI, then post-increment the address register.
            data_addr(ops, is, 0);
            if it != 0 {
                a64!(ops ; ldr q0, [x9]);
                store_masked(ops, Target::Vf(it), dest, 0);
            }
            vi_bump(ops, is, 1);
            true
        }
        0x35 => {
            // SQI
            data_addr(ops, it, 0);
            ld_vf(ops, 0, is);
            store_masked(ops, Target::Mem, dest, 0);
            vi_bump(ops, it, 1);
            true
        }
        0x36 => {
            // LQD: pre-decrement.
            data_addr_pre_dec(ops, is);
            if it != 0 {
                a64!(ops ; ldr q0, [x9]);
                store_masked(ops, Target::Vf(it), dest, 0);
            }
            true
        }
        0x37 => {
            // SQD
            data_addr_pre_dec(ops, it);
            ld_vf(ops, 0, is);
            store_masked(ops, Target::Mem, dest, 0);
            true
        }
        0x3E => {
            // ILWR
            if it & 0xF == 0 {
                return true;
            }
            data_addr(ops, is, 0);
            a64!(ops ; ldrh w10, [x9, (field_index(dest) * 4) as u32]);
            sth(ops, 10, vi_off(it));
            true
        }
        0x3F => {
            // ISWR
            data_addr(ops, is, 0);
            ldh(ops, 10, vi_off(it));
            a64!(ops ; str w10, [x9, (field_index(dest) * 4) as u32]);
            true
        }
        // XTOP / XITOP
        id2 @ (0x68 | 0x69) => {
            if it & 0xF == 0 {
                return true;
            }
            let src = if id2 == 0x68 {
                offset_of!(Vu1, top) as i32
            } else {
                offset_of!(Vu1, itop) as i32
            };
            ldh(ops, 10, src);
            sth(ops, 10, vi_off(it));
            true
        }
        _ => false,
    }
}

// --- block entry and exit -------------------------------------------------

/// Leave `next_pc` where the interpreter would and return `status` with the
/// pair count. With `branchy`, w22 holds the terminator's pending
/// branch: `NO_BRANCH` means it was not taken and `fallthrough` stands.
pub fn exit(ops: &mut Ops, st: &State, mask: u16, fallthrough: u16, branchy: bool, status: u32) {
    if branchy {
        imm32(ops, 9, mask as u32);
        a64!(ops
            ; cmn w22, 1
            ; b.eq >not_taken
            ; and w22, w22, w9
        );
        sth(ops, 22, next_pc_off());
        a64!(ops ; b >done ; not_taken:);
    }
    imm32(ops, 9, fallthrough as u32);
    sth(ops, 9, next_pc_off());
    a64!(ops ; done:);
    cycle(ops, st, 9);
    stw(ops, 9, flag_cycle_off());
    imm32(ops, 0, status | st.n);
    a64!(ops ; b ->epilogue);
}

pub fn prologue(ops: &mut Ops) {
    a64!(ops
        ; stp x29, x30, [sp, -64]!
        ; stp x19, x20, [sp, 16]
        ; stp x21, x22, [sp, 32]
        ; stp x23, x24, [sp, 48]
        ; stp x25, x26, [sp, -32]!
        ; stp x27, x28, [sp, 16]
        ; mov x19, x0
        ; mov x20, x1
        ; mov x21, x2
    );
    imm32(ops, 22, NO_BRANCH);
    imm64(ops, 24, consts_addr());
    imm32(ops, 25, offset_of!(Vu1, vf) as u32);
    imm32(ops, 27, flag_pipe_off() as u32);
    a64!(ops ; add x25, x19, x25 ; add x27, x19, x27);
    ldw(ops, 26, flag_cycle_off());
}

pub fn epilogue(ops: &mut Ops) {
    a64!(ops
        ; ->epilogue:
        ; ldp x27, x28, [sp, 16]
        ; ldp x25, x26, [sp], 32
        ; ldp x19, x20, [sp, 16]
        ; ldp x21, x22, [sp, 32]
        ; ldp x23, x24, [sp, 48]
        ; ldp x29, x30, [sp], 64
        ; ret
    );
}
