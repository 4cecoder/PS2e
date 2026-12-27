//! Differential check: the IOP recompiler against the IOP interpreter, on
//! random programs. No BIOS image is needed.
//!
//! Each program runs on two identical machines, one recompiled and one
//! interpreted, and ends in the idle jump (`j .` with a nop slot), where both
//! stop. At that point every register, HI/LO, COP0, the pc and IOP RAM must
//! match. The program body repeats a few times so the second pass runs
//! linked blocks and blocks that self-modifying code has rewritten.
#![cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]

use ps2_core::Ps2System;

const CODE: u32 = 0x8000_1000;
/// Data windows, all in IOP RAM: kseg0, kuseg, the 2 MiB mirror (the same
/// bytes as the kuseg window, through the slow path), and a spot in the
/// code's own page, which sends stores down the "translated code" path.
const DATA: u32 = 0x8002_0000;
const KUSEG: u32 = 0x0003_0000;
const MIRROR: u32 = 0x8023_0000;
const PAGE: u32 = 0x8000_1E00;
/// BIOS ROM: a load from here leaves IOP RAM and ends the block.
const ROM: u32 = 0xBFE0_0800;
const ROM_OFFSET: usize = 0x20_0800;
/// Times the program body runs.
const PASSES: u32 = 3;
const PROGRAMS: u64 = 200;
const LEN: usize = 70;

// Registers the generator never writes.
const R_CODE: u32 = 21;
const R_JUMP: u32 = 22;
const R_PAGE: u32 = 23;
const R_COUNT: u32 = 24;
const R_MIRROR: u32 = 25;
const R_ROM: u32 = 26;
const R_KUSEG: u32 = 27;
const R_DATA: u32 = 28;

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
    fn value(&mut self) -> u32 {
        match self.below(7) {
            0 => 0,
            1 => u32::MAX,
            2 => 0x8000_0000,
            3 => 0x7FFF_FFFF,
            4 => self.below(64),
            _ => self.next(),
        }
    }
}

fn r(op: u32, rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | rd << 11 | sa << 6 | funct
}
fn i(op: u32, rs: u32, rt: u32, imm: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | (imm & 0xFFFF)
}

/// What a program is made of.
#[derive(Clone, Copy)]
struct Mix {
    /// Weights of: register ALU, immediates, memory, COP0 reads and rfe.
    kinds: [u32; 4],
    /// How many registers the program draws from. Few makes load-use and
    /// merge hazards common.
    pool: u32,
    branches: bool,
    cop0_writes: bool,
    smc: bool,
}

struct Gen {
    g: Rng,
    mix: Mix,
}

impl Gen {
    /// A register the program may read or write; sometimes the zero register.
    fn reg(&mut self) -> u32 {
        if self.g.below(16) == 0 { 0 } else { 1 + self.g.below(self.mix.pool) }
    }

    /// One instruction that falls through.
    fn plain(&mut self) -> u32 {
        let total: u32 = self.mix.kinds.iter().sum();
        let mut n = self.g.below(total);
        let mut kind = 0;
        while n >= self.mix.kinds[kind] {
            n -= self.mix.kinds[kind];
            kind += 1;
        }
        self.of_kind(kind)
    }

