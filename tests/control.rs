//! Drives the real program the way the desktop app does.

use std::io::{BufRead, BufReader, Lines};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// The tests run at the same time, so each needs its own folder for the certificate.
fn start(test: &str, port: u16) -> (Child, Lines<BufReader<ChildStdout>>) {
    let data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let mut host = Command::new(env!("CARGO_BIN_EXE_heliograph"))
        .args(["--control", "--test-pattern", "--port", &port.to_string()])
        .env("XDG_DATA_HOME", data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let events = BufReader::new(host.stdout.take().unwrap()).lines();
    (host, events)
}

fn exit_code(host: &mut Child) -> Option<i32> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if let Some(status) = host.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    host.kill().unwrap();
    panic!("the host did not end");
}

#[test]
fn reports_events_and_ends_with_its_input() {
    // Port 0 lets the system pick a free one.
    let (mut host, mut events) = start("events", 0);
    let mut event = || events.next().unwrap().unwrap();
    assert_eq!(event(), "view-only");
    assert!(event().starts_with("address https://"));
    assert_eq!(event().len(), "fingerprint ".len() + 32 * 3 - 1);
    assert_eq!(event().len(), "code ABCD-EFGH".len());

    drop(host.stdin.take());
    assert_eq!(exit_code(&mut host), Some(0));
}

#[test]
fn reports_a_busy_port_and_ends() {
    let taken = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let (mut host, events) = start("busy-port", port);
    let last = events.last().unwrap().unwrap();
    assert!(
        last.starts_with(&format!("error cannot use port {port}: ")),
        "{last}"
    );
    assert_eq!(exit_code(&mut host), Some(1));
}
