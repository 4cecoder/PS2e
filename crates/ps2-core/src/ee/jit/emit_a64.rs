//! Native translation of individual EE instructions for 64-bit ARM.
//!
//! The same register file model as the x86-64 backend: every GPR lives in
//! `Cpu.gpr`, so an instruction is a few loads, an ALU op and a store.
//!
//! Fixed roles (all callee-saved, so helper calls keep them):
//!
//! | Register | Holds |
//! |---|---|
//! | x19 | `&Cpu` |
//! | x20 | `&Bus` |
//! | w21 | cycles retired by this chain |
//! | w22 | pending branch condition |
//! | w23 | pending jump target |
//! | x24 | host address of EE RAM |
//! | x25 | `Bus::code_pages` |
//! | x26 | the link cells |
//!
//! x0-x17 and v0-v7 are scratch. Anything not listed here goes through
//! [`super::interp_one`].

use std::mem::offset_of;

use dynasm::dynasm;
use dynasmrt::{DynamicLabel, DynasmApi, DynasmLabelApi, VecAssembler, aarch64::Aarch64Relocation};

use super::helpers as h;
pub use super::shared::{BranchKind, Emitted};
use super::shared::*;
use crate::bus::{Bus, RAM_SIZE};

pub type Ops = VecAssembler<Aarch64Relocation>;

/// The RAM test below is a shift, so the size has to be this power of two.
const _: () = assert!(RAM_SIZE == 1 << 25);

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

fn ldx(ops: &mut Ops, r: u8, off: i32) {
    a64!(ops ; ldr X(r), [x19, off as u32]);
}
fn stx(ops: &mut Ops, r: u8, off: i32) {
    a64!(ops ; str X(r), [x19, off as u32]);
}
fn ldw(ops: &mut Ops, r: u8, off: i32) {
    a64!(ops ; ldr W(r), [x19, off as u32]);
}
fn stw(ops: &mut Ops, r: u8, off: i32) {
    a64!(ops ; str W(r), [x19, off as u32]);
}
fn lds(ops: &mut Ops, r: u8, off: i32) {
    a64!(ops ; ldr S(r), [x19, off as u32]);
}

/// x`d` = x`base` + off, for offsets too large for an addressing mode.
fn lea(ops: &mut Ops, d: u8, base: u8, off: i32) {
    imm32(ops, 9, off as u32);
    a64!(ops ; add X(d), X(base), x9);
}

/// Load gpr[r] (64-bit); the zero register is a real zero.
fn load64(ops: &mut Ops, h: u8, r: u32) {
    if r == 0 {
        a64!(ops ; movz X(h), 0);
    } else {
        ldx(ops, h, gpr(r));
    }
}
/// Load the low 32 bits of gpr[r].
fn load32(ops: &mut Ops, h: u8, r: u32) {
    if r == 0 {
        a64!(ops ; movz W(h), 0);
    } else {
        ldw(ops, h, gpr(r));
    }
}
/// Store x0 to gpr[rd] (rd != 0).
fn store64(ops: &mut Ops, rd: u32) {
    if rd != 0 {
        stx(ops, 0, gpr(rd));
    }
}
/// Store the sign-extended 32-bit value in w0 to gpr[rd] (rd != 0).
fn store32(ops: &mut Ops, rd: u32) {
    if rd != 0 {
        a64!(ops ; sxtw x0, w0);
        store64(ops, rd);
    }
}
/// Store a code address, sign-extended, to gpr[rd] (rd != 0).
fn store_link(ops: &mut Ops, rd: u32, addr: u32) {
    if rd != 0 {
        imm64(ops, 0, addr as i32 as i64 as u64);
        store64(ops, rd);
    }
}

/// Call `f`; the arguments are already in place. Result in x0.
fn call(ops: &mut Ops, f: usize) {
    imm64(ops, 9, f as u64);
    a64!(ops ; blr x9);
}

/// Call `f(cpu, bus, arg)`.
fn call_cpu_bus_arg(ops: &mut Ops, f: usize, arg: u32) {
    a64!(ops ; mov x0, x19 ; mov x1, x20);
    imm32(ops, 2, arg);
    call(ops, f);
}

/// Call `f(cpu, arg)`.
fn call_cpu_arg(ops: &mut Ops, f: usize, arg: u32) {
    a64!(ops ; mov x0, x19);
    imm32(ops, 1, arg);
    call(ops, f);
}

// --- instructions ---------------------------------------------------------

