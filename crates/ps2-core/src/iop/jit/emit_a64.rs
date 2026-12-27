//! Native translation of individual IOP (R3000A) instructions for 64-bit ARM.
//!
//! The same model as the x86-64 backend: every register lives in `Cpu.gpr`,
//! so an instruction is a load, an ALU op and a store, and the architectural
//! load delay is resolved while translating (a load leaves its result in
//! w23 and the next instruction commits it unless it writes that register).
//!
//! Fixed roles (all callee-saved, so helper calls keep them):
//!
//! | Register | Holds |
//! |---|---|
//! | x19 | `&Cpu` |
//! | x20 | `&Bus` |
//! | w21 | instructions the chain retired before this block |
//! | w22 | a branch's condition or its register target |
//! | w23 | the value of the load in flight |
//! | w24 | the chain's budget, which every block entry tests against |
//! | x25 | host address of IOP RAM |
//! | x26 | `Bus::iop_code_pages` |
//!
//! x0-x17 are scratch (a helper call clobbers them): w0 and w1 stand where
//! the x86-64 code uses eax and ecx, w10 holds a memory address, w11 its data,
//! and x9 is the temporary for large offsets and call targets.

use dynasm::dynasm;
use dynasmrt::{DynamicLabel, DynasmApi, DynasmLabelApi, VecAssembler, aarch64::Aarch64Relocation};

use super::helpers as h;
pub use super::shared::{BranchKind, Emitted, State};
use super::shared::*;
use crate::jit_arena::write_code;

pub type Ops = VecAssembler<Aarch64Relocation>;

/// The RAM test below compares against 2 MiB.
const IOP_RAM_BYTES: u32 = 0x20_0000;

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

/// Whether `off` fits the unsigned scaled immediate of an access of `size`.
fn direct(off: i32, size: i32) -> bool {
    off >= 0 && off % size == 0 && off / size <= 4095
}

// Accesses to `[base + off]`. A field offset is only used as an immediate
// when it is encodable; otherwise it goes through x9, so a Bus that grows
// never turns into an encoding panic at run time.

fn ldw_at(ops: &mut Ops, r: u8, base: u8, off: i32) {
    if direct(off, 4) {
        a64!(ops ; ldr W(r), [X(base), off as u32]);
    } else {
        imm32(ops, 9, off as u32);
        a64!(ops ; ldr W(r), [X(base), x9]);
    }
}
fn stw_at(ops: &mut Ops, r: u8, base: u8, off: i32) {
    if direct(off, 4) {
        a64!(ops ; str W(r), [X(base), off as u32]);
    } else {
        imm32(ops, 9, off as u32);
        a64!(ops ; str W(r), [X(base), x9]);
    }
}
fn ldx_at(ops: &mut Ops, r: u8, base: u8, off: i32) {
    if direct(off, 8) {
        a64!(ops ; ldr X(r), [X(base), off as u32]);
    } else {
        imm32(ops, 9, off as u32);
        a64!(ops ; ldr X(r), [X(base), x9]);
    }
}
fn stx_at(ops: &mut Ops, r: u8, base: u8, off: i32) {
    if direct(off, 8) {
        a64!(ops ; str X(r), [X(base), off as u32]);
    } else {
        imm32(ops, 9, off as u32);
        a64!(ops ; str X(r), [X(base), x9]);
    }
}
fn stb_at(ops: &mut Ops, r: u8, base: u8, off: i32) {
    if direct(off, 1) {
        a64!(ops ; strb W(r), [X(base), off as u32]);
    } else {
        imm32(ops, 9, off as u32);
        a64!(ops ; strb W(r), [X(base), x9]);
    }
}

/// w`rd` = w`rn` + v, for any 32-bit v, through `tmp`. Dynamic register
/// numbers cannot be used with the add-immediate form, and the amounts here
/// are small, so a plain register add is used.
fn add_imm(ops: &mut Ops, rd: u8, rn: u8, v: i32, tmp: u8) {
    if v == 0 {
        if rd != rn {
            a64!(ops ; mov W(rd), W(rn));
        }
        return;
    }
    imm32(ops, tmp, v as u32);
    a64!(ops ; add W(rd), W(rn), W(tmp));
}

