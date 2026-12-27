//! The worked example from docs/PARITY_WORKFLOW.md: a capture of a tiny
//! function (`docs/examples/parity/adder.expected.jsonl`), a correct port
//! and a deliberately wrong one replayed through the same harness, and
//! `ps2ctl compare` telling them apart.

#[path = "../src/json.rs"]
#[allow(dead_code)]
mod json;

use std::process::Command;

/// The function under test on the PS2: `*a2 = a0 + a1; return a0 + a1`.
fn adder(a0: u32, a1: u32) -> (u32, u32) {
    let sum = a0.wrapping_add(a1);
    (sum, sum)
}

/// A port with a bug that only shows for large first arguments.
fn adder_wrong(a0: u32, a1: u32) -> (u32, u32) {
    let sum = a0.wrapping_add(a1);
    if a0 > 10 { (sum + 1, sum + 1) } else { (sum, sum) }
}

/// What a port's test harness does: read each expected call's inputs, run
/// the port, write the same schema. It leaves out v1, f0 and the pointer
/// values, which a port has no reason to reproduce.
fn harness(expected: &str, port: fn(u32, u32) -> (u32, u32)) -> String {
    let mut out = String::from("{\"schema\":\"ps2-fn-oracle\",\"v\":1,\"engine\":\"example-port\"}\n");
    for line in expected.lines().skip(1) {
        let call = json::parse(line).unwrap();
        let reg = |n: &str| {
            let s = call.get("in").unwrap().get("regs").unwrap().get(n).unwrap().as_str().unwrap();
            u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap()
        };
        let (v0, stored) = port(reg("a0"), reg("a1"));
        let mem: String = stored.to_le_bytes().iter().chain(&[0u8; 4]).map(|b| format!("{b:02x}")).collect();
        out += &format!(
            "{{\"v\":1,\"idx\":{},\"out\":{{\"regs\":{{\"v0\":\"{v0:#x}\"}},\"mem\":[{{\"id\":0,\"data\":\"{mem}\"}}]}}}}\n",
            call.get("idx").unwrap().as_u64().unwrap()
        );
    }
    out
}

fn compare(actual: &str, tag: &str) -> (i32, String) {
    let expected = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/examples/parity/adder.expected.jsonl");
    let path = std::env::temp_dir().join(format!("ps2e-parity-example-{}-{tag}.jsonl", std::process::id()));
    std::fs::write(&path, actual).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ps2ctl")).args(["compare", expected]).arg(&path).output().unwrap();
    let _ = std::fs::remove_file(path);
    (out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn a_correct_port_matches_and_says_what_it_did_not_compare() {
    let expected = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/examples/parity/adder.expected.jsonl")).unwrap();
    let (code, text) = compare(&harness(&expected, adder), "good");
    assert_eq!(code, 0, "{text}");
    assert!(text.starts_with("MATCH"), "{text}");
    assert!(text.contains("NOT COMPARED") && text.contains("v1") && text.contains("f0"), "{text}");
}

#[test]
fn a_wrong_port_diverges_at_the_second_call() {
    let expected = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/examples/parity/adder.expected.jsonl")).unwrap();
    let (code, text) = compare(&harness(&expected, adder_wrong), "bad");
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("DIVERGED at call idx 1"), "{text}");
    assert!(text.contains("out.regs.v0") && text.contains("expected: 0x12") && text.contains("actual:   0x13"), "{text}");
}
