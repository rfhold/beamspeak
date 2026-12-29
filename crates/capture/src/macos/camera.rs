use std::ptr::NonNull;
use std::sync::Arc;

use beamspeak_core::ShareKind;
use beamspeak_native::Capture;
use block2::RcBlock;
use futures_channel::oneshot;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
    AVCaptureDeviceWasDisconnectedNotification, AVCaptureOutput, AVCaptureSession,
    AVCaptureSessionPreset1280x720, AVCaptureSessionRuntimeErrorNotification,
    AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_foundation::CFString;
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA};
use objc2_foundation::{NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSString};

use super::{Moved, Showing, queue, show};

const FORBIDDEN: &str = "BeamSpeak may not use the camera. You can allow it in System Settings, \
                         under Privacy & Security.";
const MISSING: &str = "There is no camera.";

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this does not
    // implement `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<Showing>]
    struct Viewer;

    unsafe impl NSObjectProtocol for Viewer {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Viewer {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn did_output(
            &self,
            _output: &AVCaptureOutput,
            sample: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            if let Some(film) = &*self.ivars().lock().unwrap() {
                show(film, sample, None);
            }
        }
    }
);

struct Running {
    session: Retained<AVCaptureSession>,
    observers: [Retained<ProtocolObject<dyn NSObjectProtocol>>; 2],
    _viewer: Retained<Viewer>,
}

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: These are the observers that `camera` added.
        unsafe {
            for observer in &self.observers {
                let observer: &ProtocolObject<dyn NSObjectProtocol> = observer;
                NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref());
            }
            self.session.stopRunning();
        }
    }
}

pub async fn camera() -> Result<Capture, String> {
    if !is_allowed().await {
        return Err(FORBIDDEN.into());
    }
    let (film, mut capture) = Capture::new(ShareKind::Camera, false);
    let showing = Arc::new(Showing::new(Some(film)));
    // SAFETY: All arguments are of the types that the system expects.
    unsafe {
        let kind = AVMediaTypeVideo.ok_or(MISSING)?;
        let device = AVCaptureDevice::defaultDeviceWithMediaType(kind).ok_or(MISSING)?;
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device)
            .map_err(|error| error.localizedDescription().to_string())?;
        let output = AVCaptureVideoDataOutput::new();
        // The same class, as far as Objective-C is concerned.
        let key = &*(kCVPixelBufferPixelFormatTypeKey as *const CFString).cast::<NSString>();
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let settings = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[&**format]);
        output.setVideoSettings(Some(&settings));
        let viewer = Viewer::alloc().set_ivars(showing.clone());
        let viewer: Retained<Viewer> = msg_send![super(viewer), init];
        let delegate = ProtocolObject::from_ref(&*viewer);
        output.setSampleBufferDelegate_queue(Some(delegate), Some(&queue()));

        let session = AVCaptureSession::new();
        if !session.canAddInput(&input) || !session.canAddOutput(&output) {
            return Err(MISSING.into());
        }
        session.beginConfiguration();
        session.addInput(&input);
        session.addOutput(&output);
        if session.canSetSessionPreset(AVCaptureSessionPreset1280x720) {
            session.setSessionPreset(AVCaptureSessionPreset1280x720);
        }
        session.commitConfiguration();

        let center = NSNotificationCenter::defaultCenter();
        let over = RcBlock::new(move |_: NonNull<NSNotification>| {
            showing.lock().unwrap().take();
        });
        let watch = |name, object: &AnyObject| {
            center.addObserverForName_object_queue_usingBlock(Some(name), Some(object), None, &over)
        };
        let observers = [
            watch(AVCaptureDeviceWasDisconnectedNotification, &device),
            watch(AVCaptureSessionRuntimeErrorNotification, &session),
        ];
        let start = Moved(Some(session.clone()));
        // It may take a while.
        std::thread::spawn(move || {
            let start = start;
            if let Some(session) = &start.0 {
                session.startRunning();
            }
        });
        capture.keep(Moved(Some(Running {
            session,
            observers,
            _viewer: viewer,
        })));
    }
    Ok(capture)
}

async fn is_allowed() -> bool {
    let receiver = {
        // SAFETY: As with all calls here.
        let Some(kind) = (unsafe { AVMediaTypeVideo }) else {
            return false;
        };
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(kind) };
        if status != AVAuthorizationStatus::NotDetermined {
            return status == AVAuthorizationStatus::Authorized;
        }
        let (sender, receiver) = oneshot::channel();
        let sender = std::cell::Cell::new(Some(sender));
        let answer = RcBlock::new(move |yes: Bool| {
            if let Some(sender) = sender.take() {
                let _ = sender.send(yes.as_bool());
            }
        });
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(kind, &answer) };
        receiver
    };
    receiver.await.unwrap_or(false)
}
