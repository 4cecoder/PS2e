//! Debugger commands for the control port: breakpoints, watchpoints,
//! stepping, and the stop reports `run`/`until`/`press`/`seq` give.
//!
//! The break and watch machinery is `ps2_debug`'s, the same one the gdb stub
//! uses. This module parses commands, drives it from the lockstep run loop
//! and formats what stopped the machine.

use super::*;
use ps2_debug::{backtrace, DmaWrite, Hit, Outcome, Session, Syms, Target, disasm, fold_addr, step_core};

/// Most instructions one `step` command executes.
const STEP_MAX: u64 = 1_000_000;

/// `finish` and `until pc` give up after this much when no `max` is given.
const DEFAULT_MAX: RunLength = RunLength::Vblanks(1);

#[derive(Default)]
pub(super) struct DbgState {
    session: Session,
    syms: Syms,
    /// Why the current command stopped early; taken by the reply builder.
    stop: Option<StopInfo>,
    /// Extra stop condition checked after every step of a command.
    pred: Option<Pred>,
}

impl DbgState {
    /// Execution must go through the checked step loop.
    pub(super) fn engaged(&self) -> bool {
        self.session.active() || self.pred.is_some()
    }

    pub(super) fn stopped(&self) -> bool {
        self.stop.is_some()
    }
}

#[derive(Clone, Copy)]
enum Pred {
    Pc { core: Target, addr: u32 },
    /// Back at `ra` with the stack at or above where the call started.
    Finish { core: Target, ra: u32, sp: u32 },
}

impl Pred {
    fn met(self, sys: &Ps2System) -> bool {
        match self {
            Pred::Pc { core, addr } => fold_addr(core, core_pc(sys, core)) == fold_addr(core, addr),
            Pred::Finish { core, ra, sp } => {
                fold_addr(core, core_pc(sys, core)) == fold_addr(core, ra) && core_sp(sys, core) >= sp
            }
        }
    }

    fn core(self) -> Target {
        match self {
            Pred::Pc { core, .. } | Pred::Finish { core, .. } => core,
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Pred::Pc { .. } => "until-pc",
            Pred::Finish { .. } => "finish",
        }
    }
}

fn core_pc(sys: &Ps2System, t: Target) -> u32 {
    match t {
        Target::Ee => sys.ee.pc,
        Target::Iop => sys.iop.pc,
    }
}

fn core_ra(sys: &Ps2System, t: Target) -> u32 {
    match t {
        Target::Ee => sys.ee.gpr[31][0] as u32,
        Target::Iop => sys.iop.gpr[31],
    }
}

fn core_sp(sys: &Ps2System, t: Target) -> u32 {
    match t {
        Target::Ee => sys.ee.gpr[29][0] as u32,
        Target::Iop => sys.iop.gpr[29],
    }
}

struct WatchDesc {
    /// The registered address, and the first byte that changed.
    addr: u32,
    at: u32,
    old: String,
    new: String,
    /// The writing instruction, when a core rather than a DMA engine wrote.
    writer_pc: Option<u32>,
    dma: Vec<DmaWrite>,
}

struct StopInfo {
    reason: &'static str,
    core: Target,
    pc: u32,
    ra: u32,
    cycle: u64,
    steps: Option<u64>,
    watch: Option<WatchDesc>,
}

/// Little-endian value of up to the first 8 bytes.
fn value_hex(bytes: &[u8]) -> String {
    let v = bytes.iter().take(8).enumerate().fold(0u64, |a, (i, b)| a | u64::from(*b) << (8 * i));
    format!("{v:#x}")
}

fn make_stop(sys: &Ps2System, reason: &'static str, core: Target, watch: Option<WatchDesc>) -> StopInfo {
    StopInfo {
        reason,
        core,
        pc: core_pc(sys, core),
        ra: core_ra(sys, core),
        cycle: sys.cycles,
        steps: None,
        watch,
    }
}

fn stop_from_hit(sys: &Ps2System, hit: Hit) -> StopInfo {
    match hit {
        Hit::Break { target } => make_stop(sys, "break", target, None),
        Hit::Watch { target, hit, pc_before } => {
            let n = (hit.len as usize).min(8);
            let desc = WatchDesc {
                addr: hit.addr,
                at: hit.changed_at(),
                old: value_hex(&hit.old[..n]),
                new: value_hex(&hit.new[..n]),
                writer_pc: hit.dma.is_empty().then_some(pc_before),
                dma: hit.dma,
            };
            make_stop(sys, "watch", target, Some(desc))
        }
    }
}

fn core_name(t: Target) -> &'static str {
    t.name()
}

/// `0x00100010` or `0x00100010(main+0x10)`.
fn fmt_addr(syms: &Syms, a: u32) -> String {
    match syms.describe(a) {
        Some(d) => format!("{a:#010x}({d})"),
        None => format!("{a:#010x}"),
    }
}

