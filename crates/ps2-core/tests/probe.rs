//! Instrumentation probes (`ps2_core::probe`): the function oracle, block
//! coverage and the call trace, run against small synthetic MIPS programs.
//!
//! The programs are assembled by the helpers below and poked into RAM
//! through KSEG0 addresses, so no BIOS or disc is involved.

use ps2_core::Ps2System;
use ps2_core::probe::{Base, CallEvent, MemSpec, Oracle};

const ZERO: u32 = 0;
const V0: u32 = 2;
const V1: u32 = 3;
const A0: u32 = 4;
const A1: u32 = 5;
const A2: u32 = 6;
const S0: u32 = 16;
const SP: u32 = 29;
const RA: u32 = 31;

fn itype(op: u32, rs: u32, rt: u32, imm: i32) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32 & 0xFFFF)
}
fn addiu(rt: u32, rs: u32, imm: i32) -> u32 {
    itype(0x09, rs, rt, imm)
}
fn lui(rt: u32, imm: u32) -> u32 {
    itype(0x0F, 0, rt, imm as i32)
}
fn sw(rt: u32, base: u32, off: i32) -> u32 {
    itype(0x2B, base, rt, off)
}
fn lw(rt: u32, base: u32, off: i32) -> u32 {
    itype(0x23, base, rt, off)
}
fn beq(rs: u32, rt: u32, words: i32) -> u32 {
    itype(0x04, rs, rt, words)
}
fn addu(rd: u32, rs: u32, rt: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | 0x21
}
fn jr(rs: u32) -> u32 {
    (rs << 21) | 0x08
}
fn jalr(rs: u32) -> u32 {
    (rs << 21) | (RA << 11) | 0x09
}
fn jal(target: u32) -> u32 {
    (0x03 << 26) | ((target & 0x0FFF_FFFF) >> 2)
}
fn j(target: u32) -> u32 {
    (0x02 << 26) | ((target & 0x0FFF_FFFF) >> 2)
}
const NOP: u32 = 0;

const F: u32 = 0x8010_0000;
const R: u32 = 0x8010_0200;
const MAIN: u32 = 0x8010_0400;
const BUF: u32 = 0x8020_0000;

