//! One browser viewer: WebRTC over UDP, driven by str0m.

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use str0m::bwe::{Bitrate, BweKind};
use str0m::change::SdpOffer;
use str0m::channel::ChannelId;
use str0m::format::Codec;
use str0m::media::{MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::Extension;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc};

use crate::capture::Encoder;
use crate::clipboard::MAX_TEXT;
use crate::input::Input as UserInput;

type Error = Box<dyn std::error::Error + Send + Sync>;

/// Matches the encoder's own start value.
const START_KBPS: u32 = 15_000;
const MIN_KBPS: u32 = 500;
const MAX_KBPS: u32 = 40_000;
/// Data saver halves the frames, which also halves the bitrate: the encoder budgets for 60 per second.
const SAVER_KBPS: u32 = 15_000;
const SAVER_INTERVAL: Duration = Duration::from_millis(33);
/// Message from the page: this byte, then 1 for on or 0 for off. The rest is user input.
const SAVER_MESSAGE: u8 = 5;
/// How much video may wait for the network. More rides out bursts, less keeps the delay low.
const MAX_BACKLOG: Duration = Duration::from_millis(50);

/// Caps the browser's own buffer, which grew to 170 ms on a slow network.
const MAX_PLAYOUT: MediaTime = MediaTime::from_millis(40);

pub struct Viewer {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
}

impl Viewer {
    /// Answers a browser's SDP offer, with media on the given local address.
    pub async fn accept(ip: IpAddr, offer: &str) -> Result<(Self, String), Error> {
        let offer = SdpOffer::from_sdp_string(offer)?;
        let socket = UdpSocket::bind((ip, 0)).await?;
        let local = socket.local_addr()?;
        let mut rtc = RtcConfig::new()
            .clear_codecs()
            .enable_h264(true)
            .set_extension(5, Extension::PlayoutDelay)
            .enable_bwe(Some(Bitrate::kbps(START_KBPS.into())))
            .set_bwe_smoothing(false)
            .set_sctp_max_buffered_amount(MAX_TEXT + 1)
            .build(Instant::now());
        rtc.bwe()
            .set_bitrate(Bitrate::ZERO, Bitrate::kbps(MAX_KBPS.into()));
        rtc.add_local_candidate(Candidate::host(local, "udp")?);
        let answer = rtc.sdp_api().accept_offer(offer)?.to_sdp_string();
        Ok((Self { rtc, socket, local }, answer))
    }

