//! Pictures from PipeWire.

use std::cell::Cell;
use std::io::Cursor;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use beamspeak_core::ShareKind;
use beamspeak_native::{Capture, Film, Order, RATE};
use futures_channel::oneshot;
use pipewire as pw;
use pw::channel::Sender;
use pw::context::ContextBox;
use pw::main_loop::MainLoopRc;
use pw::properties::properties;
use pw::spa::buffer::meta::MetaVideoCrop;
use pw::spa::buffer::{ChunkFlags, Data, DataType};
use pw::spa::param::ParamType;
use pw::spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use pw::spa::param::format_utils::parse_format;
use pw::spa::param::video::{VideoFormat, VideoInfoRaw};
use pw::spa::pod::serialize::PodSerializer;
use pw::spa::pod::{ChoiceValue, Object, Pod, Property, Value, object, property};
use pw::spa::sys;
use pw::spa::utils::{
    Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle, SpaTypes,
};
use pw::stream::{StreamBox, StreamFlags, StreamState};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::pixels::{self, Layout, Plane};

/// How long it may take until the first format is known.
const PATIENCE: Duration = Duration::from_secs(10);

pub enum Source {
    /// The connection that the portal gave, and the number of the stream there.
    Portal(OwnedFd, u32),
    Camera,
}

/// Ends the stream when it is dropped, or any copy of it.
#[derive(Clone)]
pub struct Stop(Sender<()>);

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// `ready` hears of the first format, and fails if there is none. `over` is
/// dropped at the end.
pub fn open(
    source: Source,
    kind: ShareKind,
    over: Option<oneshot::Sender<()>>,
) -> (Capture, Stop, oneshot::Receiver<()>) {
    let (film, capture) = Capture::new(kind, false);
    let (stop, stopped) = pw::channel::channel();
    let (settled, ready) = oneshot::channel();
    thread::spawn(move || {
        // Whoever waits hears of a failure by losing `settled` or the film.
        let _ = run(source, film, settled, stopped);
        drop(over);
    });
    (capture, Stop(stop), ready)
}

struct Viewer {
    film: Film,
    settled: Option<oneshot::Sender<()>>,
    is_settled: Rc<Cell<bool>>,
    format: Option<Format>,
    main_loop: MainLoopRc,
}

#[derive(Clone, Copy)]
enum Format {
    Pixels(Order, (usize, usize)),
    Planes(Layout, (usize, usize)),
    Jpeg,
}

