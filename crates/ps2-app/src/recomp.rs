//! Commands for recompilation and decompilation work: `capture fn`, `cov`,
//! `trace calls`, `memsnap` and `dump`. The probes themselves live in
//! `ps2_core::probe`; this module parses the commands, drives the machine
//! and writes the files. The JSONL schema is in docs/PARITY_WORKFLOW.md.

use std::fs::File;
use std::io::{BufWriter, Write};

use ps2_core::Ps2System;
use ps2_core::probe::{CallEvent, CallRecord, CallTrace, Cov, Frame, MAX_RANGE, MemBlob, MemSpec, Oracle};

use crate::control::{Controller, Core, Reply, parse_addr, parse_duration, read_range};
use crate::json;

/// Schema name and version written to, and checked in, oracle files.
pub const ORACLE_SCHEMA: &str = "ps2-fn-oracle";
pub const SCHEMA_VERSION: u64 = 1;

/// Calls a capture records unless `count` says otherwise.
const DEFAULT_COUNT: u64 = 1000;
const MAX_COUNT: u64 = 10_000_000;

/// Memory snapshots kept, `@0`..`@15`.
const SNAP_SLOTS: usize = 16;
/// Hard ceiling on the events a call trace may be asked to keep.
const TRACE_CAP_MAX: u64 = 100_000_000;
/// Rows `cov diff` and `memsnap diff` print unless `max` says otherwise.
const DEFAULT_ROWS: usize = 200;
const MAX_ROWS: usize = 4096;

/// Session state for the commands here, kept in the [`Controller`] so it
/// survives reconnects like the scanner does.
#[derive(Default)]
pub struct Session {
    /// Coverage from a `cov stop`, until the next `cov start`.
    cov: Option<Cov>,
    cov_cycles: u64,
    trace: Option<TraceSink>,
    /// What the last finished trace wrote.
    trace_done: Option<TraceSummary>,
    /// zstd-compressed EE RAM images.
    snaps: Vec<Option<Vec<u8>>>,
}

struct TraceSink {
    w: BufWriter<File>,
    path: String,
    bytes: u64,
    err: Option<String>,
}

#[derive(Clone)]
struct TraceSummary {
    path: String,
    events: u64,
    bytes: u64,
    truncated: bool,
}

impl Session {
    /// Drain probe output that streams to a file; called once per slice.
    pub fn service(&mut self, sys: &mut Ps2System) {
        let Some(sink) = &mut self.trace else { return };
        let Some(t) = sys.probe_mut().calls.as_mut() else { return };
        for e in t.take_events() {
            let line = trace_json(&e);
            if sink.err.is_none() {
                let r = sink.w.write_all(line.as_bytes()).and_then(|()| sink.w.write_all(b"\n"));
                sink.bytes += line.len() as u64 + 1;
                if let Err(e) = r {
                    sink.err = Some(e.to_string());
                }
            }
        }
        // Past the cap nothing more is recorded; give the recompiler back.
        if t.truncated || sink.err.is_some() {
            self.finish_trace(sys);
        }
    }

    fn finish_trace(&mut self, sys: &mut Ps2System) -> Option<TraceSummary> {
        let mut sink = self.trace.take()?;
        let (events, truncated) = match sys.probe_mut().calls.take() {
            Some(mut t) => {
                for e in t.take_events() {
                    let line = trace_json(&e);
                    let _ = sink.w.write_all(line.as_bytes()).and_then(|()| sink.w.write_all(b"\n"));
                    sink.bytes += line.len() as u64 + 1;
                }
                (t.recorded, t.truncated)
            }
            None => (0, false),
        };
        sys.probe_prune();
        let _ = sink.w.flush();
        let sum = TraceSummary { path: sink.path, events, bytes: sink.bytes, truncated };
        self.trace_done = Some(sum.clone());
        Some(sum)
    }
}

fn trace_json(e: &CallEvent) -> String {
    match e {
        CallEvent::Call { cycle, caller, callee, ra, sp, a } => format!(
            "{{\"t\":\"call\",\"cycle\":{cycle},\"caller\":\"{caller:#010x}\",\"callee\":\"{callee:#010x}\",\"ra\":\"{ra:#010x}\",\"sp\":\"{sp:#010x}\",\"a0\":\"{:#x}\",\"a1\":\"{:#x}\",\"a2\":\"{:#x}\",\"a3\":\"{:#x}\"}}",
            a[0], a[1], a[2], a[3]
        ),
        CallEvent::Ret { cycle, site, to, v } => format!(
            "{{\"t\":\"ret\",\"cycle\":{cycle},\"site\":\"{site:#010x}\",\"to\":\"{to:#010x}\",\"v0\":\"{:#x}\",\"v1\":\"{:#x}\"}}",
            v[0], v[1]
        ),
    }
}

impl Controller {
    pub(crate) fn recomp_cmd(&mut self, sys: &mut Ps2System, cmd: &str, args: &[&str]) -> Reply {
        let cpf = sys.region().cycles_per_frame();
        let (args, json) = match args.split_last() {
            Some((&"json", rest)) => (rest, true),
            _ => (args, false),
        };
        let res = match (cmd, args) {
            ("capture", ["fn", rest @ ..]) => self.capture_fn(sys, rest, cpf, json),
            ("capture", _) => Err("usage: capture fn <addr> ... (see help)".into()),
            ("cov", ["start"]) => {
                sys.probe_mut().cov = Some(Cov::default());
                self.recomp.cov = None;
                Ok("coverage armed (the EE runs on the interpreter until cov stop)".into())
            }
            ("cov", ["stop"]) => self.cov_stop(sys, json),
            ("cov", ["save", path]) => self.cov_save(sys, path, json),
            ("cov", ["diff", a, b, rest @ ..]) => cov_diff(a, b, rest, json),
            ("cov", _) => Err("usage: cov start | stop | save <file> | diff <a> <b> [max <n>]".into()),
            ("trace", ["calls", "start", rest @ ..]) => self.trace_start(sys, rest),
            ("trace", ["calls", "stop"]) => self.trace_stop(sys, json),
            ("trace", _) => Err("usage: trace calls start out <file> [range <lo>-<hi>] [from <lo>-<hi>] [cap <n>] | trace calls stop".into()),
            ("memsnap", ["save", slot]) => self.snap_save(sys, slot),
            ("memsnap", ["diff", a, b, rest @ ..]) => self.snap_diff(sys, a, b, rest, json),
            ("memsnap", _) => Err("usage: memsnap save @<n> | diff @<a> @<b>|live [<addr>:<len>] [max <n>]".into()),
            ("dump", [kind @ ("ram" | "elf-overlay"), range, path]) => dump(sys, kind, range, path, json),
            ("dump", _) => Err("usage: dump ram|elf-overlay <addr>:<len>|<lo>-<hi> <file>".into()),
            _ => Err(format!("{cmd}: unknown subcommand (see help)")),
        };
        match res {
            Ok(text) => Reply::ok(text),
            Err(e) => Reply::err(e),
        }
    }

