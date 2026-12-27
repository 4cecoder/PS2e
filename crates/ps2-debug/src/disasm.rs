//! Compact disassembler for the EE (R5900) and IOP (R3000A) instruction sets.
//!
//! Covers MIPS III, the R5900's MMI group, COP0, COP1 and the COP2 macro
//! (VU0) instructions. Output follows binutils' mnemonics and operand
//! order so it can be diffed against `mips-linux-gnu-objdump`. Anything
//! unrecognised prints as `.word 0x...`.

use crate::Target;
use crate::registers::ABI_NAMES;

/// One decoded instruction: its text, with branch/jump targets as absolute
/// addresses the caller may want to name.
pub struct Insn {
    pub text: String,
    /// Absolute target of a branch or direct jump.
    pub target: Option<u32>,
}

const COP0_NAMES: [&str; 32] = [
    "c0_index", "c0_random", "c0_entrylo0", "c0_entrylo1", "c0_context", "c0_pagemask", "c0_wired",
    "$7", "c0_badvaddr", "c0_count", "c0_entryhi", "c0_compare", "c0_sr", "c0_cause", "c0_epc",
    "c0_prid", "c0_config", "$17", "$18", "$19", "$20", "$21", "$22", "c0_badpaddr", "c0_debug",
    "c0_perf", "$26", "$27", "c0_taglo", "c0_taghi", "c0_errorepc", "$31",
];

fn r(n: u32) -> &'static str {
    ABI_NAMES[(n & 31) as usize]
}

/// SPECIAL (opcode 0) by funct: name and operand format.
fn special(f: u32) -> Option<(&'static str, &'static str)> {
    Some(match f {
        0 => ("sll", "d,t,a"),
        2 => ("srl", "d,t,a"),
        3 => ("sra", "d,t,a"),
        4 => ("sllv", "d,t,s"),
        6 => ("srlv", "d,t,s"),
        7 => ("srav", "d,t,s"),
        8 => ("jr", "s"),
        10 => ("movz", "d,s,t"),
        11 => ("movn", "d,s,t"),
        12 => ("syscall", ""),
        13 => ("break", ""),
        15 => ("sync", ""),
        16 => ("mfhi", "d"),
        17 => ("mthi", "s"),
        18 => ("mflo", "d"),
        19 => ("mtlo", "s"),
        20 => ("dsllv", "d,t,s"),
        22 => ("dsrlv", "d,t,s"),
        23 => ("dsrav", "d,t,s"),
        24 => ("mult", "d,s,t"),
        25 => ("multu", "d,s,t"),
        26 => ("div", "s,t"),
        27 => ("divu", "s,t"),
        32 => ("add", "d,s,t"),
        33 => ("addu", "d,s,t"),
        34 => ("sub", "d,s,t"),
        35 => ("subu", "d,s,t"),
        36 => ("and", "d,s,t"),
        37 => ("or", "d,s,t"),
        38 => ("xor", "d,s,t"),
        39 => ("nor", "d,s,t"),
        40 => ("mfsa", "d"),
        41 => ("mtsa", "s"),
        42 => ("slt", "d,s,t"),
        43 => ("sltu", "d,s,t"),
        44 => ("dadd", "d,s,t"),
        45 => ("daddu", "d,s,t"),
        46 => ("dsub", "d,s,t"),
        47 => ("dsubu", "d,s,t"),
        48 => ("tge", "s,t,c"),
        49 => ("tgeu", "s,t,c"),
        50 => ("tlt", "s,t,c"),
        51 => ("tltu", "s,t,c"),
        52 => ("teq", "s,t,c"),
        54 => ("tne", "s,t,c"),
        56 => ("dsll", "d,t,a"),
        58 => ("dsrl", "d,t,a"),
        59 => ("dsra", "d,t,a"),
        60 => ("dsll32", "d,t,a"),
        62 => ("dsrl32", "d,t,a"),
        63 => ("dsra32", "d,t,a"),
        _ => return None,
    })
}

