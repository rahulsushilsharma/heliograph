//! Drives the real program with its test pattern, on the CPU. Set `GPU=1` to test the GPU instead.

use std::io::{Read, Write};
use std::process::{Child, ChildStdout, Command, Stdio};

struct Encoder {
    child: Child,
    out: ChildStdout,
}

impl Encoder {
    fn start() -> Self {
        Self::show("snow")
    }

    fn show(pattern: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_heliograph-encoder"))
            .args(std::env::var_os("GPU").is_none().then_some("software"))
            .args(["test", "640x360", pattern])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        Self { child, out }
    }

    fn send(&mut self, command: &str) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{command}").unwrap();
    }

    fn frame(&mut self) -> Vec<u8> {
        self.send("frame");
        let mut len = [0; 4];
        self.out.read_exact(&mut len).unwrap();
        let mut frame = vec![0; u32::from_be_bytes(len) as usize];
        self.out.read_exact(&mut frame).unwrap();
        frame
    }

    fn bytes(&mut self, frames: usize) -> usize {
        (0..frames).map(|_| self.frame().len()).sum()
    }

    /// Reads until a keyframe and returns its sequence header, which holds the size.
    fn keyframe(&mut self) -> (usize, Vec<u8>) {
        for n in 0..60 {
            let frame = self.frame();
            if nal(&frame, 5).is_some() {
                return (n, nal(&frame, 7).expect("keyframe has a sequence header"));
            }
        }
        panic!("no keyframe in 60 frames");
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn nal(frame: &[u8], kind: u8) -> Option<Vec<u8>> {
    let starts: Vec<usize> = (0..frame.len().saturating_sub(3))
        .filter(|&i| frame[i..i + 3] == [0, 0, 1])
        .map(|i| i + 3)
        .collect();
    let i = starts.iter().position(|&s| frame[s] & 31 == kind)?;
    let end = starts.get(i + 1).map_or(frame.len(), |next| next - 3);
    Some(frame[starts[i]..end].to_vec())
}

#[test]
fn obeys_commands_while_streaming() {
    let mut encoder = Encoder::start();
    let (first, native) = encoder.keyframe();
    assert_eq!(first, 0, "opens with a keyframe");

    for _ in 0..30 {
        assert!(nal(&encoder.frame(), 5).is_none(), "keyframe not asked for");
    }
    encoder.send("keyframe");
    let (delay, _) = encoder.keyframe();
    assert!(delay < 10, "keyframe came {delay} frames late");

    // The CPU encoder cannot squeeze noise below 27 Mbit/s.
    let rates = match std::env::var_os("GPU") {
        Some(_) => [20_000, 8_000],
        None => [60_000, 40_000],
    };
    for kbps in rates {
        encoder.send(&format!("bitrate {kbps}"));
        encoder.bytes(30);
        // 60 frames last one second.
        let actual = encoder.bytes(60) * 8 / 1000;
        assert!(
            actual.abs_diff(kbps) < kbps / 5,
            "{actual} kbit/s, not {kbps}"
        );
    }

    encoder.send("scale 320x180");
    let (_, small) = encoder.keyframe();
    assert_ne!(small, native);
    encoder.send("scale native");
    let (_, restored) = encoder.keyframe();
    assert_eq!(restored.len(), native.len());
    assert_ne!(restored, small);
}

#[test]
fn sends_no_filling_for_a_simple_picture() {
    let mut encoder = Encoder::show("ball");
    for _ in 0..30 {
        assert!(nal(&encoder.frame(), 12).is_none());
    }
}

#[test]
fn sends_one_frame_per_request() {
    let mut encoder = Encoder::start();
    encoder.frame();
    encoder.frame();
    std::thread::sleep(std::time::Duration::from_millis(500));
    drop(encoder.child.stdin.take());
    let mut rest = Vec::new();
    encoder.out.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "more than the frames asked for");
}

#[test]
fn stops_with_its_input() {
    let mut encoder = Encoder::start();
    encoder.frame();
    drop(encoder.child.stdin.take());
    assert!(encoder.child.wait().unwrap().success());
}

#[test]
fn rejects_bad_commands() {
    let mut encoder = Encoder::start();
    encoder.frame();
    encoder.send("scale 1x1");
    assert!(!encoder.child.wait().unwrap().success());
}