fn jstr(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Single-line JSON object under construction.
struct Obj(Vec<String>);

impl Obj {
    fn new() -> Self {
        Obj(Vec::new())
    }
    fn raw(mut self, k: &str, v: impl std::fmt::Display) -> Self {
        self.0.push(format!("{}:{v}", jstr(k)));
        self
    }
    fn s(self, k: &str, v: &str) -> Self {
        self.raw(k, jstr(v))
    }
    fn addr(self, k: &str, syms: &Syms, a: u32) -> Self {
        let o = self.s(k, &format!("{a:#010x}"));
        match syms.describe(a) {
            Some(d) => o.s(&format!("{k}_sym"), &d),
            None => o,
        }
    }
    fn done(self) -> String {
        format!("{{{}}}", self.0.join(","))
    }
}

impl StopInfo {
    fn text(&self, syms: &Syms) -> String {
        let head = if self.reason == "limit" { "limit" } else { "stopped" };
        let mut o = format!(
            "{head} reason={} core={} pc={} ra={}",
            self.reason,
            core_name(self.core),
            fmt_addr(syms, self.pc),
            fmt_addr(syms, self.ra)
        );
        if let Some(n) = self.steps {
            o.push_str(&format!(" steps={n}"));
        }
        if let Some(w) = &self.watch {
            o.push_str(&format!(" addr={:#010x}", w.addr));
            if w.at != w.addr {
                o.push_str(&format!(" at={:#010x}", w.at));
            }
            o.push_str(&format!(" old={} new={}", w.old, w.new));
            if let Some(p) = w.writer_pc {
                o.push_str(&format!(" writer_pc={}", fmt_addr(syms, p)));
            }
            if !w.dma.is_empty() {
                let list: Vec<String> = w
                    .dma
                    .iter()
                    .map(|d| format!("{}(dest={:#x},size={:#x})", d.channel.replace(' ', "_"), d.start, d.bytes))
                    .collect();
                o.push_str(&format!(" dma={}", list.join(",")));
            }
        }
        o.push_str(&format!(" cycle={}", self.cycle));
        o
    }

    fn json(&self, syms: &Syms, cmd: &str, reply: &str) -> String {
        let mut o = Obj::new()
            .raw("stopped", self.reason != "limit")
            .s("cmd", cmd)
            .s("reason", self.reason)
            .s("core", core_name(self.core))
            .addr("pc", syms, self.pc)
            .addr("ra", syms, self.ra);
        if let Some(n) = self.steps {
            o = o.raw("steps", n);
        }
        if let Some(w) = &self.watch {
            o = o.addr("addr", syms, w.addr).s("at", &format!("{:#010x}", w.at)).s("old", &w.old).s("new", &w.new);
            if let Some(p) = w.writer_pc {
                o = o.addr("writer_pc", syms, p);
            }
            let dma: Vec<String> = w
                .dma
                .iter()
                .map(|d| {
                    Obj::new()
                        .s("channel", d.channel)
                        .s("dest", &format!("{:#x}", d.start))
                        .s("size", &format!("{:#x}", d.bytes))
                        .raw("cycle", d.cycle)
                        .done()
                })
                .collect();
            o = o.raw("dma", format!("[{}]", dma.join(",")));
        }
        o.raw("cycle", self.cycle).s("reply", reply).done()
    }
}

fn parse_core(s: &str) -> Result<Target, String> {
    match s {
        "ee" => Ok(Target::Ee),
        "iop" => Ok(Target::Iop),
        _ => Err(format!("bad core '{s}' (want ee or iop)")),
    }
}

/// An address operand: hex (`0x` optional), `pc`/`ra`/`sp`, or a loaded
/// symbol as `name` or `name+<hex offset>`.
fn resolve_addr(sys: &Ps2System, syms: &Syms, core: Target, s: &str) -> Result<u32, String> {
    match s {
        "pc" => return Ok(core_pc(sys, core)),
        "ra" => return Ok(core_ra(sys, core)),
        "sp" => return Ok(core_sp(sys, core)),
        _ => {}
    }
    if s.starts_with("0x") {
        return parse_addr(s);
    }
    if let Some(a) = syms.resolve(s) {
        return Ok(a);
    }
    if let Some((name, off)) = s.rsplit_once('+')
        && let Some(base) = syms.resolve(name)
    {
        return Ok(base.wrapping_add(parse_addr(off)?));
    }
    parse_addr(s).map_err(|_| format!("bad address or unknown symbol '{s}'"))
}

/// `<n>` in decimal, or `0x` hex.
fn parse_count(s: &str) -> Result<u64, String> {
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16),
        None => s.parse(),
    }
    .map_err(|_| format!("bad number '{s}'"))
}