    fn capture_fn(&mut self, sys: &mut Ps2System, args: &[&str], cpf: u64, json: bool) -> Result<String, String> {
        let usage = "usage: capture fn <addr> [count <n>] [mem <addr|reg+off>:<len>]... out <file.jsonl> max <n>[s|c|v] [json]";
        let (entry, mut rest) = match args.split_first() {
            Some((a, rest)) => (parse_addr(a)?, rest),
            None => return Err(usage.into()),
        };
        let (mut count, mut out, mut max) = (DEFAULT_COUNT, None, None);
        let mut mems: Vec<(String, MemSpec)> = Vec::new();
        while let Some((&key, tail)) = rest.split_first() {
            let (&val, tail) = tail.split_first().ok_or_else(|| format!("{key} needs a value; {usage}"))?;
            match key {
                "count" => {
                    count = val.parse().ok().filter(|n| (1..=MAX_COUNT).contains(n)).ok_or("bad count")?;
                }
                "mem" => mems.push((val.to_string(), parse_mem(val)?)),
                "out" => out = Some(val),
                "max" => max = Some(parse_duration(val, cpf)?),
                _ => return Err(format!("unknown option '{key}'; {usage}")),
            }
            rest = tail;
        }
        let out = out.ok_or_else(|| format!("missing out <file>; {usage}"))?;
        let max = max.ok_or_else(|| format!("missing max <duration>; {usage}"))?;
        if sys.probe_ref().is_some_and(|p| p.oracle.is_some()) {
            return Err("a capture is already armed".into());
        }
        let file = File::create(out).map_err(|e| format!("create {out}: {e}"))?;
        let mut sink = OracleSink { w: BufWriter::new(file), bytes: 0, written: 0, incomplete: 0, err: None };
        sink.header(entry, &mems);

        let specs = mems.iter().map(|(_, s)| s.clone()).collect();
        sys.probe_mut().oracle = Some(Oracle::new(entry, specs, count));
        self.dbg_begin(sys);
        let (cycles, _) = self.advance_until(sys, max, &mut |sys| {
            sink.drain(sys);
            sink.err.is_some() || sys.probe_ref().and_then(|p| p.oracle.as_ref()).is_some_and(|o| o.completed() >= count)
        });
        let mut reached = false;
        if let Some(o) = sys.probe_mut().oracle.as_mut() {
            reached = o.completed() >= count;
            o.finish();
        }
        sink.drain(sys);
        sys.probe_mut().oracle = None;
        sys.probe_prune();
        sink.w.flush().map_err(|e| format!("write {out}: {e}"))?;
        if let Some(e) = sink.err {
            return Err(format!("write {out}: {e}"));
        }
        let calls = sink.written - sink.incomplete;
        let hit = self.dbg_take_stop();
        let why = match &hit {
            _ if reached => "count",
            Some(_) => "break",
            None => "max",
        };
        Ok(if json {
            format!(
                "{{\"fn\":\"{entry:#010x}\",\"calls\":{calls},\"incomplete\":{},\"cycles\":{cycles},\"stopped\":\"{why}\",\"stop\":{},\"out\":{},\"bytes\":{}}}",
                sink.incomplete,
                hit.as_deref().map_or("null".into(), json::quote),
                json::quote(out),
                sink.bytes
            )
        } else {
            format!(
                "captured {calls} calls ({} incomplete) of {entry:#010x} in {cycles} cycles (stopped by {why}), wrote {out}{}",
                sink.incomplete,
                hit.map_or(String::new(), |h| format!("\n{h}"))
            )
        })
    }
}

fn parse_range(s: &str) -> Result<(u32, u32), String> {
    let bad = || format!("bad range '{s}' (want <addr>:<len> or <lo>-<hi>)");
    if let Some((a, l)) = s.split_once(':') {
        let len = parse_num(l).filter(|n| *n > 0 && *n <= 1 << 32).ok_or_else(bad)?;
        return Ok((parse_addr(a).map_err(|_| bad())?, len.min(u64::from(u32::MAX)) as u32));
    }
    let (lo, hi) = s.split_once('-').ok_or_else(bad)?;
    let (lo, hi) = (parse_addr(lo).map_err(|_| bad())?, parse_addr(hi).map_err(|_| bad())?);
    if hi <= lo {
        return Err(bad());
    }
    Ok((lo, hi - lo))
}

fn parse_rows(rest: &[&str]) -> Result<usize, String> {
    match rest {
        [] => Ok(DEFAULT_ROWS),
        ["max", n] => n.parse().ok().filter(|n| (1..=MAX_ROWS).contains(n)).ok_or_else(|| "bad max".into()),
        _ => Err(format!("unexpected arguments: {}", rest.join(" "))),
    }
}

impl Controller {
    fn cov_stop(&mut self, sys: &mut Ps2System, json: bool) -> Result<String, String> {
        let mut cov = sys.probe_mut().cov.take().ok_or("coverage is not armed")?;
        cov.finish();
        sys.probe_prune();
        let msg = cov_summary(&cov, sys.cycles, json, None);
        self.recomp.cov = Some(cov);
        self.recomp.cov_cycles = sys.cycles;
        Ok(msg)
    }