/// Opcodes with an I-type or memory operand shape.
fn itype(op: u32) -> Option<(&'static str, &'static str)> {
    Some(match op {
        4 => ("beq", "s,t,b"),
        5 => ("bne", "s,t,b"),
        6 => ("blez", "s,b"),
        7 => ("bgtz", "s,b"),
        8 => ("addi", "t,s,i"),
        9 => ("addiu", "t,s,i"),
        10 => ("slti", "t,s,i"),
        11 => ("sltiu", "t,s,i"),
        12 => ("andi", "t,s,u"),
        13 => ("ori", "t,s,u"),
        14 => ("xori", "t,s,u"),
        15 => ("lui", "t,u"),
        20 => ("beql", "s,t,b"),
        21 => ("bnel", "s,t,b"),
        22 => ("blezl", "s,b"),
        23 => ("bgtzl", "s,b"),
        24 => ("daddi", "t,s,i"),
        25 => ("daddiu", "t,s,i"),
        26 => ("ldl", "t,m"),
        27 => ("ldr", "t,m"),
        30 => ("lq", "t,m"),
        31 => ("sq", "t,m"),
        32 => ("lb", "t,m"),
        33 => ("lh", "t,m"),
        34 => ("lwl", "t,m"),
        35 => ("lw", "t,m"),
        36 => ("lbu", "t,m"),
        37 => ("lhu", "t,m"),
        38 => ("lwr", "t,m"),
        39 => ("lwu", "t,m"),
        40 => ("sb", "t,m"),
        41 => ("sh", "t,m"),
        42 => ("swl", "t,m"),
        43 => ("sw", "t,m"),
        44 => ("sdl", "t,m"),
        45 => ("sdr", "t,m"),
        46 => ("swr", "t,m"),
        47 => ("cache", "k,m"),
        49 => ("lwc1", "z,m"),
        51 => ("pref", "k,m"),
        54 => ("lqc2", "V,m"),
        55 => ("ld", "t,m"),
        57 => ("swc1", "z,m"),
        62 => ("sqc2", "V,m"),
        63 => ("sd", "t,m"),
        _ => return None,
    })
}

fn regimm(rt: u32) -> Option<(&'static str, &'static str)> {
    Some(match rt {
        0 => ("bltz", "s,b"),
        1 => ("bgez", "s,b"),
        2 => ("bltzl", "s,b"),
        3 => ("bgezl", "s,b"),
        8 => ("tgei", "s,i"),
        9 => ("tgeiu", "s,i"),
        10 => ("tlti", "s,i"),
        11 => ("tltiu", "s,i"),
        12 => ("teqi", "s,i"),
        14 => ("tnei", "s,i"),
        16 => ("bltzal", "s,b"),
        17 => ("bgezal", "s,b"),
        18 => ("bltzall", "s,b"),
        19 => ("bgezall", "s,b"),
        24 => ("mtsab", "s,i"),
        25 => ("mtsah", "s,i"),
        _ => return None,
    })
}

/// MMI (opcode 28) by funct, for the entries that are not a sub-table.
fn mmi(f: u32) -> Option<(&'static str, &'static str)> {
    Some(match f {
        0 => ("madd", "d,s,t"),
        1 => ("maddu", "d,s,t"),
        4 => ("plzcw", "d,s"),
        16 => ("mfhi1", "d"),
        17 => ("mthi1", "s"),
        18 => ("mflo1", "d"),
        19 => ("mtlo1", "s"),
        24 => ("mult1", "d,s,t"),
        25 => ("multu1", "d,s,t"),
        26 => ("div1", "s,t"),
        27 => ("divu1", "s,t"),
        32 => ("madd1", "d,s,t"),
        33 => ("maddu1", "d,s,t"),
        52 => ("psllh", "d,t,a"),
        54 => ("psrlh", "d,t,a"),
        55 => ("psrah", "d,t,a"),
        60 => ("psllw", "d,t,a"),
        62 => ("psrlw", "d,t,a"),
        63 => ("psraw", "d,t,a"),
        _ => return None,
    })
}

