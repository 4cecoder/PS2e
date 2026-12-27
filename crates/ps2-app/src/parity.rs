//! `ps2ctl compare`: offline comparison of two function-oracle files (see
//! docs/PARITY_WORKFLOW.md). `expected` is what `capture fn` wrote;
//! `actual` has the same schema and comes from a port's own test harness.
//!
//! The comparison is exact unless the caller says otherwise, and every
//! relaxation (tolerance, mask, ignored field or range) is echoed in the
//! report, so a loosened run cannot pass for an exact one. A field the
//! actual file leaves out is counted as "not compared", never as matched.

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use crate::json::{self, Value};

/// Oracle schema version this reader understands.
pub const SCHEMA_VERSION: u64 = 1;

#[derive(Default, Clone, Debug)]
pub struct Options {
    /// Field -> (absolute, relative) tolerance, read as f32.
    pub tol: Vec<(String, f64, f64)>,
    /// Whole fields left out of the comparison.
    pub ignore_fields: Vec<String>,
    /// (`mem<id>`, first byte, one past the last) left out.
    pub ignore_ranges: Vec<(String, usize, usize)>,
    /// Field -> bits kept before comparing.
    pub masks: Vec<(String, u128)>,
}

impl Options {
    /// Parse one `--tol name=abs[/rel]`.
    pub fn add_tol(&mut self, s: &str) -> Result<(), String> {
        let bad = || format!("bad --tol '{s}' (want field=abs[/rel])");
        let (name, v) = s.split_once('=').ok_or_else(bad)?;
        let (abs, rel) = v.split_once('/').unwrap_or((v, "0"));
        let abs: f64 = abs.parse().map_err(|_| bad())?;
        let rel: f64 = rel.parse().map_err(|_| bad())?;
        if !(abs >= 0.0 && rel >= 0.0) {
            return Err(bad());
        }
        self.tol.push((name.into(), abs, rel));
        Ok(())
    }

    /// Parse one `--ignore name` or `--ignore mem<id>:<lo>-<hi>` (byte
    /// offsets, decimal or 0x).
    pub fn add_ignore(&mut self, s: &str) -> Result<(), String> {
        let bad = || format!("bad --ignore '{s}' (want field or mem<id>:<lo>-<hi>)");
        match s.split_once(':') {
            None => self.ignore_fields.push(s.into()),
            Some((name, r)) => {
                let (lo, hi) = r.split_once('-').ok_or_else(bad)?;
                let (lo, hi) = (num(lo).ok_or_else(bad)? as usize, num(hi).ok_or_else(bad)? as usize);
                if lo >= hi {
                    return Err(bad());
                }
                self.ignore_ranges.push((name.into(), lo, hi));
            }
        }
        Ok(())
    }

    /// Parse one `--mask name=0x<bits>`.
    pub fn add_mask(&mut self, s: &str) -> Result<(), String> {
        let bad = || format!("bad --mask '{s}' (want field=0x<bits>)");
        let (name, m) = s.split_once('=').ok_or_else(bad)?;
        self.masks.push((name.into(), hex_u128(m).ok_or_else(bad)?));
        Ok(())
    }

    fn is_exact(&self) -> bool {
        self.tol.is_empty() && self.ignore_fields.is_empty() && self.ignore_ranges.is_empty() && self.masks.is_empty()
    }
}