/// Emit `instr` at `addr`. Returns how the caller should continue.
pub fn emit(ops: &mut Ops, addr: u32, instr: u32) -> Emitted {
    let op = instr >> 26;
    let rs = (instr >> 21) & 31;
    let rt = (instr >> 16) & 31;
    let rd = (instr >> 11) & 31;
    let sa = (instr >> 6) & 31;
    let imm = instr & 0xFFFF;
    let simm = imm as u16 as i16 as i32;
    let branch_target = addr.wrapping_add(4).wrapping_add((simm << 2) as u32);

    let group = match op {
        0x00 => match instr & 0x3F {
            0x08 | 0x09 => "branch",
            0x0A | 0x0B => "cmov",
            _ => "special",
        },
        0x01..=0x07 | 0x14..=0x17 => "branch",
        0x08..=0x0F | 0x18 | 0x19 => "imm",
        0x20..=0x27 | 0x37 | 0x31 => "load",
        0x28..=0x2B | 0x3F | 0x39 => "store",
        0x1E | 0x1F | 0x36 | 0x3E => "quad",
        0x11 => "cop1",
        // mfc0 / mtc0 and the ei/di pair; eret and the TLB group divert or
        // touch state the translator does not model, so they fall back.
        0x10 if rs == 0 || rs == 4 || (rs >= 0x10 && matches!(instr & 0x3F, 0x38 | 0x39)) => "cop0",
        0x12 if rs != 0x08 => "cop2",
        0x1C => "mmi",
        0x2F => "imm", // cache: no-op
        _ => return Emitted::Interp,
    };
    if !native(group) {
        return Emitted::Interp;
    }
    match op {
        0x00 => return emit_special(ops, addr, instr, rs, rt, rd, sa),
        0x01 => return emit_regimm(ops, addr, rs, rt, branch_target),
        0x11 => return emit_cop1(ops, instr, rs, rt, rd, sa, branch_target),
        0x10 => match rs {
            // mfc0
            0 => {
                call_cpu_bus_arg(ops, h::cop0_read as *const () as usize, rd);
                store32(ops, rt);
            }
            // mtc0
            4 => {
                load32(ops, 2, rt);
                call_cpu_arg(ops, h::cop0_write as *const () as usize, rd);
            }
            // ei / di
            _ => call_cpu_arg(
                ops,
                h::cop0_set_eie as *const () as usize,
                (instr & 0x3F == 0x38) as u32,
            ),
        },
        // COP2 macro ops (not bc2): the interpreter's handler, without the
        // per-instruction bookkeeping of a full fallback.
        0x12 => call_cpu_bus_arg(ops, h::cop2 as *const () as usize, instr),
        0x1C => emit_mmi(ops, instr, rs, rt, rd),
        0x2F => {}
        // j / jal
        0x02 | 0x03 => {
            let target = (addr.wrapping_add(4) & 0xF000_0000) | ((instr & 0x03FF_FFFF) << 2);
            if op == 0x03 {
                store_link(ops, 31, addr.wrapping_add(8));
            }
            return Emitted::Branch(BranchKind::Jump(target));
        }
        // beq / bne / blez / bgtz and likely forms
        0x04 | 0x05 | 0x14 | 0x15 => {
            load64(ops, 0, rs);
            load64(ops, 1, rt);
            a64!(ops ; cmp x0, x1);
            if op & 1 == 0 {
                a64!(ops ; cset w22, eq);
            } else {
                a64!(ops ; cset w22, ne);
            }
            return Emitted::Branch(BranchKind::Cond { target: branch_target, likely: op >= 0x14 });
        }
        0x06 | 0x07 | 0x16 | 0x17 => {
            load64(ops, 0, rs);
            a64!(ops ; cmp x0, 0);
            if op & 1 == 0 {
                a64!(ops ; cset w22, le); // blez
            } else {
                a64!(ops ; cset w22, gt); // bgtz
            }
            return Emitted::Branch(BranchKind::Cond { target: branch_target, likely: op >= 0x16 });
        }
        // addi / addiu (overflow not modelled, like the interpreter)
        0x08 | 0x09 => {
            if rt != 0 {
                emit_addr(ops, rs, simm);
                store32(ops, rt);
            }
        }
        // slti / sltiu
        0x0A | 0x0B => {
            if rt != 0 {
                load64(ops, 1, rs);
                imm64(ops, 2, simm as i64 as u64);
                a64!(ops ; cmp x1, x2);
                if op == 0x0A {
                    a64!(ops ; cset x0, lt);
                } else {
                    a64!(ops ; cset x0, lo);
                }
                store64(ops, rt);
            }
        }
        // andi / ori / xori (zero-extended immediate)
        0x0C..=0x0E => {
            if rt != 0 {
                load64(ops, 0, rs);
                imm64(ops, 1, imm as u64);
                match op {
                    0x0C => a64!(ops ; and x0, x0, x1),
                    0x0D => a64!(ops ; orr x0, x0, x1),
                    _ => a64!(ops ; eor x0, x0, x1),
                }
                store64(ops, rt);
            }
        }
        // lui
        0x0F => {
            if rt != 0 {
                imm64(ops, 0, (imm << 16) as i32 as i64 as u64);
                store64(ops, rt);
            }
        }
        // daddi / daddiu
        0x18 | 0x19 => {
            if rt != 0 {
                load64(ops, 0, rs);
                imm64(ops, 1, simm as i64 as u64);
                a64!(ops ; add x0, x0, x1);
                store64(ops, rt);
            }
        }
        0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x27 | 0x37 | 0x31 => emit_load(ops, op, rs, rt, simm),
        0x28 | 0x29 | 0x2B | 0x3F | 0x39 => emit_store(ops, op, rs, rt, simm),
        // lq / sq, lqc2 / sqc2 (128-bit, address aligned down)
        0x1E if rt != 0 => {
            a64!(ops ; add x10, x19, gpr(rt) as u32);
            emit_quad(ops, rs, simm, true);
        }
        0x1F => {
            a64!(ops ; add x10, x19, gpr(rt) as u32);
            emit_quad(ops, rs, simm, false);
        }
        0x36 if rt != 0 => {
            lea(ops, 10, 20, vu0_vf(rt));
            emit_quad(ops, rs, simm, true);
        }
        0x3E => {
            lea(ops, 10, 20, vu0_vf(rt));
            emit_quad(ops, rs, simm, false);
        }
        // A quad load into register 0 reads RAM for nothing.
        0x1E | 0x36 => {}
        _ => return Emitted::Interp,
    }
    Emitted::Plain
}