/// w`h` = gpr[r]; the zero register is a real zero.
fn ld_w(ops: &mut Ops, h: u8, r: u32) {
    if r == 0 {
        a64!(ops ; movz W(h), 0);
    } else {
        ldw_at(ops, h, 19, gpr(r));
    }
}
fn ld_a(ops: &mut Ops, r: u32) {
    ld_w(ops, 0, r);
}
fn ld_c(ops: &mut Ops, r: u32) {
    ld_w(ops, 1, r);
}
/// w10: a memory address operand.
fn ld_addr(ops: &mut Ops, r: u32) {
    ld_w(ops, 10, r);
}
/// w11: a memory data operand.
fn ld_data(ops: &mut Ops, r: u32) {
    ld_w(ops, 11, r);
}
/// gpr[r] = w0, unless r is the zero register.
fn st_a(ops: &mut Ops, r: u32) {
    if r != 0 {
        stw_at(ops, 0, 19, gpr(r));
    }
}

/// Retire the instruction just emitted: the load in flight lands in its
/// register unless this instruction wrote the same one directly.
fn commit(ops: &mut Ops, st: &mut State, written: u32) {
    if let Some(r) = st.pend.take()
        && r != written
    {
        stw_at(ops, 23, 19, gpr(r));
    }
}

/// Call `f`; the arguments are already in place. Result in x0.
fn call(ops: &mut Ops, f: usize) {
    imm64(ops, 9, f as u64);
    a64!(ops ; blr x9);
}

/// Spill the load in flight into [`Cpu::pending_load`], for an exit or an
/// interpreter call that has to see the interpreter's own representation.
pub fn spill_pend(ops: &mut Ops, pend: Option<u32>) {
    let Some(r) = pend else { return };
    a64!(ops ; mov x0, x19);
    imm32(ops, 1, r);
    a64!(ops ; mov w2, w23);
    call(ops, h::set_pending as *const () as usize);
}

/// Call `f(bus, w10, retired)`.
fn call2(ops: &mut Ops, f: usize, local: u32) {
    a64!(ops ; mov x0, x20 ; mov w1, w10);
    add_imm(ops, 2, 21, local as i32, 3);
    call(ops, f);
}

/// Call `f(bus, w10, w11, retired)`.
fn call3(ops: &mut Ops, f: usize, local: u32) {
    a64!(ops ; mov x0, x20 ; mov w1, w10 ; mov w2, w11);
    add_imm(ops, 3, 21, local as i32, 4);
    call(ops, f);
}

/// Call `f(cpu, bus, addr, instr)`.
pub fn call_interp(ops: &mut Ops, f: usize, addr: u32, instr: u32) {
    a64!(ops ; mov x0, x19 ; mov x1, x20);
    imm32(ops, 2, addr);
    imm32(ops, 3, instr);
    call(ops, f);
}

/// Put [`Bus::now`] at the instruction about to run. The memory helpers do
/// this themselves; an interpreter call needs it emitted. The 8 is
/// `EE_PER_IOP`.
pub fn emit_now(ops: &mut Ops, local: u32) {
    const _: () = assert!(crate::EE_PER_IOP == 8);
    ldx_at(ops, 0, 20, chain_start_off());
    add_imm(ops, 1, 21, local as i32, 2);
    a64!(ops ; add x0, x0, x1, lsl 3);
    stx_at(ops, 0, 20, now_off());
}

/// w0 = the IOP RAM offset w10 addresses, or jump to `slow`.
///
/// One mask and one compare answer three questions at once: the address is
/// physical RAM, the whole access fits inside it (an unaligned word at the
/// very top would otherwise run off the end), and the masked address *is*
/// the offset. That last one costs the 2-8 MiB mirror, which takes the
/// slow path; the helper handles the mirror correctly.
fn ram_offset(ops: &mut Ops, bytes: u32, slow: DynamicLabel) {
    a64!(ops ; and w0, w10, 0x1FFF_FFFF);
    imm32(ops, 1, IOP_RAM_BYTES - bytes);
    a64!(ops ; cmp w0, w1 ; b.hi =>slow);
}