pub(super) fn execute(c: &mut Controller, sys: &mut Ps2System, line: &str, owns: bool) -> Reply {
    let mut words: Vec<&str> = line.split_whitespace().collect();
    let cmd = words.first().copied().unwrap_or("");
    let is_new = matches!(cmd, "break" | "watch" | "continue" | "step" | "finish" | "disasm" | "sym" | "bt")
        || (cmd == "until" && words.get(1) == Some(&"pc"));
    let is_run = matches!(cmd, "run" | "press" | "seq" | "until");
    let json = words.len() > 1 && words.last() == Some(&"json") && (is_new || is_run);
    if json {
        words.pop();
    }
    if is_new {
        return match handle(c, sys, &words, json, owns) {
            Ok(r) => r,
            Err(e) => Reply::err(e),
        };
    }
    if !is_run || owns {
        return c.execute_inner(sys, line, owns);
    }
    c.dbg.stop = None;
    c.dbg.session.begin(sys);
    let r = c.execute_inner(sys, &words.join(" "), false);
    if !r.ok {
        return r;
    }
    match c.dbg.stop.take() {
        Some(stop) if json => Reply::ok(stop.json(&c.dbg.syms, cmd, &r.payload)),
        Some(stop) => Reply::ok(format!("{}\n{}", stop.text(&c.dbg.syms), r.payload)),
        None if json => Reply::ok(
            Obj::new()
                .raw("stopped", false)
                .s("cmd", cmd)
                .addr("ee_pc", &c.dbg.syms, sys.ee.pc)
                .addr("iop_pc", &c.dbg.syms, sys.iop.pc)
                .raw("cycle", sys.cycles)
                .s("reply", &r.payload)
                .done(),
        ),
        None => r,
    }
}

impl Controller {
    /// `advance_cycles_until` through the checked step loop, for when
    /// breakpoints, watchpoints or a stop predicate are in play. Ends early
    /// with `dbg.stop` set when one fires. Returns whether it ended early.
    pub(super) fn dbg_advance(
        &mut self,
        sys: &mut Ps2System,
        cycles: u64,
        stop: &mut dyn FnMut(&mut Ps2System) -> bool,
    ) -> bool {
        let target = sys.cycles.saturating_add(cycles);
        while sys.cycles < target && self.dbg.stop.is_none() {
            sys.bus.sio2.buttons = self.held;
            let budget = (target - sys.cycles).min(SLICE);
            let pred = self.dbg.pred;
            sys.clear_probe_halt();
            let out = self
                .dbg
                .session
                .run(sys, budget, &mut |s| pred.is_some_and(|p| p.met(s)) || s.probe_halted());
            self.collect(sys);
            self.dbg.stop = match out {
                Outcome::Budget => None,
                Outcome::Hits(hits) => hits.into_iter().next().map(|h| stop_from_hit(sys, h)),
                Outcome::Predicate => {
                    pred.filter(|p| p.met(sys)).map(|p| make_stop(sys, p.reason(), p.core(), None))
                }
            };
            if stop(sys) {
                return true;
            }
        }
        self.dbg.stop.is_some()
    }

    /// Start a command that lives outside this module and resumes the
    /// machine: it makes progress from a breakpoint and sees its own stop.
    pub(crate) fn dbg_begin(&mut self, sys: &mut Ps2System) {
        self.dbg.stop = None;
        self.dbg.session.begin(sys);
    }

    /// The breakpoint or watchpoint that ended such a command, as text.
    pub(crate) fn dbg_take_stop(&mut self) -> Option<String> {
        let stop = self.dbg.stop.take()?;
        Some(stop.text(&self.dbg.syms))
    }

    /// Run `len` with `pred` as an extra stop condition; the stop that ended
    /// it, or a `limit` report when the budget did.
    fn resume(&mut self, sys: &mut Ps2System, len: RunLength, pred: Option<Pred>, core: Target) -> StopInfo {
        self.dbg.stop = None;
        self.dbg.pred = pred;
        self.dbg.session.begin(sys);
        self.advance(sys, len);
        self.dbg.pred = None;
        self.dbg.stop.take().unwrap_or_else(|| make_stop(sys, "limit", core, None))
    }
}

fn stop_reply(c: &Controller, stop: &StopInfo, cmd: &str, json: bool) -> Reply {
    Reply::ok(if json { stop.json(&c.dbg.syms, cmd, "") } else { stop.text(&c.dbg.syms) })
}

/// `max <n>[s|c|v]` as the tail of a command.
fn parse_max(tail: &[&str], cpf: u64) -> Result<RunLength, String> {
    match tail {
        [] => Ok(DEFAULT_MAX),
        ["max", n] => parse_duration(n, cpf),
        _ => Err("expected 'max <n>[s|c|v]'".into()),
    }
}