/// COP1: moves, branches on the condition flag, and single-precision
/// arithmetic with the interpreter's NaN/Inf clamping.
fn emit_cop1(ops: &mut Ops, instr: u32, rs: u32, rt: u32, rd: u32, sa: u32, target: u32) -> Emitted {
    let (fs, ft, fd) = (rd, rt, sa);
    let funct = instr & 0x3F;
    match rs {
        // mfc1
        0x00 => {
            if rt != 0 {
                ldw(ops, 0, fpr(fs));
                store32(ops, rt);
            }
        }
        // mtc1
        0x04 => {
            load32(ops, 0, rt);
            stw(ops, 0, fpr(fs));
        }
        // bc1f / bc1t / bc1fl / bc1tl
        0x08 if rt < 4 => {
            a64!(ops ; ldrb w22, [x19, fpu_cond_off() as u32]);
            if rt & 1 == 0 {
                a64!(ops ; eor w22, w22, 1);
            }
            return Emitted::Branch(BranchKind::Cond { target, likely: rt & 2 != 0 });
        }
        // .S arithmetic
        0x10 => match funct {
            // add / sub / mul / div, and adda / suba / mula into ACC
            0x00..=0x03 | 0x18..=0x1A => {
                lds(ops, 0, fpr(fs));
                lds(ops, 1, fpr(ft));
                match funct & 3 {
                    0 => a64!(ops ; fadd s0, s0, s1),
                    1 => a64!(ops ; fsub s0, s0, s1),
                    2 => a64!(ops ; fmul s0, s0, s1),
                    _ => a64!(ops ; fdiv s0, s0, s1),
                }
                emit_clamp_store(ops, if funct >= 0x18 { fpu_acc_off() } else { fpr(fd) });
            }
            // sqrt.s: sqrt(|ft|), no clamp
            0x04 => {
                lds(ops, 0, fpr(ft));
                a64!(ops
                    ; fabs s0, s0
                    ; fsqrt s0, s0
                    ; str s0, [x19, fpr(fd) as u32]
                );
            }
            // abs.s / mov.s / neg.s: bit operations, so a NaN keeps its bits
            0x05..=0x07 => {
                ldw(ops, 0, fpr(fs));
                match funct {
                    0x05 => a64!(ops ; and w0, w0, 0x7FFF_FFFF),
                    0x07 => a64!(ops ; eor w0, w0, 0x8000_0000),
                    _ => {}
                }
                stw(ops, 0, fpr(fd));
            }
            // rsqrt.s: fs / sqrt(|ft|)
            0x16 => {
                lds(ops, 0, fpr(fs));
                lds(ops, 1, fpr(ft));
                a64!(ops
                    ; fabs s1, s1
                    ; fsqrt s1, s1
                    ; fdiv s0, s0, s1
                );
                emit_clamp_store(ops, fpr(fd));
            }
            // madd / msub (fd = ACC +- fs*ft), madda / msuba (ACC = ACC +-
            // fs*ft). Two roundings, as the interpreter does: not fused.
            0x1C..=0x1F => {
                lds(ops, 0, fpr(fs));
                lds(ops, 1, fpr(ft));
                lds(ops, 2, fpu_acc_off());
                a64!(ops ; fmul s0, s0, s1);
                if funct & 1 == 0 {
                    a64!(ops ; fadd s0, s2, s0);
                } else {
                    a64!(ops ; fsub s0, s2, s0);
                }
                emit_clamp_store(ops, if funct >= 0x1E { fpu_acc_off() } else { fpr(fd) });
            }
            // cvt.w.s: fcvtzs saturates and turns NaN into 0, like the helper
            0x24 => {
                lds(ops, 0, fpr(fs));
                a64!(ops ; fcvtzs w0, s0);
                stw(ops, 0, fpr(fd));
            }
            // c.f / c.eq / c.lt / c.le (a NaN compares false)
            0x30 => a64!(ops ; strb wzr, [x19, fpu_cond_off() as u32]),
            0x32 | 0x34 | 0x36 => {
                lds(ops, 0, fpr(fs));
                lds(ops, 1, fpr(ft));
                a64!(ops ; fcmp s0, s1);
                match funct {
                    0x32 => a64!(ops ; cset w0, eq),
                    0x34 => a64!(ops ; cset w0, mi),
                    _ => a64!(ops ; cset w0, ls),
                }
                a64!(ops ; strb w0, [x19, fpu_cond_off() as u32]);
            }
            _ => return Emitted::Interp,
        },
        // cvt.s.w
        0x14 if funct == 0x20 => {
            ldw(ops, 0, fpr(fs));
            a64!(ops
                ; scvtf s0, w0
                ; str s0, [x19, fpr(fd) as u32]
            );
        }
        _ => return Emitted::Interp,
    }
    Emitted::Plain
}

