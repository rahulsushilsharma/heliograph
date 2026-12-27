//! What the host tells the outside: sentences for people, or with `--control` one event per line
//! for the program that started it.

use std::io;
use std::net::IpAddr;
use std::os::fd::AsFd;

use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;

#[derive(Clone, Copy)]
pub struct Report {
    pub control: bool,
}

impl Report {
    pub fn say(self, event: &str, value: &str, sentence: &str) {
        if self.control {
            println!("{}", format!("{event} {value}").trim_end());
        } else {
            println!("{sentence}");
        }
    }

    /// Reports a device that watches, and that it left once the result is dropped.
    pub fn watch(self, device: IpAddr) -> Watching {
        if self.control {
            println!("viewer {device}");
        }
        Watching(self)
    }
}

pub struct Watching(Report);

impl Drop for Watching {
    fn drop(&mut self) {
        if self.0.control {
            println!("viewer");
        }
    }
}

/// Waits until the program that started this one closes our input, which also happens if it
/// crashes. Without this, the screen would stay shared with nothing to show it.
pub async fn closed() -> io::Result<()> {
    let input = io::stdin().as_fd().try_clone_to_owned()?;
    // Not tokio's stdin: its blocking read would keep the program from ending after an error.
    let mut input = pipe::Receiver::from_owned_fd(input)?;
    while input.read(&mut [0; 64]).await? > 0 {}
    Ok(())
}