    fn of_kind(&mut self, kind: usize) -> u32 {
        let (rs, rt, rd, sa) = (self.reg(), self.reg(), self.reg(), self.g.below(32));
        match kind {
            // Shifts, HI/LO moves, multiply and divide (the interpreter's
            // part), arithmetic and compares.
            0 => {
                let f = self.g.pick(&[
                    0x00, 0x02, 0x03, 0x04, 0x06, 0x07, 0x10, 0x11, 0x12, 0x13, 0x18, 0x19, 0x1A, 0x1B, 0x20, 0x21,
                    0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2A, 0x2B,
                ]);
                r(0, rs, rt, rd, sa, f)
            }
            // Immediates, with the edge values over-represented.
            1 => {
                let op = self.g.pick(&[0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F]);
                let imm = if self.g.below(4) == 0 {
                    self.g.pick(&[0, 1, 0x7FFF, 0x8000, 0xFFFF, 0x1000, 0xF000])
                } else {
                    self.g.next()
                };
                i(op, rs, rt, imm)
            }
            // Loads and stores at any alignment, through every window.
            2 => {
                let (op, size) = self.g.pick2(&[
                    (0x20, 1), (0x24, 1), (0x21, 2), (0x25, 2), (0x23, 4), (0x22, 4), (0x26, 4), (0x28, 1),
                    (0x29, 2), (0x2B, 4), (0x2A, 4), (0x2E, 4),
                ]);
                let store = op >= 0x28;
                let base = if store {
                    self.g.pick(&[R_DATA, R_KUSEG, R_MIRROR, R_PAGE, R_DATA, R_KUSEG])
                } else {
                    self.g.pick(&[R_DATA, R_KUSEG, R_MIRROR, R_PAGE, R_ROM, R_DATA])
                };
                let mut off = self.g.below(0x200) as i32 - 0x100;
                if self.g.below(3) == 0 {
                    off &= !(size as i32 - 1);
                }
                i(op, base, rt, off as u32)
            }
            // mfc0 from registers that hold what was written, and rfe.
            _ => {
                if self.g.below(6) == 0 {
                    0x4200_0010
                } else {
                    let c = self.g.pick(&[3, 5, 6, 7, 9, 11, 12, 14, 15]);
                    r(0x10, 0, rt, c, 0, 0)
                }
            }
        }
    }
}

impl Rng {
    fn pick2(&mut self, from: &[(u32, u32)]) -> (u32, u32) {
        from[self.below(from.len() as u32) as usize]
    }
}

/// A forward branch (or jump) over `skip` instructions, the first of which is
/// its delay slot and all of which run when it is not taken. `at` is the
/// index its first word will have.
fn branch(pg: &mut Gen, at: usize, skip: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let form = pg.g.below(6);
    // jr and jalr put two setup words ahead of the branch itself.
    let lead = if form == 4 { 2 } else { 0 };
    let target = CODE + 4 * (at as u32 + lead + 1 + skip);
    let (rs, rt) = (pg.reg(), if pg.g.below(2) == 0 { pg.reg() } else { 0 });
    let word = match form {
        0 => i(pg.g.pick(&[0x04, 0x05]), rs, rt, skip),
        1 => i(pg.g.pick(&[0x06, 0x07]), rs, 0, skip),
        2 => i(0x01, rs, pg.g.pick(&[0x00, 0x01, 0x10, 0x11]), skip),
        3 => pg.g.pick(&[0x02, 0x03]) << 26 | (target >> 2 & 0x03FF_FFFF),
        4 => {
            // jr / jalr through a register set just before; jalr links into
            // any register, including the one it jumps through.
            out.push(i(0x0F, 0, R_JUMP, target >> 16));
            out.push(i(0x0D, R_JUMP, R_JUMP, target));
            if pg.g.below(2) == 0 {
                r(0, R_JUMP, 0, 0, 0, 0x08)
            } else {
                let rd = if pg.g.below(4) == 0 { R_JUMP } else { pg.reg().max(1) };
                r(0, R_JUMP, 0, rd, 0, 0x09)
            }
        }
        _ => i(0x04, 0, 0, skip),
    };
    out.push(word);
    for _ in 0..skip {
        // The delay slot and the skipped words are ordinary instructions.
        let w = pg.plain();
        out.push(w);
    }
    out
}