/// Record the exit an out-of-RAM access jumps to, and test for it. x0 holds
/// a load's tagged result, w0 a store's flag.
fn mem_test(ops: &mut Ops, st: &mut State, addr: u32, load: bool) {
    let label = ops.new_dynamic_label();
    if load {
        a64!(ops ; lsr x0, x0, 32 ; cbnz x0, =>label);
    } else {
        a64!(ops ; cbnz w0, =>label);
    }
    st.mem_exits.push(MemExit {
        label,
        pc: addr.wrapping_add(4),
        last: addr,
        pend: st.pend,
        retired: st.local + 1,
    });
}

/// The same test inside a delay slot, where the block ends anyway: all it
/// has to do is keep the branch from taking its link.
fn mem_test_delay(ops: &mut Ops, st: &mut State, load: bool) {
    let label = *st.no_link.get_or_insert_with(|| ops.new_dynamic_label());
    if load {
        a64!(ops ; lsr x0, x0, 32 ; cbnz x0, =>label);
    } else {
        a64!(ops ; cbnz w0, =>label);
    }
}

// --- the translator -------------------------------------------------------

/// Emit `instr` as if fetched at `addr`, including the delayed-load commit
/// of the instruction before it. `delay` marks a branch delay slot, where
/// an exit only has to suppress the branch's link.
pub fn emit(ops: &mut Ops, st: &mut State, addr: u32, instr: u32, delay: bool) -> Emitted {
    // 13% of the stream is `nop`, which is `sll $0,$0,0`: every register
    // write below falls away, but the delayed-load commit does not.
    if instr == 0 {
        commit(ops, st, 0);
        return Emitted::Plain;
    }
    let op = instr >> 26;
    let rs = (instr >> 21) & 31;
    let rt = (instr >> 16) & 31;
    let rd = (instr >> 11) & 31;
    let sa = (instr >> 6) & 31;
    let imm = instr & 0xFFFF;
    let simm = imm as u16 as i16 as i32;
    let link_pc = addr.wrapping_add(8);
    let rel_target = addr.wrapping_add(4).wrapping_add((simm << 2) as u32);

    match op {
        0x00 => match instr & 0x3F {
            0x00 | 0x02 | 0x03 => {
                ld_a(ops, rt);
                match instr & 0x3F {
                    0x00 => a64!(ops ; lsl w0, w0, sa),
                    0x02 => a64!(ops ; lsr w0, w0, sa),
                    _ => a64!(ops ; asr w0, w0, sa),
                }
                st_a(ops, rd);
                commit(ops, st, rd);
            }
            // The register forms use the low 5 bits of the amount, as the
            // hardware shift does.
            0x04 | 0x06 | 0x07 => {
                ld_c(ops, rs);
                ld_a(ops, rt);
                match instr & 0x3F {
                    0x04 => a64!(ops ; lsl w0, w0, w1),
                    0x06 => a64!(ops ; lsr w0, w0, w1),
                    _ => a64!(ops ; asr w0, w0, w1),
                }
                st_a(ops, rd);
                commit(ops, st, rd);
            }
            // jr / jalr read the target before writing the link register,
            // which matters when they are the same one.
            0x08 | 0x09 => {
                ld_a(ops, rs);
                a64!(ops ; mov w22, w0);
                let written = if instr & 0x3F == 0x09 && rd != 0 {
                    imm32(ops, 1, link_pc);
                    stw_at(ops, 1, 19, gpr(rd));
                    rd
                } else {
                    0
                };
                commit(ops, st, written);
                return Emitted::Branch(BranchKind::JumpReg);
            }
            0x10 | 0x12 => {
                let off = if instr & 0x3F == 0x10 { hi_off() } else { lo_off() };
                ldw_at(ops, 0, 19, off);
                st_a(ops, rd);
                commit(ops, st, rd);
            }
            0x11 | 0x13 => {
                let off = if instr & 0x3F == 0x11 { hi_off() } else { lo_off() };
                ld_a(ops, rs);
                stw_at(ops, 0, 19, off);
                commit(ops, st, 0);
            }
            0x20..=0x27 => {
                ld_a(ops, rs);
                ld_c(ops, rt);
                match instr & 0x3F {
                    0x20 | 0x21 => a64!(ops ; add w0, w0, w1),
                    0x22 | 0x23 => a64!(ops ; sub w0, w0, w1),
                    0x24 => a64!(ops ; and w0, w0, w1),
                    0x25 => a64!(ops ; orr w0, w0, w1),
                    0x26 => a64!(ops ; eor w0, w0, w1),
                    _ => a64!(ops ; orr w0, w0, w1 ; mvn w0, w0),
                }
                st_a(ops, rd);
                commit(ops, st, rd);
            }
            0x2A | 0x2B => {
                ld_a(ops, rs);
                ld_c(ops, rt);
                a64!(ops ; cmp w0, w1);
                if instr & 0x3F == 0x2A {
                    a64!(ops ; cset w0, lt);
                } else {
                    a64!(ops ; cset w0, lo);
                }
                st_a(ops, rd);
                commit(ops, st, rd);
            }
            _ => return Emitted::Interp,
        },
        0x01 => {
            ld_a(ops, rs);
            a64!(ops ; cmp w0, 0);
            if rt & 1 == 0 {
                a64!(ops ; cset w22, lt);
            } else {
                a64!(ops ; cset w22, ge);
            }
            // bltzal/bgezal link whether or not the branch is taken.
            let written = if rt & 0x1E == 0x10 {
                imm32(ops, 1, link_pc);
                stw_at(ops, 1, 19, gpr(31));
                31
            } else {
                0
            };
            commit(ops, st, written);
            return Emitted::Branch(BranchKind::Cond(rel_target));
        }
        0x02 | 0x03 => {
            let target = (addr.wrapping_add(4) & 0xF000_0000) | ((instr & 0x03FF_FFFF) << 2);
            let written = if op == 0x03 {
                imm32(ops, 1, link_pc);
                stw_at(ops, 1, 19, gpr(31));
                31
            } else {
                0
            };
            commit(ops, st, written);
            return Emitted::Branch(BranchKind::Jump(target));
        }
        0x04 | 0x05 => {
            ld_a(ops, rs);
            ld_c(ops, rt);
            a64!(ops ; cmp w0, w1);
            if op == 0x04 {
                a64!(ops ; cset w22, eq);
            } else {
                a64!(ops ; cset w22, ne);
            }
            commit(ops, st, 0);
            return Emitted::Branch(BranchKind::Cond(rel_target));
        }
        0x06 | 0x07 => {
            ld_a(ops, rs);
            a64!(ops ; cmp w0, 0);
            if op == 0x06 {
                a64!(ops ; cset w22, le);
            } else {
                a64!(ops ; cset w22, gt);
            }
            commit(ops, st, 0);
            return Emitted::Branch(BranchKind::Cond(rel_target));
        }
        0x08 | 0x09 => {
            ld_a(ops, rs);
            add_imm(ops, 0, 0, simm, 1);
            st_a(ops, rt);
            commit(ops, st, rt);
        }
        0x0A | 0x0B => {
            ld_a(ops, rs);
            imm32(ops, 1, simm as u32);
            a64!(ops ; cmp w0, w1);
            if op == 0x0A {
                a64!(ops ; cset w0, lt);
            } else {
                a64!(ops ; cset w0, lo);
            }
            st_a(ops, rt);
            commit(ops, st, rt);
        }
        0x0C..=0x0E => {
            ld_a(ops, rs);
            imm32(ops, 1, imm);
            match op {
                0x0C => a64!(ops ; and w0, w0, w1),
                0x0D => a64!(ops ; orr w0, w0, w1),
                _ => a64!(ops ; eor w0, w0, w1),
            }
            st_a(ops, rt);
            commit(ops, st, rt);
        }
        0x0F => {
            imm32(ops, 0, imm << 16);
            st_a(ops, rt);
            commit(ops, st, rt);
        }
        // mfc0 is a delayed load like any other. mtc0 and rfe go to the
        // interpreter and end the block, either being able to unmask an
        // interrupt the very next instruction would take.
        0x10 if rs == 0x00 => {
            commit(ops, st, 0);
            if rt != 0 {
                ldw_at(ops, 23, 19, cop0(rd));
                st.pend = Some(rt);
            }
        }
        0x20 | 0x21 | 0x23 | 0x24 | 0x25 => {
            ld_addr(ops, rs);
            add_imm(ops, 10, 10, simm, 1);
            commit(ops, st, 0);
            let (bytes, f) = match op {
                0x20 | 0x24 => (1, h::rd8 as *const () as usize),
                0x21 | 0x25 => (2, h::rd16 as *const () as usize),
                _ => (4, h::rd32 as *const () as usize),
            };
            // Straight out of IOP RAM when the address is in it; only the
            // rest can move anything the chain's caller re-tests.
            let (slow, done) = (ops.new_dynamic_label(), ops.new_dynamic_label());
            ram_offset(ops, bytes, slow);
            match op {
                0x20 => a64!(ops ; ldrsb w23, [x25, x0]),
                0x21 => a64!(ops ; ldrsh w23, [x25, x0]),
                0x24 => a64!(ops ; ldrb w23, [x25, x0]),
                0x25 => a64!(ops ; ldrh w23, [x25, x0]),
                _ => a64!(ops ; ldr w23, [x25, x0]),
            }
            a64!(ops ; b =>done ; =>slow);
            call2(ops, f, st.local);
            if rt != 0 {
                match op {
                    0x20 => a64!(ops ; sxtb w23, w0),
                    0x21 => a64!(ops ; sxth w23, w0),
                    0x24 => a64!(ops ; uxtb w23, w0),
                    0x25 => a64!(ops ; uxth w23, w0),
                    _ => a64!(ops ; mov w23, w0),
                }
                st.pend = Some(rt);
            }
            if delay {
                mem_test_delay(ops, st, true);
            } else {
                mem_test(ops, st, addr, true);
            }
            a64!(ops ; =>done);
        }
        0x22 | 0x26 => {
            ld_addr(ops, rs);
            add_imm(ops, 10, 10, simm, 1);
            // The merge base is the in-flight value when the pairing load
            // targets the same register, exactly as `load_merge_base` does.
            if st.pend == Some(rt) {
                a64!(ops ; mov w11, w23);
            } else {
                ld_data(ops, rt);
            }
            commit(ops, st, 0);
            let f = if op == 0x22 {
                h::lwl as *const () as usize
            } else {
                h::lwr as *const () as usize
            };
            call3(ops, f, st.local);
            if rt != 0 {
                a64!(ops ; mov w23, w0);
                st.pend = Some(rt);
            }
            if delay {
                mem_test_delay(ops, st, true);
            } else {
                mem_test(ops, st, addr, true);
            }
        }
        0x28 | 0x29 | 0x2A | 0x2B | 0x2E => {
            ld_addr(ops, rs);
            add_imm(ops, 10, 10, simm, 1);
            ld_data(ops, rt);
            commit(ops, st, 0);
            let (bytes, f) = match op {
                0x28 => (1, h::wr8 as *const () as usize),
                0x29 => (2, h::wr16 as *const () as usize),
                // The unaligned pair reads before it writes; it is 0.1% of
                // the stream and stays on the helper.
                0x2A => (0, h::swl as *const () as usize),
                0x2B => (4, h::wr32 as *const () as usize),
                _ => (0, h::swr as *const () as usize),
            };
            // Cache isolation swallows the store, bus access and all.
            let done = ops.new_dynamic_label();
            ldw_at(ops, 0, 19, cop0(STATUS));
            a64!(ops ; tbnz w0, STATUS_ISC.trailing_zeros(), =>done);
            let slow = ops.new_dynamic_label();
            if bytes > 0 {
                ram_offset(ops, bytes, slow);
                // A page holding translated code goes the slow way, which
                // is where the write is reported for invalidation.
                a64!(ops
                    ; lsr w1, w0, 12
                    ; ldrb w1, [x26, x1]
                    ; cbnz w1, =>slow
                );
                match bytes {
                    1 => a64!(ops ; strb w11, [x25, x0]),
                    2 => a64!(ops ; strh w11, [x25, x0]),
                    _ => a64!(ops ; str w11, [x25, x0]),
                }
                a64!(ops ; b =>done ; =>slow);
            }
            call3(ops, f, st.local);
            if delay {
                mem_test_delay(ops, st, false);
            } else {
                mem_test(ops, st, addr, false);
            }
            a64!(ops ; =>done);
        }
        _ => return Emitted::Interp,
    }
    Emitted::Plain
}