fn num(s: &str) -> Option<u64> {
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

fn hex_u128(s: &str) -> Option<u128> {
    let h = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if h.is_empty() || h.len() > 32 {
        return None;
    }
    u128::from_str_radix(h, 16).ok()
}

/// A register value: a hex string (up to 128 bits) or a JSON integer.
fn reg_value(v: &Value) -> Option<u128> {
    match v {
        Value::Str(s) => hex_u128(s),
        Value::Num(_, Some(i)) => Some(u128::from(*i)),
        _ => None,
    }
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

#[derive(Debug, Clone)]
pub struct Divergence {
    pub idx: u64,
    pub field: String,
    pub offset: Option<usize>,
    pub expected: String,
    pub actual: String,
    pub expected_f32: Option<f32>,
    pub actual_f32: Option<f32>,
    /// The expected file's `in` object for the call.
    pub inputs: Value,
    /// Other fields of the same call that also differ.
    pub also: Vec<String>,
}

#[derive(Default, Debug)]
pub struct Report {
    pub function: Option<String>,
    pub expected_calls: u64,
    pub actual_calls: u64,
    /// Calls with at least one field compared.
    pub compared: u64,
    pub matched: u64,
    pub diverged: u64,
    /// Calls present on both sides in which no field could be compared.
    pub uncompared: u64,
    pub missing: u64,
    pub extra: u64,
    pub fields_compared: u64,
    /// Field -> calls in which the actual file did not provide it.
    pub not_compared: BTreeMap<String, u64>,
    pub first: Option<Divergence>,
}

impl Report {
    /// Every field the reference recorded was compared or explicitly ignored.
    pub fn is_complete(&self) -> bool {
        self.not_compared.is_empty() && self.uncompared == 0
    }
}

struct Call {
    idx: u64,
    v: Value,
}

fn load(text: &str, what: &str) -> Result<(Option<Value>, Vec<Call>), String> {
    let mut header = None;
    let mut calls = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let v = json::parse(line).map_err(|e| format!("{what} line {}: {e}", n + 1))?;
        if v.as_obj().is_none() {
            return Err(format!("{what} line {}: not an object", n + 1));
        }
        match v.get("v").and_then(Value::as_u64) {
            Some(SCHEMA_VERSION) => {}
            Some(other) => return Err(format!("{what} line {}: schema version {other} not supported (this reads {SCHEMA_VERSION})", n + 1)),
            None => return Err(format!("{what} line {}: missing schema version \"v\"", n + 1)),
        }
        if let Some(s) = v.get("schema") {
            if s.as_str() != Some("ps2-fn-oracle") {
                return Err(format!("{what} line {}: unknown schema {}", n + 1, json::to_string(s)));
            }
            header = Some(v);
        } else {
            let idx = v.get("idx").and_then(Value::as_u64).unwrap_or(calls.len() as u64);
            calls.push(Call { idx, v });
        }
    }
    Ok((header, calls))
}

fn f32_of(bits: u32) -> Option<f32> {
    let f = f32::from_bits(bits);
    (f.is_finite() && (f == 0.0 || (1e-12..1e12).contains(&f.abs()))).then_some(f)
}

fn tol_for<'a>(o: &'a Options, name: &str) -> Option<(f64, f64)> {
    o.tol.iter().find(|(n, ..)| n == name).map(|&(_, a, r)| (a, r))
}

fn close(e: f32, a: f32, (abs, rel): (f64, f64)) -> bool {
    if e.is_nan() && a.is_nan() {
        return true;
    }
    let (e, a) = (f64::from(e), f64::from(a));
    (e - a).abs() <= abs + rel * e.abs()
}

fn hex_of(v: u128) -> String {
    if v > u128::from(u64::MAX) { format!("{v:#034x}") } else { format!("{v:#x}") }
}

/// Compare two oracle files.
pub fn compare(expected: &str, actual: &str, o: &Options) -> Result<Report, String> {
    let (eh, ecalls) = load(expected, "expected")?;
    let (_, acalls) = load(actual, "actual")?;
    let mut r = Report {
        function: eh.as_ref().and_then(|h| h.get("fn")).and_then(Value::as_str).map(str::to_owned),
        expected_calls: ecalls.len() as u64,
        actual_calls: acalls.len() as u64,
        ..Report::default()
    };
    let amap: BTreeMap<u64, &Call> = acalls.iter().map(|c| (c.idx, c)).collect();
    let emap: BTreeMap<u64, &Call> = ecalls.iter().map(|c| (c.idx, c)).collect();
    if amap.len() != acalls.len() || emap.len() != ecalls.len() {
        return Err("duplicate call idx in an input file".into());
    }
    let ids: BTreeSet<u64> = amap.keys().chain(emap.keys()).copied().collect();
    for id in ids {
        let (e, a) = (emap.get(&id), amap.get(&id));
        let compared_before = r.compared;
        let divs = match (e, a) {
            (Some(e), Some(a)) => compare_call(&e.v, &a.v, o, &mut r, id),
            (Some(e), None) => {
                r.missing += 1;
                vec![call_div(id, "call", "present", "missing from actual", &e.v)]
            }
            (None, Some(a)) => {
                r.extra += 1;
                vec![call_div(id, "call", "absent", "extra call in actual", &a.v)]
            }
            (None, None) => unreachable!(),
        };
        if divs.is_empty() {
            if r.compared > compared_before {
                r.matched += 1;
            } else {
                r.uncompared += 1;
            }
        } else {
            r.diverged += 1;
            if r.first.is_none() {
                let mut d = divs[0].clone();
                d.also = divs[1..].iter().map(|x| x.field.clone()).collect();
                r.first = Some(d);
            }
        }
    }
    Ok(r)
}

