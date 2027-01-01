//! Captures and encodes the screen for `heliograph`. It is a separate program so that
//! GStreamer and the drivers it loads stay out of the process that talks to the network.
//!
//! Arguments: `test WIDTHxHEIGHT PATTERN`, or `pipewire FD NODE [WIDTHxHEIGHT]`. The size sets the
//! resolution of a virtual monitor. A leading `software` encodes on the CPU, which also happens when
//! the GPU cannot.
//!
//! Two more ways to start it: `pointer NODE` is described in `pointer.rs`, and `has-pointer` ends
//! with success if that works next to the encoder.
//!
//! Standard output carries H.264 frames, each after its length as a big endian u32.
//! Standard input takes one command per line, and its end stops the program:
//! - `frame`: encode the newest picture, or the next one if that was sent already
//! - `keyframe`
//! - `bitrate KBPS`
//! - `scale WIDTHxHEIGHT`, or `scale native`
#![forbid(unsafe_code)]

mod pointer;

use std::error::Error;
use std::io::{self, BufRead, Write};
use std::process::exit;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSink;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// How the picture gets scaled and encoded.
struct Codec {
    gpu: bool,
    /// What the encoder takes.
    input: &'static str,
    /// How many of the encoder's bitrate units make a kbit/s.
    kbps: u32,
}

const GPU: Codec = Codec {
    gpu: true,
    input: "video/x-raw(memory:VAMemory),format=NV12",
    kbps: 1,
};
const CPU: Codec = Codec {
    gpu: false,
    input: "video/x-raw,format=I420",
    kbps: 1000,
};

impl Codec {
    fn pipeline(&self) -> String {
        let Self { input, kbps, .. } = self;
        let bitrate = 15_000 * kbps;
        if self.gpu {
            return format!(
                "vapostproc ! capsfilter name=scale caps={input} \
                 ! vah264enc name=encoder key-int-max=1024 ref-frames=1 target-usage=7 bitrate={bitrate}"
            );
        }
        // Half the cores, so the desktop stays usable. No frame skipping, because the host waits for
        // the frame it asked for. No `usage-type=screen`: in fast motion it made every picture a
        // keyframe, at several times the bitrate.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
        format!(
            "videoconvertscale n-threads={threads} ! capsfilter name=scale caps={input} \
             ! openh264enc name=encoder rate-control=bitrate complexity=low gop-size=0 \
             scene-change-detection=false enable-frame-skip=false multi-thread={threads} bitrate={bitrate}"
        )
    }
}

/// How long a still picture is encoded at full rate. Each pass makes it sharper: a new page of text
/// at 2560x1080 needs 1 second at 15 Mbit/s, and 4 at 2.5 Mbit/s, to be easy to read.
const SHARPEN: Duration = Duration::from_secs(4);
/// Until then the screen counts as moving, and a repeat would only delay the next picture.
const SETTLE: Duration = Duration::from_millis(50);
/// The pace after sharpening.
const IDLE: Duration = Duration::from_millis(500);

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["pointer", node] => return pointer::run(node.parse()?),
        ["has-pointer"] => {
            gst::init()?;
            exit(i32::from(!keeps_pointer_data()));
        }
        _ => {}
    }
    let (software, args) = match args[..] {
        ["software", ref rest @ ..] => (true, rest),
        ref all => (false, all),
    };
    gst::init()?;
    // GStreamer only lists this encoder if the GPU has one.
    let codec = if !software && gst::ElementFactory::find("vah264enc").is_some() {
        &GPU
    } else {
        eprintln!("Encoding on the CPU. This is slower than a GPU with VA-API H.264 encoding.");
        &CPU
    };
    let source = match *args {
        ["test", size, pattern @ ("ball" | "snow")] => format!(
            "videotestsrc is-live=true pattern={pattern} ! video/x-raw,{},framerate=60/1",
            size_caps(size)?
        ),
        ["pipewire", fd, node] => pipewire(codec, fd.parse()?, node.parse()?, ""),
        ["pipewire", fd, node, size] => pipewire(
            codec,
            fd.parse()?,
            node.parse()?,
            &format!("{},", size_caps(size)?),
        ),
        _ => {
            return Err(
                "usage: test WIDTHxHEIGHT ball|snow | pipewire FD NODE [WIDTHxHEIGHT]".into(),
            );
        }
    };
    let pipeline = gst::parse::launch(&format!(
        "{source} ! queue name=gate leaky=downstream max-size-buffers=1 \
         ! {} \
         ! video/x-h264,profile=constrained-baseline \
         ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au \
         ! appsink name=out sync=false max-buffers=1",
        codec.pipeline()
    ))?
    .downcast::<gst::Pipeline>()
    .map_err(|_| "not a pipeline")?;
    let out = pipeline
        .by_name("out")
        .and_downcast::<AppSink>()
        .ok_or("no output")?;

    if codec.gpu && is_amd(&pipeline) {
        let encoder = pipeline.by_name("encoder").ok_or("no encoder")?;
        encoder.set_property("target-usage", 1u32);
        // At a constant rate, AMD's driver fills up every frame to the full bitrate, and all of
        // that was encrypted and sent: 98% of the data for a simple picture. At 100% of the
        // maximum, a variable rate gives the same pictures without the filling.
        encoder.set_property_from_str("rate-control", "vbr");
        encoder.set_property("target-percentage", 100u32);
    }

    let gate = Arc::new(Gate::default());
    gate.install(&pipeline.by_name("gate").ok_or("no gate")?)?;

    let bus = pipeline.bus().ok_or("no bus")?;
    std::thread::spawn(move || {
        for message in bus.iter_timed(gst::ClockTime::NONE) {
            if let gst::MessageView::Error(e) = message.view() {
                eprintln!("encoder: {} ({:?})", e.error(), e.debug());
                exit(1);
            }
        }
    });
    let commands = pipeline.clone();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            if let Err(e) = line
                .map_err(Into::into)
                .and_then(|l| run(&commands, codec, &gate, &l))
            {
                eprintln!("encoder: {e}");
                exit(1);
            }
        }
        exit(0);
    });

    if args.first() == Some(&"pipewire") {
        // With a clock, the source holds a picture back until its timestamp. Sway's first one says
        // 0 and the repeats say hours, so the second picture never came.
        pipeline.use_clock(gst::Clock::NONE);
    }
    pipeline.set_state(gst::State::Playing)?;
    let mut stdout = io::stdout().lock();
    while let Ok(sample) = out.pull_sample() {
        let frame = sample
            .buffer()
            .ok_or("sample without data")?
            .map_readable()?;
        stdout.write_all(&u32::try_from(frame.len())?.to_be_bytes())?;
        stdout.write_all(&frame)?;
        stdout.flush()?;
    }
    Err("the video source ended".into())
}

