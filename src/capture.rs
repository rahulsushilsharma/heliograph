//! Portal capture, and the encoder program that turns it into H.264.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::pin::pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use ashpd::desktop::clipboard::Clipboard as ClipboardPortal;
use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::screencast::{
    CursorMode, Screencast, SelectSourcesOptions, SourceType, Stream,
};
use ashpd::desktop::{PersistMode, Session};
use futures_util::StreamExt;
use rustix::io::{FdFlags, fcntl_setfd};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::unix::pipe;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::Error;
use crate::clipboard::Clipboard;
use crate::input::{Display, Remote, on_gnome};
use crate::mirror::Mirror;

const SIZE: (i32, i32) = (1920, 1080);
/// The most pixels to send in full. The test laptop encodes 4K at 20 pictures per second, and 48
/// if it shrinks them to 1080p first.
const MAX_PIXELS: i32 = 2560 * 1440;
const NO_EXTEND: &str = "this desktop cannot add a display, mirror a monitor instead";

pub enum Source {
    TestPattern,
    Desktop {
        screencast: Screencast,
        session: Sharing,
        node: u32,
        /// Of the display that sharing adds. None if it shares a monitor itself.
        added: Option<(i32, i32)>,
        mirror: Option<Mirror>,
        /// None if the pointer is part of the picture.
        pointer: Option<LastPointer>,
        /// Ends once the programs of the last encoder are gone.
        running: tokio::sync::Mutex<Option<JoinHandle<()>>>,
    },
}

/// The newest message of each kind from `heliograph-encoder pointer`, by its first byte. The
/// desktop tells only about changes, so this is for viewers that come later.
type LastPointer = Arc<Mutex<[Option<Vec<u8>>; 2]>>;