fn call_div(idx: u64, field: &str, e: &str, a: &str, v: &Value) -> Divergence {
    Divergence {
        idx,
        field: field.into(),
        offset: None,
        expected: e.into(),
        actual: a.into(),
        expected_f32: None,
        actual_f32: None,
        inputs: v.get("in").cloned().unwrap_or(Value::Null),
        also: Vec::new(),
    }
}

fn compare_call(e: &Value, a: &Value, o: &Options, r: &mut Report, idx: u64) -> Vec<Divergence> {
    let mut out = Vec::new();
    let mut any = false;
    let inputs = e.get("in").cloned().unwrap_or(Value::Null);
    let eo = e.get("out").filter(|v| v.as_obj().is_some());
    let ao = a.get("out").filter(|v| v.as_obj().is_some());
    let Some(eo) = eo else {
        // The reference never saw this call return: nothing to compare.
        *r.not_compared.entry("out (expected call did not return)".into()).or_default() += 1;
        return out;
    };
    if a.get("out") == Some(&Value::Null) {
        return vec![call_div(idx, "out", "returned", "did not return", e)];
    }
    for (kind, bits32) in [("regs", false), ("fpr", true)] {
        let Some(fields) = eo.get(kind).and_then(Value::as_obj) else { continue };
        for (name, ev) in fields {
            if o.ignore_fields.contains(name) {
                continue;
            }
            let av = ao.and_then(|x| x.get(kind)).and_then(|m| m.get(name));
            let (Some(ev), Some(av)) = (reg_value(ev), av.and_then(reg_value)) else {
                *r.not_compared.entry(name.clone()).or_default() += 1;
                continue;
            };
            any = true;
            r.fields_compared += 1;
            let mask = o.masks.iter().find(|(n, _)| n == name).map_or(u128::MAX, |m| m.1);
            let (em, am) = (ev & mask, av & mask);
            let ok = em == am
                || tol_for(o, name).is_some_and(|t| close(f32::from_bits(em as u32), f32::from_bits(am as u32), t));
            if !ok {
                let eb = em as u32;
                let ab = am as u32;
                out.push(Divergence {
                    idx,
                    field: format!("out.{kind}.{name}"),
                    offset: None,
                    expected: hex_of(ev),
                    actual: hex_of(av),
                    expected_f32: (bits32 || ev <= u128::from(u32::MAX)).then(|| f32_of(eb)).flatten(),
                    actual_f32: (bits32 || av <= u128::from(u32::MAX)).then(|| f32_of(ab)).flatten(),
                    inputs: inputs.clone(),
                    also: Vec::new(),
                });
            }
        }
    }
    if let Some(mems) = eo.get("mem").and_then(Value::as_arr) {
        for (pos, em) in mems.iter().enumerate() {
            let id = em.get("id").and_then(Value::as_u64).unwrap_or(pos as u64);
            let name = format!("mem{id}");
            if o.ignore_fields.contains(&name) {
                continue;
            }
            let am = ao
                .and_then(|x| x.get("mem"))
                .and_then(Value::as_arr)
                .and_then(|l| l.iter().find(|m| m.get("id").and_then(Value::as_u64) == Some(id)));
            let ed = em.get("data").and_then(Value::as_str).and_then(decode_hex);
            let ad = am.and_then(|m| m.get("data")).and_then(Value::as_str).and_then(decode_hex);
            let (Some(ed), Some(ad)) = (ed, ad) else {
                *r.not_compared.entry(name).or_default() += 1;
                continue;
            };
            any = true;
            r.fields_compared += 1;
            if ed.len() != ad.len() {
                out.push(Divergence {
                    idx,
                    field: format!("out.mem[{id}].len"),
                    offset: None,
                    expected: ed.len().to_string(),
                    actual: ad.len().to_string(),
                    expected_f32: None,
                    actual_f32: None,
                    inputs: inputs.clone(),
                    also: Vec::new(),
                });
                continue;
            }
            let ignored = |i: usize| o.ignore_ranges.iter().any(|(n, lo, hi)| *n == name && (*lo..*hi).contains(&i));
            let tol = tol_for(o, &name);
            let mut i = 0;
            while i < ed.len() {
                if ignored(i) || ed[i] == ad[i] {
                    i += 1;
                    continue;
                }
                if let Some(t) = tol {
                    let w = i & !3;
                    if w + 4 <= ed.len() {
                        let f = |d: &[u8]| f32::from_le_bytes(d[w..w + 4].try_into().unwrap());
                        if close(f(&ed), f(&ad), t) {
                            i = w + 4;
                            continue;
                        }
                    }
                }
                let w = i & !3;
                let word = |d: &[u8]| (w + 4 <= d.len()).then(|| u32::from_le_bytes(d[w..w + 4].try_into().unwrap()));
                out.push(Divergence {
                    idx,
                    field: format!("out.mem[{id}]"),
                    offset: Some(i),
                    expected: format!("{:#04x}", ed[i]),
                    actual: format!("{:#04x}", ad[i]),
                    expected_f32: word(&ed).and_then(f32_of),
                    actual_f32: word(&ad).and_then(f32_of),
                    inputs: inputs.clone(),
                    also: Vec::new(),
                });
                break;
            }
        }
    }
    if any {
        r.compared += 1;
    }
    out
}

