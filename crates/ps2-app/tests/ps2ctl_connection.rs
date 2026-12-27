//! `ps2ctl` must report a lost connection and exit with code 2, never panic:
//! unattended comparison runs depend on the exit code.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};

/// Run `ps2ctl` against a server that reads part of the command, sends
/// `reply`, and drops the connection. Unread input makes the close a TCP
/// reset instead of a clean end.
fn against(reply: &'static str, batch: bool) -> Output {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port().to_string();
    let peer = std::thread::spawn(move || {
        let (mut s, _) = server.accept().unwrap();
        s.read_exact(&mut [0u8; 1]).unwrap();
        s.write_all(reply.as_bytes()).unwrap();
        // Let the reply arrive before the reset discards it.
        std::thread::sleep(std::time::Duration::from_millis(100));
    });
    let mut c = Command::new(env!("CARGO_BIN_EXE_ps2ctl"));
    c.args(["--port", &port]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut c = if batch { c.arg("--batch") } else { c.args(["state", "json"]) }.spawn().unwrap();
    let mut stdin = c.stdin.take().unwrap();
    if batch {
        stdin.write_all(b"state json\n").unwrap();
    }
    drop(stdin);
    let out = c.wait_with_output().unwrap();
    peer.join().unwrap();
    out
}

fn is_reported(out: &Output) {
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{err}");
    assert!(err.starts_with("ps2ctl: connection"), "{err}");
}

#[test]
fn a_reset_before_the_status_exits_2() {
    is_reported(&against("", false));
    is_reported(&against("", true));
}

#[test]
fn a_reset_in_the_middle_of_a_reply_exits_2() {
    is_reported(&against("ok\nfirst line\n", false));
    is_reported(&against("ok\nfirst line\n", true));
}

#[test]
fn a_rejected_command_still_exits_1() {
    let out = against("err\nunknown command\n.\n", false);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "unknown command\n");
}