// --- exits ----------------------------------------------------------------

/// What an unpatched link holds: `b .+4`, which falls into the slow path
/// right behind it.
const PARKED: u32 = 0x1400_0001;

/// Exit sequences. Every exit adds the block's retired count to w21 first.
///
/// A constant target leaves through one `b` that is rewritten in place:
/// `b .+4` while the target has no block, so control falls into the slow
/// path immediately after it, and a branch to the target's body once one
/// exists. A direct branch is what makes linking worth having at all, and
/// blocks here are five instructions long, so the exit is a fifth of the
/// work.
#[derive(Default)]
pub struct Exits {
    /// One per constant-target exit: (offset of the `b`, offset of the
    /// instruction after it, target pc).
    pub links: Vec<(usize, usize, u32)>,
}

impl Exits {
    /// Exit to constant `target` after `count` instructions, linking the
    /// branch to the target block once one exists. `last` is the address of
    /// the instruction that retired last.
    pub fn to(&mut self, ops: &mut Ops, target: u32, count: u32, last: u32) {
        add_imm(ops, 21, 21, count as i32, 9);
        let at = ops.offset().0;
        a64!(ops ; .u32 PARKED);
        self.links.push((at, at + 4, target));
        store_pc(ops, target, last);
        a64!(ops ; b ->epilogue);
    }

