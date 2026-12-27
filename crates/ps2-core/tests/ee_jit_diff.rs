//! Differential check: the EE recompiler against the EE interpreter.
//!
//! Random programs run on two identical machines, one recompiled and one
//! interpreted. Every register, the FPU and RAM must match.
//! No BIOS image is needed.
#![cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]

use ps2_core::Ps2System;

const CODE: u32 = 0x8010_0000;
const DATA: u32 = 0x8020_0000;
/// Programs per test, and instructions in the random part of each.
const PROGRAMS: u64 = 400;
const LEN: usize = 60;

/// xorshift64*: repeatable, and no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
    fn pick(&mut self, from: &[u32]) -> u32 {
        from[self.below(from.len() as u32) as usize]
    }
    /// Values that sit on the edges as often as in the middle.
    fn value(&mut self) -> u64 {
        match self.below(8) {
            0 => 0,
            1 => u64::MAX,
            2 => 0x8000_0000,
            3 => 0xFFFF_FFFF_8000_0000,
            4 => 0x7FFF_FFFF,
            5 => u64::from(self.below(64)),
            _ => u64::from(self.next()) << 32 | u64::from(self.next()),
        }
    }
    fn float_bits(&mut self) -> u32 {
        match self.below(10) {
            0 => 0,
            1 => 0x8000_0000,
            2 => 0x7F80_0000,
            3 => 0xFF80_0000,
            4 => 0x7FC0_1234,
            5 => 0x7F7F_FFFF,
            6 => 0x0000_0001,
            7 => 0x4F00_0000,
            _ => self.next(),
        }
    }
    /// A register the program may write: not 0 (sometimes), 28 or 29.
    fn reg(&mut self) -> u32 {
        self.below(28)
    }
}

fn r(op: u32, rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | rd << 11 | sa << 6 | funct
}
fn i(op: u32, rs: u32, rt: u32, imm: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF)
}

/// One instruction that falls through. r28 holds [`DATA`].
fn plain(g: &mut Rng, kind: u32) -> u32 {
    let (rs, rt, rd, sa) = (g.reg(), g.reg(), g.reg(), g.below(32));
    match kind {
        // Register arithmetic, shifts, moves, HI/LO, multiply and divide.
        0 => {
            let f = g.pick(&[
                0x00, 0x02, 0x03, 0x04, 0x06, 0x07, 0x0A, 0x0B, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x16, 0x17,
                0x18, 0x19, 0x1A, 0x1B, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B, 0x2C, 0x2D,
                0x2E, 0x2F, 0x38, 0x3A, 0x3B, 0x3C, 0x3E, 0x3F,
            ]);
            r(0, rs, rt, rd, sa, f)
        }
        // Immediates.
        1 => {
            let op = g.pick(&[0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x18, 0x19]);
            let imm = if g.below(4) == 0 { g.pick(&[0, 1, 0x7FFF, 0x8000, 0xFFFF, 0x1000, 0xF000]) } else { g.next() };
            i(op, if op == 0x0F { 0 } else { rs }, rt, imm)
        }
        // Loads and stores, aligned for their size, both signs of offset.
        2 => {
            let (op, size) = [
                (0x20, 1), (0x24, 1), (0x21, 2), (0x25, 2), (0x23, 4), (0x27, 4), (0x37, 8), (0x1E, 16),
                (0x28, 1), (0x29, 2), (0x2B, 4), (0x3F, 8), (0x1F, 16), (0x31, 4), (0x39, 4), (0x36, 16), (0x3E, 16),
            ][g.below(17) as usize];
            let off = (g.below(0x800 / size) * size) as i32 - 0x400;
            i(op, 28, rt, off as u32)
        }
        // COP1: arithmetic, compares, conversions and moves.
        3 => {
            let (ft, fs, fd) = (g.below(32), g.below(32), g.below(32));
            match g.below(8) {
                0 => r(0x11, 0x00, rt, fs, 0, 0),
                1 => r(0x11, 0x04, rt, fs, 0, 0),
                2 => r(0x11, 0x14, 0, fs, fd, 0x20),
                3 => r(0x11, 0x10, ft, fs, 0, g.pick(&[0x30, 0x32, 0x34, 0x36])),
                _ => {
                    let f = g.pick(&[
                        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x16, 0x18, 0x19, 0x1A, 0x1C, 0x1D, 0x1E,
                        0x1F, 0x24,
                    ]);
                    r(0x11, 0x10, ft, fs, fd, f)
                }
            }
        }
        // MMI: second pipe and some 128-bit ops.
        _ => match g.below(3) {
            0 => r(0x1C, rs, rt, rd, 0, g.pick(&[0x10, 0x11, 0x12, 0x13, 0x18, 0x19, 0x1A, 0x1B])),
            1 => r(0x1C, rs, rt, rd, g.pick(&[0x00, 0x01, 0x04, 0x05]), 0x08), // paddw, psubw, paddh, psubh
            _ => r(0, rs, 0, rd, 0, g.pick(&[0x28, 0x29])),                    // mfsa, mtsa
        },
    }
}