/// The fastest `target-usage` is 7 by the standard. AMD's driver reads it as a set of bits instead:
/// there 1 is the fastest, and 7 takes twice as long. At 2560x1080 it only reached 44 fps.
fn is_amd(pipeline: &gst::Pipeline) -> bool {
    pipeline
        .by_name("encoder")
        .and_then(|encoder| encoder.property::<Option<String>>("device-path"))
        .and_then(|path| Some(path.rsplit_once('/')?.1.to_owned()))
        .and_then(|gpu| std::fs::read_to_string(format!("/sys/class/drm/{gpu}/device/vendor")).ok())
        .is_some_and(|vendor| vendor.trim() == "0x1002")
}

/// Older versions of the PipeWire element leave the pointer out of the buffers, also for others.
fn keeps_pointer_data() -> bool {
    gst::Registry::get()
        .find_plugin("pipewire")
        .is_some_and(|plugin| is_since_1_6(&plugin.version()))
}

fn is_since_1_6(version: &str) -> bool {
    let mut numbers = version.split('.').map_while(|n| n.parse::<u32>().ok());
    (numbers.next(), numbers.next()) >= (Some(1), Some(6))
}

/// Lets one picture through to the encoder per request. Holding pictures back after encoding would
/// make them old, and dropping them there would break the video.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    asked: Condvar,
}

#[derive(Default)]
struct GateState {
    asked: bool,
    newest: Option<gst::Buffer>,
    still: Still,
}

/// Tells which repeats of a still picture are worth encoding.
#[derive(Default)]
struct Still {
    /// Address of the picture. The source keeps its last one, so a new picture has another address.
    picture: usize,
    /// When this picture first came, and when it was last let through.
    times: Option<(Instant, Instant)>,
}

impl Still {
    fn wanted(&mut self, picture: usize, now: Instant) -> bool {
        match &mut self.times {
            Some((first, last)) if self.picture == picture => {
                let wanted = (SETTLE..SHARPEN).contains(&(now - *first)) || now - *last >= IDLE;
                if wanted {
                    *last = now;
                }
                wanted
            }
            times => {
                *times = Some((now, now));
                self.picture = picture;
                true
            }
        }
    }
}