fn handle(c: &mut Controller, sys: &mut Ps2System, w: &[&str], json: bool, owns: bool) -> Result<Reply, String> {
    let cpf = sys.region().cycles_per_frame();
    let cmd = w[0];
    if owns && !matches!(cmd, "break" | "watch" | "disasm" | "sym" | "bt") {
        return Err("debugger attached; execution is owned by the debugger".into());
    }
    match w {
        ["break", "add" | "del", core, addr] => {
            let t = parse_core(core)?;
            let a = resolve_addr(sys, &c.dbg.syms, t, addr)?;
            let adding = w[1] == "add";
            let b = c.dbg.session.core(t);
            let changed = if adding { b.add_break(a) } else { b.del_break(a) };
            if !adding && !changed {
                return Err(format!("no breakpoint at {a:#010x} on {core}"));
            }
            let op = if adding { "add" } else { "del" };
            let syms = &c.dbg.syms;
            Ok(Reply::ok(if json {
                Obj::new().raw("ok", true).s("op", op).s("core", core).addr("addr", syms, a).raw("new", changed).done()
            } else {
                format!("break {op} {core} {}", fmt_addr(syms, a))
            }))
        }
        ["break", "list", rest @ ..] => {
            let cores = list_cores(rest)?;
            let syms = &c.dbg.syms;
            let mut rows = Vec::new();
            let mut text = String::new();
            for t in cores {
                for a in c.dbg.session.core(t).breaks() {
                    rows.push(Obj::new().s("core", core_name(t)).addr("addr", syms, a).done());
                    text.push_str(&format!("{} break {}\n", core_name(t), fmt_addr(syms, a)));
                }
            }
            Ok(Reply::ok(if json {
                format!("{{\"breaks\":[{}]}}", rows.join(","))
            } else if text.is_empty() {
                "no breakpoints".to_string()
            } else {
                text.trim_end().to_string()
            }))
        }
        ["watch", "add" | "del", core, addr, len, mode @ ..] => {
            let t = parse_core(core)?;
            match mode {
                [] | ["w"] => {}
                ["r"] | ["rw"] => {
                    return Err("read watchpoints are not supported (the bus has no read hook); use w".into());
                }
                _ => return Err("bad mode (want w)".into()),
            }
            let a = resolve_addr(sys, &c.dbg.syms, t, addr)?;
            let n = match parse_count(len)? {
                n @ 1..=4096 => n as u32,
                _ => return Err("bad length (1..4096)".into()),
            };
            let adding = w[1] == "add";
            let b = c.dbg.session.core(t);
            if adding {
                b.add_watch(sys, a, n);
            } else if !b.del_watch(sys, a, n) {
                return Err(format!("no watch at {a:#010x} len {n} on {core}"));
            }
            let syms = &c.dbg.syms;
            Ok(Reply::ok(if json {
                Obj::new().raw("ok", true).s("op", w[1]).s("core", core).addr("addr", syms, a).raw("len", n).s("mode", "w").done()
            } else {
                format!("watch {} {core} {} len {n} w", w[1], fmt_addr(syms, a))
            }))
        }
        ["watch", "list", rest @ ..] => {
            let cores = list_cores(rest)?;
            let syms = &c.dbg.syms;
            let mut rows = Vec::new();
            let mut text = String::new();
            for t in cores {
                for (a, n) in c.dbg.session.core(t).watches() {
                    rows.push(Obj::new().s("core", core_name(t)).addr("addr", syms, a).raw("len", n).s("mode", "w").done());
                    text.push_str(&format!("{} watch {} len {n} w\n", core_name(t), fmt_addr(syms, a)));
                }
            }
            Ok(Reply::ok(if json {
                format!("{{\"watches\":[{}]}}", rows.join(","))
            } else if text.is_empty() {
                "no watchpoints".to_string()
            } else {
                text.trim_end().to_string()
            }))
        }
        ["continue", "max", n] => {
            let len = parse_duration(n, cpf)?;
            let stop = c.resume(sys, len, None, Target::Ee);
            Ok(stop_reply(c, &stop, cmd, json))
        }
        ["continue", ..] => Err("usage: continue max <n>[s|c|v] (always bounded)".into()),
        ["step", rest @ ..] => {
            let (core, n) = match rest {
                [] => (Target::Ee, 1),
                [a] if parse_core(a).is_ok() => (parse_core(a)?, 1),
                [n] => (Target::Ee, parse_count(n)?),
                [core, n] => (parse_core(core)?, parse_count(n)?),
                _ => return Err("usage: step [ee|iop] [n]".into()),
            };
            if !(1..=STEP_MAX).contains(&n) {
                return Err(format!("bad step count (1..{STEP_MAX})"));
            }
            sys.bus.sio2.buttons = c.held;
            let saved = std::mem::replace(&mut sys.ee.single_issue, true);
            for _ in 0..n {
                step_core(sys, core);
            }
            sys.ee.single_issue = saved;
            c.collect(sys);
            let mut stop = make_stop(sys, "step", core, None);
            stop.steps = Some(n);
            Ok(stop_reply(c, &stop, cmd, json))
        }
        ["finish", rest @ ..] => {
            let (core, tail) = match rest.first() {
                Some(a) if parse_core(a).is_ok() => (parse_core(a)?, &rest[1..]),
                _ => (Target::Ee, rest),
            };
            let len = parse_max(tail, cpf)?;
            let pred = Pred::Finish { core, ra: core_ra(sys, core), sp: core_sp(sys, core) };
            let stop = c.resume(sys, len, Some(pred), core);
            Ok(stop_reply(c, &stop, cmd, json))
        }
        ["until", "pc", rest @ ..] => {
            let (core, rest) = match rest.first() {
                Some(a) if parse_core(a).is_ok() => (parse_core(a)?, &rest[1..]),
                _ => (Target::Ee, rest),
            };
            let [addr, "max", n] = rest else {
                return Err("usage: until pc [ee|iop] <addr> max <n>[s|c|v]".into());
            };
            let addr = resolve_addr(sys, &c.dbg.syms, core, addr)?;
            let len = parse_duration(n, cpf)?;
            let stop = c.resume(sys, len, Some(Pred::Pc { core, addr }), core);
            Ok(stop_reply(c, &stop, "until", json))
        }
        ["bt", rest @ ..] => {
            let (core, rest) = match rest.first() {
                Some(a) if parse_core(a).is_ok() => (parse_core(a)?, &rest[1..]),
                _ => (Target::Ee, rest),
            };
            let max = match rest {
                [] => 16,
                [n] => parse_count(n)? as usize,
                _ => return Err("usage: bt [ee|iop] [max frames]".into()),
            };
            if !(1..=BT_MAX).contains(&max) {
                return Err(format!("bad frame count (1..{BT_MAX})"));
            }
            let syms = &c.dbg.syms;
            let (pc, sp, ra) = (core_pc(sys, core), core_sp(sys, core), core_ra(sys, core));
            let frames = backtrace(
                pc,
                sp,
                ra,
                max,
                &|a| syms.entry(a).map(|(_, _, off)| a - off).filter(|_| syms.lookup(a).is_some()),
                &mut |a| read_word(sys, core, a),
            );
            let mut rows = Vec::new();
            let mut text = String::from("heuristic backtrace (prologue scan, may be wrong)");
            for (i, f) in frames.iter().enumerate() {
                text.push_str(&format!("\n#{i} pc={} sp={:#010x}", fmt_addr(syms, f.pc), f.sp));
                let mut o = Obj::new().raw("frame", i).addr("pc", syms, f.pc).s("sp", &format!("{:#010x}", f.sp));
                if let Some(s) = f.func {
                    text.push_str(&format!(" func={}", fmt_addr(syms, s)));
                    o = o.addr("func", syms, s);
                }
                rows.push(o.done());
            }
            Ok(Reply::ok(if json {
                format!("{{\"heuristic\":true,\"core\":\"{}\",\"frames\":[{}]}}", core_name(core), rows.join(","))
            } else {
                text
            }))
        }
        ["sym", "load", path] => {
            let data = std::fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
            let n = c.dbg.syms.load(&data)?;
            let total = c.dbg.syms.len();
            Ok(Reply::ok(if json {
                Obj::new().raw("ok", true).raw("loaded", n).raw("total", total).done()
            } else {
                format!("{n} symbols from {path} ({total} total)")
            }))
        }
        ["sym", "clear"] => {
            c.dbg.syms.clear();
            Ok(Reply::ok("symbols cleared"))
        }
        ["sym", "find", needle] => {
            let hits = c.dbg.syms.search(needle, 100);
            Ok(Reply::ok(if json {
                let rows: Vec<String> = hits
                    .iter()
                    .map(|(a, sz, n)| Obj::new().s("name", n).s("addr", &format!("{a:#010x}")).raw("size", sz).done())
                    .collect();
                format!("{{\"symbols\":[{}]}}", rows.join(","))
            } else {
                hits.iter().map(|(a, sz, n)| format!("{a:#010x} {n} size {sz:#x}")).collect::<Vec<_>>().join("\n")
            }))
        }
        ["sym", rest @ ..] => {
            let (core, rest) = match rest.first() {
                Some(a) if parse_core(a).is_ok() => (parse_core(a)?, &rest[1..]),
                _ => (Target::Ee, rest),
            };
            let [what] = rest else { return Err("usage: sym load <elf|map> | sym find <text> | sym [ee|iop] <name|addr>".into()) };
            let a = resolve_addr(sys, &c.dbg.syms, core, what)?;
            let syms = &c.dbg.syms;
            let entry = syms.entry(a);
            Ok(Reply::ok(if json {
                let mut o = Obj::new().s("addr", &format!("{a:#010x}"));
                if let Some((n, size, off)) = entry {
                    o = o.s("name", n).raw("offset", off).raw("size", size).s("sym", &syms.describe(a).unwrap_or_default());
                }
                o.done()
            } else {
                match syms.describe(a) {
                    Some(d) => format!("{a:#010x} {d}"),
                    None => format!("{a:#010x} (no symbol)"),
                }
            }))
        }
        ["disasm", rest @ ..] => {
            let (core, rest) = match rest.first() {
                Some(a) if parse_core(a).is_ok() => (parse_core(a)?, &rest[1..]),
                _ => (Target::Ee, rest),
            };
            let (addr, n) = match rest {
                [a] => (*a, 8),
                [a, n] => (*a, parse_count(n)?),
                _ => return Err("usage: disasm [ee|iop] <addr|pc> [n]".into()),
            };
            if !(1..=DISASM_MAX).contains(&n) {
                return Err(format!("bad count (1..{DISASM_MAX})"));
            }
            let start = resolve_addr(sys, &c.dbg.syms, core, addr)?;
            disasm_reply(sys, &c.dbg.syms, core, start, n as u32, json)
        }
        _ => Err(format!("bad {cmd} command (try 'help')")),
    }
}

