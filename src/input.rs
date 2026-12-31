//! Mouse and keyboard events from the browser.

use std::collections::HashSet;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use futures_util::StreamExt;
use reis::ei;
use reis::event::{Device, DeviceCapability, EiEvent, Region};
use rustix::time::{ClockId, clock_gettime};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::timeout;

use crate::clipboard::Clipboard;

/// How long keys wait for the desktop to take pasted text.
const PASTE_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Press {
    /// Linux evdev key code.
    Key(u32),
    /// Linux evdev button code.
    Button(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// Position on the display, 0.0 to 1.0 on each axis.
    Move(f64, f64),
    /// Browser pixels, positive is right and down.
    Scroll(f64, f64),
    Press(Press, bool),
    ReleaseAll,
    /// Text for the clipboard. It comes before the keys that paste it.
    Paste(String),
}

impl Input {
    /// Parses a message from `viewer.html`. Numbers are big endian.
    pub fn parse(message: &[u8]) -> Option<Self> {
        let fraction = |hi, lo| f64::from(u16::from_be_bytes([hi, lo])) / f64::from(u16::MAX);
        let pixels = |hi, lo| f64::from(i16::from_be_bytes([hi, lo]));
        Some(match *message {
            [0, x1, x2, y1, y2] => Self::Move(fraction(x1, x2), fraction(y1, y2)),
            [1, x1, x2, y1, y2] => Self::Scroll(pixels(x1, x2), pixels(y1, y2)),
            [2, button @ 0..=4, down @ 0..=1] => {
                // Browser order: left, middle, right, back, forward.
                let code = [0x110, 0x112, 0x111, 0x113, 0x114][usize::from(button)];
                Self::Press(Press::Button(code), down == 1)
            }
            // Leaves out the power key (116) and codes no browser key maps to.
            [
                3,
                key @ (1..=111 | 113..=115 | 117 | 119 | 124..=127),
                down @ 0..=1,
            ] => Self::Press(Press::Key(key.into()), down == 1),
            [4] => Self::ReleaseAll,
            // 5 is for viewer.rs.
            [6, ref text @ ..] => Self::Paste(str::from_utf8(text).ok()?.to_owned()),
            _ => return None,
        })
    }
}

/// The desktop's libei input socket for the shared display.
pub struct Remote {
    pub socket: UnixStream,
    pub display: Display,
    pub clipboard: Option<Clipboard>,
}

/// What the desktop says about the shared display, to find it on input devices.
pub struct Display {
    /// Mapping ID. KDE before 6.8 leaves it out.
    pub id: Option<String>,
    /// In the monitor layout.
    pub position: Option<(i32, i32)>,
    pub size: Option<(i32, i32)>,
    /// A display that sharing added.
    pub added: bool,
}

impl Display {
    /// Its left, top, width and height in the monitor layout. Without a match there is none, so
    /// clicks do not land on another monitor.
    fn area(&self, regions: &[Region]) -> Option<[u32; 4]> {
        let same = |a: (u32, u32), b: (i32, i32)| {
            (i64::from(a.0), i64::from(a.1)) == (i64::from(b.0), i64::from(b.1))
        };
        let shared = if let Some(id) = &self.id {
            regions.iter().find(|r| r.mapping_id.as_ref() == Some(id))?
        } else if let Some(position) = self.position {
            regions.iter().find(|r| same((r.x, r.y), position))?
        } else if self.added {
            // shortcut: KDE before 6.8 lists it last, without a name. A monitor of the same size
            // that is plugged in later takes its place. Drop this when KDE 6.7 is gone.
            let size = self.size?;
            regions.last().filter(|r| same((r.width, r.height), size))?
        } else {
            // KDE before 6.8 shares several monitors as one picture.
            let left = regions.iter().map(|r| r.x).min()?;
            let top = regions.iter().map(|r| r.y).min()?;
            let right = regions.iter().map(|r| r.x.saturating_add(r.width)).max()?;
            let bottom = regions.iter().map(|r| r.y.saturating_add(r.height)).max()?;
            let size = (right - left, bottom - top);
            return same(size, self.size?).then_some([left, top, size.0, size.1]);
        };
        Some([shared.x, shared.y, shared.width, shared.height])
    }
}

impl Remote {
    /// Sends events to the desktop until the desktop closes the connection. Text that programs
    /// there copy goes to `copied`.
    pub async fn run(
        self,
        mut inputs: mpsc::UnboundedReceiver<Input>,
        copied: broadcast::Sender<String>,
    ) -> Result<(), reis::Error> {
        let pastes = self.clipboard.map(|clipboard| {
            let (pastes, received) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                if let Err(e) = clipboard.run(received, copied).await {
                    eprintln!("clipboard stopped: {e}");
                }
            });
            pastes
        });
        let context = ei::Context::new(self.socket)?;
        let (connection, mut events) = context
            .handshake_tokio("heliograph", ei::handshake::ContextType::Sender)
            .await?;
        let mut held = HashSet::new();
        let mut devices = Devices::default();
        let mut sequence = 0;
        loop {
            tokio::select! {
                event = events.next() => match event.transpose()? {
                    Some(EiEvent::SeatAdded(e)) => e.seat.bind_capabilities(
                        DeviceCapability::PointerAbsolute
                            | DeviceCapability::Button
                            | DeviceCapability::Scroll
                            | DeviceCapability::Keyboard,
                    ),
                    // Devices come and go when the monitor layout changes.
                    Some(EiEvent::DeviceResumed(e)) => {
                        sequence += 1;
                        e.device.device().start_emulating(e.serial, sequence);
                        devices.active.push(e.device);
                    }
                    Some(EiEvent::DevicePaused(e)) => devices.remove(&e.device),
                    Some(EiEvent::DeviceRemoved(e)) => devices.remove(&e.device),
                    Some(EiEvent::Disconnected(_)) | None => return Ok(()),
                    Some(_) => {}
                },
                Some(input) = inputs.recv() => {
                    if let Input::Paste(text) = input {
                        let (done, taken) = oneshot::channel();
                        if pastes.as_ref().is_some_and(|p| p.send((text, done)).is_ok()) {
                            let _ = timeout(PASTE_TIMEOUT, taken).await;
                        }
                        continue;
                    }
                    for input in resolve(&mut held, input) {
                        if let Some(device) = devices.send(input, &self.display) {
                            let now = clock_gettime(ClockId::Monotonic);
                            let micros = now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1000;
                            device.device().frame(connection.serial(), micros);
                        }
                    }
                }
            }
            connection.flush().map_err(std::io::Error::from)?;
        }
    }
}

