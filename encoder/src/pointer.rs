//! Reads the mouse pointer of a shared screen, for the viewer to draw. GStreamer reads the same
//! stream, but leaves out what the pointer looks like.
//!
//! Standard input is the PipeWire socket. Standard output carries messages, each after its length
//! as a big endian u32. The numbers in them are big endian u16, after a first byte that says which
//! message it is:
//! - 0: a byte that is 1 if the pointer is visible, then its left and top, from 0 to 65535 across
//!   the screen
//! - 1: left and top of the point that clicks, width and height, width of the screen, then the
//!   RGBA pixels

use std::io::{self, Write};
use std::os::fd::AsFd;
use std::process::exit;

use pipewire::context::ContextBox;
use pipewire::keys;
use pipewire::main_loop::MainLoopBox;
use pipewire::properties::properties;
use pipewire::spa::buffer::meta::{MetaBitmap, MetaCursor};
use pipewire::spa::param::ParamType;
use pipewire::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pipewire::spa::param::video::{VideoFormat, VideoInfoRaw};
use pipewire::spa::pod::serialize::PodSerializer;
use pipewire::spa::pod::{ChoiceValue, Object, Pod, Property, Value, object, property};
use pipewire::spa::support::system::IoFlags;
use pipewire::spa::sys;
use pipewire::spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Id, SpaTypes};
use pipewire::stream::{StreamBox, StreamFlags, StreamState};

use crate::Result;

/// The largest pointer, in pixels per side. A browser takes no message over 256 KB.
const MAX_SIDE: usize = 240;

/// Runs until the stream ends or nobody reads the output.
pub fn run(node: u32) -> Result<()> {
    pipewire::init();
    let main_loop = MainLoopBox::new(None)?;
    let context = ContextBox::new(main_loop.loop_(), None)?;
    let core = context.connect_fd(io::stdin().as_fd().try_clone_to_owned()?, None)?;
    let stream = StreamBox::new(
        &core,
        "heliograph-pointer",
        properties! {
            *keys::MEDIA_TYPE => "Video",
            *keys::MEDIA_CATEGORY => "Capture",
            *keys::MEDIA_ROLE => "Screen",
        },
    )?;
    let _listener = stream
        .add_local_listener_with_user_data(Reader::default())
        .state_changed(|_, _, _, state| {
            if matches!(state, StreamState::Error(_) | StreamState::Unconnected) {
                eprintln!("pointer: the stream ended: {state:?}");
                exit(1);
            }
        })
        .param_changed(|stream, reader, id, param| {
            let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) else {
                return;
            };
            let mut format = VideoInfoRaw::new();
            if format.parse(param).is_err() {
                return;
            }
            reader.screen = (format.size().width, format.size().height);
            let first = !std::mem::replace(&mut reader.has_format, true);
            let asked = answer(param, first).and_then(|answer| {
                let pods: Option<Vec<_>> = answer.iter().map(|a| Pod::from_bytes(a)).collect();
                let mut pods = pods.ok_or("bad request")?;
                stream.update_params(&mut pods).map_err(Into::into)
            });
            if let Err(e) = asked {
                eprintln!("pointer: {e}");
                exit(1);
            }
        })
        .process(|stream, reader| {
            while let Some(buffer) = stream.dequeue_buffer() {
                let messages = buffer.find_meta::<MetaCursor>().map(|c| reader.read(c));
                // The encoder waits for the same picture, so hand it back before a slow write.
                drop(buffer);
                for message in messages.into_iter().flatten() {
                    if send(&message).is_err() {
                        exit(0);
                    }
                }
            }
        })
        .register()?;
    let any_video = bytes(object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(FormatProperties::MediaType, Id, MediaType::Video),
        property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
    ))?;
    stream.connect(
        Direction::Input,
        Some(node),
        StreamFlags::AUTOCONNECT | StreamFlags::DONT_RECONNECT,
        &mut [Pod::from_bytes(&any_video).ok_or("bad format")?],
    )?;
    // Standard input is taken, so a host that crashed only shows as an output nobody reads. Without
    // this, the program would stay until the pointer moves, or forever.
    let _host = main_loop
        .loop_()
        .add_io(io::stdout(), IoFlags::ERR | IoFlags::HUP, |_| exit(0));
    main_loop.run();
    Ok(())
}