    /// Exit to constant `target` without linking, so the dispatcher and its
    /// caller get their turn.
    pub fn to_unlinked(&mut self, ops: &mut Ops, target: u32, count: u32, last: u32) {
        add_imm(ops, 21, 21, count as i32, 9);
        store_pc(ops, target, last);
        a64!(ops ; b ->epilogue);
    }

    /// Exit to the address in w22.
    pub fn to_reg(&mut self, ops: &mut Ops, count: u32, last: u32) {
        add_imm(ops, 21, 21, count as i32, 9);
        stw_at(ops, 22, 19, pc_off());
        a64!(ops ; add w0, w22, 4);
        stw_at(ops, 0, 19, next_pc_off());
        imm32(ops, 0, last);
        stw_at(ops, 0, 19, current_pc_off());
        a64!(ops ; b ->epilogue);
    }

    /// Exit on the kernel idle thread's `j .`, leaving the interpreter's
    /// state exactly: the branch has retired, its delay slot has not, and
    /// the dispatcher's caller stops stepping the IOP until an interrupt
    /// arrives. `next_is_delay` is what makes an exception taken here
    /// report the branch rather than the slot.
    pub fn to_idle(&mut self, ops: &mut Ops, delay_slot: u32, target: u32, count: u32, last: u32) {
        add_imm(ops, 21, 21, count as i32, 9);
        a64!(ops ; movz w0, 1);
        stb_at(ops, 0, 19, idle_off());
        stb_at(ops, 0, 19, next_is_delay_off());
        imm32(ops, 0, delay_slot);
        stw_at(ops, 0, 19, pc_off());
        imm32(ops, 0, target);
        stw_at(ops, 0, 19, next_pc_off());
        imm32(ops, 0, last);
        stw_at(ops, 0, 19, current_pc_off());
        a64!(ops ; b ->epilogue);
    }