fn opt_text(o: &Options) -> String {
    if o.is_exact() {
        return "comparison: exact".into();
    }
    let mut s = String::from("comparison: RELAXED");
    for (n, a, r) in &o.tol {
        s += &format!("\n  tolerance {n}: abs {a} rel {r} (read as f32)");
    }
    for n in &o.ignore_fields {
        s += &format!("\n  ignored field {n}");
    }
    for (n, lo, hi) in &o.ignore_ranges {
        s += &format!("\n  ignored range {n} bytes {lo}..{hi}");
    }
    for (n, m) in &o.masks {
        s += &format!("\n  mask {n} {m:#x}");
    }
    s
}

/// Human-readable report.
pub fn render_text(r: &Report, o: &Options) -> String {
    let mut s = String::new();
    if let Some(d) = &r.first {
        s += &format!("DIVERGED at call idx {} of {}\n", d.idx, r.function.as_deref().unwrap_or("?"));
        s += &format!("  field:    {}", d.field);
        if let Some(off) = d.offset {
            s += &format!(" byte offset {off} ({off:#x})");
        }
        let f = |x: Option<f32>| x.map_or(String::new(), |f| format!(" (f32 {f})"));
        s += &format!("\n  expected: {}{}\n  actual:   {}{}\n", d.expected, f(d.expected_f32), d.actual, f(d.actual_f32));
        if !d.also.is_empty() {
            s += &format!("  also differing in this call: {}\n", d.also.join(", "));
        }
        s += &format!("  inputs:   {}\n", json::to_string(&d.inputs));
    } else {
        s += if r.is_complete() { "MATCH\n" } else { "MATCH, PARTIAL: some fields were not compared, see below\n" };
    }
    s += &format!(
        "summary: expected {} calls, actual {}; compared {}, matched {}, diverged {} (missing {}, extra {}), not compared {}; {} fields compared\n",
        r.expected_calls,
        r.actual_calls,
        r.compared,
        r.matched,
        r.diverged,
        r.missing,
        r.extra,
        r.uncompared,
        r.fields_compared
    );
    if !r.not_compared.is_empty() {
        let list: Vec<String> = r.not_compared.iter().map(|(k, v)| format!("{k} in {v} calls")).collect();
        s += &format!("NOT COMPARED (absent from actual): {}\n", list.join(", "));
    }
    s += &opt_text(o);
    s
}