/// Most frames one `bt` walks.
const BT_MAX: usize = 64;

/// Most instructions one `disasm` prints.
const DISASM_MAX: u64 = 1024;

fn read_word(sys: &mut Ps2System, core: Target, addr: u32) -> Option<u32> {
    match core {
        Target::Ee => sys.bus.peek32(addr),
        Target::Iop => {
            let mut v = 0u32;
            for i in 0..4 {
                v |= u32::from(sys.bus.iop_peek8(addr.wrapping_add(i))?) << (8 * i);
            }
            Some(v)
        }
    }
}

fn disasm_reply(sys: &mut Ps2System, syms: &Syms, core: Target, start: u32, n: u32, json: bool) -> Result<Reply, String> {
    let mut rows = Vec::new();
    let mut text = String::new();
    for i in 0..n {
        let a = start.wrapping_add(i * 4);
        let Some(w) = read_word(sys, core, a) else {
            if i == 0 {
                return Err(format!("address {a:#010x} not readable"));
            }
            break;
        };
        let insn = disasm(w, a, core);
        if json {
            let mut o = Obj::new().addr("addr", syms, a).s("word", &format!("{w:#010x}")).s("text", &insn.text);
            if let Some(t) = insn.target {
                o = o.addr("target", syms, t);
            }
            rows.push(o.done());
        } else {
            text.push_str(&format!("{} {w:08x}  {}", fmt_addr(syms, a), insn.text));
            if let Some(d) = insn.target.and_then(|t| syms.describe(t)) {
                text.push_str(&format!("  <{d}>"));
            }
            text.push('\n');
        }
    }
    Ok(Reply::ok(if json { format!("{{\"insns\":[{}]}}", rows.join(",")) } else { text.trim_end().to_string() }))
}