fn load(sys: &mut Ps2System, at: u32, words: &[u32]) {
    let phys = (at & 0x1FFF_FFFF) as usize;
    for (i, w) in words.iter().enumerate() {
        sys.bus.ram[phys + i * 4..phys + i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
}

/// `F(a0, a1, a2)`: stores a0+a1 at `*a2`, returns it in v0, and sets v1 in
/// the delay slot of the return so the result must be read after it.
fn install_f(sys: &mut Ps2System) {
    load(
        sys,
        F,
        &[addu(V0, A0, A1), sw(V0, A2, 0), jr(RA), addiu(V1, ZERO, 7)],
    );
}

/// `R(n)`: recursive, returns n.
fn install_r(sys: &mut Ps2System) {
    load(
        sys,
        R,
        &[
            addiu(SP, SP, -16),         // 00
            sw(RA, SP, 0),              // 04
            beq(A0, ZERO, 6),           // 08 -> 24
            addu(V0, ZERO, ZERO),       // 0c
            addiu(A0, A0, -1),          // 10
            jal(R),                     // 14
            NOP,                        // 18
            addiu(V0, V0, 1),           // 1c
            NOP,                        // 20
            lw(RA, SP, 0),              // 24
            addiu(SP, SP, 16),          // 28
            jr(RA),                     // 2c
            NOP,                        // 30
        ],
    );
}

/// Calls F twice with different arguments (a1 is set in the delay slot of
/// the call), R once, then spins.
fn install_main(sys: &mut Ps2System) {
    load(
        sys,
        MAIN,
        &[
            lui(A2, 0x8020),            // 00
            addiu(A0, ZERO, 3),         // 04
            jal(F),                     // 08
            addiu(A1, ZERO, 4),         // 0c
            addiu(A0, A0, 10),          // 10
            jal(F),                     // 14
            addiu(A1, ZERO, 5),         // 18
            addiu(A0, ZERO, 2),         // 1c
            jal(R),                     // 20
            NOP,                        // 24
            addu(S0, V0, ZERO),         // 28
            j(MAIN + 0x2C),             // 2c
            NOP,                        // 30
        ],
    );
}

fn machine() -> Ps2System {
    let mut sys = Ps2System::new_with(vec![0u8; 4 << 20], false).unwrap();
    sys.set_jit(false).ok();
    install_f(&mut sys);
    install_r(&mut sys);
    install_main(&mut sys);
    sys.ee.pc = MAIN;
    sys.ee.next_pc = MAIN + 4;
    // The stack lives in KSEG0 RAM well away from the code.
    sys.ee.gpr[SP as usize][0] = 0xFFFF_FFFF_8030_0000;
    sys
}

#[test]
fn oracle_records_entry_and_return_of_each_call() {
    let mut sys = machine();
    let mut oracle = Oracle::new(F, vec![MemSpec::abs(BUF, 8), MemSpec::reg(A2 as u8, 4, 4)], 100);
    oracle.set_goal(100);
    sys.probe_mut().oracle = Some(oracle);
    sys.run(2000);
    let recs = sys.probe_mut().oracle.as_mut().unwrap().take_done();
    assert_eq!(recs.len(), 2);

    let first = &recs[0];
    assert_eq!(first.idx, 0);
    // a1 was written in the call's delay slot: the entry snapshot is taken
    // when the callee's first instruction is about to run.
    assert_eq!(first.entry.gpr[A0 as usize][0], 3);
    assert_eq!(first.entry.gpr[A1 as usize][0], 4);
    assert_eq!(first.entry.gpr[A2 as usize][0] as u32, BUF);
    assert_eq!(first.entry.gpr[RA as usize][0] as u32, MAIN + 0x10);
    assert_eq!(first.entry.mem[0].data.as_deref(), Some(&[0u8; 8][..]));
    let ret = first.ret.as_ref().expect("returned");
    assert_eq!(ret.gpr[V0 as usize][0], 7);
    // v1 comes from F's return delay slot.
    assert_eq!(ret.gpr[V1 as usize][0], 7);
    assert_eq!(ret.mem[0].data.as_deref(), Some(&[7, 0, 0, 0, 0, 0, 0, 0][..]));
    // The register-relative range follows a2 + 4.
    assert_eq!(ret.mem[1].addr, BUF + 4);
    assert_eq!(ret.mem[1].data.as_deref(), Some(&[0u8; 4][..]));
    assert!(ret.cycle > first.entry.cycle);

    let second = &recs[1];
    assert_eq!(second.idx, 1);
    assert_eq!(second.entry.gpr[A0 as usize][0], 13);
    assert_eq!(second.ret.as_ref().unwrap().gpr[V0 as usize][0], 18);
    // The second call's entry sees what the first left in the buffer.
    assert_eq!(second.entry.mem[0].data.as_deref(), Some(&[7, 0, 0, 0, 0, 0, 0, 0][..]));
}

#[test]
fn oracle_matches_recursive_calls_by_ra_and_sp() {
    let mut sys = machine();
    sys.probe_mut().oracle = Some(Oracle::new(R, vec![], 100));
    sys.run(2000);
    let mut recs = sys.probe_mut().oracle.as_mut().unwrap().take_done();
    assert_eq!(recs.len(), 3);
    // Returns complete innermost first; entry order is recorded in idx.
    let completion: Vec<u64> = recs.iter().map(|r| r.idx).collect();
    assert_eq!(completion, [2, 1, 0]);
    recs.sort_by_key(|r| r.idx);
    for (i, r) in recs.iter().enumerate() {
        assert_eq!(r.depth, i as u32);
        assert_eq!(r.entry.gpr[A0 as usize][0], 2 - i as u64);
        // R(n) returns n.
        assert_eq!(r.ret.as_ref().unwrap().gpr[V0 as usize][0], 2 - i as u64);
    }
    // Recursive entries run one frame deeper each.
    let sps: Vec<u64> = recs.iter().map(|r| r.entry.gpr[SP as usize][0]).collect();
    assert_eq!(sps[0] - sps[1], 16);
    assert_eq!(sps[1] - sps[2], 16);
}

#[test]
fn oracle_stops_the_run_at_its_goal() {
    let mut sys = machine();
    sys.probe_mut().oracle = Some(Oracle::new(F, vec![], 1));
    sys.run(1_000_000);
    assert!(sys.cycles < 100, "run should halt at the first return, ran {}", sys.cycles);
    let recs = sys.probe_mut().oracle.as_mut().unwrap().take_done();
    assert_eq!(recs.len(), 1);
}

#[test]
fn instrumentation_does_not_change_emulation() {
    let observe = |sys: &Ps2System| {
        let ram_hash = sys.bus.ram.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        (sys.cycles, sys.ee.pc, sys.ee.gpr, ram_hash, sys.iop.pc)
    };
    let mut plain = machine();
    plain.run(50_000);
    let want = observe(&plain);

    for which in 0..3 {
        let mut sys = machine();
        match which {
            0 => sys.probe_mut().oracle = Some(Oracle::new(F, vec![MemSpec::abs(BUF, 8)], 1 << 30)),
            1 => sys.probe_mut().cov = Some(Default::default()),
            _ => sys.probe_mut().calls = Some(Default::default()),
        }
        sys.run(50_000);
        assert_eq!(observe(&sys), want, "probe kind {which} changed the machine");
    }
}

#[test]
fn cov_counts_blocks_and_functions() {
    let mut sys = machine();
    sys.probe_mut().cov = Some(Default::default());
    sys.run(2000);
    let cov = sys.probe_mut().cov.as_mut().unwrap();
    cov.finish();
    let f = cov.funcs.get(&F).expect("F is a call target");
    assert_eq!(f.hits, 2);
    assert!(f.first_cycle > 0);
    let r = cov.funcs.get(&R).expect("R is a call target");
    assert_eq!(r.hits, 3);
    // F's body is one block entered twice.
    let b = cov.blocks.get(&F).expect("F's block");
    assert_eq!(b.hits, 2);
    assert_eq!(b.end, F + 0xC);
    // R's recursion enters its head block three times.
    assert_eq!(cov.blocks.get(&R).unwrap().hits, 3);
    // The spin loop at the end of main is hit many times, F's first hit
    // precedes R's.
    assert!(cov.blocks.get(&(MAIN + 0x2C)).unwrap().hits > 10);
    assert!(f.first_cycle < r.first_cycle);
}

#[test]
fn call_trace_records_calls_and_returns_with_arguments() {
    let mut sys = machine();
    sys.probe_mut().calls = Some(Default::default());
    sys.run(2000);
    let events = sys.probe_mut().calls.as_mut().unwrap().take_events();
    let calls: Vec<&CallEvent> = events.iter().filter(|e| matches!(e, CallEvent::Call { .. })).collect();
    // F, F, R, R, R.
    assert_eq!(calls.len(), 5);
    let CallEvent::Call { caller, callee, a, ra, .. } = calls[0] else { unreachable!() };
    assert_eq!((*caller, *callee, *ra), (MAIN + 0x8, F, MAIN + 0x10));
    assert_eq!(a[..2], [3, 4]);
    let rets = events.iter().filter(|e| matches!(e, CallEvent::Ret { .. })).count();
    assert_eq!(rets, 5);
}

#[test]
fn call_trace_filters_by_callee_range_and_caps_events() {
    let mut sys = machine();
    let mut t = ps2_core::probe::CallTrace::default();
    t.callee_range = Some((R, R + 0x40));
    t.cap = 2;
    sys.probe_mut().calls = Some(t);
    sys.run(2000);
    let t = sys.probe_mut().calls.as_mut().unwrap();
    assert!(t.truncated);
    let events = t.take_events();
    assert_eq!(events.len(), 2);
    for e in &events {
        if let CallEvent::Call { callee, .. } = e {
            assert_eq!(*callee, R);
        }
    }
}

#[test]
fn base_is_exposed_for_register_relative_specs() {
    assert!(matches!(MemSpec::reg(4, -8, 16).base, Base::Reg(4)));
    assert!(matches!(MemSpec::abs(0x100, 4).base, Base::Abs));
}

#[test]
fn jalr_calls_are_traced_too() {
    let mut sys = machine();
    // main2: t = F; jalr t; delay slot nop; spin.
    let m2 = 0x8010_0600;
    load(
        &mut sys,
        m2,
        &[lui(8, F >> 16), addiu(8, 8, (F & 0xFFFF) as i32), jalr(8), NOP, j(m2 + 0x10), NOP],
    );
    sys.ee.pc = m2;
    sys.ee.next_pc = m2 + 4;
    sys.probe_mut().calls = Some(Default::default());
    sys.run(500);
    let events = sys.probe_mut().calls.as_mut().unwrap().take_events();
    assert!(matches!(events[0], CallEvent::Call { callee, .. } if callee == F));
}

/// With the recompiler enabled, an armed probe makes the EE interpret, and
/// the records match the interpreter's; once disarmed the recompiler runs
/// again.
#[cfg(all(feature = "jit", target_arch = "x86_64"))]
#[test]
fn armed_probes_fall_back_to_the_interpreter_and_agree() {
    let grab = |jit: bool| {
        let mut sys = machine();
        sys.set_jit(jit).unwrap();
        sys.probe_mut().oracle = Some(Oracle::new(R, vec![MemSpec::abs(BUF, 8)], 100));
        sys.run(2000);
        let jit_blocks = sys.jit_stats().2;
        let mut recs = sys.probe_mut().oracle.as_mut().unwrap().take_done();
        recs.sort_by_key(|r| r.idx);
        let view: Vec<_> = recs
            .iter()
            .map(|r| (r.idx, r.depth, r.entry.gpr, r.ret.as_ref().map(|f| (f.gpr[2], f.gpr[3]))))
            .collect();
        (view, jit_blocks, sys)
    };
    let (interp, _, _) = grab(false);
    let (jit, blocks_while_armed, mut sys) = grab(true);
    assert_eq!(interp.len(), 3);
    // Same arguments and results; only cycle stamps may differ.
    let strip = |v: &Vec<(u64, u32, [[u64; 2]; 32], Option<([u64; 2], [u64; 2])>)>| {
        v.iter().map(|(i, d, g, r)| (*i, *d, g[4], g[29], *r)).collect::<Vec<_>>()
    };
    assert_eq!(strip(&interp), strip(&jit));
    assert_eq!(blocks_while_armed, 0, "the recompiler must not run while a probe is armed");
    sys.probe_mut().oracle = None;
    sys.probe_prune();
    sys.run(2000);
    assert!(sys.jit_stats().2 > 0, "the recompiler runs again once disarmed");
}