/// One-line JSON report.
pub fn render_json(r: &Report, o: &Options) -> String {
    let q = json::quote;
    let first = match &r.first {
        None => "null".into(),
        Some(d) => format!(
            "{{\"idx\":{},\"field\":{},\"offset\":{},\"expected\":{},\"actual\":{},\"expected_f32\":{},\"actual_f32\":{},\"also\":[{}],\"inputs\":{}}}",
            d.idx,
            q(&d.field),
            d.offset.map_or("null".into(), |o| o.to_string()),
            q(&d.expected),
            q(&d.actual),
            d.expected_f32.map_or("null".into(), |f| f.to_string()),
            d.actual_f32.map_or("null".into(), |f| f.to_string()),
            d.also.iter().map(|x| q(x)).collect::<Vec<_>>().join(","),
            json::to_string(&d.inputs),
        ),
    };
    let nc: Vec<String> = r.not_compared.iter().map(|(k, v)| format!("{}:{v}", q(k))).collect();
    let tol: Vec<String> = o.tol.iter().map(|(n, a, rl)| format!("{{\"field\":{},\"abs\":{a},\"rel\":{rl}}}", q(n))).collect();
    let ign: Vec<String> = o
        .ignore_fields
        .iter()
        .map(|n| q(n))
        .chain(o.ignore_ranges.iter().map(|(n, lo, hi)| q(&format!("{n}:{lo}-{hi}"))))
        .collect();
    let mask: Vec<String> = o.masks.iter().map(|(n, m)| format!("{{\"field\":{},\"mask\":{}}}", q(n), q(&format!("{m:#x}")))).collect();
    format!(
        "{{\"result\":{},\"complete\":{},\"calls_not_compared\":{},\"exact\":{},\"fn\":{},\"expected_calls\":{},\"actual_calls\":{},\"compared\":{},\"matched\":{},\"diverged\":{},\"missing\":{},\"extra\":{},\"fields_compared\":{},\"not_compared\":{{{}}},\"tolerances\":[{}],\"ignored\":[{}],\"masks\":[{}],\"first\":{first}}}",
        q(if r.first.is_some() { "diverged" } else { "match" }),
        r.is_complete(),
        r.uncompared,
        o.is_exact(),
        r.function.as_deref().map_or("null".into(), q),
        r.expected_calls,
        r.actual_calls,
        r.compared,
        r.matched,
        r.diverged,
        r.missing,
        r.extra,
        r.fields_compared,
        nc.join(","),
        tol.join(","),
        ign.join(","),
        mask.join(","),
    )
}