/// What to ask for once the format is known.
fn answer(format: &Pod, first: bool) -> Result<Vec<Vec<u8>>> {
    let mut answer = vec![bytes(wanted_data())?];
    if first {
        // From now on only the format the encoder chose. When the monitors change, the desktop asks
        // both readers again, and would give an open one another size, which ends the encoder.
        // An object is its size, its type, the kind of object, and then what it is for.
        let mut only = format.as_bytes().to_vec();
        only.get_mut(12..16)
            .ok_or("bad format")?
            .copy_from_slice(&ParamType::EnumFormat.as_raw().to_ne_bytes());
        answer.push(only);
    }
    Ok(answer)
}

/// Asks for the pointer next to each picture.
fn wanted_data() -> Object {
    let size = |side: usize| {
        let headers = size_of::<sys::spa_meta_cursor>() + size_of::<sys::spa_meta_bitmap>();
        (headers + side * side * 4) as i32
    };
    // As large as the encoder asks for, because both get the same buffers.
    let sizes = ChoiceEnum::Range {
        default: size(384),
        min: size(1),
        max: size(384),
    };
    object!(
        SpaTypes::ObjectParamMeta,
        ParamType::Meta,
        Property::new(
            sys::SPA_PARAM_META_type,
            Value::Id(Id(sys::SPA_META_Cursor))
        ),
        Property::new(
            sys::SPA_PARAM_META_size,
            Value::Choice(ChoiceValue::Int(Choice(ChoiceFlags::empty(), sizes)))
        ),
    )
}

fn bytes(object: Object) -> Result<Vec<u8>> {
    let buffer = io::Cursor::new(Vec::new());
    let (buffer, _) = PodSerializer::serialize(buffer, &Value::Object(object))
        .map_err(|e| format!("cannot build a request: {e:?}"))?;
    Ok(buffer.into_inner())
}

fn send(message: &[u8]) -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(&(message.len() as u32).to_be_bytes())?;
    stdout.write_all(message)?;
    stdout.flush()
}

#[derive(Default)]
struct Reader {
    has_format: bool,
    /// Width and height of the picture.
    screen: (u32, u32),
    /// A program can hide the pointer with an empty picture.
    empty: bool,
    /// The last position sent.
    place: Vec<u8>,
}

impl Reader {
    fn read(&mut self, cursor: &MetaCursor) -> Vec<Vec<u8>> {
        let mut messages = Vec::new();
        // The desktop sends the picture only when it changes.
        if let Some(bitmap) = cursor.bitmap() {
            let size = bitmap.size();
            self.empty = size.width == 0 || size.height == 0;
            let point = (cursor.hotspot().x, cursor.hotspot().y);
            messages.extend(
                pixels(bitmap)
                    .map(|pixels| shape(point, (size.width, size.height), self.screen.0, &pixels)),
            );
        }
        let visible = cursor.id() != 0 && !self.empty;
        let position = (cursor.position().x, cursor.position().y);
        let place = place(visible, position, self.screen);
        if place != self.place {
            self.place.clone_from(&place);
            messages.push(place);
        }
        messages
    }
}

fn place(visible: bool, (x, y): (i32, i32), (width, height): (u32, u32)) -> Vec<u8> {
    let part = |at: i32, size: u32| {
        let last = i64::from(size).max(2) - 1;
        (i64::from(at).clamp(0, last) * 65535 / last) as u16
    };
    let mut message = vec![0, u8::from(visible)];
    message.extend(part(x, width).to_be_bytes());
    message.extend(part(y, height).to_be_bytes());
    message
}