#[derive(Default)]
struct Devices {
    active: Vec<Device>,
    /// Device that last moved the pointer on the shared display. Clicks and scrolls need one,
    /// so they cannot land on another monitor.
    pointer: Option<Device>,
}

impl Devices {
    fn remove(&mut self, device: &Device) {
        self.active.retain(|d| d != device);
        self.pointer.take_if(|d| d == device);
    }

    /// Returns the device the event went to, if any accepts it.
    fn send(&mut self, input: Input, display: &Display) -> Option<Device> {
        match input {
            Input::Move(x, y) => {
                self.pointer = None;
                let (device, [left, top, width, height]) = self
                    .active
                    .iter()
                    .find_map(|d| Some((d, display.area(d.regions())?)))?;
                let at = |start: u32, size: u32, fraction: f64| {
                    (f64::from(start) + f64::from(size.saturating_sub(1)) * fraction) as f32
                };
                device
                    .interface::<ei::PointerAbsolute>()?
                    .motion_absolute(at(left, width, x), at(top, height, y));
                self.pointer = Some(device.clone());
            }
            Input::Scroll(x, y) => {
                // A mouse wheel notch is about 120 pixels in browsers, 120 discrete units, and 10 to
                // 15 smooth ones on GNOME. GNOME saves up discrete units until they make a notch,
                // which is jerky on a touchpad. KDE takes smooth units as pixels, which is slow.
                let scroll = self.pointer.as_ref()?.interface::<ei::Scroll>()?;
                if on_gnome() {
                    scroll.scroll((x / 10.0) as f32, (y / 10.0) as f32);
                } else {
                    scroll.scroll_discrete(x as i32, y as i32);
                }
            }
            Input::Press(Press::Button(button), down) => {
                let state = if down {
                    ei::button::ButtonState::Press
                } else {
                    ei::button::ButtonState::Released
                };
                self.pointer
                    .as_ref()?
                    .interface::<ei::Button>()?
                    .button(button, state);
            }
            Input::Press(Press::Key(key), down) => {
                let state = if down {
                    ei::keyboard::KeyState::Press
                } else {
                    ei::keyboard::KeyState::Released
                };
                let (device, keyboard) = self
                    .active
                    .iter()
                    .find_map(|d| Some((d, d.interface::<ei::Keyboard>()?)))?;
                keyboard.key(key, state);
                return Some(device.clone());
            }
            Input::ReleaseAll | Input::Paste(_) => return None,
        }
        self.pointer.clone()
    }
}