fn run(
    source: Source,
    film: Film,
    settled: oneshot::Sender<()>,
    stopped: pw::channel::Receiver<()>,
) -> Result<(), pw::Error> {
    pw::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextBox::new(main_loop.loop_(), None)?;
    let is_camera = matches!(source, Source::Camera);
    let (core, node) = match source {
        Source::Portal(remote, node) => (context.connect_fd(remote, None)?, Some(node)),
        Source::Camera => (context.connect(None)?, None),
    };
    let _stopped = stopped.attach(main_loop.loop_(), {
        let main_loop = main_loop.clone();
        move |()| main_loop.quit()
    });
    let stream = StreamBox::new(
        &core,
        "BeamSpeak",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => if is_camera { "Camera" } else { "Screen" },
        },
    )?;
    let is_settled = Rc::new(Cell::new(false));
    let viewer = Viewer {
        film,
        settled: Some(settled),
        is_settled: is_settled.clone(),
        format: None,
        main_loop: main_loop.clone(),
    };
    let listener = stream.add_local_listener_with_user_data(viewer);
    let listener = listener.state_changed(|_, viewer, _, new| {
        if matches!(new, StreamState::Error(_) | StreamState::Unconnected) {
            viewer.main_loop.quit();
        }
    });
    let listener = listener.param_changed(|stream, viewer, id, param| {
        let Some(param) = param.filter(|_| id == ParamType::Format.as_raw()) else {
            return;
        };
        viewer.format = format(param);
        if viewer.format.is_none() {
            viewer.main_loop.quit();
            return;
        }
        let wanted = [crop(), memory()].map(bytes);
        let mut wanted: Vec<_> = wanted.iter().filter_map(|it| Pod::from_bytes(it)).collect();
        let _ = stream.update_params(&mut wanted);
        if let Some(settled) = viewer.settled.take() {
            viewer.is_settled.set(true);
            let _ = settled.send(());
        }
    });
    let _listener = listener
        .process(|stream, viewer| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            // Only the newest counts.
            while let Some(newer) = stream.dequeue_buffer() {
                buffer = newer;
            }
            let crop = buffer.find_meta::<MetaVideoCrop>().map(|it| {
                let region = it.meta_region();
                (region.is_valid(), region.position(), region.size())
            });
            let crop = crop.filter(|it| it.0).map(|(_, position, size)| Crop {
                x: position.x.max(0) as usize,
                y: position.y.max(0) as usize,
                size: (size.width as usize, size.height as usize),
            });
            if viewer.show(buffer.datas_mut(), crop) == Some(false) {
                viewer.main_loop.quit();
            }
        })
        .register()?;

    let formats: Vec<_> = match is_camera {
        true => camera_formats().map(bytes).into(),
        false => vec![bytes(screen_format())],
    };
    let mut formats: Vec<_> = formats
        .iter()
        .filter_map(|it| Pod::from_bytes(it))
        .collect();
    let flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::DONT_RECONNECT;
    stream.connect(Direction::Input, node, flags, &mut formats)?;

    let timer = main_loop.loop_().add_timer({
        let main_loop = main_loop.clone();
        move |_| {
            if !is_settled.get() {
                main_loop.quit();
            }
        }
    });
    let _ = timer.update_timer(Some(PATIENCE), None);
    main_loop.run();
    Ok(())
}

/// The part of a larger picture that counts, which GNOME uses for windows.
struct Crop {
    x: usize,
    y: usize,
    size: (usize, usize),
}

impl Viewer {
    /// `Some(false)` once nobody wants more, and `None` if this is no picture.
    fn show(&self, datas: &mut [Data], crop: Option<Crop>) -> Option<bool> {
        let mut planes: Vec<Plane> = Vec::with_capacity(datas.len());
        for data in datas {
            let chunk = data.chunk();
            let (offset, size) = (chunk.offset() as usize, chunk.size() as usize);
            let stride = usize::try_from(chunk.stride()).ok()?;
            if size == 0 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
                return None;
            }
            let bytes = &*data.data()?;
            let end = offset.checked_add(size)?.min(bytes.len());
            planes.push((bytes.get(offset..end)?, stride));
        }
        let (first, stride) = *planes.first()?;
        match self.format? {
            Format::Pixels(order, size) => {
                let stride = if stride == 0 { size.0 * 4 } else { stride };
                let crop = crop.filter(|it| {
                    it.x + it.size.0 <= size.0 && it.y + it.size.1 <= size.1 && it.size.0 > 0
                });
                let crop = crop.unwrap_or(Crop { x: 0, y: 0, size });
                let (width, height) = crop.size;
                let start = crop.y * stride + crop.x * 4;
                let pixels = first.get(start..)?;
                let length = stride * height.checked_sub(1)? + width * 4;
                let is_whole = stride >= width * 4 && pixels.len() >= length;
                is_whole.then(|| self.film.show(pixels, stride, crop.size, order))
            }
            Format::Planes(layout, size) => {
                if stride == 0 {
                    return None;
                }
                let picture = pixels::picture(layout, size, &planes)?;
                Some(self.film.show_picture(picture))
            }
            Format::Jpeg => {
                let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
                let mut decoder = JpegDecoder::new_with_options(ZCursor::new(first), options);
                let pixels = decoder.decode().ok()?;
                let size = decoder.dimensions()?;
                let is_whole = pixels.len() >= size.0 * size.1 * 4;
                is_whole.then(|| self.film.show(&pixels, size.0 * 4, size, Order::Rgba))
            }
        }
    }
}

