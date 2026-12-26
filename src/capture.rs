//! Portal capture, and the encoder program that turns it into H.264.

use std::io;
use std::os::fd::AsRawFd;
use std::pin::pin;
use std::process::Stdio;

use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use futures_util::StreamExt;
use rustix::io::{FdFlags, fcntl_setfd};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::unix::pipe;
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::input::Remote;

const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;

pub enum Source {
    TestPattern,
    Desktop {
        screencast: Screencast,
        session: Session<RemoteDesktop>,
        node: u32,
        kind: Screen,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub enum Screen {
    /// A monitor the user picks in the dialog.
    Mirror,
    /// A new virtual monitor.
    Extend,
}

/// A running encoder. It sends a frame per request, first a keyframe, and stops when this is dropped.
pub struct Encoder {
    pub frames: mpsc::Receiver<Vec<u8>>,
    commands: pipe::Sender,
}

impl Encoder {
    /// Asks for the newest picture. On a still screen it can take half a second to come.
    pub fn request_frame(&self) {
        let _ = self.commands.try_write(b"frame\n");
    }

    /// Asks for a keyframe, after the browser lost data it cannot recover.
    pub fn request_keyframe(&self) {
        // An error means the pipe is full of requests already, or the encoder is gone.
        let _ = self.commands.try_write(b"keyframe\n");
    }

    /// Changes the video bitrate. This costs one keyframe.
    pub fn set_bitrate(&self, kbps: u32) {
        let _ = self
            .commands
            .try_write(format!("bitrate {kbps}\n").as_bytes());
    }
}

impl Source {
    /// Asks GNOME for a screen with mouse and keyboard. Shows an approval dialog.
    /// Returns no `Remote` if the user did not allow input.
    pub async fn desktop(kind: Screen) -> ashpd::Result<(Self, Option<Remote>)> {
        let screencast = Screencast::new().await?;
        let remote = RemoteDesktop::new().await?;
        let session = remote.create_session(Default::default()).await?;
        let options =
            SelectDevicesOptions::default().set_devices(DeviceType::KEYBOARD | DeviceType::POINTER);
        remote.select_devices(&session, options).await?;
        let options = SelectSourcesOptions::default()
            .set_sources(match kind {
                Screen::Mirror => SourceType::MONITOR,
                Screen::Extend => SourceType::VIRTUAL,
            })
            .set_cursor_mode(CursorMode::EMBEDDED)
            .set_persist_mode(PersistMode::DoNot);
        screencast.select_sources(&session, options).await?;
        let selected = remote
            .start(&session, None, Default::default())
            .await?
            .response()?;
        let stream = selected.streams().first().ok_or(ashpd::Error::NoResponse)?;
        // The portal's own pointer calls reject every position on a virtual display, so this uses libei.
        let input = match stream.mapping_id() {
            Some(display) if !selected.devices().is_empty() => Some(Remote {
                socket: remote
                    .connect_to_eis(&session, Default::default())
                    .await?
                    .into(),
                display: display.to_owned(),
            }),
            _ => None,
        };
        let node = stream.pipe_wire_node_id();
        let source = Self::Desktop {
            screencast,
            session,
            node,
            kind,
        };
        Ok((source, input))
    }

    /// Waits until GNOME ends the session, for example from the "stop sharing" button.
    pub async fn closed(&self) -> ashpd::Result<()> {
        match self {
            Self::TestPattern => std::future::pending().await,
            Self::Desktop { session, .. } => {
                pin!(session.receive_closed().await?).next().await;
                Ok(())
            }
        }
    }

    /// Starts an encoder, on the CPU if `software` is set or the GPU has none.
    pub async fn start(
        &self,
        software: bool,
    ) -> Result<Encoder, Box<dyn std::error::Error + Send + Sync>> {
        let program = std::env::current_exe()?.with_file_name("heliograph-encoder");
        let mut command = Command::new(&program);
        if software {
            command.arg("software");
        }
        let size = format!("{WIDTH}x{HEIGHT}");
        // Stays open until the child has started.
        let mut _screen = None;
        match self {
            Self::TestPattern => {
                command.args(["test", &size, "ball"]);
            }
            Self::Desktop {
                screencast,
                session,
                node,
                kind,
            } => {
                let fd = screencast
                    .open_pipe_wire_remote(session, Default::default())
                    .await?;
                // Lets the child inherit it.
                fcntl_setfd(&fd, FdFlags::empty())?;
                command.args(["pipewire", &fd.as_raw_fd().to_string(), &node.to_string()]);
                if *kind == Screen::Extend {
                    command.arg(size);
                }
                _screen = Some(fd);
            }
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        let stdin = child.stdin.take().ok_or("encoder has no stdin")?;
        let commands = pipe::Sender::from_owned_fd(stdin.into_owned_fd()?)?;
        let mut stdout = child.stdout.take().ok_or("encoder has no stdout")?;

        let (tx, frames) = mpsc::channel(2);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    frame = read_frame(&mut stdout) => match frame {
                        Ok(frame) => if tx.send(frame).await.is_err() { break },
                        Err(e) => { eprintln!("encoder stopped: {e}"); break }
                    }
                }
            }
            let _ = child.kill().await;
        });
        Ok(Encoder { frames, commands })
    }
}

const MAX_FRAME: usize = 16 << 20;

/// Reads the next encoded frame, which follows its length.
async fn read_frame(input: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let len = input.read_u32().await? as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut frame = vec![0; len];
    input.read_exact(&mut frame).await?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_frames_and_rejects_bad_lengths() {
        let mut input = &b"\0\0\0\x03one\0\0\0\x03two"[..];
        assert_eq!(read_frame(&mut input).await.unwrap(), b"one");
        assert_eq!(read_frame(&mut input).await.unwrap(), b"two");
        assert!(read_frame(&mut input).await.is_err());
        assert!(read_frame(&mut &[255; 8][..]).await.is_err());
        assert!(read_frame(&mut &b"\0\0\0\x09short"[..]).await.is_err());
    }
}