    fn cov_save(&mut self, sys: &mut Ps2System, path: &str, json: bool) -> Result<String, String> {
        // While armed, save what has been seen so far and keep recording.
        if let Some(c) = sys.probe_mut().cov.as_mut() {
            c.finish();
        }
        let cycles = sys.cycles;
        let cov = match sys.probe_ref().and_then(|p| p.cov.as_ref()) {
            Some(c) => c,
            None => self.recomp.cov.as_ref().ok_or("no coverage (use cov start)")?,
        };
        let mut out = format!(
            "{{\"schema\":\"ps2-cov\",\"v\":1,\"cycles\":{cycles},\"blocks\":{},\"funcs\":{}}}\n",
            cov.blocks.len(),
            cov.funcs.len()
        );
        let mut b: Vec<_> = cov.blocks.iter().collect();
        b.sort_by_key(|(a, _)| **a);
        for (a, x) in b {
            out += &format!("{{\"k\":\"b\",\"addr\":\"{a:#010x}\",\"end\":\"{:#010x}\",\"hits\":{},\"first\":{}}}\n", x.end, x.hits, x.first_cycle);
        }
        let mut f: Vec<_> = cov.funcs.iter().collect();
        f.sort_by_key(|(a, _)| **a);
        for (a, x) in f {
            out += &format!("{{\"k\":\"f\",\"addr\":\"{a:#010x}\",\"hits\":{},\"first\":{}}}\n", x.hits, x.first_cycle);
        }
        std::fs::write(path, out).map_err(|e| format!("write {path}: {e}"))?;
        Ok(cov_summary(cov, cycles, json, Some(path)))
    }

    fn trace_start(&mut self, sys: &mut Ps2System, args: &[&str]) -> Result<String, String> {
        if self.recomp.trace.is_some() {
            return Err("a call trace is already running (trace calls stop)".into());
        }
        let (mut out, mut t) = (None, CallTrace::default());
        let mut rest = args;
        while let Some((&key, tail)) = rest.split_first() {
            let (&val, tail) = tail.split_first().ok_or_else(|| format!("{key} needs a value"))?;
            match key {
                "out" => out = Some(val),
                "range" => t.callee_range = Some(range_pair(val)?),
                "from" => t.caller_range = Some(range_pair(val)?),
                "cap" => t.cap = val.parse().ok().filter(|n| (1..=TRACE_CAP_MAX).contains(n)).ok_or("bad cap")?,
                _ => return Err(format!("unknown option '{key}'")),
            }
            rest = tail;
        }
        let out = out.ok_or("missing out <file>")?;
        let file = File::create(out).map_err(|e| format!("create {out}: {e}"))?;
        let cap = t.cap;
        sys.probe_mut().calls = Some(t);
        self.recomp.trace_done = None;
        self.recomp.trace =
            Some(TraceSink { w: BufWriter::new(file), path: out.to_string(), bytes: 0, err: None });
        Ok(format!("tracing calls to {out} (cap {cap} events; the EE runs on the interpreter until trace calls stop)"))
    }

    fn trace_stop(&mut self, sys: &mut Ps2System, json: bool) -> Result<String, String> {
        self.recomp.service(sys);
        let sum = match self.recomp.finish_trace(sys) {
            Some(s) => s,
            None => self.recomp.trace_done.clone().ok_or("no call trace running")?,
        };
        Ok(if json {
            format!(
                "{{\"out\":{},\"events\":{},\"bytes\":{},\"truncated\":{}}}",
                json::quote(&sum.path),
                sum.events,
                sum.bytes,
                sum.truncated
            )
        } else {
            format!("{} events, {} bytes in {}{}", sum.events, sum.bytes, sum.path, if sum.truncated { " (cap reached, later calls dropped)" } else { "" })
        })
    }

    fn snap_save(&mut self, sys: &mut Ps2System, slot: &str) -> Result<String, String> {
        let n = parse_snap_slot(slot)?;
        let z = zstd::bulk::compress(&sys.bus.ram, 1).map_err(|e| format!("compress: {e}"))?;
        let size = z.len();
        if self.recomp.snaps.len() < SNAP_SLOTS {
            self.recomp.snaps.resize(SNAP_SLOTS, None);
        }
        self.recomp.snaps[n] = Some(z);
        Ok(format!("saved RAM to @{n} ({size} bytes compressed)"))
    }

    fn snap_diff(&mut self, sys: &mut Ps2System, a: &str, b: &str, rest: &[&str], json: bool) -> Result<String, String> {
        let mut rest = rest;
        let range = match rest.first() {
            Some(r) if *r != "max" => {
                rest = &rest[1..];
                let (addr, len) = parse_range(r)?;
                let lo = (addr & 0x1FFF_FFFF) as usize;
                if lo >= sys.bus.ram.len() {
                    return Err("range is outside EE RAM".into());
                }
                (lo, (lo + len as usize).min(sys.bus.ram.len()))
            }
            _ => (0, sys.bus.ram.len()),
        };
        let rows = parse_rows(rest)?;
        let ram_len = sys.bus.ram.len();
        let mut load = |name: &str| -> Result<Vec<u8>, String> {
            if name == "live" {
                return Ok(sys.bus.ram.to_vec());
            }
            let n = parse_snap_slot(name)?;
            let z = self.recomp.snaps.get(n).and_then(Option::as_ref).ok_or_else(|| format!("slot @{n} is empty"))?;
            zstd::bulk::decompress(z, ram_len).map_err(|e| format!("decompress @{n}: {e}"))
        };
        let (old, new) = (load(a)?, load(b)?);
        let d = diff_ranges(&old[range.0..range.1], &new[range.0..range.1], range.0 as u32, 4, rows);
        Ok(render_diff(&d, json))
    }
}

fn range_pair(s: &str) -> Result<(u32, u32), String> {
    let (a, len) = parse_range(s)?;
    Ok((a, a.saturating_add(len)))
}

fn parse_snap_slot(s: &str) -> Result<usize, String> {
    s.strip_prefix('@').and_then(|n| n.parse().ok()).filter(|n| *n < SNAP_SLOTS).ok_or_else(|| format!("bad slot '{s}' (@0..@{})", SNAP_SLOTS - 1))
}

/// Changed bytes between two equal-length images, merged into ranges that
/// are separated by fewer than `gap` unchanged bytes.
struct Diff {
    changed_bytes: u64,
    total_ranges: u64,
    rows: Vec<(u32, Vec<u8>, Vec<u8>)>,
}