fn format(param: &Pod) -> Option<Format> {
    let (MediaType::Video, subtype) = parse_format(param).ok()? else {
        return None;
    };
    if subtype == MediaSubtype::Mjpg {
        return Some(Format::Jpeg);
    }
    let mut info = VideoInfoRaw::new();
    info.parse(param).ok()?;
    let size = (info.size().width as usize, info.size().height as usize);
    Some(match info.format() {
        VideoFormat::RGBA | VideoFormat::RGBx => Format::Pixels(Order::Rgba, size),
        VideoFormat::BGRA | VideoFormat::BGRx => Format::Pixels(Order::Bgra, size),
        VideoFormat::YUY2 => Format::Planes(Layout::Yuy2, size),
        VideoFormat::NV12 => Format::Planes(Layout::Nv12, size),
        VideoFormat::I420 => Format::Planes(Layout::I420, size),
        _ => return None,
    })
}

const ANY_SIZE: [Rectangle; 3] = [
    Rectangle {
        width: 1280,
        height: 720,
    },
    Rectangle {
        width: 2,
        height: 2,
    },
    Rectangle {
        width: 16_384,
        height: 16_384,
    },
];
const HD: [Rectangle; 3] = [ANY_SIZE[0]; 3];

const fn rate(num: u32) -> Fraction {
    Fraction { num, denom: 1 }
}

fn screen_format() -> Object {
    let mut format = raw_format(ANY_SIZE, 0);
    // Screens send whenever something changes, so the rate itself is 0.
    format.properties.push(property!(
        FormatProperties::VideoMaxFramerate,
        Choice,
        Range,
        Fraction,
        rate(RATE),
        rate(1),
        rate(RATE)
    ));
    format
}

/// The first one that a camera has is taken.
fn camera_formats() -> [Object; 4] {
    [
        raw_format(HD, 15),
        jpeg_format(HD, 15),
        raw_format(ANY_SIZE, 0),
        jpeg_format(ANY_SIZE, 0),
    ]
}

fn raw_format(size: [Rectangle; 3], slowest: u32) -> Object {
    let mut format = video_format(MediaSubtype::Raw, size, slowest);
    format.properties.push(property!(
        FormatProperties::VideoFormat,
        Choice,
        Enum,
        Id,
        VideoFormat::BGRx,
        VideoFormat::BGRx,
        VideoFormat::BGRA,
        VideoFormat::RGBx,
        VideoFormat::RGBA,
        VideoFormat::NV12,
        VideoFormat::I420,
        VideoFormat::YUY2
    ));
    format
}

fn jpeg_format(size: [Rectangle; 3], slowest: u32) -> Object {
    video_format(MediaSubtype::Mjpg, size, slowest)
}

fn video_format(subtype: MediaSubtype, size: [Rectangle; 3], slowest: u32) -> Object {
    let [usual, least, most] = size;
    object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(FormatProperties::MediaType, Id, MediaType::Video),
        property!(FormatProperties::MediaSubtype, Id, subtype),
        property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            usual,
            least,
            most
        ),
        property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            rate(RATE),
            rate(slowest),
            rate(RATE)
        ),
    )
}

fn crop() -> Object {
    let size = size_of::<sys::spa_meta_region>() as i32;
    Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(
                sys::SPA_PARAM_META_type,
                Value::Id(Id(sys::SPA_META_VideoCrop)),
            ),
            Property::new(sys::SPA_PARAM_META_size, Value::Int(size)),
        ],
    }
}

/// Only what can be read here, and not the memory of a graphics card.
fn memory() -> Object {
    let kinds = 1 << DataType::MemPtr.as_raw() | 1 << DataType::MemFd.as_raw();
    let kinds = ChoiceEnum::Flags {
        default: kinds,
        flags: vec![],
    };
    let kinds = Choice(ChoiceFlags::empty(), kinds);
    Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![Property::new(
            sys::SPA_PARAM_BUFFERS_dataType,
            Value::Choice(ChoiceValue::Int(kinds)),
        )],
    }
}

fn bytes(object: Object) -> Vec<u8> {
    let written = PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(object));
    // It fails only if writing does, which it cannot into memory.
    written.map(|it| it.0.into_inner()).unwrap_or_default()
}