/// Store s0 to `Cpu + off` with the FPU's clamping: NaN -> 0, +Inf ->
/// f32::MAX, -Inf -> f32::MIN (their bit patterns are one below the
/// infinities).
fn emit_clamp_store(ops: &mut Ops, off: i32) {
    a64!(ops
        ; fmov w0, s0
        ; and w1, w0, 0x7FFF_FFFF
        ; movz w2, 0x7F80, lsl 16
        ; sub w3, w0, 1
        ; cmp w1, w2
        ; csel w0, w3, w0, eq
        ; csel w0, wzr, w0, hi
    );
    stw(ops, 0, off);
}

fn emit_special(ops: &mut Ops, addr: u32, instr: u32, rs: u32, rt: u32, rd: u32, sa: u32) -> Emitted {
    let funct = instr & 0x3F;
    if !native(&format!("f{funct:02x}")) {
        return Emitted::Interp;
    }
    // Plain register results: nothing to do for the zero register.
    let writes_rd = matches!(
        funct,
        0x00 | 0x02..=0x04 | 0x06 | 0x07 | 0x0A | 0x0B | 0x14 | 0x16 | 0x17 | 0x20..=0x27
            | 0x2A..=0x2F | 0x38 | 0x3A..=0x3C | 0x3E | 0x3F
    );
    if writes_rd && rd == 0 {
        return Emitted::Plain;
    }
    match funct {
        // sll / srl / sra
        0x00 | 0x02 | 0x03 => {
            load32(ops, 0, rt);
            if sa != 0 {
                match funct {
                    0x00 => a64!(ops ; lsl w0, w0, sa),
                    0x02 => a64!(ops ; lsr w0, w0, sa),
                    _ => a64!(ops ; asr w0, w0, sa),
                }
            }
            store32(ops, rd);
        }
        // sllv / srlv / srav
        0x04 | 0x06 | 0x07 => {
            load32(ops, 1, rs);
            load32(ops, 0, rt);
            match funct {
                0x04 => a64!(ops ; lsl w0, w0, w1),
                0x06 => a64!(ops ; lsr w0, w0, w1),
                _ => a64!(ops ; asr w0, w0, w1),
            }
            store32(ops, rd);
        }
        // mfsa / mtsa
        0x28 => {
            ldw(ops, 0, sa_off());
            store64(ops, rd);
        }
        0x29 => {
            load32(ops, 0, rs);
            stw(ops, 0, sa_off());
        }
        // jr / jalr
        0x08 | 0x09 => {
            load32(ops, 23, rs);
            if funct == 0x09 {
                store_link(ops, rd, addr.wrapping_add(8));
            }
            return Emitted::Branch(BranchKind::JumpReg);
        }
        // movz / movn
        0x0A | 0x0B => {
            load64(ops, 1, rt);
            load64(ops, 0, rs);
            ldx(ops, 2, gpr(rd));
            a64!(ops ; cmp x1, 0);
            if funct == 0x0A {
                a64!(ops ; csel x0, x0, x2, eq);
            } else {
                a64!(ops ; csel x0, x0, x2, ne);
            }
            store64(ops, rd);
        }
        // sync
        0x0F => {}
        // mfhi / mthi / mflo / mtlo
        0x10 => {
            ldx(ops, 0, hi(0));
            store64(ops, rd);
        }
        0x11 => {
            load64(ops, 0, rs);
            stx(ops, 0, hi(0));
        }
        0x12 => {
            ldx(ops, 0, lo(0));
            store64(ops, rd);
        }
        0x13 => {
            load64(ops, 0, rs);
            stx(ops, 0, lo(0));
        }
        0x18 | 0x19 => emit_mult(ops, rs, rt, rd, 0, funct == 0x18),
        0x1A | 0x1B => emit_div(ops, rs, rt, 0, funct == 0x1A),
        // dsllv / dsrlv / dsrav
        0x14 | 0x16 | 0x17 => {
            load64(ops, 1, rs);
            load64(ops, 0, rt);
            match funct {
                0x14 => a64!(ops ; lsl x0, x0, x1),
                0x16 => a64!(ops ; lsr x0, x0, x1),
                _ => a64!(ops ; asr x0, x0, x1),
            }
            store64(ops, rd);
        }
        // add / addu / sub / subu (32-bit, sign-extended)
        0x20..=0x23 => {
            load32(ops, 0, rs);
            load32(ops, 1, rt);
            if funct <= 0x21 {
                a64!(ops ; add w0, w0, w1);
            } else {
                a64!(ops ; sub w0, w0, w1);
            }
            store32(ops, rd);
        }
        // and / or / xor / nor
        0x24..=0x27 => {
            load64(ops, 0, rs);
            load64(ops, 1, rt);
            match funct {
                0x24 => a64!(ops ; and x0, x0, x1),
                0x25 => a64!(ops ; orr x0, x0, x1),
                0x26 => a64!(ops ; eor x0, x0, x1),
                _ => a64!(ops ; orr x0, x0, x1 ; mvn x0, x0),
            }
            store64(ops, rd);
        }
        // slt / sltu
        0x2A | 0x2B => {
            load64(ops, 0, rs);
            load64(ops, 1, rt);
            a64!(ops ; cmp x0, x1);
            if funct == 0x2A {
                a64!(ops ; cset x0, lt);
            } else {
                a64!(ops ; cset x0, lo);
            }
            store64(ops, rd);
        }
        // dadd / daddu / dsub / dsubu
        0x2C..=0x2F => {
            load64(ops, 0, rs);
            load64(ops, 1, rt);
            if funct <= 0x2D {
                a64!(ops ; add x0, x0, x1);
            } else {
                a64!(ops ; sub x0, x0, x1);
            }
            store64(ops, rd);
        }
        // dsll / dsrl / dsra / dsll32 / dsrl32 / dsra32
        0x38 | 0x3A | 0x3B | 0x3C | 0x3E | 0x3F => {
            let amount = sa + if funct >= 0x3C { 32 } else { 0 };
            load64(ops, 0, rt);
            if amount != 0 {
                match funct & 3 {
                    0 => a64!(ops ; lsl x0, x0, amount),
                    2 => a64!(ops ; lsr x0, x0, amount),
                    _ => a64!(ops ; asr x0, x0, amount),
                }
            }
            store64(ops, rd);
        }
        _ => return Emitted::Interp,
    }
    Emitted::Plain
}

