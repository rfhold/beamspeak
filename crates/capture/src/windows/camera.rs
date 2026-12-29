use std::slice;
use std::sync::Arc;

use beamspeak_core::ShareKind;
use beamspeak_native::{Capture, Film, Order};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapBufferAccessMode, BitmapPixelFormat, SoftwareBitmap,
};
use windows::Media::Capture::Frames::{
    MediaFrameFormat, MediaFrameReader, MediaFrameReaderStartStatus, MediaFrameSource,
    MediaFrameSourceKind,
};
use windows::Media::Capture::{
    MediaCapture, MediaCaptureFailedEventHandler, MediaCaptureInitializationSettings,
    MediaCaptureMemoryPreference, StreamingCaptureMode,
};
use windows::Media::MediaProperties::MediaEncodingSubtypes;
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::System::WinRT::IMemoryBufferByteAccess;
use windows::core::{AgileReference, Error, HRESULT, Interface, Result};

use super::Showing;

const FORBIDDEN: &str = "BeamSpeak may not use the camera. You can allow it in Settings, under \
                         Privacy & security.";
const MISSING: &str = "There is no camera.";
const BUSY: &str = "Another program may be using it.";
/// `MF_E_NO_CAPTURE_DEVICES_AVAILABLE`
const NO_DEVICES: HRESULT = HRESULT(0xC00D_ABE0_u32 as i32);

/// The size to look for.
const HEIGHT: u32 = 720;
/// In pictures per second.
const SLOWEST: f64 = 15.0;

struct Running {
    camera: AgileReference<MediaCapture>,
    reader: MediaFrameReader,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.reader.Close();
        let _ = self.camera.resolve().and_then(|it| it.Close());
    }
}

pub async fn camera() -> std::result::Result<Capture, String> {
    let explain = |error: Error| match error.code() {
        E_ACCESSDENIED => FORBIDDEN.into(),
        NO_DEVICES => MISSING.into(),
        _ => error.message(),
    };
    let camera = open().await.map_err(explain)?;
    let source = source_of(&camera).map_err(explain)?.ok_or(MISSING)?;
    start(camera, &source)
        .await
        .map_err(explain)?
        .ok_or_else(|| BUSY.into())
}

async fn open() -> Result<MediaCapture> {
    let settings = MediaCaptureInitializationSettings::new()?;
    settings.SetStreamingCaptureMode(StreamingCaptureMode::Video)?;
    settings.SetMemoryPreference(MediaCaptureMemoryPreference::Cpu)?;
    let camera = MediaCapture::new()?;
    camera.InitializeWithSettingsAsync(&settings)?.await?;
    Ok(camera)
}

/// Some cameras also see depth or infrared.
fn source_of(camera: &MediaCapture) -> Result<Option<MediaFrameSource>> {
    for entry in camera.FrameSources()? {
        let source = entry.Value()?;
        if source.Info()?.SourceKind()? == MediaFrameSourceKind::Color {
            return Ok(Some(source));
        }
    }
    Ok(None)
}

/// Lower is better.
fn rank(format: &MediaFrameFormat) -> Result<(bool, u32)> {
    let rate = format.FrameRate()?;
    let rate = f64::from(rate.Numerator()?) / f64::from(rate.Denominator()?.max(1));
    let height = format.VideoFormat()?.Height()?;
    Ok((rate < SLOWEST, height.abs_diff(HEIGHT)))
}

/// Nothing if the camera does not start.
async fn start(camera: MediaCapture, source: &MediaFrameSource) -> Result<Option<Capture>> {
    let formats = source.SupportedFormats()?.into_iter();
    let ranked = formats.filter_map(|it| Some((rank(&it).ok()?, it)));
    if let Some((_, format)) = ranked.min_by_key(|(rank, _)| *rank) {
        source.SetFormatAsync(&format)?.await?;
    }
    let subtype = MediaEncodingSubtypes::Bgra8()?;
    let reader = camera.CreateFrameReaderWithSubtypeAsync(source, &subtype)?;
    let reader = reader.await?;
    let (film, mut capture) = Capture::new(ShareKind::Camera, false);
    let showing = Arc::new(Showing::new(Some(film)));

    let ended = showing.clone();
    // Also if it is unplugged.
    camera.Failed(&MediaCaptureFailedEventHandler::new(move |_, _| {
        ended.lock().unwrap().take();
        Ok(())
    }))?;
    reader.FrameArrived(&TypedEventHandler::<MediaFrameReader, _>::new(
        move |reader, _| {
            let Some(reader) = &*reader else {
                return Ok(());
            };
            let frame = reader.TryAcquireLatestFrame()?;
            let bitmap = frame.VideoMediaFrame()?.SoftwareBitmap()?;
            if let Some(film) = &*showing.lock().unwrap() {
                show(film, bitmap)?;
            }
            frame.Close()
        },
    ))?;
    let camera = AgileReference::new(&camera)?;
    let running = Running { camera, reader };
    let status = running.reader.StartAsync()?.await?;
    capture.keep(running);
    Ok((status == MediaFrameReaderStartStatus::Success).then_some(capture))
}

fn show(film: &Film, bitmap: SoftwareBitmap) -> Result<()> {
    let bitmap = match bitmap.BitmapPixelFormat()? {
        BitmapPixelFormat::Bgra8 => bitmap,
        _ => {
            let (format, alpha) = (BitmapPixelFormat::Bgra8, BitmapAlphaMode::Ignore);
            SoftwareBitmap::ConvertWithAlpha(&bitmap, format, alpha)?
        }
    };
    let buffer = bitmap.LockBuffer(BitmapBufferAccessMode::Read)?;
    let about = buffer.GetPlaneDescription(0)?;
    let reference = buffer.CreateReference()?;
    let access: IMemoryBufferByteAccess = reference.cast()?;
    let (mut start, mut length) = (std::ptr::null_mut(), 0);
    // SAFETY: The buffer stays valid until `reference` is closed.
    unsafe {
        access.GetBuffer(&mut start, &mut length)?;
        let pixels = slice::from_raw_parts(start, length as usize);
        let size = (about.Width as usize, about.Height as usize);
        let (skipped, stride) = (about.StartIndex as usize, about.Stride as usize);
        if let Some(pixels) = pixels.get(skipped..)
            && pixels.len() >= stride * size.1
        {
            film.show(pixels, stride, size, Order::Bgra);
        }
    }
    reference.Close()?;
    buffer.Close()
}
