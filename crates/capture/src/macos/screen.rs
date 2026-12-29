use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use beamspeak_core::ShareKind;
use beamspeak_native::{Capture, Film, RATE, fit_full};
use block2::RcBlock;
use futures_channel::oneshot;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::kCVPixelFormatType_32BGRA;
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString, ns_string};
use objc2_screen_capture_kit::{
    SCContentFilter, SCContentSharingPicker, SCContentSharingPickerConfiguration,
    SCContentSharingPickerMode, SCContentSharingPickerObserver, SCFrameStatus,
    SCShareableContentStyle, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamFrameInfoContentRect, SCStreamFrameInfoContentScale, SCStreamFrameInfoScaleFactor,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

use super::{Moved, Showing, queue, show};

/// In Hz, and what [`Film::play`] wants.
const SOUND_RATE: isize = 48_000;

/// How many want the system's dialog, or to hear from it.
static USERS: AtomicUsize = AtomicUsize::new(0);

type Choice = Result<Option<Retained<SCContentFilter>>, String>;

struct Choosing {
    chosen: Mutex<Option<oneshot::Sender<Choice>>>,
    /// Once something is chosen.
    stream: Mutex<Option<Retained<SCStream>>>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this does not
    // implement `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Choosing]
    struct Chooser;

    unsafe impl NSObjectProtocol for Chooser {}

    unsafe impl SCContentSharingPickerObserver for Chooser {
        #[unsafe(method(contentSharingPicker:didCancelForStream:))]
        fn did_cancel(&self, _picker: &SCContentSharingPicker, stream: Option<&SCStream>) {
            if stream.is_none() {
                self.answer(Ok(None));
            }
        }

        #[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
        fn did_update(
            &self,
            _picker: &SCContentSharingPicker,
            filter: &SCContentFilter,
            stream: Option<&SCStream>,
        ) {
            let Some(stream) = stream else {
                self.answer(Ok(Some(filter.retain())));
                return;
            };
            // The system's menu lets the user share something else instead.
            let own = self.ivars().stream.lock().unwrap();
            if own.as_deref().is_some_and(|it| std::ptr::eq(it, stream)) {
                // SAFETY: Both are valid during this call.
                unsafe { stream.updateContentFilter_completionHandler(filter, None) };
            }
        }

        #[unsafe(method(contentSharingPickerStartDidFailWithError:))]
        fn did_fail(&self, error: &NSError) {
            self.answer(Err(error.localizedDescription().to_string()));
        }
    }
);

impl Chooser {
    fn answer(&self, choice: Choice) {
        if let Some(chosen) = self.ivars().chosen.lock().unwrap().take() {
            let _ = chosen.send(choice);
        }
    }
}

/// Has the system's dialog and menu while it exists.
struct Dialog {
    picker: Retained<SCContentSharingPicker>,
    chooser: Retained<Chooser>,
}

impl Dialog {
    fn open(chosen: oneshot::Sender<Choice>) -> Self {
        let chooser = Chooser::alloc().set_ivars(Choosing {
            chosen: Mutex::new(Some(chosen)),
            stream: Mutex::default(),
        });
        // SAFETY: These are plain calls with valid arguments, on the main
        // thread. `Drop` takes back the observer.
        unsafe {
            let chooser: Retained<Chooser> = msg_send![super(chooser), init];
            let picker = SCContentSharingPicker::sharedPicker();
            let settings = SCContentSharingPickerConfiguration::new();
            settings.setAllowedPickerModes(
                SCContentSharingPickerMode::SingleWindow
                    | SCContentSharingPickerMode::SingleDisplay,
            );
            picker.setDefaultConfiguration(&settings);
            picker.addObserver(ProtocolObject::from_ref(&*chooser));
            USERS.fetch_add(1, Ordering::Relaxed);
            picker.setActive(true);
            picker.present();
            Self { picker, chooser }
        }
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        // SAFETY: As in `open`.
        unsafe {
            self.picker
                .removeObserver(ProtocolObject::from_ref(&*self.chooser));
            if USERS.fetch_sub(1, Ordering::Relaxed) == 1 {
                self.picker.setActive(false);
            }
        }
    }
}

struct Showed {
    showing: Showing,
    /// Of the pictures that the stream makes.
    size: Cell<(usize, usize)>,
}

define_class!(
    // SAFETY: As above.
    #[unsafe(super(NSObject))]
    #[ivars = Showed]
    struct Viewer;

    unsafe impl NSObjectProtocol for Viewer {}

    unsafe impl SCStreamOutput for Viewer {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(&self, stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if let Some(film) = &*self.ivars().showing.lock().unwrap() {
                match kind {
                    SCStreamOutputType::Screen => self.show(film, stream, sample),
                    SCStreamOutputType::Audio => play(film, sample),
                    _ => {}
                }
            }
        }
    }

    unsafe impl SCStreamDelegate for Viewer {
        /// Also if the user ends it in the system's menu.
        #[unsafe(method(stream:didStopWithError:))]
        fn did_stop(&self, _stream: &SCStream, _error: &NSError) {
            self.ivars().showing.lock().unwrap().take();
        }
    }
);

impl Viewer {
    fn show(&self, film: &Film, stream: &SCStream, sample: &CMSampleBuffer) {
        let Some(about) = About::of(sample).filter(|it| it.is_new) else {
            return;
        };
        show(film, sample, Some(about.part));
        // Windows change their size.
        let size = fit_full(about.size);
        let old = self.ivars().size.replace(size);
        if size.0.abs_diff(old.0) > 2 || size.1.abs_diff(old.1) > 2 {
            // SAFETY: It is valid during this call.
            unsafe { stream.updateConfiguration_completionHandler(&settings(size), None) };
        }
    }
}

/// What the system says about a picture.
struct About {
    /// Otherwise nothing has changed, or there is nothing to see.
    is_new: bool,
    /// Where the content is, as the rest is black.
    part: [usize; 4],
    /// How many pixels the content has itself.
    size: (usize, usize),
}

impl About {
    fn of(sample: &CMSampleBuffer) -> Option<Self> {
        // SAFETY: The list and its entries are of these types, which are the
        // same for both of the system's libraries.
        let list = unsafe { sample.sample_attachments_array(false)? };
        let list = unsafe {
            &*std::ptr::from_ref(&*list).cast::<NSArray<NSDictionary<NSString, AnyObject>>>()
        };
        let about = list.firstObject()?;
        let number = |key: &NSString| {
            let value = about.objectForKey(key)?;
            Some(value.downcast::<NSNumber>().ok()?.as_f64())
        };
        let (status, scale, shrunk, rect) = unsafe {
            (
                number(SCStreamFrameInfoStatus)?,
                number(SCStreamFrameInfoScaleFactor)?,
                number(SCStreamFrameInfoContentScale)?,
                about.objectForKey(SCStreamFrameInfoContentRect)?,
            )
        };
        let rect = rect.downcast::<NSDictionary>().ok()?;
        let side = |key: &NSString| {
            let value = rect.objectForKey(key)?;
            Some((value.downcast::<NSNumber>().ok()?.as_f64() * scale).max(0.0))
        };
        let (x, y) = (side(ns_string!("X"))?, side(ns_string!("Y"))?);
        let (width, height) = (side(ns_string!("Width"))?, side(ns_string!("Height"))?);
        if shrunk <= 0.0 || width < 2.0 || height < 2.0 {
            return None;
        }
        Some(Self {
            is_new: status == SCFrameStatus::Complete.0 as f64,
            part: [x, y, width, height].map(|it| it.round() as usize),
            size: ((width / shrunk) as usize, (height / shrunk) as usize),
        })
    }
}

fn play(film: &Film, sample: &CMSampleBuffer) {
    // SAFETY: The samples are as `settings` asks for, 32 bits each in one
    // channel, and the target has room for all of them.
    unsafe {
        let Some(data) = sample.data_buffer() else {
            return;
        };
        let mut samples = vec![0_f32; data.data_length() / 4];
        let Some(target) = std::ptr::NonNull::new(samples.as_mut_ptr().cast()) else {
            return;
        };
        if data.copy_data_bytes(0, samples.len() * 4, target) == 0 {
            film.play(samples);
        }
    }
}

fn settings(size: (usize, usize)) -> Retained<SCStreamConfiguration> {
    // SAFETY: These are plain settings.
    unsafe {
        let settings = SCStreamConfiguration::new();
        settings.setWidth(size.0);
        settings.setHeight(size.1);
        settings.setPixelFormat(kCVPixelFormatType_32BGRA);
        settings.setMinimumFrameInterval(CMTime::new(1, RATE as i32));
        settings.setShowsCursor(true);
        settings.setCapturesAudio(true);
        // Otherwise everyone would hear themselves.
        settings.setExcludesCurrentProcessAudio(true);
        settings.setSampleRate(SOUND_RATE);
        settings.setChannelCount(1);
        settings
    }
}

struct Running {
    stream: Retained<SCStream>,
    _viewer: Retained<Viewer>,
    _dialog: Dialog,
}

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: It may have stopped already, which only gives an error.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

pub async fn screen() -> Result<Option<Capture>, String> {
    if AnyClass::get(c"SCContentSharingPicker").is_none() {
        return Err("This needs macOS 14 or newer.".into());
    }
    let (chosen, choice) = oneshot::channel();
    let dialog = Dialog::open(chosen);
    let Some(filter) = choice.await.unwrap_or(Ok(None))? else {
        return Ok(None);
    };
    let (capture, started) = start(dialog, &filter)?;
    match started.await {
        Ok(None) => Ok(Some(capture)),
        Ok(Some(why)) => Err(why),
        Err(_) => Err("The system sends no pictures of it.".into()),
    }
}

fn start(
    dialog: Dialog,
    filter: &SCContentFilter,
) -> Result<(Capture, oneshot::Receiver<Option<String>>), String> {
    // SAFETY: All arguments are valid, and `Running` keeps what the stream
    // only refers to.
    unsafe {
        let kind = match filter.style() {
            SCShareableContentStyle::Window => ShareKind::Window,
            _ => ShareKind::Screen,
        };
        let (film, mut capture) = Capture::new(kind, true);
        let (rect, scale) = (filter.contentRect(), f64::from(filter.pointPixelScale()));
        let side = |side: f64| ((side * scale) as usize).max(2);
        let size = fit_full((side(rect.size.width), side(rect.size.height)));
        let viewer = Viewer::alloc().set_ivars(Showed {
            showing: Mutex::new(Some(film)),
            size: Cell::new(size),
        });
        let viewer: Retained<Viewer> = msg_send![super(viewer), init];
        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            filter,
            &settings(size),
            Some(ProtocolObject::from_ref(&*viewer)),
        );
        let queue = queue();
        for kind in [SCStreamOutputType::Screen, SCStreamOutputType::Audio] {
            let output = ProtocolObject::from_ref(&*viewer);
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(output, kind, Some(&queue))
                .map_err(|error| error.localizedDescription().to_string())?;
        }
        *dialog.chooser.ivars().stream.lock().unwrap() = Some(stream.clone());
        let (sender, started) = oneshot::channel();
        let sender = Cell::new(Some(sender));
        let answer = RcBlock::new(move |error: *mut NSError| {
            let why = error
                .as_ref()
                .map(|it| it.localizedDescription().to_string());
            if let Some(sender) = sender.take() {
                let _ = sender.send(why);
            }
        });
        stream.startCaptureWithCompletionHandler(Some(&answer));
        capture.keep(Moved(Some(Running {
            stream,
            _viewer: viewer,
            _dialog: dialog,
        })));
        Ok((capture, started))
    }
}