fn diff_ranges(old: &[u8], new: &[u8], base: u32, gap: usize, rows: usize) -> Diff {
    let mut d = Diff { changed_bytes: 0, total_ranges: 0, rows: Vec::new() };
    let n = old.len().min(new.len());
    let mut i = 0;
    while i < n {
        // Skip equal 8-byte words quickly.
        if i + 8 <= n && old[i..i + 8] == new[i..i + 8] {
            i += 8;
            continue;
        }
        if old[i] == new[i] {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i + 1;
        let mut j = i + 1;
        while j < n && j - end < gap {
            if old[j] != new[j] {
                end = j + 1;
            }
            j += 1;
        }
        i = end;
        d.total_ranges += 1;
        d.changed_bytes += (start..end).filter(|&k| old[k] != new[k]).count() as u64;
        if d.rows.len() < rows {
            d.rows.push((base + start as u32, old[start..end].to_vec(), new[start..end].to_vec()));
        }
    }
    d
}

/// Longest value printed per range; the length is always exact.
const SHOW_BYTES: usize = 32;

fn render_diff(d: &Diff, json: bool) -> String {
    let cut = |b: &[u8]| hex_bytes(&b[..b.len().min(SHOW_BYTES)]) + if b.len() > SHOW_BYTES { "..." } else { "" };
    let truncated = d.total_ranges > d.rows.len() as u64;
    if json {
        let rows: Vec<String> = d
            .rows
            .iter()
            .map(|(a, o, n)| {
                format!("{{\"addr\":\"{a:#010x}\",\"len\":{},\"old\":\"{}\",\"new\":\"{}\"}}", o.len(), cut(o), cut(n))
            })
            .collect();
        return format!(
            "{{\"changed_bytes\":{},\"ranges\":{},\"shown\":{},\"truncated\":{truncated},\"changes\":[{}]}}",
            d.changed_bytes,
            d.total_ranges,
            d.rows.len(),
            rows.join(",")
        );
    }
    let mut s = format!("{} bytes changed in {} ranges (showing {})", d.changed_bytes, d.total_ranges, d.rows.len());
    for (a, o, n) in &d.rows {
        s += &format!("\n{a:08x} len={} old={} new={}", o.len(), cut(o), cut(n));
    }
    s
}

fn cov_summary(cov: &Cov, cycles: u64, json: bool, path: Option<&str>) -> String {
    let (b, f) = (cov.blocks.len(), cov.funcs.len());
    if json {
        let p = path.map_or(String::new(), |p| format!(",\"out\":{}", json::quote(p)));
        return format!("{{\"blocks\":{b},\"funcs\":{f},\"cycles\":{cycles}{p}}}");
    }
    match path {
        Some(p) => format!("{b} blocks, {f} functions, wrote {p}"),
        None => format!("coverage stopped: {b} blocks, {f} functions (cov save <file> to write)"),
    }
}

type CovMap = std::collections::BTreeMap<u32, (u32, u64, u64)>;

/// A coverage file as (blocks, funcs), each addr -> (end, hits, first).
fn load_cov(path: &str) -> Result<(CovMap, CovMap), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?;
    let (mut blocks, mut funcs) = (CovMap::new(), CovMap::new());
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let v = json::parse(line).map_err(|e| format!("{path} line {}: {e}", n + 1))?;
        if n == 0 {
            if v.get("schema").and_then(json::Value::as_str) != Some("ps2-cov") || v.get("v").and_then(json::Value::as_u64) != Some(1) {
                return Err(format!("{path}: not a ps2-cov version 1 file"));
            }
            continue;
        }
        let hex = |k: &str| v.get(k).and_then(json::Value::as_str).and_then(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok());
        let num = |k: &str| v.get(k).and_then(json::Value::as_u64);
        let (Some(addr), Some(hits), Some(first)) = (hex("addr"), num("hits"), num("first")) else {
            return Err(format!("{path} line {}: missing field", n + 1));
        };
        match v.get("k").and_then(json::Value::as_str) {
            Some("b") => {
                blocks.insert(addr, (hex("end").unwrap_or(addr), hits, first));
            }
            Some("f") => {
                funcs.insert(addr, (addr, hits, first));
            }
            _ => return Err(format!("{path} line {}: unknown record", n + 1)),
        }
    }
    Ok((blocks, funcs))
}

/// What ran in `b` but not in `a` (`+`), and the reverse (`-`). The usual
/// use: record idle as `a`, record while doing something as `b`.
fn cov_diff(a: &str, b: &str, rest: &[&str], json: bool) -> Result<String, String> {
    let rows = parse_rows(rest)?;
    let ((ab, af), (bb, bf)) = (load_cov(a)?, load_cov(b)?);
    let only = |x: &CovMap, y: &CovMap| -> Vec<(u32, (u32, u64, u64))> {
        x.iter().filter(|(k, _)| !y.contains_key(k)).map(|(k, v)| (*k, *v)).collect()
    };
    let sets = [("only_b", "+", only(&bf, &af), only(&bb, &ab)), ("only_a", "-", only(&af, &bf), only(&ab, &bb))];
    if json {
        let part = |l: &[(u32, (u32, u64, u64))], blocks: bool| -> String {
            let v: Vec<String> = l
                .iter()
                .take(rows)
                .map(|(a, (e, h, f))| {
                    if blocks {
                        format!("{{\"addr\":\"{a:#010x}\",\"end\":\"{e:#010x}\",\"hits\":{h},\"first\":{f}}}")
                    } else {
                        format!("{{\"addr\":\"{a:#010x}\",\"hits\":{h},\"first\":{f}}}")
                    }
                })
                .collect();
            format!("[{}]", v.join(","))
        };
        let body: Vec<String> = sets
            .iter()
            .map(|(name, _, f, b)| {
                format!("\"{name}\":{{\"funcs_total\":{},\"blocks_total\":{},\"funcs\":{},\"blocks\":{}}}", f.len(), b.len(), part(f, false), part(b, true))
            })
            .collect();
        return Ok(format!("{{{},\"max\":{rows}}}", body.join(",")));
    }
    let mut s = String::new();
    for (_, sign, f, b) in &sets {
        s += &format!("{sign} {} functions, {} blocks {}\n", f.len(), b.len(), if *sign == "+" { "only in the second file" } else { "only in the first file" });
        for (a, (_, h, first)) in f.iter().take(rows) {
            s += &format!("{sign}f {a:08x} hits={h} first={first}\n");
        }
        for (a, (e, h, first)) in b.iter().take(rows) {
            s += &format!("{sign}b {a:08x}-{e:08x} hits={h} first={first}\n");
        }
    }
    Ok(s.trim_end().to_string())
}