/// A forward branch over a few instructions, delay slot included.
fn branch(g: &mut Rng, skip: u32) -> u32 {
    let (rs, rt) = (g.reg(), if g.below(2) == 0 { g.reg() } else { 0 });
    match g.below(5) {
        0 => i(g.pick(&[0x04, 0x05, 0x14, 0x15]), rs, rt, skip),
        1 => i(g.pick(&[0x06, 0x07, 0x16, 0x17]), rs, 0, skip),
        2 => i(0x01, rs, g.pick(&[0x00, 0x01, 0x02, 0x03, 0x10, 0x11, 0x12, 0x13]), skip),
        3 => i(0x11, 0x08, g.below(4), skip),
        _ => i(0x04, 0, 0, skip),
    }
}

fn machine(code: &[u32], seed: u64, jit: bool) -> Ps2System {
    let mut s = Ps2System::new_with(vec![0u8; 4 << 20], false).unwrap();
    s.set_jit(jit).unwrap();
    let mut g = Rng(seed | 1);
    for n in 1..28 {
        s.ee.gpr[n] = [g.value(), g.value()];
    }
    s.ee.gpr[28] = [DATA as i32 as i64 as u64, 0];
    for f in &mut s.ee.fpu.regs {
        *f = f32::from_bits(g.float_bits());
    }
    let at = (DATA & 0x1FFF_FFFF) as usize;
    for b in &mut s.bus.ram[at - 0x800..at + 0x800] {
        *b = g.next() as u8;
    }
    let at = (CODE & 0x1FFF_FFFF) as usize;
    for (n, w) in code.iter().enumerate() {
        s.bus.ram[at + n * 4..at + n * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    s.ee.pc = CODE;
    s.ee.next_pc = CODE + 4;
    s
}

/// Run `code` both ways and compare. The program ends in a spin that changes
/// nothing, so both machines can run past the end.
fn agree(code: &mut Vec<u32>, seed: u64, cycles: u64) {
    let end = CODE + code.len() as u32 * 4;
    code.extend([0x02 << 26 | (end >> 2 & 0x03FF_FFFF), r(0, 0, 0, 0, 0, 0x0F)]);
    let (mut a, mut b) = (machine(code, seed, true), machine(code, seed, false));
    a.run(cycles);
    b.run(cycles);
    let list = || code.iter().enumerate().map(|(n, w)| format!("{:08x}: {w:08x}", CODE + n as u32 * 4)).collect::<Vec<_>>().join("\n");
    for s in [&a, &b] {
        assert!((end..=end + 4).contains(&s.ee.pc), "seed {seed}: still at {:#x}\n{}", s.ee.pc, list());
    }
    for n in 0..32 {
        assert_eq!(a.ee.gpr[n].map(|v| format!("{v:x}")), b.ee.gpr[n].map(|v| format!("{v:x}")), "seed {seed}: r{n}\n{}", list());
    }
    assert_eq!((a.ee.lo, a.ee.hi, a.ee.sa), (b.ee.lo, b.ee.hi, b.ee.sa), "seed {seed}: LO/HI/SA\n{}", list());
    let bits = |s: &Ps2System| s.ee.fpu.regs.map(f32::to_bits);
    for (n, (x, y)) in bits(&a).iter().zip(bits(&b)).enumerate() {
        assert!(*x == y, "seed {seed}: f{n} {x:#x} != {y:#x}\n{}", list());
    }
    assert_eq!(a.ee.fpu.acc.to_bits(), b.ee.fpu.acc.to_bits(), "seed {seed}: ACC\n{}", list());
    assert_eq!(a.ee.fpu.condition, b.ee.fpu.condition, "seed {seed}: FPU condition\n{}", list());
    // A block may overshoot the end of a run; the final spin is two cycles.
    assert!(a.cycles - b.cycles < 2, "seed {seed}: cycles {} and {}", a.cycles, b.cycles);
    assert!(a.bus.ram == b.bus.ram, "seed {seed}: RAM\n{}", list());
    assert!(a.jit_stats().0 > 0, "the recompiler never ran");
    assert_eq!(b.jit_stats().0, 0, "the interpreter side was recompiled");
}

fn straight(kind: u32) {
    for seed in 1..=PROGRAMS {
        let mut g = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut code: Vec<u32> = (0..LEN).map(|_| plain(&mut g, kind)).collect();
        agree(&mut code, seed, 4096);
    }
}

#[test]
fn register_programs_agree() {
    straight(0);
}

#[test]
fn immediate_programs_agree() {
    straight(1);
}

#[test]
fn memory_programs_agree() {
    straight(2);
}

#[test]
fn float_programs_agree() {
    straight(3);
}

#[test]
fn multimedia_programs_agree() {
    straight(4);
}

/// Everything mixed, with forward branches (likely ones too) whose delay
/// slots hold real work.
#[test]
fn branching_programs_agree() {
    for seed in 1..=PROGRAMS {
        let mut g = Rng(seed.wrapping_mul(0xD134_2543_DE82_EF95) | 1);
        let mut code = Vec::new();
        while code.len() < LEN {
            if g.below(4) == 0 {
                let skip = 1 + g.below(5);
                code.push(branch(&mut g, skip));
                for _ in 0..skip {
                    let k = g.below(5);
                    code.push(plain(&mut g, k));
                }
            } else {
                let k = g.below(5);
                code.push(plain(&mut g, k));
            }
        }
        agree(&mut code, seed, 4096);
    }
}

/// jal and jr through a loop: linked blocks, link registers and re-entry.
#[test]
fn a_loop_of_calls_agrees() {
    let f = CODE + 0x100;
    let mut code = vec![
        i(0x09, 0, 16, 200),                     // s0 = 200
        0x03 << 26 | (f >> 2 & 0x03FF_FFFF),     // loop: jal f
        i(0x09, 16, 16, 0xFFFF),                 //   s0 -= 1
        i(0x05, 16, 0, 0xFFFD),                  // bne s0, zero, loop
        r(0, 17, 16, 17, 0, 0x21),               //   s1 += s0
        i(0x04, 0, 0, 0x100 / 4 + 3 - 6 + 1),    // b past f
        0,
    ];
    code.resize(0x40, 0);
    code.extend([i(0x2B, 28, 17, 0), r(0, 31, 0, 0, 0, 0x08), i(0x23, 28, 18, 0)]);
    code.push(0);
    agree(&mut code, 7, 16384);
}

/// A program that rewrites its own loop body must run the new code.
#[test]
fn self_modifying_code_agrees() {
    let addiu = |n| i(0x09, 17, 17, n);
    let at = |n: u32| CODE + n * 4;
    let mut code = vec![
        i(0x0F, 0, 8, CODE >> 16),               // t0 = CODE
        i(0x0F, 0, 9, addiu(5) >> 16),           // t1 = the new instruction
        i(0x0D, 9, 9, addiu(5)),
        i(0x09, 0, 16, 50),                      // s0 = 50
        i(0x09, 0, 17, 0),                       // s1 = 0
        addiu(1),                                // loop: s1 += 1 (rewritten)
        i(0x09, 16, 16, 0xFFFF),                 // s0 -= 1
        i(0x05, 16, 0, 0xFFFD),                  // bne s0, zero, loop
        i(0x2B, 8, 9, at(5) & 0xFFFF),           //   sw t1, loop
    ];
    agree(&mut code, 9, 16384);
}