/// The portal session. Not every desktop offers one with mouse and keyboard.
pub enum Sharing {
    Control(Arc<Session<RemoteDesktop>>),
    View(Session<Screencast>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Screen {
    /// What a monitor shows. With several, the user picks one in the dialog.
    Mirror,
    /// A new virtual monitor.
    Extend,
}

/// A running encoder. It sends a frame per request, first a keyframe, and stops when this is dropped.
pub struct Encoder {
    pub frames: mpsc::Receiver<Vec<u8>>,
    /// Messages for the page, which draws the pointer. Empty if the pointer is in the picture.
    pub pointer: mpsc::UnboundedReceiver<Vec<u8>>,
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
    /// Asks the desktop for a screen, with mouse and keyboard if it can, and with the
    /// clipboard if `clipboard` is set too. Shows an approval dialog.
    /// Returns no `Remote` if the desktop or the user did not allow input.
    pub async fn desktop(kind: Screen, clipboard: bool) -> Result<(Self, Option<Remote>), Error> {
        let screencast = Screencast::new().await?;
        let mirror = match kind {
            Screen::Mirror => Mirror::new().await,
            Screen::Extend => None,
        };
        let added = match kind {
            Screen::Mirror => mirror.as_ref().map(|m| m.size),
            Screen::Extend => Some(SIZE),
        };
        if added.is_some()
            && !screencast
                .available_source_types()
                .await?
                .contains(SourceType::VIRTUAL)
        {
            return Err(NO_EXTEND.into());
        }
        let has_pointer = on_gnome()
            && program()?
                .arg("has-pointer")
                .status()
                .await
                .is_ok_and(|s| s.success());
        let options = SelectSourcesOptions::default()
            .set_sources(if added.is_some() {
                SourceType::VIRTUAL
            } else {
                SourceType::MONITOR
            })
            .set_cursor_mode(if has_pointer {
                CursorMode::METADATA
            } else {
                CursorMode::EMBEDDED
            })
            .set_persist_mode(PersistMode::DoNot);
        let (session, stream, input) = match remote_desktop().await {
            Some(remote) => {
                let session = Arc::new(remote.create_session(Default::default()).await?);
                let devices = SelectDevicesOptions::default()
                    .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER);
                remote.select_devices(&session, devices).await?;
                screencast.select_sources(&session, options).await?;
                let portal = if clipboard {
                    request_clipboard(&session).await
                } else {
                    None
                };
                let selected = remote
                    .start(&session, None, Default::default())
                    .await?
                    .response()?;
                let stream = first(selected.streams())?;
                let mut input = None;
                if !selected.devices().is_empty() {
                    // The portal's own pointer calls reject every position on GNOME's virtual
                    // displays, so this uses libei.
                    match remote.connect_to_eis(&session, Default::default()).await {
                        Ok(socket) => {
                            input = Some(Remote {
                                socket: socket.into(),
                                display: display(&stream, added.is_some()),
                                clipboard: portal.filter(|_| selected.is_clipboard_enabled()).map(
                                    |portal| Clipboard {
                                        portal,
                                        session: session.clone(),
                                    },
                                ),
                            });
                        }
                        Err(e) => eprintln!("this desktop has no libei input: {e}"),
                    }
                }
                (Sharing::Control(session), stream, input)
            }
            None => {
                let session = screencast.create_session(Default::default()).await?;
                screencast.select_sources(&session, options).await?;
                let selected = screencast
                    .start(&session, None, Default::default())
                    .await?
                    .response()?;
                let stream = first(selected.streams())?;
                (Sharing::View(session), stream, None)
            }
        };
        if added.is_some()
            && stream
                .source_type()
                .is_some_and(|t| t != SourceType::VIRTUAL)
        {
            return Err(NO_EXTEND.into());
        }
        let node = stream.pipe_wire_node_id();
        let source = Self::Desktop {
            screencast,
            session,
            node,
            added,
            mirror,
            pointer: has_pointer.then(LastPointer::default),
            running: tokio::sync::Mutex::default(),
        };
        Ok((source, input))
    }

    /// Keeps the added display the same as the monitor, if that is how this mirrors.
    pub async fn keep_mirroring(&self) {
        if let Self::Desktop {
            mirror: Some(mirror),
            ..
        } = self
            && let Err(e) = mirror.keep().await
        {
            eprintln!("cannot mirror the monitor: {e}");
        }
    }

    /// Waits until the desktop ends the session, for example from the "stop sharing" button.
    pub async fn closed(&self) -> ashpd::Result<()> {
        match self {
            Self::TestPattern => std::future::pending().await,
            Self::Desktop { session, .. } => {
                match session {
                    Sharing::Control(s) => pin!(s.receive_closed().await?).next().await,
                    Sharing::View(s) => pin!(s.receive_closed().await?).next().await,
                };
                Ok(())
            }
        }
    }

    /// Starts an encoder, on the CPU if `software` is set or the GPU has none.
    pub async fn start(
        &self,
        software: bool,
    ) -> Result<Encoder, Box<dyn std::error::Error + Send + Sync>> {
        let mut command = program()?;
        if software {
            command.arg("software");
        }
        let text = |(width, height)| format!("{width}x{height}");
        let mut scaled = None;
        let (updates, pointer) = mpsc::unbounded_channel();
        let mut read_pointer = None;
        // Stays open until the child has started.
        let mut _screen = None;
        let mut last_run = None;
        match self {
            Self::TestPattern => {
                command.args(["test", &text(SIZE), "ball"]);
            }
            Self::Desktop {
                screencast,
                session,
                node,
                added,
                pointer: last,
                running,
                ..
            } => {
                // The portal hangs for good if a program leaves the session bus while it opens the
                // screen, and PipeWire connects each of ours to that bus.
                let mut running = running.lock().await;
                if let Some(task) = running.as_mut() {
                    let _ = task.await;
                    *running = None;
                }
                last_run = Some(running);
                let fd = session.open(screencast).await?;
                // Lets the child inherit it.
                fcntl_setfd(&fd, FdFlags::empty())?;
                command.args(["pipewire", &fd.as_raw_fd().to_string(), &node.to_string()]);
                if let Some(size) = *added {
                    command.arg(text(size));
                    scaled = smaller(size).map(text);
                }
                _screen = Some(fd);
                if let Some(last) = last {
                    let mut command = program()?;
                    command.args(["pointer", &node.to_string()]);
                    command.stdin(session.open(screencast).await?);
                    read_pointer = Some(forward_pointer(command, last.clone(), updates));
                }
            }
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("cannot start heliograph-encoder: {e}"))?;
        let stdin = child.stdin.take().ok_or("encoder has no stdin")?;
        let commands = pipe::Sender::from_owned_fd(stdin.into_owned_fd()?)?;
        if let Some(size) = scaled {
            commands.writable().await?;
            commands.try_write(format!("scale {size}\n").as_bytes())?;
        }
        let mut stdout = child.stdout.take().ok_or("encoder has no stdout")?;

        let (tx, frames) = mpsc::channel(2);
        let task = tokio::spawn(async move {
            let mut reading = None;
            loop {
                tokio::select! {
                    _ = tx.closed() => break,
                    frame = read_frame(&mut stdout) => match frame {
                        Ok(frame) => {
                            // Not earlier: the first reader of the screen picks its size and format.
                            if let Some(read) = read_pointer.take() {
                                reading = Some(tokio::spawn(read));
                            }
                            if tx.send(frame).await.is_err() { break }
                        }
                        Err(e) => { eprintln!("encoder stopped: {e}"); break }
                    }
                }
            }
            let _ = child.kill().await;
            if let Some(reading) = reading {
                let _ = reading.await;
            }
        });
        if let Some(mut last_run) = last_run {
            *last_run = Some(task);
        }
        Ok(Encoder {
            frames,
            pointer,
            commands,
        })
    }
}

impl Sharing {
    /// A new connection to the shared screen.
    async fn open(&self, screencast: &Screencast) -> ashpd::Result<OwnedFd> {
        let options = Default::default();
        match self {
            Self::Control(s) => screencast.open_pipe_wire_remote(&**s, options).await,
            Self::View(s) => screencast.open_pipe_wire_remote(s, options).await,
        }
    }
}

/// The program that reads the screen. It is next to this one.
fn program() -> io::Result<Command> {
    let path = std::env::current_exe()?.with_file_name("heliograph-encoder");
    Ok(Command::new(path))
}

/// Passes on what the pointer does until nobody wants it, first what is known from before.
async fn forward_pointer(
    mut command: Command,
    last: LastPointer,
    updates: mpsc::UnboundedSender<Vec<u8>>,
) {
    let known = last.lock().unwrap().clone();
    for message in known.into_iter().flatten() {
        let _ = updates.send(message);
    }
    let mut child = match command.stdout(Stdio::piped()).kill_on_drop(true).spawn() {
        Ok(child) => child,
        Err(e) => return eprintln!("cannot read the pointer: {e}"),
    };
    tokio::select! {
        _ = updates.closed() => {}
        Err(e) = read_pointer(&mut child, &last, &updates) => {
            eprintln!("cannot read the pointer: {e}");
        }
    }
    let _ = child.kill().await;
}

async fn read_pointer(
    child: &mut Child,
    last: &LastPointer,
    updates: &mpsc::UnboundedSender<Vec<u8>>,
) -> io::Result<()> {
    let mut stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    loop {
        let message = read_frame(&mut stdout).await?;
        let kind = message.first().map_or(0, |&kind| usize::from(kind));
        if let Some(slot) = last.lock().unwrap().get_mut(kind) {
            *slot = Some(message.clone());
        }
        let _ = updates.send(message);
    }
}

/// The portal for mouse and keyboard, if this desktop has it.
async fn remote_desktop() -> Option<RemoteDesktop> {
    let remote = RemoteDesktop::new().await.ok()?;
    let devices = remote.available_device_types().await.ok()?;
    (!devices.is_empty()).then_some(remote)
}

/// The portal for the clipboard, if this desktop has it. Only works before the session starts.
async fn request_clipboard(session: &Session<RemoteDesktop>) -> Option<ClipboardPortal> {
    let portal = ClipboardPortal::new().await.ok()?;
    portal.request(session, Default::default()).await.ok()?;
    Some(portal)
}

fn first(streams: &[Stream]) -> Result<Stream, ashpd::Error> {
    streams.first().cloned().ok_or(ashpd::Error::NoResponse)
}

/// The size to send a large display in, with the same shape. None if it is small enough.
fn smaller((width, height): (i32, i32)) -> Option<(i32, i32)> {
    if width * height <= MAX_PIXELS {
        return None;
    }
    let scale = (f64::from(SIZE.0) / f64::from(width)).min(f64::from(SIZE.1) / f64::from(height));
    // The encoder takes only even sizes.
    let even = |n: i32| (f64::from(n) * scale / 2.0).round() as i32 * 2;
    Some((even(width), even(height)))
}

fn display(stream: &Stream, added: bool) -> Display {
    Display {
        id: stream.mapping_id().map(str::to_owned),
        position: stream.position(),
        size: stream.size(),
        added,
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

    #[test]
    fn shrinks_only_large_displays() {
        assert_eq!(smaller((1920, 1080)), None);
        assert_eq!(smaller((2560, 1440)), None);
        assert_eq!(smaller((3840, 2160)), Some((1920, 1080)));
        assert_eq!(smaller((3840, 1600)), Some((1920, 800)));
        assert_eq!(smaller((2160, 3840)), Some((608, 1080)));
    }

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