/// MMI: pipe-1 HI/LO moves, mult1/div1 natively; the 128-bit multimedia
/// ops through the interpreter's handler.
fn emit_mmi(ops: &mut Ops, instr: u32, rs: u32, rt: u32, rd: u32) {
    match instr & 0x3F {
        0x10 => {
            ldx(ops, 0, hi(1));
            store64(ops, rd);
        }
        0x11 => {
            load64(ops, 0, rs);
            stx(ops, 0, hi(1));
        }
        0x12 => {
            ldx(ops, 0, lo(1));
            store64(ops, rd);
        }
        0x13 => {
            load64(ops, 0, rs);
            stx(ops, 0, lo(1));
        }
        0x18 | 0x19 => emit_mult(ops, rs, rt, rd, 1, instr & 0x3F == 0x18),
        0x1A | 0x1B => emit_div(ops, rs, rt, 1, instr & 0x3F == 0x1A),
        _ => call_cpu_arg(ops, h::mmi as *const () as usize, instr),
    }
}

/// mult/multu: LO/HI get the sign-extended halves; rd gets LO.
fn emit_mult(ops: &mut Ops, rs: u32, rt: u32, rd: u32, pipe: usize, signed: bool) {
    load32(ops, 0, rs);
    load32(ops, 1, rt);
    if signed {
        a64!(ops ; smull x1, w0, w1);
    } else {
        a64!(ops ; umull x1, w0, w1);
    }
    a64!(ops ; sxtw x0, w1 ; asr x1, x1, 32);
    stx(ops, 0, lo(pipe));
    stx(ops, 1, hi(pipe));
    store64(ops, rd);
}