/// MMI0..MMI3 sub-tables, indexed by sa. `None` entries are reserved.
const MMI0: [&str; 32] = [
    "paddw", "psubw", "pcgtw", "pmaxw", "paddh", "psubh", "pcgth", "pmaxh", "paddb", "psubb",
    "pcgtb", "", "", "", "", "", "paddsw", "psubsw", "pextlw", "ppacw", "paddsh", "psubsh",
    "pextlh", "ppach", "paddsb", "psubsb", "pextlb", "ppacb", "", "", "pext5", "ppac5",
];
const MMI1: [&str; 32] = [
    "", "pabsw", "pceqw", "pminw", "padsbh", "pabsh", "pceqh", "pminh", "", "", "pceqb", "", "",
    "", "", "", "padduw", "psubuw", "pextuw", "", "padduh", "psubuh", "pextuh", "", "paddub",
    "psubub", "pextub", "qfsrv", "", "", "", "",
];
const MMI2: [&str; 32] = [
    "pmaddw", "", "psllvw", "psrlvw", "pmsubw", "", "", "", "pmfhi", "pmflo", "pinth", "",
    "pmultw", "pdivw", "pcpyld", "", "pmaddh", "phmadh", "pand", "pxor", "pmsubh", "phmsbh", "",
    "", "", "", "pexeh", "prevh", "pmulth", "pdivbw", "pexew", "prot3w",
];
const MMI3: [&str; 32] = [
    "pmadduw", "", "", "psravw", "", "", "", "", "pmthi", "pmtlo", "pinteh", "", "pmultuw",
    "pdivuw", "pcpyud", "", "", "", "por", "pnor", "", "", "", "", "", "", "pexch", "pcpyh", "",
    "", "pexcw", "",
];

/// Operand format of an MMI sub-table op, by name.
fn mmi_fmt(name: &str) -> &'static str {
    match name {
        "psllvw" | "psrlvw" | "psravw" => "d,t,s",
        "pabsw" | "pabsh" | "pext5" | "ppac5" | "pexeh" | "prevh" | "pexew" | "prot3w" | "pexch"
        | "pcpyh" | "pexcw" => "d,t",
        "pmfhi" | "pmflo" => "d",
        "pmthi" | "pmtlo" => "s",
        "pdivw" | "pdivbw" | "pdivuw" => "s,t",
        _ => "d,s,t",
    }
}

/// COP1 single-precision ops (rs = 16) by funct.
fn fpu_s(f: u32) -> Option<(&'static str, &'static str)> {
    Some(match f {
        0 => ("add.s", "x,y,z"),
        1 => ("sub.s", "x,y,z"),
        2 => ("mul.s", "x,y,z"),
        3 => ("div.s", "x,y,z"),
        4 => ("sqrt.s", "x,z"),
        5 => ("abs.s", "x,y"),
        6 => ("mov.s", "x,y"),
        7 => ("neg.s", "x,y"),
        22 => ("rsqrt.s", "x,y,z"),
        24 => ("adda.s", "y,z"),
        25 => ("suba.s", "y,z"),
        26 => ("mula.s", "y,z"),
        28 => ("madd.s", "x,y,z"),
        29 => ("msub.s", "x,y,z"),
        30 => ("madda.s", "y,z"),
        31 => ("msuba.s", "y,z"),
        36 => ("cvt.w.s", "x,y"),
        40 => ("max.s", "x,y,z"),
        41 => ("min.s", "x,y,z"),
        48 => ("c.f.s", "y,z"),
        50 => ("c.eq.s", "y,z"),
        52 => ("c.lt.s", "y,z"),
        54 => ("c.le.s", "y,z"),
        _ => return None,
    })
}

fn vu_dest(d: u32) -> String {
    ['x', 'y', 'z', 'w']
        .iter()
        .enumerate()
        .filter(|(i, _)| d & (8 >> i) != 0)
        .map(|(_, c)| *c)
        .collect()
}