// --- dump -----------------------------------------------------------------

fn dump(sys: &mut Ps2System, kind: &str, range: &str, path: &str, json: bool) -> Result<String, String> {
    let (base, len) = parse_range(range)?;
    if len > 32 << 20 {
        return Err("range is larger than EE RAM".into());
    }
    let data = read_range(sys, Core::Ee, base, len)?;
    let sum = sha256_hex(&data);
    let file = if kind == "elf-overlay" { elf_overlay(base, &data) } else { data.clone() };
    std::fs::write(path, file).map_err(|e| format!("write {path}: {e}"))?;
    Ok(if json {
        format!("{{\"kind\":\"{kind}\",\"base\":\"{base:#010x}\",\"size\":{len},\"sha256\":\"{sum}\",\"out\":{}}}", json::quote(path))
    } else {
        format!("{kind}: base={base:#010x} size={len} sha256={sum} wrote {path}")
    })
}

/// A minimal ELF32 executable (MIPS, little-endian) holding `data` as one
/// loadable segment at `base`, so Ghidra and IDA place it at the address it
/// ran from. The sha256 printed by `dump` is of `data`, not of this file.
fn elf_overlay(base: u32, data: &[u8]) -> Vec<u8> {
    const DATA_OFF: u32 = 0x100;
    let shstr: &[u8] = b"\0.overlay\0.shstrtab\0";
    let shstr_off = DATA_OFF + data.len() as u32;
    let sh_off = (shstr_off + shstr.len() as u32 + 3) & !3;
    let mut e = Vec::with_capacity(sh_off as usize + 3 * 40);
    let u16s = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let u32s = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
    e.extend_from_slice(&[0x7f, b'E', b'L', b'F', 1, 1, 1, 0]);
    e.extend_from_slice(&[0; 8]);
    u16s(&mut e, 2); // ET_EXEC
    u16s(&mut e, 8); // EM_MIPS
    u32s(&mut e, 1);
    u32s(&mut e, base); // entry
    u32s(&mut e, 52); // phoff
    u32s(&mut e, sh_off);
    u32s(&mut e, 0x2092_0000); // MIPS III, R5900
    u16s(&mut e, 52);
    u16s(&mut e, 32);
    u16s(&mut e, 1);
    u16s(&mut e, 40);
    u16s(&mut e, 3);
    u16s(&mut e, 2); // .shstrtab index
    // PT_LOAD
    for x in [1, DATA_OFF, base, base, data.len() as u32, data.len() as u32, 7, 16] {
        u32s(&mut e, x);
    }
    e.resize(DATA_OFF as usize, 0);
    e.extend_from_slice(data);
    e.extend_from_slice(shstr);
    e.resize(sh_off as usize, 0);
    e.extend_from_slice(&[0; 40]);
    // .overlay: PROGBITS, ALLOC|EXECINSTR|WRITE
    for x in [1, 1, 7, base, DATA_OFF, data.len() as u32, 0, 0, 16, 0] {
        u32s(&mut e, x);
    }
    // .shstrtab: STRTAB
    for x in [10, 3, 0, 0, shstr_off, shstr.len() as u32, 0, 0, 1, 0] {
        u32s(&mut e, x);
    }
    e
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[4 * i..4 * i + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

struct OracleSink {
    w: BufWriter<File>,
    bytes: u64,
    written: u64,
    incomplete: u64,
    err: Option<String>,
}

impl OracleSink {
    fn line(&mut self, s: &str) {
        if self.err.is_some() {
            return;
        }
        let r = self.w.write_all(s.as_bytes()).and_then(|()| self.w.write_all(b"\n"));
        self.bytes += s.len() as u64 + 1;
        if let Err(e) = r {
            self.err = Some(e.to_string());
        }
    }

    fn header(&mut self, entry: u32, mems: &[(String, MemSpec)]) {
        let m: Vec<String> = mems
            .iter()
            .enumerate()
            .map(|(i, (expr, s))| format!("{{\"id\":{i},\"expr\":{},\"len\":{}}}", json::quote(expr), s.len))
            .collect();
        self.line(&format!(
            "{{\"schema\":\"{ORACLE_SCHEMA}\",\"v\":{SCHEMA_VERSION},\"engine\":\"ps2e\",\"fn\":\"{entry:#010x}\",\"mem\":[{}]}}",
            m.join(",")
        ));
    }

    fn drain(&mut self, sys: &mut Ps2System) {
        let Some(o) = sys.probe_mut().oracle.as_mut() else { return };
        for r in o.take_done() {
            self.written += 1;
            self.incomplete += u64::from(r.ret.is_none());
            let l = record_json(&r);
            self.line(&l);
        }
    }
}

const NAMES: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "s0", "s1",
    "s2", "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra",
];

fn reg_index(name: &str) -> Option<u8> {
    if let Some(i) = NAMES.iter().position(|n| *n == name) {
        return Some(i as u8);
    }
    match name {
        "s8" => Some(30),
        _ => name.strip_prefix('r').and_then(|n| n.parse::<u8>().ok()).filter(|n| *n < 32),
    }
}

fn parse_num(s: &str) -> Option<u64> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

/// `<addr>:<len>` or `<reg>[+-]<off>:<len>`. A register name wins over a
/// hex address that spells the same (`a0`), so write addresses with 8
/// digits or `0x`.
pub(crate) fn parse_mem(s: &str) -> Result<MemSpec, String> {
    let bad = || format!("bad memory range '{s}' (want <addr>:<len> or <reg>+<off>:<len>)");
    let (lhs, len) = s.rsplit_once(':').ok_or_else(bad)?;
    let len = parse_num(len).filter(|n| (1..=u64::from(MAX_RANGE)).contains(n)).ok_or_else(bad)? as u32;
    let split = lhs.char_indices().skip(1).find(|(_, c)| matches!(c, '+' | '-')).map_or(lhs.len(), |(i, _)| i);
    let (name, off) = lhs.split_at(split);
    if let Some(r) = reg_index(name) {
        let off = match off.as_bytes().first() {
            None => 0,
            Some(b'+') => parse_num(&off[1..]).ok_or_else(bad)? as i64,
            _ => -(parse_num(&off[1..]).ok_or_else(bad)? as i64),
        };
        return Ok(MemSpec::reg(r, off, len));
    }
    Ok(MemSpec::abs(parse_addr(lhs).map_err(|_| bad())?, len))
}

fn hex128(v: [u64; 2]) -> String {
    format!("0x{:016x}{:016x}", v[1], v[0])
}

fn hex_bytes(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn mem_json(mem: &[MemBlob]) -> String {
    let items: Vec<String> = mem
        .iter()
        .enumerate()
        .map(|(i, m)| match &m.data {
            Some(d) => format!("{{\"id\":{i},\"addr\":\"{:#010x}\",\"len\":{},\"data\":\"{}\"}}", m.addr, d.len(), hex_bytes(d)),
            None => format!("{{\"id\":{i},\"addr\":\"{:#010x}\",\"data\":null}}", m.addr),
        })
        .collect();
    format!("[{}]", items.join(","))
}

fn frame_json(f: &Frame, regs: &[usize], fprs: &[usize], with_fcr: bool) -> String {
    let r: Vec<String> = regs.iter().map(|&i| format!("\"{}\":\"{}\"", NAMES[i], hex128(f.gpr[i]))).collect();
    let p: Vec<String> = fprs.iter().map(|&i| format!("\"f{i}\":\"0x{:08x}\"", f.fpr[i])).collect();
    let fcr = if with_fcr { format!(",\"fcr31\":\"0x{:08x}\"", f.fcr31) } else { String::new() };
    format!(
        "{{\"cycle\":{},\"regs\":{{{}}},\"fpr\":{{{}}}{fcr},\"mem\":{}}}",
        f.cycle,
        r.join(","),
        p.join(","),
        mem_json(&f.mem)
    )
}

/// One oracle line; the schema is documented in docs/PARITY_WORKFLOW.md.
fn record_json(r: &CallRecord) -> String {
    const IN_REGS: [usize; 11] = [4, 5, 6, 7, 8, 9, 10, 11, 29, 28, 31];
    let all: Vec<usize> = (0..32).collect();
    let input = frame_json(&r.entry, &IN_REGS, &all, true);
    let output = match &r.ret {
        Some(f) => frame_json(f, &[2, 3], &[0], false),
        None => "null".into(),
    };
    format!("{{\"v\":{SCHEMA_VERSION},\"idx\":{},\"depth\":{},\"in\":{input},\"out\":{output}}}", r.idx, r.depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json;
    use std::path::PathBuf;

    fn itype(op: u32, rs: u32, rt: u32, imm: i32) -> u32 {
        (op << 26) | (rs << 21) | (rt << 16) | (imm as u32 & 0xFFFF)
    }
    const F: u32 = 0x8010_0000;
    const MAIN: u32 = 0x8010_0400;
    const BUF: u32 = 0x8020_0000;

    fn load(sys: &mut Ps2System, at: u32, words: &[u32]) {
        let phys = (at & 0x1FFF_FFFF) as usize;
        for (i, w) in words.iter().enumerate() {
            sys.bus.ram[phys + i * 4..phys + i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
    }

    /// F(a0, a1, a2): *a2 = a0 + a1; return it in v0. main calls it with
    /// (3,4) and (13,5), forever after returning once more to a spin.
    fn machine() -> Ps2System {
        let mut sys = Ps2System::new_with(vec![0u8; 4 << 20], false).unwrap();
        sys.set_jit(false).ok();
        let addu = |rd: u32, rs: u32, rt: u32| (rs << 21) | (rt << 16) | (rd << 11) | 0x21;
        load(&mut sys, F, &[addu(2, 4, 5), itype(0x2B, 6, 2, 0), (31 << 21) | 8, 0]);
        let jal = |t: u32| (0x03 << 26) | ((t & 0x0FFF_FFFF) >> 2);
        load(
            &mut sys,
            MAIN,
            &[
                itype(0x0F, 0, 6, 0x8020),
                itype(0x09, 0, 4, 3),
                jal(F),
                itype(0x09, 0, 5, 4),
                itype(0x09, 4, 4, 10),
                jal(F),
                itype(0x09, 0, 5, 5),
                (0x02 << 26) | ((MAIN + 0x1C) >> 2 & 0x03FF_FFFF),
                0,
            ],
        );
        sys.ee.pc = MAIN;
        sys.ee.next_pc = MAIN + 4;
        sys
    }

    fn tmp(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ps2e-recomp-{}-{tag}", std::process::id()))
    }

    #[test]
    fn capture_fn_writes_a_versioned_jsonl_oracle() {
        let mut sys = machine();
        let mut c = Controller::default();
        let out = tmp("oracle.jsonl");
        let line = format!("capture fn {F:08x} count 2 mem a2+0:8 mem {BUF:08x}:4 out {} max 5v", out.display());
        let r = c.execute(&mut sys, &line, false);
        assert!(r.ok, "{}", r.payload);
        let text = std::fs::read_to_string(&out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "header plus two calls: {text}");

        let head = json::parse(lines[0]).unwrap();
        assert_eq!(head.get("schema").unwrap().as_str(), Some("ps2-fn-oracle"));
        assert_eq!(head.get("v").unwrap().as_u64(), Some(1));
        assert_eq!(head.get("fn").unwrap().as_str(), Some("0x80100000"));
        let mems = head.get("mem").unwrap().as_arr().unwrap();
        assert_eq!(mems[0].get("expr").unwrap().as_str(), Some("a2+0:8"));
        assert_eq!(mems[0].get("len").unwrap().as_u64(), Some(8));

        let call = json::parse(lines[1]).unwrap();
        assert_eq!(call.get("idx").unwrap().as_u64(), Some(0));
        let regs = call.get("in").unwrap().get("regs").unwrap();
        assert_eq!(regs.get("a0").unwrap().as_str(), Some("0x00000000000000000000000000000003"));
        assert_eq!(regs.get("a1").unwrap().as_str(), Some("0x00000000000000000000000000000004"));
        assert!(regs.get("sp").is_some() && regs.get("gp").is_some() && regs.get("ra").is_some());
        assert!(regs.get("t3").is_some());
        let fpr = call.get("in").unwrap().get("fpr").unwrap();
        assert_eq!(fpr.as_obj().unwrap().len(), 32);
        let out_regs = call.get("out").unwrap().get("regs").unwrap();
        assert_eq!(out_regs.get("v0").unwrap().as_str(), Some("0x00000000000000000000000000000007"));
        assert!(call.get("out").unwrap().get("fpr").unwrap().get("f0").is_some());
        let omem = call.get("out").unwrap().get("mem").unwrap().as_arr().unwrap();
        assert_eq!(omem[0].get("id").unwrap().as_u64(), Some(0));
        assert_eq!(omem[0].get("data").unwrap().as_str(), Some("0700000000000000"));
        assert_eq!(omem[1].get("data").unwrap().as_str(), Some("07000000"));
        let imem = call.get("in").unwrap().get("mem").unwrap().as_arr().unwrap();
        assert_eq!(imem[0].get("data").unwrap().as_str(), Some("0000000000000000"));
        let _ = std::fs::remove_file(out);
    }

    /// The example in docs/PARITY_WORKFLOW.md is a real capture; regenerate
    /// it with PS2E_UPDATE_GOLDEN=1 when the schema changes on purpose.
    #[test]
    fn the_documented_example_is_a_current_capture() {
        let mut sys = machine();
        let mut c = Controller::default();
        let out = tmp("golden.jsonl");
        let line = format!("capture fn {F:08x} count 2 mem a2+0:8 out {} max 5v", out.display());
        assert!(c.execute(&mut sys, &line, false).ok);
        let got = std::fs::read_to_string(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/examples/parity/adder.expected.jsonl");
        if std::env::var_os("PS2E_UPDATE_GOLDEN").is_some() {
            std::fs::write(path, &got).unwrap();
        }
        assert_eq!(got, std::fs::read_to_string(path).unwrap());
    }

    /// Breakpoint sessions step the machine differently from a free run, so
    /// `count` has to hold there too.
    #[test]
    fn capture_count_is_exact_with_a_breakpoint_set() {
        let mut sys = machine();
        let mut c = Controller::default();
        let out = tmp("exact.jsonl");
        // The machine sits on this breakpoint, which must not end the capture.
        assert!(c.execute(&mut sys, &format!("break add ee {MAIN:08x}"), false).ok);
        let r = c.execute(&mut sys, &format!("capture fn {F:08x} count 1 out {} max 5v", out.display()), false);
        assert!(r.ok && r.payload.contains("stopped by count"), "{}", r.payload);
        assert_eq!(std::fs::read_to_string(&out).unwrap().lines().count(), 2);
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn a_breakpoint_during_capture_is_reported() {
        let mut sys = machine();
        let mut c = Controller::default();
        let out = tmp("break.jsonl");
        // The return address of the first call.
        let at = MAIN + 0x10;
        assert!(c.execute(&mut sys, &format!("break add ee {at:08x}"), false).ok);
        let cap = format!("capture fn {F:08x} count 2 out {} max 5v", out.display());
        let r = c.execute(&mut sys, &cap, false);
        assert!(r.ok && r.payload.contains("stopped by break"), "{}", r.payload);
        assert!(r.payload.contains(&format!("pc={at:#010x}")), "{}", r.payload);
        let r = c.execute(&mut sys, &format!("{cap} json"), false);
        let v = json::parse(&r.payload).unwrap();
        assert_eq!(v.get("calls").unwrap().as_u64(), Some(1), "{}", r.payload);
        assert_eq!(v.get("stopped").unwrap().as_str(), Some("max"));
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn capture_json_reply_is_one_line() {
        let mut sys = machine();
        let mut c = Controller::default();
        let out = tmp("json.jsonl");
        let r = c.execute(&mut sys, &format!("capture fn {F:08x} count 1 out {} max 5v json", out.display()), false);
        assert!(r.ok, "{}", r.payload);
        assert!(!r.payload.contains('\n'));
        let v = json::parse(&r.payload).unwrap();
        assert_eq!(v.get("calls").unwrap().as_u64(), Some(1));
        assert_eq!(v.get("fn").unwrap().as_str(), Some("0x80100000"));
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn capture_does_not_change_the_machine() {
        let mut a = machine();
        let mut b = machine();
        let mut ca = Controller::default();
        let mut cb = Controller::default();
        let out = tmp("same.jsonl");
        // count is out of reach, so the capture runs the full span.
        let r = cb.execute(&mut b, &format!("capture fn {F:08x} count 999 out {} max 3v", out.display()), false);
        assert!(r.ok, "{}", r.payload);
        assert!(ca.execute(&mut a, "run 3v", false).ok);
        assert_eq!(a.cycles, b.cycles);
        assert_eq!(a.ee.pc, b.ee.pc);
        assert_eq!(a.ee.gpr, b.ee.gpr);
        let fa = ca.execute(&mut a, "framehash", false).payload;
        let fb = cb.execute(&mut b, "framehash", false).payload;
        assert_eq!(fa, fb);
        assert_eq!(ca.execute(&mut a, "state json", false).payload.replace("\"vblanks\":3", ""),
                   cb.execute(&mut b, "state json", false).payload.replace("\"vblanks\":3", ""));
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn capture_rejects_bad_input() {
        let mut sys = machine();
        let mut c = Controller::default();
        for bad in [
            "capture fn",
            "capture fn zzzz out x max 1v",
            "capture fn 80100000 out x",
            "capture fn 80100000 max 1v",
            "capture fn 80100000 mem nope:4 out x max 1v",
            "capture fn 80100000 mem a0+0x10 out x max 1v",
        ] {
            assert!(!c.execute(&mut sys, bad, false).ok, "{bad}");
        }
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = vec![b'a'; 1000];
        assert_eq!(sha256_hex(&long), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    }

    fn run_ok(c: &mut Controller, sys: &mut Ps2System, line: &str) -> String {
        let r = c.execute(sys, line, false);
        assert!(r.ok, "{line}: {}", r.payload);
        r.payload
    }

    #[test]
    fn coverage_records_diffs_and_survives_stop() {
        let (a, b) = (tmp("cov-a"), tmp("cov-b"));
        // Idle: just the spin loop.
        let mut idle = machine();
        idle.ee.pc = MAIN + 0x1C;
        idle.ee.next_pc = MAIN + 0x20;
        let mut c = Controller::default();
        run_ok(&mut c, &mut idle, "cov start");
        run_ok(&mut c, &mut idle, "run 2000c");
        run_ok(&mut c, &mut idle, "cov stop");
        assert!(idle.probe_ref().is_none(), "disarmed, so the recompiler may run again");
        run_ok(&mut c, &mut idle, &format!("cov save {}", a.display()));
        // Active: the same run through the calls.
        let mut active = machine();
        let mut c2 = Controller::default();
        run_ok(&mut c2, &mut active, "cov start");
        run_ok(&mut c2, &mut active, "run 2000c");
        // Saving while armed keeps recording.
        run_ok(&mut c2, &mut active, &format!("cov save {}", b.display()));
        assert!(active.probe_ref().is_some());
        let diff = run_ok(&mut c, &mut idle, &format!("cov diff {} {}", a.display(), b.display()));
        assert!(diff.contains("+f 80100000"), "{diff}");
        assert!(diff.contains("+b 80100000-8010000c"), "{diff}");
        assert!(!diff.contains("\n-f"), "{diff}");
        let j = run_ok(&mut c, &mut idle, &format!("cov diff {} {} json", a.display(), b.display()));
        let v = json::parse(&j).unwrap();
        let funcs = v.get("only_b").unwrap().get("funcs").unwrap().as_arr().unwrap();
        assert_eq!(funcs[0].get("addr").unwrap().as_str(), Some("0x80100000"));
        assert_eq!(funcs[0].get("hits").unwrap().as_u64(), Some(2));
        assert!(!c.execute(&mut idle, "cov diff /nonexistent/x /nonexistent/y", false).ok);
        let _ = (std::fs::remove_file(a), std::fs::remove_file(b));
    }

    #[test]
    fn call_trace_streams_to_a_file_and_stops_at_its_cap() {
        let out = tmp("trace.jsonl");
        let mut sys = machine();
        let mut c = Controller::default();
        run_ok(&mut c, &mut sys, &format!("trace calls start out {} range {F:08x}-{:08x}", out.display(), F + 0x10));
        run_ok(&mut c, &mut sys, "run 2000c");
        let r = run_ok(&mut c, &mut sys, "trace calls stop json");
        let v = json::parse(&r).unwrap();
        assert_eq!(v.get("events").unwrap().as_u64(), Some(4), "two calls and two returns of F: {r}");
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(text.lines().count(), 4);
        let first = json::parse(text.lines().next().unwrap()).unwrap();
        assert_eq!(first.get("t").unwrap().as_str(), Some("call"));
        assert_eq!(first.get("callee").unwrap().as_str(), Some("0x80100000"));
        assert_eq!(first.get("a1").unwrap().as_str(), Some("0x4"));

        // A cap of 1: one event, truncated, and the machine is released.
        let mut sys = machine();
        run_ok(&mut c, &mut sys, &format!("trace calls start out {} cap 1", out.display()));
        run_ok(&mut c, &mut sys, "run 2000c");
        assert!(sys.probe_ref().is_none(), "a full trace disarms itself");
        let r = run_ok(&mut c, &mut sys, "trace calls stop json");
        assert!(r.contains("\"truncated\":true") && r.contains("\"events\":1"), "{r}");
        let _ = std::fs::remove_file(out);
    }

    #[test]
    fn memsnap_diff_coalesces_and_caps() {
        let mut sys = machine();
        let mut c = Controller::default();
        run_ok(&mut c, &mut sys, "memsnap save @0");
        run_ok(&mut c, &mut sys, "poke 00300000 01");
        run_ok(&mut c, &mut sys, "poke 00300002 02");
        run_ok(&mut c, &mut sys, "poke 00301000 03");
        let d = run_ok(&mut c, &mut sys, "memsnap diff @0 live");
        assert!(d.starts_with("3 bytes changed in 2 ranges"), "{d}");
        assert!(d.contains("00300000 len=3 old=000000 new=010002"), "{d}");
        assert!(d.contains("00301000 len=1 old=00 new=03"), "{d}");
        run_ok(&mut c, &mut sys, "memsnap save @1");
        let j = run_ok(&mut c, &mut sys, "memsnap diff @0 @1 max 1 json");
        let v = json::parse(&j).unwrap();
        assert_eq!(v.get("ranges").unwrap().as_u64(), Some(2));
        assert_eq!(v.get("shown").unwrap().as_u64(), Some(1));
        assert_eq!(v.get("truncated"), Some(&json::Value::Bool(true)));
        // A range limits the comparison.
        let d = run_ok(&mut c, &mut sys, "memsnap diff @0 @1 00301000:16");
        assert!(d.starts_with("1 bytes changed in 1 ranges"), "{d}");
        assert!(!c.execute(&mut sys, "memsnap diff @0 @9", false).ok);
        assert!(!c.execute(&mut sys, "memsnap diff @0 @5", false).ok);
    }

    #[test]
    fn dump_writes_raw_bytes_and_an_elf_that_loads_at_the_base() {
        let mut sys = machine();
        let mut c = Controller::default();
        run_ok(&mut c, &mut sys, "poke 00400000 00112233445566778899aabbccddeeff");
        let (raw, elf) = (tmp("dump.bin"), tmp("dump.elf"));
        let r = run_ok(&mut c, &mut sys, &format!("dump ram 00400000:16 {}", raw.display()));
        let bytes = std::fs::read(&raw).unwrap();
        assert_eq!(bytes, (0u8..16).map(|i| i * 0x11).collect::<Vec<_>>());
        assert!(r.contains("base=0x00400000") && r.contains(&sha256_hex(&bytes)), "{r}");
        let r = run_ok(&mut c, &mut sys, &format!("dump elf-overlay 00400000-00400010 {} json", elf.display()));
        let v = json::parse(&r).unwrap();
        assert_eq!(v.get("sha256").unwrap().as_str(), Some(sha256_hex(&bytes).as_str()));
        let e = std::fs::read(&elf).unwrap();
        assert_eq!(&e[..4], b"\x7fELF");
        assert_eq!(u16::from_le_bytes([e[18], e[19]]), 8, "EM_MIPS");
        let word = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().unwrap());
        assert_eq!(word(24), 0x0040_0000, "entry");
        // The one program header: PT_LOAD of 16 bytes at the base.
        assert_eq!((word(52), word(60), word(68)), (1, 0x0040_0000, 16));
        let off = word(56) as usize;
        assert_eq!(&e[off..off + 16], &bytes[..]);
        assert!(!c.execute(&mut sys, "dump ram nonsense out", false).ok);
        let _ = (std::fs::remove_file(raw), std::fs::remove_file(elf));
    }
}