/// div/divu with the interpreter's special cases: division by zero gives
/// LO = -1 (unsigned) or ±1 by the sign of the dividend (signed) and HI =
/// dividend; MIN / -1 gives MIN, 0. ARM divides by zero to 0 and MIN / -1
/// to MIN without trapping, so only LO of a division by zero needs help.
fn emit_div(ops: &mut Ops, rs: u32, rt: u32, pipe: usize, signed: bool) {
    load32(ops, 0, rs);
    load32(ops, 1, rt);
    if signed {
        a64!(ops
            ; sdiv w2, w0, w1
            ; asr w4, w0, 31
            ; mvn w4, w4
            ; orr w4, w4, 1 // -1 for a non-negative dividend, 1 otherwise
        );
    } else {
        a64!(ops ; udiv w2, w0, w1 ; movn w4, 0);
    }
    a64!(ops
        ; msub w3, w2, w1, w0
        ; cmp w1, 0
        ; csel w2, w4, w2, eq
        ; sxtw x2, w2
        ; sxtw x3, w3
    );
    stx(ops, 2, lo(pipe));
    stx(ops, 3, hi(pipe));
}

fn emit_regimm(ops: &mut Ops, addr: u32, rs: u32, rt: u32, target: u32) -> Emitted {
    match rt {
        // bltz / bgez / bltzl / bgezl / bltzal / bgezal / bltzall / bgezall
        0x00..=0x03 | 0x10..=0x13 => {
            load64(ops, 0, rs);
            a64!(ops ; cmp x0, 0);
            if rt & 1 == 0 {
                a64!(ops ; cset w22, lt);
            } else {
                a64!(ops ; cset w22, ge);
            }
            if rt >= 0x10 {
                store_link(ops, 31, addr.wrapping_add(8));
            }
            Emitted::Branch(BranchKind::Cond { target, likely: rt & 2 != 0 })
        }
        _ => Emitted::Interp,
    }
}

// --- memory ---------------------------------------------------------------

/// w0 = gpr[rs] + simm (32-bit).
fn emit_addr(ops: &mut Ops, rs: u32, simm: i32) {
    load32(ops, 0, rs);
    match simm {
        0 => {}
        1..=4095 => a64!(ops ; add w0, w0, simm as u32),
        -4095..=-1 => a64!(ops ; sub w0, w0, (-simm) as u32),
        _ => {
            imm32(ops, 1, simm as u32);
            a64!(ops ; add w0, w0, w1);
        }
    }
}

/// With w0 = virtual address: if it is plain RAM (kuseg below 32 MiB, or
/// the kseg0/kseg1 mapping of it), leave x1 = offset into RAM and fall
/// through; otherwise jump to `slow`. Keeps w0; clobbers w2, w3.
fn emit_ram_fast_path(ops: &mut Ops, slow: DynamicLabel) {
    a64!(ops
        ; and w1, w0, 0x1FFF_FFFF
        ; lsr w2, w0, 29 // segment: 0 = low kuseg, 4 = kseg0, 5 = kseg1
        ; movz w3, 0b11_0001
        ; lsr w3, w3, w2
        ; tbz w3, 0, =>slow
        ; lsr w2, w1, 25
        ; cbnz w2, =>slow
    );
}

/// With x1 = offset into RAM: jump to `slow` when recompiled code lives on
/// the page, because the slow path records the write for invalidation.
fn emit_code_page_test(ops: &mut Ops, slow: DynamicLabel) {
    a64!(ops
        ; lsr w2, w1, 12
        ; ldrb w2, [x25, x2]
        ; cbnz w2, =>slow
    );
}

fn emit_load(ops: &mut Ops, op: u32, rs: u32, rt: u32, simm: i32) {
    emit_addr(ops, rs, simm);
    let slow = ops.new_dynamic_label();
    let done = ops.new_dynamic_label();
    emit_ram_fast_path(ops, slow);
    match op {
        0x20 => a64!(ops ; ldrsb x0, [x24, x1]),
        0x24 => a64!(ops ; ldrb w0, [x24, x1]),
        0x21 => a64!(ops ; ldrsh x0, [x24, x1]),
        0x25 => a64!(ops ; ldrh w0, [x24, x1]),
        0x23 => a64!(ops ; ldrsw x0, [x24, x1]),
        0x27 | 0x31 => a64!(ops ; ldr w0, [x24, x1]),
        0x37 => a64!(ops ; ldr x0, [x24, x1]),
        _ => unreachable!(),
    }
    a64!(ops ; b =>done ; =>slow ; mov w1, w0 ; mov x0, x20);
    let helper = match op {
        0x20 | 0x24 => h::rd8 as *const () as usize,
        0x21 | 0x25 => h::rd16 as *const () as usize,
        0x37 => h::rd64 as *const () as usize,
        _ => h::rd32 as *const () as usize,
    };
    call(ops, helper);
    match op {
        0x20 => a64!(ops ; sxtb x0, w0),
        0x21 => a64!(ops ; sxth x0, w0),
        0x23 => a64!(ops ; sxtw x0, w0),
        // The rest come back zero-extended.
        _ => {}
    }
    a64!(ops ; =>done);
    if op == 0x31 {
        stw(ops, 0, fpr(rt)); // lwc1
    } else {
        store64(ops, rt);
    }
}