    /// Sends frames, and text that was copied, until the browser leaves or the encoder stops.
    /// Calls `on_connect` once video can flow, and drops what it returned at the end.
    pub async fn run<T>(
        mut self,
        mut encoder: Encoder,
        input: mpsc::UnboundedSender<UserInput>,
        mut copied: broadcast::Receiver<String>,
        on_connect: impl Fn() -> T,
    ) -> Result<(), Error> {
        let input = ReleaseOnDrop(input);
        let start = Instant::now();
        let mut video: Option<Mid> = None;
        let mut channel: Option<ChannelId> = None;
        // The newest pointer messages that still have to go out, by their first byte.
        let mut pointer = [None, None];
        let mut connected = false;
        let mut _watching = None;
        let mut network_kbps = START_KBPS;
        let mut video_kbps = START_KBPS;
        // When the network will have carried everything sent so far.
        let mut drained = start;
        let mut saver = false;
        // When the last frame was requested, and whether it is still to come.
        let mut requested = start;
        let mut waiting = false;
        let mut buf = vec![0; 2000];
        loop {
            let deadline = match self.rtc.poll_output()? {
                Output::Timeout(_) if !self.rtc.is_alive() => break,
                Output::Timeout(t) => t,
                Output::Transmit(t) => {
                    self.socket.send_to(&t.contents, t.destination).await?;
                    continue;
                }
                Output::Event(event) => {
                    match event {
                        Event::MediaAdded(m) => video = Some(m.mid),
                        Event::Connected => {
                            connected = true;
                            _watching = Some(on_connect());
                        }
                        // str0m stays alive only to send its goodbye packets.
                        Event::Closed => connected = false,
                        Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                            network_kbps = (estimate.as_u64() / 1000).max(1) as u32;
                            if let Some(kbps) = new_bitrate(video_kbps, network_kbps, saver) {
                                video_kbps = kbps;
                                encoder.set_bitrate(kbps);
                            }
                        }
                        Event::ChannelOpen(id, _) => {
                            channel = Some(id);
                            self.send_pointer(channel, &mut pointer)?;
                        }
                        Event::KeyframeRequest(_) => encoder.request_keyframe(),
                        Event::ChannelData(message) => {
                            if let [SAVER_MESSAGE, on] = message.data[..] {
                                saver = on == 1;
                                if let Some(kbps) = new_bitrate(video_kbps, network_kbps, saver) {
                                    video_kbps = kbps;
                                    encoder.set_bitrate(kbps);
                                }
                            } else if let Some(event) = UserInput::parse(&message.data) {
                                let _ = input.0.send(event);
                            }
                        }
                        Event::IceConnectionStateChange(IceConnectionState::Disconnected) => break,
                        _ => {}
                    }
                    continue;
                }
            };
            // tokio's timer ticks once per millisecond. That is too coarse for the bursts that probe
            // the network's speed: an 80 Mbit/s probe measured 8.
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait < Duration::from_millis(1) {
                std::thread::sleep(wait);
                self.rtc.handle_input(Input::Timeout(Instant::now()))?;
                tokio::task::yield_now().await;
                continue;
            }
            // Asking later on a slow network skips screen updates. Sending them all would add delay.
            let mut ready = drained.checked_sub(MAX_BACKLOG).unwrap_or(start);
            if saver {
                ready = ready.max(requested + SAVER_INTERVAL);
            }
            tokio::select! {
                _ = tokio::time::sleep_until(deadline.into()) => {
                    self.rtc.handle_input(Input::Timeout(Instant::now()))?;
                }
                received = self.socket.recv_from(&mut buf) => {
                    let (n, source) = received?;
                    // Anyone on the network can send here, so skip what does not parse.
                    if let Ok(contents) = buf[..n].try_into() {
                        let packet = Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: self.local,
                            contents,
                        };
                        self.rtc.handle_input(Input::Receive(Instant::now(), packet))?;
                    }
                }
                _ = tokio::time::sleep_until(ready.into()), if connected && !waiting => {
                    encoder.request_frame();
                    requested = Instant::now();
                    waiting = true;
                }
                Ok(text) = copied.recv() => {
                    if let Some(mut channel) = channel.and_then(|id| self.rtc.channel(id)) {
                        // The first byte is for the page to drop: an empty message would block the channel.
                        match channel.write(false, format!("\x06{text}").as_bytes()) {
                            Ok(true) => {}
                            Ok(false) => eprintln!("the network is too slow for the copied text"),
                            Err(e) => eprintln!("cannot send the copied text: {e}"),
                        }
                    }
                }
                Some(message) = encoder.pointer.recv() => {
                    let kind = message.first().map_or(0, |&kind| usize::from(kind));
                    if let Some(slot) = pointer.get_mut(kind) {
                        *slot = Some(message);
                    }
                    self.send_pointer(channel, &mut pointer)?;
                }
                frame = encoder.frames.recv() => {
                    let Some(frame) = frame else { break };
                    waiting = false;
                    if !connected { continue }
                    let bits = frame.len() as u64 * 8;
                    drained = drained.max(Instant::now())
                        + Duration::from_micros(bits * 1000 / u64::from(network_kbps));
                    self.send(video, start, frame)?;
                }
            }
        }
        Ok(())
    }

    /// Keeps what the channel has no room for, until the next call.
    fn send_pointer(
        &mut self,
        channel: Option<ChannelId>,
        messages: &mut [Option<Vec<u8>>],
    ) -> Result<(), Error> {
        if let Some(mut channel) = channel.and_then(|id| self.rtc.channel(id)) {
            for slot in messages {
                if let Some(message) = slot
                    && channel.write(true, message)?
                {
                    *slot = None;
                }
            }
        }
        Ok(())
    }

    fn send(&mut self, video: Option<Mid>, start: Instant, frame: Vec<u8>) -> Result<(), Error> {
        let now = Instant::now();
        let writer = video
            .and_then(|mid| self.rtc.writer(mid))
            .ok_or("no video track")?;
        // Constrained baseline (42 e0 xx), one NAL unit split over several packets.
        let pt = writer
            .payload_params()
            .find(|p| {
                let f = p.spec().format;
                p.spec().codec == Codec::H264
                    && f.packetization_mode == Some(1)
                    && f.profile_level_id.is_some_and(|id| id >> 8 == 0x42e0)
            })
            .map(|p| p.pt())
            .ok_or("browser does not support constrained baseline H.264")?;
        let time = MediaTime::from_micros((now - start).as_micros() as u64);
        writer
            .playout_delay(MediaTime::ZERO, MAX_PLAYOUT)
            .write(pt, now, time, frame)?;
        self.rtc.handle_input(Input::Timeout(now))?;
        Ok(())
    }
}

/// The video bitrate for what the network can carry, if it is worth a keyframe to change it.
fn new_bitrate(current: u32, network: u32, saver: bool) -> Option<u32> {
    let max = if saver { SAVER_KBPS } else { MAX_KBPS };
    // The rest is for lost packets sent again.
    let target = (network / 20 * 17).clamp(MIN_KBPS, max);
    (target * 20 < current * 17 || target * 4 > current * 5).then_some(target)
}

/// Releases keys the viewer still holds, also when its task is aborted.
struct ReleaseOnDrop(mpsc::UnboundedSender<UserInput>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(UserInput::ReleaseAll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_follows_only_real_changes() {
        assert_eq!(new_bitrate(17_000, 20_000, false), None);
        assert_eq!(new_bitrate(17_000, 18_000, false), None);
        assert_eq!(new_bitrate(17_000, 24_000, false), None);
        assert_eq!(new_bitrate(17_000, 10_000, false), Some(8_500));
        assert_eq!(new_bitrate(17_000, 30_000, false), Some(25_500));
        assert_eq!(new_bitrate(17_000, 0, false), Some(MIN_KBPS));
        assert_eq!(new_bitrate(17_000, 1_000_000, false), Some(MAX_KBPS));
        assert_eq!(new_bitrate(40_000, 50_000, true), Some(SAVER_KBPS));
    }
}
