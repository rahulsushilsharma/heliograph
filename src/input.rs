//! Mouse and keyboard events from the browser.

use std::collections::HashSet;
use std::os::unix::net::UnixStream;

use futures_util::StreamExt;
use reis::ei;
use reis::event::{Device, DeviceCapability, EiEvent};
use rustix::time::{ClockId, clock_gettime};
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Press {
    /// Linux evdev key code.
    Key(u32),
    /// Linux evdev button code.
    Button(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    /// Position on the display, 0.0 to 1.0 on each axis.
    Move(f64, f64),
    /// Browser pixels, positive is right and down.
    Scroll(f64, f64),
    Press(Press, bool),
    ReleaseAll,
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
            _ => return None,
        })
    }
}

/// GNOME's libei input socket for the shared display.
pub struct Remote {
    pub socket: UnixStream,
    /// Mapping ID that marks the display's region on input devices.
    pub display: String,
}

impl Remote {
    /// Sends events to the desktop until GNOME closes the connection.
    pub async fn run(self, mut inputs: mpsc::UnboundedReceiver<Input>) -> Result<(), reis::Error> {
        let context = ei::Context::new(self.socket)?;
        let (connection, mut events) = context
            .handshake_tokio("lightweight-workspace", ei::handshake::ContextType::Sender)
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
    fn send(&mut self, input: Input, display: &str) -> Option<Device> {
        match input {
            Input::Move(x, y) => {
                self.pointer = None;
                let (device, region) = self.active.iter().find_map(|d| {
                    let region = d
                        .regions()
                        .iter()
                        .find(|r| r.mapping_id.as_deref() == Some(display))?;
                    Some((d, region))
                })?;
                let at = |start: u32, size: u32, fraction: f64| {
                    (f64::from(start) + f64::from(size.saturating_sub(1)) * fraction) as f32
                };
                device.interface::<ei::PointerAbsolute>()?.motion_absolute(
                    at(region.x, region.width, x),
                    at(region.y, region.height, y),
                );
                self.pointer = Some(device.clone());
            }
            Input::Scroll(x, y) => {
                // A mouse wheel notch is about 120 pixels in browsers and 10 to 15 units here.
                let scroll = self.pointer.as_ref()?.interface::<ei::Scroll>()?;
                scroll.scroll((x / 10.0) as f32, (y / 10.0) as f32);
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
            Input::ReleaseAll => return None,
        }
        self.pointer.clone()
    }
}

/// Tracks held keys, drops repeated presses and stray releases, and expands `ReleaseAll`.
fn resolve(held: &mut HashSet<Press>, input: Input) -> Vec<Input> {
    let send = match input {
        Input::Press(press, true) => held.insert(press),
        Input::Press(press, false) => held.remove(&press),
        Input::ReleaseAll => return held.drain().map(|p| Input::Press(p, false)).collect(),
        Input::Move(..) | Input::Scroll(..) => true,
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
        for bad in [
            &[][..],
            &[0, 1],
            &[2, 5, 1],
            &[3, 116, 1],
            &[3, 30, 2],
            &[9],
        ] {
            assert_eq!(Input::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn releases_held_keys_once() {
        let mut held = HashSet::new();
        let (down, up) = (
            Input::Press(Press::Key(42), true),
            Input::Press(Press::Key(42), false),
        );
        assert_eq!(resolve(&mut held, up), []);
        assert_eq!(resolve(&mut held, down), [down]);
        assert_eq!(resolve(&mut held, down), []);
        assert_eq!(resolve(&mut held, Input::ReleaseAll), [up]);
        assert_eq!(resolve(&mut held, Input::ReleaseAll), []);
    }
}
