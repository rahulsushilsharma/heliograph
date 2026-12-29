//! The `heliograph` program, which shares the screen while this app shows its state.

use std::io::{self, BufRead, BufReader};
use std::process::{ChildStdin, Command, Stdio};

use async_channel::Receiver;

pub struct Options {
    pub extend: bool,
    pub software: bool,
    pub no_pairing: bool,
    pub no_clipboard: bool,
    pub port: u16,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    /// The desktop gave no mouse and keyboard access.
    ViewOnly,
    Address(String),
    Fingerprint(String),
    /// Replaces the code before it, which was used.
    Code(String),
    NoPairing,
    /// The device that watches, or none after it left.
    Viewer(Option<String>),
    Error(String),
    /// The program is gone. Always the last event.
    Ended,
}

impl Event {
    fn parse(line: &str) -> Option<Self> {
        let (name, value) = line.split_once(' ').unwrap_or((line, ""));
        let text = value.to_owned();
        Some(match name {
            "view-only" => Self::ViewOnly,
            "address" => Self::Address(text),
            "fingerprint" => Self::Fingerprint(text),
            "code" => Self::Code(text),
            "no-pairing" => Self::NoPairing,
            "viewer" => Self::Viewer((!value.is_empty()).then_some(text)),
            "error" => Self::Error(text),
            _ => return None,
        })
    }
}

/// Dropping this stops the sharing: the host ends when its input closes. The system closes it too
/// if this app crashes.
pub struct Host(#[expect(dead_code, reason = "held open")] ChildStdin);

impl Host {
    pub fn start(options: &Options) -> io::Result<(Self, Receiver<Event>)> {
        let program = std::env::current_exe()?.with_file_name("heliograph");
        let mut command = Command::new(&program);
        command.args(["--control", "--port", &options.port.to_string()]);
        for (on, flag) in [
            (options.extend, "--extend"),
            (options.software, "--software"),
            (options.no_pairing, "--no-pairing"),
            (options.no_clipboard, "--no-clipboard"),
        ] {
            command.args(on.then_some(flag));
        }
        Self::run(command).map_err(|e| {
            io::Error::new(e.kind(), format!("cannot start {}: {e}", program.display()))
        })
    }

    fn run(mut command: Command) -> io::Result<(Self, Receiver<Event>)> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            unreachable!("both are piped");
        };
        let (events, received) = async_channel::unbounded();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                if let Some(event) = Event::parse(&line) {
                    let _ = events.send_blocking(event);
                }
            }
            let _ = child.wait();
            let _ = events.send_blocking(Event::Ended);
        });
        Ok((Self(input), received))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events_and_skips_unknown_ones() {
        let address = "https://192.168.1.2:8471";
        assert_eq!(
            Event::parse(&format!("address {address}")),
            Some(Event::Address(address.into()))
        );
        assert_eq!(
            Event::parse("error cannot use port 1: denied"),
            Some(Event::Error("cannot use port 1: denied".into()))
        );
        assert_eq!(Event::parse("view-only"), Some(Event::ViewOnly));
        assert_eq!(Event::parse("viewer"), Some(Event::Viewer(None)));
        assert_eq!(
            Event::parse("viewer 192.168.1.9"),
            Some(Event::Viewer(Some("192.168.1.9".into())))
        );
        assert_eq!(Event::parse("something new"), None);
        assert_eq!(Event::parse(""), None);
    }

    #[test]
    fn dropping_the_host_ends_it() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo code ABCD-EFGH; cat"]);
        let (host, events) = Host::run(command).unwrap();
        assert_eq!(events.recv_blocking(), Ok(Event::Code("ABCD-EFGH".into())));
        assert!(events.is_empty());
        drop(host);
        assert_eq!(events.recv_blocking(), Ok(Event::Ended));
        assert!(events.recv_blocking().is_err());
    }
}