fn emit_store(ops: &mut Ops, op: u32, rs: u32, rt: u32, simm: i32) {
    emit_addr(ops, rs, simm);
    // The value goes where the helpers take their third argument.
    if op == 0x39 {
        ldw(ops, 4, fpr(rt));
    } else {
        load64(ops, 4, rt);
    }
    let slow = ops.new_dynamic_label();
    let done = ops.new_dynamic_label();
    emit_ram_fast_path(ops, slow);
    emit_code_page_test(ops, slow);
    let helper = match op {
        0x28 => {
            a64!(ops ; strb w4, [x24, x1]);
            h::wr8 as *const () as usize
        }
        0x29 => {
            a64!(ops ; strh w4, [x24, x1]);
            h::wr16 as *const () as usize
        }
        0x2B | 0x39 => {
            a64!(ops ; str w4, [x24, x1]);
            h::wr32 as *const () as usize
        }
        _ => {
            a64!(ops ; str x4, [x24, x1]);
            h::wr64 as *const () as usize
        }
    };
    a64!(ops
        ; b =>done
        ; =>slow
        ; mov w1, w0
        ; mov x0, x20
        ; mov x2, x4
    );
    call(ops, helper);
    a64!(ops ; =>done);
}

/// 128-bit load or store between RAM and the register at x10.
fn emit_quad(ops: &mut Ops, rs: u32, simm: i32, load: bool) {
    emit_addr(ops, rs, simm);
    let slow = ops.new_dynamic_label();
    let done = ops.new_dynamic_label();
    a64!(ops ; and w0, w0, 0xFFFF_FFF0);
    emit_ram_fast_path(ops, slow);
    let helper = if load {
        a64!(ops ; ldr q0, [x24, x1] ; str q0, [x10]);
        h::rd128 as *const () as usize
    } else {
        emit_code_page_test(ops, slow);
        a64!(ops ; ldr q0, [x10] ; str q0, [x24, x1]);
        h::wr128 as *const () as usize
    };
    a64!(ops
        ; b =>done
        ; =>slow
        ; mov w1, w0
        ; mov x0, x20
        ; mov x2, x10
    );
    call(ops, helper);
    a64!(ops ; =>done);
}

// --- exits ----------------------------------------------------------------

/// Exit sequences. Every exit adds the block's retired count to the cycle
/// counter (w21) first. Constant targets go through a link cell: an
/// indirect jump whose cell holds either the target block's body (once
/// compiled and linked) or this block's own slow path, which stores pc and
/// returns to the dispatcher.
pub struct Exits<'a> {
    pub jit: &'a mut super::Jit,
    /// (cell index, target pc, offset of the slow path in this block).
    pub links: Vec<(usize, u32, usize)>,
}

fn store_pc(ops: &mut Ops, pc: u32) {
    imm32(ops, 0, pc);
    imm32(ops, 1, pc.wrapping_add(4));
    stw(ops, 0, pc_off());
    stw(ops, 1, next_pc_off());
}

impl Exits<'_> {
    /// Exit to constant `target` after `count` retired cycles.
    pub fn to(&mut self, ops: &mut Ops, target: u32, count: u32) {
        let (idx, _) = self.jit.link_cell();
        a64!(ops ; add w21, w21, count);
        imm32(ops, 9, idx as u32);
        a64!(ops ; ldr x9, [x26, x9, lsl 3] ; br x9);
        self.links.push((idx, target, ops.offset().0));
        store_pc(ops, target);
        a64!(ops ; b ->epilogue);
    }

    /// Exit to `target` without linking (idle loop: the dispatcher must see
    /// the flag).
    pub fn to_unlinked(&mut self, ops: &mut Ops, target: u32, count: u32) {
        a64!(ops ; add w21, w21, count);
        store_pc(ops, target);
        a64!(ops ; b ->epilogue);
    }

    /// Exit to the address in w23.
    pub fn to_reg(&mut self, ops: &mut Ops, count: u32) {
        a64!(ops ; add w21, w21, count ; add w0, w23, 4);
        stw(ops, 23, pc_off());
        stw(ops, 0, next_pc_off());
        a64!(ops ; b ->epilogue);
    }

    /// Exit with pc already stored by an interpreted instruction.
    pub fn to_stored(&mut self, ops: &mut Ops, count: u32) {
        a64!(ops ; add w21, w21, count ; b ->epilogue);
    }
}