/// The program: a body of random units, a loop that runs it [`PASSES`]
/// times, and the idle jump. Self-modifying units are filled in last, once
/// the addresses of the instructions they rewrite are known.
fn program(seed: u64, mix: Mix) -> Vec<u32> {
    let mut pg = Gen { g: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1), mix };
    let mut code: Vec<u32> = Vec::new();
    // Where a self-modifying unit starts, and which words are safe to rewrite.
    let mut smc_at = Vec::new();
    let mut rewritable = Vec::new();
    while code.len() < LEN {
        match pg.g.below(16) {
            0..=2 if mix.branches => {
                let skip = 1 + pg.g.below(5);
                let at = code.len();
                let unit = branch(&mut pg, at, skip);
                code.extend(unit);
            }
            3 if mix.cop0_writes => {
                // Cache isolation on or off; the interrupt enable stays clear.
                let rt = pg.reg().max(1);
                let v = pg.g.pick(&[0, 0x1, 0x40]);
                code.push(i(0x0F, 0, rt, v << 16));
                code.push(r(0x10, 4, rt, 12, 0, 0));
            }
            4 if mix.smc => {
                smc_at.push(code.len());
                code.extend([0; 4]);
            }
            5 => {
                // The unaligned pair, in the order software writes it.
                let rt = pg.reg().max(1);
                let base = pg.g.pick(&[R_DATA, R_KUSEG, R_MIRROR]);
                let off = pg.g.below(0x100) as i32 - 0x80;
                code.push(i(0x22, base, rt, (off + 3) as u32));
                code.push(i(0x26, base, rt, off as u32));
            }
            _ => {
                let k = pg.g.below(8) as usize;
                let kind = if k < 4 { k } else { pg.g.below(3) as usize };
                let at = code.len();
                let w = pg.of_kind(kind);
                code.push(w);
                if kind < 2 {
                    rewritable.push(at);
                }
            }
        }
    }
    for at in smc_at {
        // Rewrite one plain word with another, then touch the ROM so the
        // block ends and the recompiler sees the write before it runs.
        let slot = rewritable[pg.g.below(rewritable.len() as u32) as usize];
        let k = pg.g.below(2) as usize;
        let new = pg.of_kind(k);
        let rt = pg.reg().max(1);
        code[at] = i(0x0F, 0, rt, new >> 16);
        code[at + 1] = i(0x0D, rt, rt, new);
        code[at + 2] = i(0x2B, R_CODE, rt, slot as u32 * 4);
        code[at + 3] = i(0x23, R_ROM, 0, 0);
    }
    // Loop back for another pass, with real work in the delay slot.
    // The branch sits one word after the decrement and its offset counts
    // from the word after the branch.
    let back = code.len() as i32 + 2;
    code.push(i(0x09, R_COUNT, R_COUNT, 0xFFFF));
    code.push(i(0x05, R_COUNT, 0, (-(back) as u32) & 0xFFFF));
    let w = pg.plain();
    code.push(w);
    // The idle jump.
    let spin = CODE + code.len() as u32 * 4;
    code.push(0x02 << 26 | (spin >> 2 & 0x03FF_FFFF));
    code.push(0);
    code
}