fn shape(point: (i32, i32), size: (u32, u32), screen: u32, pixels: &[u8]) -> Vec<u8> {
    let mut message = vec![1];
    for number in [
        point.0.max(0) as u32,
        point.1.max(0) as u32,
        size.0,
        size.1,
        screen,
    ] {
        message.extend((number as u16).to_be_bytes());
    }
    message.extend(pixels);
    message
}

/// Returns none for an empty or too large picture, or one in an unknown format.
fn pixels(bitmap: &MetaBitmap) -> Option<Vec<u8>> {
    let (width, height) = (bitmap.size().width as usize, bitmap.size().height as usize);
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return None;
    }
    let blue_first = match bitmap.format() {
        VideoFormat::RGBA => false,
        VideoFormat::BGRA => true,
        _ => return None,
    };
    let stride = usize::try_from(bitmap.stride()).ok()?;
    plain_rgba(bitmap.bitmap_data()?, width, height, stride, blue_first)
}

/// Desktops store colors already multiplied by their opacity. Browsers want them plain.
fn plain_rgba(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    blue_first: bool,
) -> Option<Vec<u8>> {
    let mut plain = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        let start = row * stride;
        for pixel in data.get(start..start + width * 4)?.as_chunks::<4>().0 {
            let opacity = u32::from(pixel[3]);
            let color = |i: usize| {
                let color = u32::from(pixel[i]) * 255 + opacity / 2;
                color.checked_div(opacity).unwrap_or(0).min(255) as u8
            };
            let (red, blue) = if blue_first { (2, 0) } else { (0, 2) };
            plain.extend([color(red), color(1), color(blue), pixel[3]]);
        }
    }
    Some(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_the_pointer_across_the_screen() {
        let hd = (1920, 1080);
        assert_eq!(place(true, (0, 0), hd), [0, 1, 0, 0, 0, 0]);
        assert_eq!(place(true, (1919, 1079), hd), [0, 1, 255, 255, 255, 255]);
        assert_eq!(place(false, (-5, 5000), hd), [0, 0, 0, 0, 255, 255]);
        assert_eq!(place(true, (3, 3), (0, 0)), [0, 1, 255, 255, 255, 255]);
    }

    #[test]
    fn keeps_to_the_first_format() {
        let any = |kind: ParamType| {
            let video = property!(FormatProperties::MediaType, Id, MediaType::Video);
            bytes(object!(SpaTypes::ObjectParamFormat, kind, video)).unwrap()
        };
        let chosen = any(ParamType::Format);
        let chosen = Pod::from_bytes(&chosen).unwrap();
        let first = answer(chosen, true).unwrap();
        assert_eq!(first[1], any(ParamType::EnumFormat));
        assert_eq!(answer(chosen, false).unwrap(), first[..1]);
    }

    #[test]
    fn describes_a_shape() {
        assert_eq!(
            shape((4, -1), (1, 1), 3840, &[9, 8, 7, 6]),
            [1, 0, 4, 0, 0, 0, 1, 0, 1, 15, 0, 9, 8, 7, 6]
        );
    }

    #[test]
    fn turns_pointer_pictures_into_plain_rgba() {
        // Two rows of one pixel, each with four bytes of padding.
        let data = [
            100, 50, 0, 128, 0, 0, 0, 0, //
            10, 20, 30, 255, 0, 0, 0, 0,
        ];
        assert_eq!(
            plain_rgba(&data, 1, 2, 8, false).unwrap(),
            [199, 100, 0, 128, 10, 20, 30, 255]
        );
        assert_eq!(
            plain_rgba(&data[8..], 1, 1, 8, true).unwrap(),
            [30, 20, 10, 255]
        );
        assert_eq!(plain_rgba(&[9, 9, 9, 0], 1, 1, 4, false).unwrap(), [0; 4]);
        assert_eq!(plain_rgba(&data, 1, 3, 8, false), None, "too short");
    }
}