/// `ps2ctl compare` entry: returns (output, exit code).
pub fn run(args: &[String]) -> (String, i32) {
    let usage = "usage: ps2ctl compare <expected.jsonl> <actual.jsonl> [--tol field=abs[/rel]]... [--ignore field|memN:lo-hi]... [--mask field=0xbits]... [json]";
    let mut files = Vec::new();
    let mut o = Options::default();
    let mut json_out = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let res = match a.as_str() {
            "json" => {
                json_out = true;
                Ok(())
            }
            "--tol" => it.next().ok_or("--tol needs a value".to_string()).and_then(|v| o.add_tol(v)),
            "--ignore" => it.next().ok_or("--ignore needs a value".to_string()).and_then(|v| o.add_ignore(v)),
            "--mask" => it.next().ok_or("--mask needs a value".to_string()).and_then(|v| o.add_mask(v)),
            f if f.starts_with("--") => Err(format!("unknown option {f}")),
            f => {
                files.push(f.to_string());
                Ok(())
            }
        };
        if let Err(e) = res {
            return (format!("{e}\n{usage}"), 2);
        }
    }
    let [e, a] = files.as_slice() else { return (usage.into(), 2) };
    let read = |p: &str| std::fs::read_to_string(p).map_err(|e| format!("read {p}: {e}"));
    let report = read(e).and_then(|e| read(a).map(|a| (e, a))).and_then(|(e, a)| compare(&e, &a, &o));
    match report {
        Err(e) => (e, 2),
        Ok(r) if r.expected_calls == 0 && r.actual_calls == 0 => ("no calls in either file".into(), 2),
        Ok(r) if r.fields_compared == 0 && r.first.is_none() => {
            ("nothing was compared: the actual file provides none of the expected fields".into(), 2)
        }
        Ok(r) => {
            let text = if json_out { render_json(&r, &o) } else { render_text(&r, &o) };
            (text, i32::from(r.first.is_some()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = r#"{"schema":"ps2-fn-oracle","v":1,"fn":"0x80100000","mem":[{"id":0,"expr":"a2+0:8","len":8}]}"#;

    fn call(idx: u64, v0: &str, v1: Option<&str>, f0: &str, mem: &str) -> String {
        let v1 = v1.map_or(String::new(), |v| format!(",\"v1\":\"{v}\""));
        format!(
            "{{\"v\":1,\"idx\":{idx},\"in\":{{\"regs\":{{\"a0\":\"0x3\"}}}},\"out\":{{\"regs\":{{\"v0\":\"{v0}\"{v1}}},\"fpr\":{{\"f0\":\"{f0}\"}},\"mem\":[{{\"id\":0,\"data\":\"{mem}\"}}]}}}}"
        )
    }

    fn file(calls: &[String]) -> String {
        format!("{HEAD}\n{}\n", calls.join("\n"))
    }

    #[test]
    fn identical_files_match_and_omitted_fields_are_not_compared() {
        let e = file(&[call(0, "0x7", Some("0x7"), "0x3f800000", "0700000000000000")]);
        // The port gives v0 as a short hex number and leaves out v1.
        let a = file(&[call(0, "0x07", None, "0x3f800000", "0700000000000000")]);
        let r = compare(&e, &a, &Options::default()).unwrap();
        assert!(r.first.is_none());
        assert_eq!((r.matched, r.compared, r.diverged), (1, 1, 0));
        assert_eq!(r.not_compared.get("v1"), Some(&1));
        let text = render_text(&r, &Options::default());
        assert!(text.contains("NOT COMPARED") && text.contains("v1"), "{text}");
        assert!(text.contains("comparison: exact"));
    }

    #[test]
    fn a_call_with_nothing_compared_is_not_a_match() {
        let e = file(&[call(0, "0x7", None, "0x0", "00"), call(1, "0x9", None, "0x0", "00")]);
        let a = file(&[call(0, "0x7", None, "0x0", "00"), "{\"v\":1,\"idx\":1,\"out\":{}}".into()]);
        let r = compare(&e, &a, &Options::default()).unwrap();
        assert_eq!((r.compared, r.matched, r.diverged, r.uncompared), (1, 1, 0, 1));
        let text = render_text(&r, &Options::default());
        assert!(text.starts_with("MATCH, PARTIAL"), "{text}");
        let j = json::parse(&render_json(&r, &Options::default())).unwrap();
        assert_eq!(j.get("complete"), Some(&Value::Bool(false)));
    }

    #[test]
    fn a_port_call_that_never_returned_diverges() {
        let e = file(&[call(0, "0x7", None, "0x0", "00")]);
        let a = file(&["{\"v\":1,\"idx\":0,\"out\":null}".into()]);
        let d = compare(&e, &a, &Options::default()).unwrap().first.expect("diverges");
        assert_eq!((d.field.as_str(), d.actual.as_str()), ("out", "did not return"));
    }

    #[test]
    fn a_full_match_is_complete() {
        let e = file(&[call(0, "0x7", None, "0x0", "00")]);
        let r = compare(&e, &e, &Options::default()).unwrap();
        assert!(render_text(&r, &Options::default()).starts_with("MATCH\n"));
        let j = json::parse(&render_json(&r, &Options::default())).unwrap();
        assert_eq!(j.get("complete"), Some(&Value::Bool(true)));
    }

    #[test]
    fn first_divergence_names_field_offset_and_inputs() {
        let e = file(&[
            call(0, "0x7", None, "0x3f800000", "0700000000000000"),
            call(1, "0x9", None, "0x3f800000", "0900000000000000"),
        ]);
        let a = file(&[
            call(0, "0x7", None, "0x3f800000", "0700000000000000"),
            call(1, "0x9", None, "0x3f800000", "090000000000803f"),
        ]);
        let r = compare(&e, &a, &Options::default()).unwrap();
        let d = r.first.as_ref().unwrap();
        assert_eq!((d.idx, d.field.as_str(), d.offset), (1, "out.mem[0]", Some(6)));
        assert_eq!(d.expected, "0x00");
        assert_eq!(d.actual, "0x80");
        assert_eq!((r.matched, r.diverged), (1, 1));
        assert!(json::to_string(&d.inputs).contains("a0"));
        let j = render_json(&r, &Options::default());
        assert!(!j.contains('\n'));
        let v = json::parse(&j).unwrap();
        assert_eq!(v.get("result").unwrap().as_str(), Some("diverged"));
        assert_eq!(v.get("first").unwrap().get("offset").unwrap().as_u64(), Some(6));
    }

    #[test]
    fn register_divergence_reports_f32_when_plausible() {
        let e = file(&[call(0, "0x7", None, "0x3f800000", "00")]);
        let a = file(&[call(0, "0x7", None, "0x40000000", "00")]);
        let r = compare(&e, &a, &Options::default()).unwrap();
        let d = r.first.unwrap();
        assert_eq!(d.field, "out.fpr.f0");
        assert_eq!((d.expected_f32, d.actual_f32), (Some(1.0), Some(2.0)));
    }

    #[test]
    fn missing_and_extra_calls_diverge() {
        let c = |i| call(i, "0x7", None, "0x0", "00");
        let r = compare(&file(&[c(0), c(1)]), &file(&[c(0)]), &Options::default()).unwrap();
        assert_eq!((r.missing, r.extra, r.first.as_ref().unwrap().idx), (1, 0, 1));
        let r = compare(&file(&[c(0)]), &file(&[c(0), c(1)]), &Options::default()).unwrap();
        assert_eq!((r.missing, r.extra), (0, 1));
        assert_eq!(r.first.unwrap().field, "call");
    }

    #[test]
    fn tolerances_ignores_and_masks_relax_and_are_listed() {
        let e = file(&[call(0, "0xffffffff80000000", None, "0x3f800000", "0000803f00000001")]);
        let a = file(&[call(0, "0x80000000", None, "0x3f800001", "0000803f000000ff")]);
        let exact = compare(&e, &a, &Options::default()).unwrap();
        assert_eq!(exact.diverged, 1);
        let mut o = Options::default();
        o.add_tol("f0=1e-6").unwrap();
        o.add_mask("v0=0xffffffff").unwrap();
        o.add_ignore("mem0:4-8").unwrap();
        let r = compare(&e, &a, &o).unwrap();
        assert!(r.first.is_none(), "{:?}", r.first);
        let text = render_text(&r, &o);
        assert!(text.contains("RELAXED") && text.contains("tolerance f0") && text.contains("mask v0") && text.contains("mem0 bytes 4..8"), "{text}");
        let j = json::parse(&render_json(&r, &o)).unwrap();
        assert_eq!(j.get("exact"), Some(&Value::Bool(false)));
        assert_eq!(j.get("tolerances").unwrap().as_arr().unwrap().len(), 1);
    }

    #[test]
    fn memory_tolerance_reads_f32_words() {
        let one = "0000803f";
        let near = "0100803f";
        let e = file(&[call(0, "0x1", None, "0x0", one)]);
        let a = file(&[call(0, "0x1", None, "0x0", near)]);
        assert_eq!(compare(&e, &a, &Options::default()).unwrap().diverged, 1);
        let mut o = Options::default();
        o.add_tol("mem0=1e-5").unwrap();
        assert_eq!(compare(&e, &a, &o).unwrap().diverged, 0);
    }

    #[test]
    fn bad_input_is_an_error() {
        let ok = file(&[call(0, "0x1", None, "0x0", "00")]);
        assert!(compare("not json", &ok, &Options::default()).is_err());
        assert!(compare(&ok, &ok.replace("\"v\":1", "\"v\":2"), &Options::default()).is_err());
        assert!(compare(&ok, &ok.replace("ps2-fn-oracle", "other"), &Options::default()).is_err());
    }

    #[test]
    fn run_maps_results_to_exit_codes() {
        let dir = std::env::temp_dir();
        let p = |n: &str| dir.join(format!("ps2e-parity-{}-{n}", std::process::id()));
        let (e, a, b) = (p("e"), p("a"), p("b"));
        std::fs::write(&e, file(&[call(0, "0x7", None, "0x0", "00")])).unwrap();
        std::fs::write(&a, file(&[call(0, "0x7", None, "0x0", "00")])).unwrap();
        std::fs::write(&b, file(&[call(0, "0x8", None, "0x0", "00")])).unwrap();
        let s = |x: &std::path::Path| x.display().to_string();
        assert_eq!(run(&[s(&e), s(&a)]).1, 0);
        assert_eq!(run(&[s(&e), s(&b), "json".into()]).1, 1);
        assert_eq!(run(&[s(&e), s(&dir.join("nope-missing"))]).1, 2);
        assert_eq!(run(&[s(&e)]).1, 2);
        for f in [e, a, b] {
            let _ = std::fs::remove_file(f);
        }
    }
}