    /// Exit with pc already stored by an interpreted instruction.
    pub fn to_stored(&mut self, ops: &mut Ops, count: u32) {
        add_imm(ops, 21, 21, count as i32, 9);
        a64!(ops ; b ->epilogue);
    }
}

fn store_pc(ops: &mut Ops, target: u32, last: u32) {
    imm32(ops, 0, target);
    stw_at(ops, 0, 19, pc_off());
    imm32(ops, 0, target.wrapping_add(4));
    stw_at(ops, 0, 19, next_pc_off());
    imm32(ops, 0, last);
    stw_at(ops, 0, 19, current_pc_off());
}

/// After the delay slot: resolve the branch and leave the block. `link` is
/// false when the delay slot's own bus access already ended it, or when it
/// left a load whose delay crosses the boundary.
pub fn emit_branch_end(
    ops: &mut Ops,
    exits: &mut Exits,
    kind: BranchKind,
    fallthrough: u32,
    count: u32,
    last: u32,
    link: bool,
) {
    match kind {
        BranchKind::Jump(t) => {
            if link {
                exits.to(ops, t, count, last);
            } else {
                exits.to_unlinked(ops, t, count, last);
            }
        }
        BranchKind::JumpReg => exits.to_reg(ops, count, last),
        BranchKind::Cond(target) => {
            let not_taken = ops.new_dynamic_label();
            a64!(ops ; cbz w22, =>not_taken);
            if link {
                exits.to(ops, target, count, last);
            } else {
                exits.to_unlinked(ops, target, count, last);
            }
            a64!(ops ; =>not_taken);
            if link {
                exits.to(ops, fallthrough, count, last);
            } else {
                exits.to_unlinked(ops, fallthrough, count, last);
            }
        }
    }
}