pub fn on_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|names| names.split(':').any(|n| n == "GNOME"))
}

/// Tracks held keys, drops repeated presses and stray releases, and expands `ReleaseAll`.
fn resolve(held: &mut HashSet<Press>, input: Input) -> Vec<Input> {
    let send = match input {
        Input::Press(press, true) => held.insert(press),
        Input::Press(press, false) => held.remove(&press),
        Input::ReleaseAll => return held.drain().map(|p| Input::Press(p, false)).collect(),
        Input::Move(..) | Input::Scroll(..) | Input::Paste(_) => true,
    };
    if send { vec![input] } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_browser_messages() {
        assert_eq!(
            Input::parse(&[0, 0, 0, 255, 255]),
            Some(Input::Move(0.0, 1.0))
        );
        assert_eq!(
            Input::parse(&[1, 0, 0, 255, 136]),
            Some(Input::Scroll(0.0, -120.0))
        );
        assert_eq!(
            Input::parse(&[2, 2, 1]),
            Some(Input::Press(Press::Button(0x111), true))
        );
        assert_eq!(
            Input::parse(&[3, 30, 0]),
            Some(Input::Press(Press::Key(30), false))
        );
        assert_eq!(Input::parse(&[4]), Some(Input::ReleaseAll));
        assert_eq!(
            Input::parse("\x06né".as_bytes()),
            Some(Input::Paste("né".into()))
        );
        for bad in [
            &[][..],
            &[0, 1],
            &[2, 5, 1],
            &[3, 116, 1],
            &[3, 30, 2],
            &[6, 255],
            &[9],
        ] {
            assert_eq!(Input::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn finds_only_the_shared_display() {
        let region = |x, id: &str| Region {
            x,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
            mapping_id: Some(id.into()),
        };
        let regions = [
            region(0, "eDP-1"),
            region(1920, "DP-1"),
            region(3840, "HDMI-1"),
        ];
        let left = |id: Option<&str>, position, size, added| {
            let display = Display {
                id: id.map(str::to_owned),
                position,
                size,
                added,
            };
            display.area(&regions).map(|[left, ..]| left)
        };
        let one = Some((1920, 1080));
        assert_eq!(left(Some("DP-1"), None, one, false), Some(1920));
        assert_eq!(left(Some("gone"), Some((0, 0)), one, false), None);
        assert_eq!(left(None, Some((1920, 0)), one, false), Some(1920));
        assert_eq!(left(None, Some((-1920, 0)), one, false), None);
        // An added display is the last one.
        assert_eq!(left(None, None, one, true), Some(3840));
        assert_eq!(left(None, None, Some((1280, 720)), true), None);
        // Only the size of all monitors together means all of them.
        assert_eq!(left(None, None, one, false), None);
        assert_eq!(left(None, None, Some((5760, 1080)), false), Some(0));
    }

    #[test]
    fn releases_held_keys_once() {
        let mut held = HashSet::new();
        let (down, up) = (
            Input::Press(Press::Key(42), true),
            Input::Press(Press::Key(42), false),
        );
        assert_eq!(resolve(&mut held, up.clone()), []);
        assert_eq!(
            resolve(&mut held, down.clone()),
            std::slice::from_ref(&down)
        );
        assert_eq!(resolve(&mut held, down), []);
        assert_eq!(resolve(&mut held, Input::ReleaseAll), [up]);
        assert_eq!(resolve(&mut held, Input::ReleaseAll), []);
    }
}