/// VU0 macro instruction (COP2 with bit 25 set).
fn vu_macro(w: u32) -> Option<String> {
    let (dest, ft, fs, fd, f) = ((w >> 21) & 15, (w >> 16) & 31, (w >> 11) & 31, (w >> 6) & 31, w & 63);
    let d = vu_dest(dest);
    let bc = |n: u32| ['x', 'y', 'z', 'w'][(n & 3) as usize];
    let vf = |n: u32| format!("$vf{n}{d}");
    let acc = format!("$ACC{d}");
    let fsf = ['x', 'y', 'z', 'w'][((w >> 21) & 3) as usize];
    let ftf = ['x', 'y', 'z', 'w'][((w >> 23) & 3) as usize];
    let three = |name: &str, last: String| format!("{name}.{d} {},{},{last}", vf(fd), vf(fs));
    Some(match f {
        0..=27 => {
            let base = ["vadd", "vsub", "vmadd", "vmsub", "vmax", "vmini", "vmul"][(f / 4) as usize];
            three(&format!("{base}{}", bc(f)), format!("$vf{ft}{}", bc(f)))
        }
        28 => three("vmulq", "$Q".into()),
        29 => three("vmaxi", "$I".into()),
        30 => three("vmuli", "$I".into()),
        31 => three("vminii", "$I".into()),
        32 => three("vaddq", "$Q".into()),
        33 => three("vmaddq", "$Q".into()),
        34 => three("vaddi", "$I".into()),
        35 => three("vmaddi", "$I".into()),
        36 => three("vsubq", "$Q".into()),
        37 => three("vmsubq", "$Q".into()),
        38 => three("vsubi", "$I".into()),
        39 => three("vmsubi", "$I".into()),
        40 => three("vadd", vf(ft)),
        41 => three("vmadd", vf(ft)),
        42 => three("vmul", vf(ft)),
        43 => three("vmax", vf(ft)),
        44 => three("vsub", vf(ft)),
        45 => three("vmsub", vf(ft)),
        46 => three("vopmsub", vf(ft)),
        47 => three("vmini", vf(ft)),
        48 => format!("viadd $vi{fd},$vi{fs},$vi{ft}"),
        49 => format!("visub $vi{fd},$vi{fs},$vi{ft}"),
        50 => format!("viaddi $vi{ft},$vi{fs},{}", ((fd as i32) << 27) >> 27),
        52 => format!("viand $vi{fd},$vi{fs},$vi{ft}"),
        53 => format!("vior $vi{fd},$vi{fs},$vi{ft}"),
        56 => format!("vcallms {:#x}", ((w >> 6) & 0x7fff) << 3),
        57 => "vcallmsr $CMSAR0".to_string(),
        60..=63 => {
            let idx = (f & 3) | (fd << 2);
            let acc3 = |name: &str, last: String| format!("{name}.{d} {acc},{},{last}", vf(fs));
            let bcn = |name: &str, i: u32| acc3(&format!("{name}{}", bc(i)), format!("$vf{ft}{}", bc(i)));
            match idx {
                0..=3 => bcn("vadda", idx),
                4..=7 => bcn("vsuba", idx),
                8..=11 => bcn("vmadda", idx),
                12..=15 => bcn("vmsuba", idx),
                16..=19 => {
                    format!("vitof{}.{d} {},{}", [0, 4, 12, 15][(idx & 3) as usize], vf(ft), vf(fs))
                }
                20..=23 => {
                    format!("vftoi{}.{d} {},{}", [0, 4, 12, 15][(idx & 3) as usize], vf(ft), vf(fs))
                }
                24..=27 => bcn("vmula", idx),
                28 => acc3("vmulaq", "$Q".into()),
                29 => format!("vabs.{d} {},{}", vf(ft), vf(fs)),
                30 => acc3("vmulai", "$I".into()),
                31 => format!("vclipw.{d} {},$vf{ft}w", vf(fs)),
                32 => acc3("vaddaq", "$Q".into()),
                33 => acc3("vmaddaq", "$Q".into()),
                34 => acc3("vaddai", "$I".into()),
                35 => acc3("vmaddai", "$I".into()),
                36 => acc3("vsubaq", "$Q".into()),
                37 => acc3("vmsubaq", "$Q".into()),
                38 => acc3("vsubai", "$I".into()),
                39 => acc3("vmsubai", "$I".into()),
                40 => acc3("vadda", vf(ft)),
                41 => acc3("vmadda", vf(ft)),
                42 => acc3("vmula", vf(ft)),
                44 => acc3("vsuba", vf(ft)),
                45 => acc3("vmsuba", vf(ft)),
                46 => acc3("vopmula", vf(ft)),
                47 => "vnop".to_string(),
                48 => format!("vmove.{d} {},{}", vf(ft), vf(fs)),
                49 => format!("vmr32.{d} {},{}", vf(ft), vf(fs)),
                52 => format!("vlqi.{d} {},($vi{fs}++)", vf(ft)),
                53 => format!("vsqi.{d} {},($vi{ft}++)", vf(fs)),
                54 => format!("vlqd.{d} {},(--$vi{fs})", vf(ft)),
                55 => format!("vsqd.{d} {},(--$vi{ft})", vf(fs)),
                56 => format!("vdiv $Q,$vf{fs}{fsf},$vf{ft}{ftf}"),
                57 => format!("vsqrt $Q,$vf{ft}{ftf}"),
                58 => format!("vrsqrt $Q,$vf{fs}{fsf},$vf{ft}{ftf}"),
                59 => "vwaitq".to_string(),
                60 => format!("vmtir $vi{ft},$vf{fs}{fsf}"),
                61 => format!("vmfir.{d} {},$vi{fs}", vf(ft)),
                62 => format!("vilwr.{d} $vi{ft},($vi{fs})"),
                63 => format!("viswr.{d} $vi{ft},($vi{fs})"),
                64 => format!("vrnext.{d} {},$R", vf(ft)),
                65 => format!("vrget.{d} {},$R", vf(ft)),
                66 => format!("vrinit $R,$vf{fs}{fsf}"),
                67 => format!("vrxor $R,$vf{fs}{fsf}"),
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// Render an operand format against the instruction word.
fn render(fmt: &str, w: u32, pc: u32) -> (String, Option<u32>) {
    let (rs, rt, rd) = ((w >> 21) & 31, (w >> 16) & 31, (w >> 11) & 31);
    let sa = (w >> 6) & 31;
    let simm = w as u16 as i16;
    let mut target = None;
    let mut out = String::new();
    for ch in fmt.chars() {
        match ch {
            'd' => out.push_str(r(rd)),
            's' => out.push_str(r(rs)),
            't' => out.push_str(r(rt)),
            'a' => out.push_str(&format!("{sa:#x}")),
            'i' => out.push_str(&simm.to_string()),
            'u' => out.push_str(&format!("{:#x}", w & 0xffff)),
            'm' => out.push_str(&format!("{simm}({})", r(rs))),
            'k' => out.push_str(&format!("{rt:#x}")),
            'c' => out.push_str(&format!("{:#x}", (w >> 6) & 0x3ff)),
            'b' => {
                let t = pc.wrapping_add(4).wrapping_add(((simm as i32) << 2) as u32);
                target = Some(t);
                out.push_str(&format!("{t:#x}"));
            }
            'x' => out.push_str(&format!("$f{sa}")),
            'y' => out.push_str(&format!("$f{rd}")),
            'z' => out.push_str(&format!("$f{rt}")),
            'V' => out.push_str(&format!("$vf{rt}")),
            c => out.push(c),
        }
    }
    (out, target)
}

fn word(w: u32) -> Insn {
    Insn { text: format!(".word {w:#010x}"), target: None }
}

fn plain(text: String) -> Insn {
    Insn { text, target: None }
}

fn with(name: &str, fmt: &str, w: u32, pc: u32) -> Insn {
    let (ops, target) = render(fmt, w, pc);
    Insn { text: if ops.is_empty() { name.to_string() } else { format!("{name} {ops}") }, target }
}

/// Decode one instruction word at `pc`.
pub fn disasm(w: u32, pc: u32, core: Target) -> Insn {
    let ee = core == Target::Ee;
    let (op, rs, rt, rd, f) = (w >> 26, (w >> 21) & 31, (w >> 16) & 31, (w >> 11) & 31, w & 63);
    if w == 0 {
        return plain("nop".into());
    }
    match op {
        0 => {
            if f == 9 {
                return plain(if rd == 31 { format!("jalr {}", r(rs)) } else { format!("jalr {},{}", r(rd), r(rs)) });
            }
            let Some((name, fmt)) = special(f) else { return word(w) };
            if !ee && !matches!(f, 0 | 2..=4 | 6..=9 | 12 | 13 | 16..=19 | 24..=27 | 32..=39 | 42 | 43) {
                return word(w);
            }
            // The R5900 multiplies write rd as well; with rd = zero they
            // are the classic two-operand forms.
            let fmt = if matches!(f, 24 | 25) && (rd == 0 || !ee) { "s,t" } else { fmt };
            let fmt = if fmt.ends_with(",c") && (w >> 6) & 0x3ff == 0 { "s,t" } else { fmt };
            if f == 12 || f == 13 {
                let (c1, c2) = ((w >> 16) & 0x3ff, (w >> 6) & 0x3ff);
                return plain(match (f, c1, c2) {
                    (12, _, _) if w >> 6 & 0xfffff != 0 => format!("syscall {:#x}", w >> 6 & 0xfffff),
                    (13, _, c2) if c2 != 0 => format!("break {c1:#x},{c2:#x}"),
                    (13, c1, _) if c1 != 0 => format!("break {c1:#x}"),
                    _ => name.to_string(),
                });
            }
            match (f, rt, rs) {
                (33 | 45 | 37, 0, _) => return plain(format!("move {},{}", r(rd), r(rs))),
                (35, _, 0) => return plain(format!("negu {},{}", r(rd), r(rt))),
                (39, 0, _) => return plain(format!("not {},{}", r(rd), r(rs))),
                _ => {}
            }
            with(name, fmt, w, pc)
        }
        1 => match regimm(rt) {
            Some((_, _)) if !ee && rt >= 8 && !matches!(rt, 16 | 17) => word(w),
            Some((_, _)) if !ee && matches!(rt, 2 | 3 | 18 | 19) => word(w),
            Some(("bgezal", _)) if rs == 0 => {
                let (t, tg) = render("b", w, pc);
                Insn { text: format!("bal {t}"), target: tg }
            }
            Some((name, fmt)) => with(name, fmt, w, pc),
            None => word(w),
        },
        2 | 3 => {
            let t = (pc.wrapping_add(4) & 0xF000_0000) | ((w & 0x03FF_FFFF) << 2);
            Insn { text: format!("{} {t:#x}", if op == 2 { "j" } else { "jal" }), target: Some(t) }
        }
        4 if rs == 0 && rt == 0 => {
            let (t, tg) = render("b", w, pc);
            Insn { text: format!("b {t}"), target: tg }
        }
        4 | 5 | 20 | 21 if rt == 0 => {
            let (t, tg) = render("b", w, pc);
            Insn { text: format!("{} {},{t}", match op { 4 => "beqz", 5 => "bnez", 20 => "beqzl", _ => "bnezl" }, r(rs)), target: tg }
        }
        9 if rs == 0 => plain(format!("li {},{}", r(rt), w as u16 as i16)),
        13 if rs == 0 => plain(format!("li {},{:#x}", r(rt), w & 0xffff)),
        16 => cop0(w, pc, ee),
        17 if ee => cop1(w, pc),
        18 => cop2(w, pc, ee),
        28 if ee => mmi_insn(w, pc),
        50 | 58 if !ee => with(if op == 50 { "lwc2" } else { "swc2" }, "k,m", w, pc),
        _ => match itype(op) {
            Some(_) if !ee && matches!(op, 20..=27 | 30 | 31 | 39 | 47 | 49 | 51 | 54 | 55 | 57 | 62 | 63) => word(w),
            Some((name, fmt)) => with(name, fmt, w, pc),
            None => word(w),
        },
    }
}

fn cop0(w: u32, pc: u32, ee: bool) -> Insn {
    let (rs, rt, rd, f) = ((w >> 21) & 31, (w >> 16) & 31, (w >> 11) & 31, w & 63);
    let creg = |n: u32| if ee { COP0_NAMES[n as usize].to_string() } else { format!("${n}") };
    match rs {
        0 => plain(format!("mfc0 {},{}", r(rt), creg(rd))),
        4 => plain(format!("mtc0 {},{}", r(rt), creg(rd))),
        8 => {
            let name = ["bc0f", "bc0t", "bc0fl", "bc0tl"].get(rt as usize).copied();
            match name {
                Some(n) => with(n, "b", w, pc),
                None => word(w),
            }
        }
        16.. if ee => match f {
            1 => plain("tlbr".into()),
            2 => plain("tlbwi".into()),
            6 => plain("tlbwr".into()),
            8 => plain("tlbp".into()),
            24 => plain("eret".into()),
            56 => plain("ei".into()),
            57 => plain("di".into()),
            _ => word(w),
        },
        16.. => match f {
            1 => plain("tlbr".into()),
            2 => plain("tlbwi".into()),
            6 => plain("tlbwr".into()),
            8 => plain("tlbp".into()),
            16 => plain("rfe".into()),
            _ => word(w),
        },
        _ => word(w),
    }
}

fn cop1(w: u32, pc: u32) -> Insn {
    let (rs, rt, f) = ((w >> 21) & 31, (w >> 16) & 31, w & 63);
    match rs {
        0 => with("mfc1", "t,y", w, pc),
        2 => with("cfc1", "t,y", w, pc),
        4 => with("mtc1", "t,y", w, pc),
        6 => with("ctc1", "t,y", w, pc),
        8 => match ["bc1f", "bc1t", "bc1fl", "bc1tl"].get(rt as usize) {
            Some(n) => with(n, "b", w, pc),
            None => word(w),
        },
        16 => match fpu_s(f) {
            Some((n, fmt)) => with(n, fmt, w, pc),
            None => word(w),
        },
        20 if f == 32 => with("cvt.s.w", "x,y", w, pc),
        _ => word(w),
    }
}

fn cop2(w: u32, pc: u32, ee: bool) -> Insn {
    let (rs, rt, f) = ((w >> 21) & 31, (w >> 16) & 31, w & 63);
    if !ee {
        // The IOP's COP2 is the GTE; its command set is not decoded.
        return match rs {
            0 => with("mfc2", "t,y", w, pc),
            2 => with("cfc2", "t,y", w, pc),
            4 => with("mtc2", "t,y", w, pc),
            6 => with("ctc2", "t,y", w, pc),
            _ => plain(format!("cop2 {:#x}", w & 0x01FF_FFFF)),
        };
    }
    let _ = f;
    match rs {
        1 => plain(format!("qmfc2 {},$vf{}", r(rt), (w >> 11) & 31)),
        2 => plain(format!("cfc2 {},$vi{}", r(rt), (w >> 11) & 31)),
        5 => plain(format!("qmtc2 {},$vf{}", r(rt), (w >> 11) & 31)),
        6 => plain(format!("ctc2 {},$vi{}", r(rt), (w >> 11) & 31)),
        8 => match ["bc2f", "bc2t", "bc2fl", "bc2tl"].get(rt as usize) {
            Some(n) => with(n, "b", w, pc),
            None => word(w),
        },
        16..=31 => match vu_macro(w) {
            Some(t) => plain(t),
            None => word(w),
        },
        _ => word(w),
    }
}

fn mmi_insn(w: u32, pc: u32) -> Insn {
    let (rs, sa, f) = ((w >> 21) & 31, (w >> 6) & 31, w & 63);
    let sub = match f {
        8 => Some(&MMI0),
        40 => Some(&MMI1),
        9 => Some(&MMI2),
        41 => Some(&MMI3),
        _ => None,
    };
    if let Some(table) = sub {
        let name = table[sa as usize];
        return if name.is_empty() { word(w) } else { with(name, mmi_fmt(name), w, pc) };
    }
    match f {
        48 => {
            let n = ["pmfhl.lw", "pmfhl.uw", "pmfhl.slw", "pmfhl.lh", "pmfhl.sh"].get(sa as usize);
            match n {
                Some(n) => with(n, "d", w, pc),
                None => word(w),
            }
        }
        49 if sa == 0 => with("pmthl.lw", "s", w, pc),
        _ => match mmi(f) {
            Some((n, fmt)) => {
                let _ = rs;
                with(n, fmt, w, pc)
            }
            None => word(w),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ee(w: u32) -> String {
        disasm(w, 0x0010_0000, Target::Ee).text
    }

    #[test]
    fn common_encodings_match_objdump() {
        for (w, want) in [
            (0x27BD_FFF0, "addiu sp,sp,-16"),
            (0x03E0_0008, "jr ra"),
            (0x0000_102D, "move v0,zero"),
            (0x0000_0000, "nop"),
            (0x70A4_1808, "paddw v1,a1,a0"),
            (0x70A4_1889, "psllvw v1,a0,a1"),
            (0x7CA4_0010, "sq a0,16(a1)"),
            (0x78A4_0010, "lq a0,16(a1)"),
            (0xFFBF_0010, "sd ra,16(sp)"),
            (0x3C1D_0100, "lui sp,0x100"),
            (0x0100_F809, "jalr t0"),
            (0x4008_6000, "mfc0 t0,c0_sr"),
            (0x4481_0000, "mtc1 at,$f0"),
            (0x4601_0002, "mul.s $f0,$f0,$f1"),
            (0x4200_0018, "eret"),
            (0x70A4_1018, "mult1 v0,a1,a0"),
            (0x4BE3_1040, "vaddx.xyzw $vf1xyzw,$vf2xyzw,$vf3x"),
        ] {
            assert_eq!(ee(w), want, "{w:#010x}");
        }
    }

    #[test]
    fn branches_and_jumps_carry_absolute_targets() {
        let i = disasm(0x0C00_0008, 0x0010_0000, Target::Ee);
        assert_eq!((i.text.as_str(), i.target), ("jal 0x20", Some(0x20)));
        let i = disasm(0x1480_0003, 0x0010_0000, Target::Ee);
        assert_eq!((i.text.as_str(), i.target), ("bnez a0,0x100010", Some(0x0010_0010)));
    }

    #[test]
    fn unknown_words_print_as_data() {
        assert_eq!(ee(0x7000_0007), ".word 0x70000007");
        assert_eq!(disasm(0x7000_0000 | 0x1810, 0, Target::Iop).text, ".word 0x70001810");
    }

    #[test]
    fn the_iop_has_no_ee_only_instructions() {
        assert_eq!(disasm(0xFFBF_0010, 0, Target::Iop).text, ".word 0xffbf0010");
        assert_eq!(disasm(0xAFBF_0010, 0, Target::Iop).text, "sw ra,16(sp)");
    }

    /// Compare against a corpus of `<hexword> <hexaddr> <objdump text>` lines; set
    /// DISASM_CORPUS to the file. Ignored by default (needs binutils to
    /// build the corpus).
    #[test]
    #[ignore]
    fn objdump_crosscheck() {
        let Ok(path) = std::env::var("DISASM_CORPUS") else { return };
        let mut bad = 0;
        for l in std::fs::read_to_string(path).unwrap().lines() {
            let mut it = l.split_whitespace();
            let (hex, addr) = (it.next().unwrap(), it.next().unwrap());
            let want = it.collect::<Vec<_>>().join(" ");
            // binutils decodes coprocessor-0/3 loads and MIPS16 jumps the
            // R5900 does not have.
            if ["lwc0", "swc0", "jalx", "c3"].iter().any(|n| want.starts_with(n)) {
                continue;
            }
            let w = u32::from_str_radix(hex, 16).unwrap();
            let pc = u32::from_str_radix(addr, 16).unwrap();
            let got = disasm(w, pc, Target::Ee).text;
            if got != want {
                bad += 1;
                println!("{hex}: got '{got}' want '{want}'");
            }
        }
        assert_eq!(bad, 0);
    }
}