/// Point the `b` at `field` at `target`'s body, or back at the slow path
/// behind it when `None`.
///
/// A branch reaches +-128 MiB and the arena is 8 MiB, so a target always
/// fits; if one ever did not, the exit stays parked and goes through the
/// dispatcher, which is slower but correct.
///
/// # Safety
/// `field` must address a `b` this module emitted in the arena, and no
/// thread may be executing it.
pub unsafe fn patch_link(field: usize, _after: usize, target: Option<u64>) {
    let word = match target {
        Some(t) => {
            let delta = t as i64 - field as i64;
            debug_assert!(delta % 4 == 0, "misaligned link target");
            let words = delta >> 2;
            if (-(1 << 25)..(1 << 25)).contains(&words) {
                0x1400_0000 | (words as u32 & 0x03FF_FFFF)
            } else {
                PARKED
            }
        }
        None => PARKED,
    };
    // SAFETY: forwarded; the instruction is inside the arena. `write_code`
    // handles the write protection and the instruction cache.
    unsafe { write_code(field as *mut u8, &word.to_le_bytes()) };
}

// --- block frame ----------------------------------------------------------

/// Save the callee-saved registers and load the fixed roles.
pub fn prologue(ops: &mut Ops) {
    a64!(ops
        ; stp x29, x30, [sp, -80]!
        ; mov x29, sp
        ; stp x19, x20, [sp, 16]
        ; stp x21, x22, [sp, 32]
        ; stp x23, x24, [sp, 48]
        ; stp x25, x26, [sp, 64]
        ; mov x19, x0
        ; mov x20, x1
        ; mov w24, w2
        ; movz w21, 0
    );
    ldx_at(ops, 25, 20, ram_ptr_off());
    ldx_at(ops, 26, 20, code_pages_ptr_off());
}

/// Start of a block's body: leave to `budget_exit` unless the whole block of
/// `len` instructions still fits in what the chain may retire.
pub fn entry(ops: &mut Ops, len: u32, budget_exit: DynamicLabel) {
    add_imm(ops, 0, 21, len as i32, 1);
    a64!(ops ; cmp w0, w24 ; b.hi =>budget_exit);
}

/// Where [`entry`] leaves to: `pc` has not run yet.
pub fn budget_exit(ops: &mut Ops, label: DynamicLabel, pc: u32) {
    a64!(ops ; =>label);
    imm32(ops, 0, pc);
    stw_at(ops, 0, 19, pc_off());
    imm32(ops, 0, pc.wrapping_add(4));
    stw_at(ops, 0, 19, next_pc_off());
    a64!(ops ; b ->epilogue);
}

/// Every exit jumps here with the retired count in w21.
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

/// Bind `label` here.
pub fn bind(ops: &mut Ops, label: DynamicLabel) {
    a64!(ops ; =>label);
}

/// After [`call_interp`]: go to `label` when it reported a diversion.
pub fn jump_if_diverted(ops: &mut Ops, label: DynamicLabel) {
    a64!(ops ; cbnz w0, =>label);
}