fn list_cores(rest: &[&str]) -> Result<Vec<Target>, String> {
    match rest {
        [] => Ok(vec![Target::Ee, Target::Iop]),
        [c] => Ok(vec![parse_core(c)?]),
        _ => Err("expected [ee|iop]".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESET: u32 = 0xBFC0_0000;

    /// EE program in the BIOS image, all with non-nop delay slots so the
    /// idle-loop skip never parks the EE:
    ///   00: lui sp,0x0100       04: jal 0x20       08: nop
    ///   0c: addiu s0,zero,7     10: j 0x10         14: ori s1,zero,1
    ///   20: addiu sp,sp,-16     24: addiu t0,zero,5
    ///   28: jr ra               2c: addiu sp,sp,16
    const EE_PROGRAM: &[(usize, u32)] = &[
        (0x00, 0x3C1D_0100),
        (0x04, 0x0FF0_0008),
        (0x08, 0x0000_0000),
        (0x0c, 0x2410_0007),
        (0x10, 0x0BF0_0004),
        (0x14, 0x3411_0001),
        (0x20, 0x27BD_FFF0),
        (0x24, 0x2408_0005),
        (0x28, 0x03E0_0008),
        (0x2c, 0x27BD_0010),
    ];

    /// Counter stored to 0x00100000 in a loop:
    ///   00: lui t0,0x0010   04: addiu t1,zero,0   08: addiu t1,t1,1
    ///   0c: sw t1,0(t0)     10: j 0x08            14: ori s1,zero,1
    const COUNTER_PROGRAM: &[(usize, u32)] = &[
        (0x00, 0x3C08_0010),
        (0x04, 0x2409_0000),
        (0x08, 0x2529_0001),
        (0x0c, 0xAD09_0000),
        (0x10, 0x0BF0_0002),
        (0x14, 0x3411_0001),
    ];

    fn sys_with(program: &[(usize, u32)]) -> Ps2System {
        let mut bios = vec![0u8; 4 * 1024 * 1024];
        for &(off, w) in program {
            bios[off..off + 4].copy_from_slice(&w.to_le_bytes());
        }
        Ps2System::new(bios).unwrap()
    }

    fn run(c: &mut Controller, sys: &mut Ps2System, line: &str) -> String {
        let r = c.execute(sys, line, false);
        assert!(r.ok, "{line}: {}", r.payload);
        r.payload
    }

    #[test]
    fn break_add_list_del() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        assert!(run(&mut c, &mut sys, "break add ee bfc00024").contains("0xbfc00024"));
        assert!(run(&mut c, &mut sys, "break list ee").contains("0xbfc00024"));
        assert!(run(&mut c, &mut sys, "break list json").starts_with("{\"breaks\":[{"));
        run(&mut c, &mut sys, "break del ee bfc00024");
        assert!(run(&mut c, &mut sys, "break list").contains("no breakpoints"));
        assert!(!c.execute(&mut sys, "break del ee bfc00024", false).ok);
        assert!(!c.execute(&mut sys, "break add gs 100", false).ok);
    }

    #[test]
    fn run_stops_at_a_breakpoint_and_says_why() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        run(&mut c, &mut sys, "break add ee bfc00024");
        let out = run(&mut c, &mut sys, "run 1");
        assert!(out.starts_with("stopped reason=break core=ee pc=0xbfc00024"), "{out}");
        assert!(out.contains("ra=0xbfc0000c"), "{out}");
        assert_eq!(sys.ee.pc, RESET + 0x24);
        // Resuming from the breakpoint makes progress, then stops nowhere.
        let out = run(&mut c, &mut sys, "continue max 2000c");
        assert!(out.starts_with("limit"), "{out}");
    }

    #[test]
    fn json_reply_carries_the_stop() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        run(&mut c, &mut sys, "break add ee bfc00024");
        let out = run(&mut c, &mut sys, "run 1 json");
        assert!(!out.contains('\n'), "{out}");
        assert!(out.contains("\"stopped\":true") && out.contains("\"reason\":\"break\""), "{out}");
        assert!(out.contains("\"pc\":\"0xbfc00024\"") && out.contains("\"ra\":\"0xbfc0000c\""), "{out}");
    }

    #[test]
    fn a_core_write_trips_a_watch_with_old_and_new() {
        let mut sys = sys_with(COUNTER_PROGRAM);
        let mut c = Controller::default();
        run(&mut c, &mut sys, "watch add ee 00100000 4 w");
        assert!(run(&mut c, &mut sys, "watch list").contains("00100000"));
        let out = run(&mut c, &mut sys, "run 1");
        assert!(out.starts_with("stopped reason=watch core=ee"), "{out}");
        assert!(out.contains("addr=0x00100000 old=0x0 new=0x1"), "{out}");
        assert!(out.contains("writer_pc=0xbfc0000c"), "{out}");
        let out = run(&mut c, &mut sys, "continue max 1v");
        assert!(out.contains("old=0x1 new=0x2"), "{out}");
        run(&mut c, &mut sys, "watch del ee 00100000 4");
        assert!(run(&mut c, &mut sys, "continue max 2000c").starts_with("limit"));
    }

    #[test]
    fn read_watches_are_refused_plainly() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        let r = c.execute(&mut sys, "watch add ee 00100000 4 rw", false);
        assert!(!r.ok && r.payload.contains("read"), "{}", r.payload);
    }

    #[test]
    fn continue_is_always_bounded() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        assert!(!c.execute(&mut sys, "continue", false).ok);
        assert!(!c.execute(&mut sys, "continue max", false).ok);
        let before = sys.cycles;
        let out = run(&mut c, &mut sys, "continue max 500c");
        assert!(out.starts_with("limit"), "{out}");
        assert!(sys.cycles - before >= 500 && sys.cycles - before < 520);
    }

    #[test]
    fn step_counts_instructions() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        let out = run(&mut c, &mut sys, "step ee 3");
        assert!(out.contains("reason=step") && out.contains("pc=0xbfc00020"), "{out}");
        assert_eq!(sys.ee.pc, RESET + 0x20, "lui, jal, delay slot, then the callee");
    }

    #[test]
    fn finish_returns_to_the_caller_with_sp_restored() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        run(&mut c, &mut sys, "break add ee bfc00024");
        run(&mut c, &mut sys, "run 1");
        let out = run(&mut c, &mut sys, "finish ee max 2000c");
        assert!(out.starts_with("stopped reason=finish"), "{out}");
        assert_eq!(sys.ee.pc, RESET + 0x0c);
        assert_eq!(sys.ee.gpr[29][0] as u32, 0x0100_0000);
    }

    #[test]
    fn until_pc_is_bounded() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        let out = run(&mut c, &mut sys, "until pc bfc0000c max 2000c");
        assert!(out.starts_with("stopped reason=until-pc") && out.contains("pc=0xbfc0000c"), "{out}");
        let out = run(&mut c, &mut sys, "until pc bfc00044 max 300c");
        assert!(out.starts_with("limit"), "{out}");
    }

    #[test]
    fn execution_commands_are_refused_while_the_debugger_owns_it() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        for l in ["continue max 10c", "step ee", "finish", "until pc 100 max 10c"] {
            assert!(!c.execute(&mut sys, l, true).ok, "{l}");
        }
    }

    #[test]
    fn disasm_lists_instructions_from_pc() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        let out = run(&mut c, &mut sys, "disasm ee bfc00020 3");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "{out}");
        assert!(lines[0].contains("0xbfc00020") && lines[0].contains("27bdfff0") && lines[0].ends_with("addiu sp,sp,-16"), "{out}");
        assert!(lines[2].ends_with("jr ra"), "{out}");
        // `pc` is the current EE pc; the reset vector is where the program starts.
        let at_pc = run(&mut c, &mut sys, "disasm pc 1");
        assert!(at_pc.contains("0xbfc00000") && at_pc.ends_with("lui sp,0x100"), "{at_pc}");
        let j = run(&mut c, &mut sys, "disasm bfc00004 1 json");
        assert!(j.starts_with("{\"insns\":[{\"addr\":\"0xbfc00004\"") && j.contains("\"text\":\"jal 0xbfc00020\"") && j.contains("\"target\":\"0xbfc00020\""), "{j}");
        assert!(!c.execute(&mut sys, "disasm ee zzzz", false).ok);
    }

    fn temp_file(tag: &str, bytes: &[u8]) -> String {
        let p = std::env::temp_dir().join(format!("ps2e-sym-{}-{tag}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn symbols_load_from_a_map_and_name_addresses_everywhere() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        let map = temp_file("a.map", b"00000000bfc00000 start\nbfc00020 T callee\n");
        assert!(run(&mut c, &mut sys, &format!("sym load {map}")).contains("2 symbols"));
        assert!(run(&mut c, &mut sys, "sym callee").contains("0xbfc00020 callee"));
        assert!(run(&mut c, &mut sys, "sym bfc00024").contains("callee+0x4"));
        assert!(run(&mut c, &mut sys, "sym callee+8 json").contains("\"sym\":\"callee+0x8\""));
        // Names are accepted wherever an address is.
        run(&mut c, &mut sys, "break add ee callee+4");
        let out = run(&mut c, &mut sys, "run 1");
        assert!(out.starts_with("stopped reason=break core=ee pc=0xbfc00024(callee+0x4) ra=0xbfc0000c(start+0xc)"), "{out}");
        assert!(run(&mut c, &mut sys, "disasm callee 1").contains("0xbfc00020(callee)"));
        assert!(!c.execute(&mut sys, "sym nosuchname", false).ok);
        assert!(!c.execute(&mut sys, "sym load /nonexistent/file", false).ok);
    }

    /// main -> f -> g, each non-leaf with a saved ra:
    ///   00 lui sp,0x0100  04 jal f  08 nop  0c j 0x0c  10 ori s1,zero,1
    ///   f=20: addiu sp,-32; sd ra,16(sp); jal g; nop; ld ra,16(sp); jr ra; addiu sp,32
    ///   g=40: addiu sp,-16; sd ra,0(sp); addiu t0,zero,1; ld ra,0(sp); jr ra; addiu sp,16
    const CALL_CHAIN: &[(usize, u32)] = &[
        (0x00, 0x3C1D_0100),
        (0x04, 0x0FF0_0008),
        (0x0c, 0x0BF0_0003),
        (0x10, 0x3411_0001),
        (0x20, 0x27BD_FFE0),
        (0x24, 0xFFBF_0010),
        (0x28, 0x0FF0_0010),
        (0x30, 0xDFBF_0010),
        (0x34, 0x03E0_0008),
        (0x38, 0x27BD_0020),
        (0x40, 0x27BD_FFF0),
        (0x44, 0xFFBF_0000),
        (0x48, 0x2408_0001),
        (0x4c, 0xDFBF_0000),
        (0x50, 0x03E0_0008),
        (0x54, 0x27BD_0010),
    ];

    #[test]
    fn bt_walks_saved_return_addresses_and_says_it_is_a_heuristic() {
        let mut sys = sys_with(CALL_CHAIN);
        let mut c = Controller::default();
        run(&mut c, &mut sys, "break add ee bfc00048");
        run(&mut c, &mut sys, "run 1");
        let out = run(&mut c, &mut sys, "bt");
        assert!(out.starts_with("heuristic backtrace"), "{out}");
        assert!(out.contains("#0 pc=0xbfc00048 sp=0x00ffffd0"), "{out}");
        assert!(out.contains("#1 pc=0xbfc00030 sp=0x00ffffe0"), "{out}");
        assert!(out.contains("#2 pc=0xbfc0000c sp=0x01000000"), "{out}");
        assert!(!out.contains("#3"), "{out}");
        let j = run(&mut c, &mut sys, "bt 2 json");
        assert!(j.contains("\"heuristic\":true") && j.matches("\"pc\"").count() == 2, "{j}");
    }

    #[test]
    fn bt_from_a_leaf_function_uses_the_ra_register() {
        let mut sys = sys_with(CALL_CHAIN);
        let mut c = Controller::default();
        // At g's second instruction the prologue has run but ra is not saved
        // yet, so the caller comes from the register.
        run(&mut c, &mut sys, "break add ee bfc00044");
        run(&mut c, &mut sys, "run 1");
        let out = run(&mut c, &mut sys, "bt");
        assert!(out.contains("#1 pc=0xbfc00030 sp=0x00ffffe0"), "{out}");
    }

    #[test]
    fn disasm_runs_while_the_debugger_owns_execution() {
        let mut sys = sys_with(EE_PROGRAM);
        let mut c = Controller::default();
        assert!(c.execute(&mut sys, "disasm pc 1", true).ok);
    }

    /// IOP program that kicks the SIO2 output DMA over a watched word.
    const IOP_PROGRAM: &[(usize, u32)] = &[
        (0x00, 0x3C08_1F80),
        (0x04, 0x3C09_0006),
        (0x08, 0x3529_6000),
        (0x0c, 0xAD09_1550),
        (0x10, 0x3C0A_0001),
        (0x14, 0x354A_0008),
        (0x18, 0xAD0A_1554),
        (0x1c, 0x3C0B_0100),
        (0x20, 0xAD0B_1558),
        (0x24, 0x1000_FFFF),
        (0x28, 0x3412_000B),
    ];

    #[test]
    fn a_dma_write_names_the_channel() {
        let mut sys = sys_with(IOP_PROGRAM);
        let mut c = Controller::default();
        run(&mut c, &mut sys, "poke iop 00066010 ffffffff");
        run(&mut c, &mut sys, "watch add iop 00066010 4");
        let out = run(&mut c, &mut sys, "continue max 10000c");
        assert!(out.starts_with("stopped reason=watch core=iop"), "{out}");
        assert!(out.contains("dma=SIO2_out"), "{out}");
        let j = run(&mut c, &mut sys, "run 1 json");
        assert!(!j.is_empty());
    }
}