impl Gate {
    fn install(self: &Arc<Self>, queue: &gst::Element) -> Result<()> {
        let gate = self.clone();
        let pad = queue.static_pad("sink").ok_or("no sink pad")?;
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            let mut state = gate.state.lock().unwrap();
            let picture = info
                .buffer()
                .filter(|b| b.n_memory() > 0)
                .map_or(0, |b| b.peek_memory(0).as_ptr() as usize);
            if !state.still.wanted(picture, Instant::now()) {
                return gst::PadProbeReturn::Drop;
            }
            state.newest = info.buffer().cloned();
            gst::PadProbeReturn::Ok
        });
        let gate = self.clone();
        let began = Instant::now();
        let pad = queue.static_pad("src").ok_or("no source pad")?;
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            let mut state = gate.state.lock().unwrap();
            // Already sent in place of an older one.
            if state.newest.is_none() {
                return gst::PadProbeReturn::Drop;
            }
            state = gate.asked.wait_while(state, |s| !s.asked).unwrap();
            state.asked = false;
            if let (Some(mut newest), Some(buffer)) = (state.newest.take(), info.buffer_mut()) {
                // The encoder needs times that only go up. Those of a screen do not always.
                let time = gst::ClockTime::try_from(began.elapsed()).ok();
                let picture = newest.make_mut();
                picture.set_pts(time);
                picture.set_dts(None);
                *buffer = newest;
            }
            gst::PadProbeReturn::Ok
        });
        Ok(())
    }

    fn ask(&self) {
        self.state.lock().unwrap().asked = true;
        self.asked.notify_one();
    }
}

/// DMABuf keeps frames on the GPU. The copy through main memory only reached 36 to 40 fps at
/// 2560x1080, so it is the fallback. `keepalive-time` resends an unchanged screen,
/// and `Still` thins that out.
fn pipewire(codec: &Codec, fd: i32, node: u32, size: &str) -> String {
    // In order of preference. GNOME makes a virtual display in the first size asked for, KDE has
    // fixed the size by then. Sway offers no more than the refresh rate of the monitor.
    let mut limits = vec![
        format!(",{size}max-framerate=60/1"),
        ",max-framerate=60/1".into(),
        String::new(),
    ];
    limits.dedup();
    let mut caps = Vec::new();
    for limit in limits {
        if codec.gpu {
            caps.push(format!("video/x-raw(memory:DMABuf){limit}"));
        }
        caps.push(format!("video/x-raw{limit}"));
    }
    format!(
        "pipewiresrc fd={fd} path={node} do-timestamp=true keepalive-time=16 ! {}",
        caps.join(";")
    )
}

fn size_caps(size: &str) -> Result<String> {
    let (width, height) = size.split_once('x').ok_or("size is not WIDTHxHEIGHT")?;
    let (width, height): (u32, u32) = (width.parse()?, height.parse()?);
    // The range of the H.264 encoder. Chroma is subsampled, so sizes are even.
    let valid = |n: u32| (128..=4096).contains(&n) && n.is_multiple_of(2);
    if !valid(width) || !valid(height) {
        return Err(format!("unsupported size {size}").into());
    }
    Ok(format!("width={width},height={height}"))
}

fn run(pipeline: &gst::Pipeline, codec: &Codec, gate: &Gate, command: &str) -> Result<()> {
    let element = |name| pipeline.by_name(name).ok_or("missing element");
    match command.split(' ').collect::<Vec<_>>()[..] {
        ["frame"] => gate.ask(),
        ["keyframe"] => {
            let request = gst::Structure::builder("GstForceKeyUnit")
                .field("all-headers", true)
                .build();
            element("out")?.send_event(gst::event::CustomUpstream::new(request));
        }
        ["bitrate", kbps] => element("encoder")?
            .set_property("bitrate", kbps.parse::<u32>()?.saturating_mul(codec.kbps)),
        ["scale", size] => {
            let caps = match size {
                "native" => codec.input.to_owned(),
                size => format!("{},{}", codec.input, size_caps(size)?),
            };
            element("scale")?.set_property("caps", caps.parse::<gst::Caps>()?);
        }
        _ => return Err(format!("unknown command {command}").into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_versions_with_pointer_data() {
        for (version, known) in [
            ("1.6.2", true),
            ("1.10.0", true),
            ("2.0", true),
            ("1.4.9", false),
            ("0.3.65", false),
            ("", false),
        ] {
            assert_eq!(is_since_1_6(version), known, "{version}");
        }
    }

    #[test]
    fn sharpens_a_still_picture_then_slows_down() {
        let start = Instant::now();
        let mut still = Still::default();
        let mut passes = |picture, from: u64, to: u64| {
            (from..to)
                .step_by(20)
                .filter(|&ms| still.wanted(picture, start + Duration::from_millis(ms)))
                .count()
        };
        assert_eq!(passes(1, 0, 4_000), 198);
        assert_eq!(passes(1, 4_000, 6_000), 4);
        assert_eq!(passes(2, 6_000, 7_000), 48, "a new picture starts over");
    }
}