fn machine(code: &[u32], seed: u64, jit: bool) -> Ps2System {
    let mut bios = vec![0u8; 4 << 20];
    // The EE spins on `b .` at its reset vector. An idle EE lets the system
    // hand the IOP long batches, which is what makes it run linked chains
    // instead of a step at a time.
    bios[..8].copy_from_slice(&[0xFF, 0xFF, 0x00, 0x10, 0, 0, 0, 0]);
    let mut g = Rng(seed | 1);
    for b in &mut bios[ROM_OFFSET - 0x400..ROM_OFFSET + 0x400] {
        *b = g.next() as u8;
    }
    let mut s = Ps2System::new_with(bios, false).unwrap();
    s.set_iop_jit(jit).unwrap();
    for n in 1..21 {
        s.iop.gpr[n] = g.value();
    }
    for n in 29..32 {
        s.iop.gpr[n] = g.value();
    }
    s.iop.gpr[R_CODE as usize] = CODE;
    s.iop.gpr[R_COUNT as usize] = PASSES;
    s.iop.gpr[R_PAGE as usize] = PAGE;
    s.iop.gpr[R_MIRROR as usize] = MIRROR;
    s.iop.gpr[R_ROM as usize] = ROM;
    s.iop.gpr[R_KUSEG as usize] = KUSEG;
    s.iop.gpr[R_DATA as usize] = DATA;
    s.iop.hi = g.value();
    s.iop.lo = g.value();
    for at in [0x2_0000usize, 0x3_0000, 0x1E00] {
        for b in &mut s.bus.iop_ram[at - 0x400..at + 0x400] {
            *b = g.next() as u8;
        }
    }
    let at = (CODE & 0x1F_FFFF) as usize;
    for (n, w) in code.iter().enumerate() {
        s.bus.iop_ram[at + n * 4..at + n * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    s.iop.pc = CODE;
    s.iop.next_pc = CODE + 4;
    s
}

/// Run `code` both ways and compare at the idle jump. Returns how many
/// blocks the recompiler dropped because their code was written.
fn agree(code: &[u32], seed: u64) -> u64 {
    let spin = CODE + (code.len() as u32 - 2) * 4;
    let (mut a, mut b) = (machine(code, seed, true), machine(code, seed, false));
    // Far more cycles than the passes need; the idle jump stops both.
    a.run(40_000);
    b.run(40_000);
    let list = || {
        code.iter()
            .enumerate()
            .map(|(n, w)| format!("{:08x}: {w:08x}", CODE + n as u32 * 4))
            .collect::<Vec<_>>()
            .join("\n")
    };
    for (name, s) in [("recompiled", &a), ("interpreted", &b)] {
        assert!(
            s.iop.idle && s.iop.pc == spin + 4,
            "seed {seed}: {name} side is at {:#x}, idle {}\n{}",
            s.iop.pc,
            s.iop.idle,
            list()
        );
    }
    assert_eq!(a.iop.gpr, b.iop.gpr, "seed {seed}: registers\n{}", list());
    assert_eq!((a.iop.hi, a.iop.lo), (b.iop.hi, b.iop.lo), "seed {seed}: hi/lo\n{}", list());
    assert_eq!(a.iop.cop0, b.iop.cop0, "seed {seed}: cop0\n{}", list());
    assert_eq!((a.iop.pc, a.iop.next_pc), (b.iop.pc, b.iop.next_pc), "seed {seed}: pc\n{}", list());
    let diff = a.bus.iop_ram.iter().zip(b.bus.iop_ram.iter()).position(|(x, y)| x != y);
    assert!(diff.is_none(), "seed {seed}: IOP RAM differs first at {:#x}\n{}", diff.unwrap_or(0), list());
    assert!(a.iop_jit_stats().0 > 0, "the recompiler never ran");
    assert!(a.iop_jit_enabled() && !b.iop_jit_enabled());
    a.iop_jit_stats().1
}

/// Returns the total of [`agree`]'s block drops.
fn run(mix: Mix, salt: u64) -> u64 {
    (1..=PROGRAMS).map(|seed| agree(&program(seed + salt, mix), seed + salt)).sum()
}

const ALL: Mix = Mix { kinds: [3, 3, 3, 1], pool: 20, branches: true, cop0_writes: true, smc: false };

#[test]
fn register_programs_agree() {
    run(Mix { kinds: [1, 0, 0, 0], branches: false, cop0_writes: false, ..ALL }, 0);
}

#[test]
fn immediate_programs_agree() {
    run(Mix { kinds: [1, 1, 0, 0], branches: false, cop0_writes: false, ..ALL }, 1000);
}

#[test]
fn memory_programs_agree() {
    run(Mix { kinds: [1, 1, 4, 0], branches: false, cop0_writes: true, ..ALL }, 2000);
}

/// Few registers, so a load is often read, overwritten or merged by the
/// very next instruction, across branches and their delay slots too.
#[test]
fn load_delay_programs_agree() {
    run(Mix { kinds: [2, 2, 5, 1], pool: 3, ..ALL }, 3000);
}

#[test]
fn branching_programs_agree() {
    run(ALL, 4000);
}

/// Programs that rewrite their own instructions between passes.
#[test]
fn self_modifying_programs_agree() {
    let dropped = run(Mix { smc: true, pool: 6, ..ALL }, 5000);
    assert!(dropped > 0, "no program invalidated a block, so the rewrite was never tested");
}

/// jal and jr through a loop: linked blocks, link registers and re-entry.
#[test]
fn a_loop_of_calls_agrees() {
    let f = CODE + 0x100;
    let mut code = vec![
        i(0x09, 0, 16, 200),                   // s0 = 200
        0x03 << 26 | (f >> 2 & 0x03FF_FFFF),   // loop: jal f
        i(0x09, 16, 16, 0xFFFF),               //   s0 -= 1
        i(0x05, 16, 0, 0xFFFD),                // bne s0, zero, loop
        r(0, 17, 16, 17, 0, 0x21),             //   s1 += s0
        i(0x04, 0, 0, 0x100 / 4 + 3 - 6),      // b past f
        0,
    ];
    code.resize(0x40, 0);
    code.extend([i(0x2B, R_DATA, 17, 0), r(0, 31, 0, 0, 0, 0x08), i(0x23, R_DATA, 18, 0)]);
    let spin = CODE + code.len() as u32 * 4;
    code.extend([0x02 << 26 | (spin >> 2 & 0x03FF_FFFF), 0]);
    agree(&code, 7);
}