/// After the delay slot of a branch: resolve it and exit with `count`
/// cycles. `fallthrough` is the address after the delay slot.
pub fn emit_branch_end(ops: &mut Ops, kind: BranchKind, fallthrough: u32, count: u32, idle: bool, exits: &mut Exits) {
    let taken = |ops: &mut Ops, exits: &mut Exits, target| {
        if idle {
            a64!(ops ; movz w0, 1 ; strb w0, [x19, idle_off() as u32]);
            exits.to_unlinked(ops, target, count);
        } else {
            exits.to(ops, target, count);
        }
    };
    match kind {
        BranchKind::Jump(t) => taken(ops, exits, t),
        BranchKind::JumpReg => exits.to_reg(ops, count),
        BranchKind::Cond { target, .. } => {
            let not_taken = ops.new_dynamic_label();
            a64!(ops ; cbz w22, =>not_taken);
            taken(ops, exits, target);
            a64!(ops ; =>not_taken);
            exits.to(ops, fallthrough, count);
        }
    }
}

/// Likely branch not taken: skip the delay slot, continue after it.
pub fn emit_likely_skip(ops: &mut Ops, fallthrough: u32, count: u32, exits: &mut Exits) {
    let taken = ops.new_dynamic_label();
    a64!(ops ; cbnz w22, =>taken);
    exits.to(ops, fallthrough, count);
    a64!(ops ; =>taken);
}

// --- block frame ----------------------------------------------------------

/// Save the callee-saved registers and load the fixed roles. The cycle
/// budget goes to `Bus::chain_budget`, where a mid-chain reschedule can
/// shorten it.
pub fn prologue(ops: &mut Ops, cells: &[u64]) {
    a64!(ops
        ; stp x29, x30, [sp, -80]!
        ; mov x29, sp
        ; stp x19, x20, [sp, 16]
        ; stp x21, x22, [sp, 32]
        ; stp x23, x24, [sp, 48]
        ; stp x25, x26, [sp, 64]
        ; mov x19, x0
        ; mov x20, x1
        ; movz w21, 0
    );
    imm32(ops, 9, chain_budget_off() as u32);
    a64!(ops ; str w2, [x20, x9]);
    imm32(ops, 9, offset_of!(Bus, ram_ptr) as u32);
    a64!(ops ; ldr x24, [x20, x9]);
    imm32(ops, 9, offset_of!(Bus, code_pages_ptr) as u32);
    a64!(ops ; ldr x25, [x20, x9]);
    imm64(ops, 26, cells.as_ptr() as u64);
}

/// Start of a block's body: leave when the cycle budget is used, else
/// refresh [`Bus::now`] from the chain start plus the cycles retired so
/// far, so a bus access deep inside a linked chain reads a time within one
/// block of the truth. Timer reads and `base_cycle` latches take that time
/// at face value, which is what bounds how long a chain may run.
pub fn entry(ops: &mut Ops, budget_exit: DynamicLabel) {
    imm32(ops, 9, chain_budget_off() as u32);
    a64!(ops
        ; ldr w0, [x20, x9]
        ; cmp w21, w0
        ; b.hs =>budget_exit
    );
    imm32(ops, 9, offset_of!(Bus, chain_start) as u32);
    a64!(ops ; ldr x0, [x20, x9] ; add x0, x0, w21, uxtw);
    imm32(ops, 9, offset_of!(Bus, now) as u32);
    a64!(ops ; str x0, [x20, x9]);
}

/// Where [`entry`] leaves to: `pc` has not run yet.
pub fn budget_exit(ops: &mut Ops, label: DynamicLabel, pc: u32) {
    a64!(ops ; =>label);
    store_pc(ops, pc);
    a64!(ops ; b ->epilogue);
}

pub fn epilogue(ops: &mut Ops) {
    a64!(ops
        ; ->epilogue:
        ; mov w0, w21
        ; ldp x19, x20, [sp, 16]
        ; ldp x21, x22, [sp, 32]
        ; ldp x23, x24, [sp, 48]
        ; ldp x25, x26, [sp, 64]
        ; ldp x29, x30, [sp], 80
        ; ret
    );
}

/// Call the interpreter entry `f` for one instruction and go to `diverted`
/// when it reports that control went elsewhere.
pub fn call_interp(ops: &mut Ops, f: usize, addr: u32, instr: u32, diverted: DynamicLabel) {
    a64!(ops ; mov x0, x19 ; mov x1, x20);
    imm32(ops, 2, addr);
    imm32(ops, 3, instr);
    call(ops, f);
    a64!(ops ; cbnz w0, =>diverted);
}

/// Bind `label` here.
pub fn bind(ops: &mut Ops, label: DynamicLabel) {
    a64!(ops ; =>label);
}
