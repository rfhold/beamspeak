import AVFoundation
import ImageIO

#if canImport(ScreenCaptureKit)
    import ScreenCaptureKit
#endif

extension ShareFilm {
    /// Shows a picture, turned clockwise by so many quarters.
    fileprivate func show(_ picture: CVPixelBuffer, quarters: Int = 0) {
        CVPixelBufferLockBaseAddress(picture, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(picture, .readOnly) }
        let width = UInt32(CVPixelBufferGetWidth(picture)), height = UInt32(CVPixelBufferGetHeight(picture))
        let quarters = UInt32(quarters)
        switch CVPixelBufferGetPixelFormatType(picture) {
        case kCVPixelFormatType_32BGRA:
            guard let start = CVPixelBufferGetBaseAddress(picture) else { return }
            let stride = CVPixelBufferGetBytesPerRow(picture)
            _ = show(
                address: start.number, length: UInt64(stride * CVPixelBufferGetHeight(picture)), stride: UInt32(stride),
                width: width, height: height, quarters: quarters)
        case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange:
            guard let bright = CVPixelBufferGetBaseAddressOfPlane(picture, 0),
                let colors = CVPixelBufferGetBaseAddressOfPlane(picture, 1)
            else { return }
            let plane = { (start: UnsafeMutableRawPointer, index: Int, skip: Int) in
                let stride = CVPixelBufferGetBytesPerRowOfPlane(picture, index)
                let length = stride * CVPixelBufferGetHeightOfPlane(picture, index) - skip
                return Plane(
                    address: (start + skip).number, length: UInt64(length), stride: UInt32(stride), step: index == 0 ? 1 : 2)
            }
            // Both colors take turns.
            let planes = [plane(bright, 0, 0), plane(colors, 1, 0), plane(colors, 1, 1)]
            _ = showPlanes(planes: planes, width: width, height: height, quarters: quarters)
        default:
            // Rather than something nobody can make sense of.
            end()
        }
    }
}

extension UnsafeMutableRawPointer {
    fileprivate var number: UInt64 { UInt64(UInt(bitPattern: self)) }
}

/// What a camera sees, upright. The first is the one that looks at the user.
final class CameraCapture: NSObject, ShareSource, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    // Everything belongs to this queue.
    private let queue = DispatchQueue(label: "camera")
    private let session = AVCaptureSession()
    private let output = AVCaptureVideoDataOutput()
    private var film: ShareFilm?
    private var stopped = false
    private var side = AVCaptureDevice.Position.front
    private var level: AVCaptureDevice.RotationCoordinator?
    private var turning: NSKeyValueObservation?
    private var failing: (any NSObjectProtocol)?

    static var canFlip: Bool { device(.front) != nil && device(.back) != nil }

    private static func device(_ side: AVCaptureDevice.Position) -> AVCaptureDevice? {
        AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: side)
    }

    func begin(_ film: ShareFilm) {
        queue.async { [self] in
            // The client may not want it at all.
            guard !stopped else { return }
            self.film = film
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
            output.setSampleBufferDelegate(self, queue: queue)
            guard session.canAddOutput(output) else { return film.end() }
            session.addOutput(output)
            // On an iPad, others can be beside this app.
            if session.isMultitaskingCameraAccessSupported { session.isMultitaskingCameraAccessEnabled = true }
            failing = NotificationCenter.default.addObserver(
                forName: AVCaptureSession.runtimeErrorNotification, object: session, queue: nil
            ) { _ in film.end() }
            guard use(side) else { return film.end() }
            session.startRunning()
        }
    }

    /// Goes on with the other camera.
    func flip() {
        queue.async { [self] in
            guard !stopped else { return }
            let other: AVCaptureDevice.Position = side == .front ? .back : .front
            if use(other) { side = other } else { _ = use(side) }
        }
    }

    private func use(_ side: AVCaptureDevice.Position) -> Bool {
        guard let device = Self.device(side) ?? AVCaptureDevice.default(for: .video),
            let input = try? AVCaptureDeviceInput(device: device)
        else { return false }
        session.beginConfiguration()
        defer { session.commitConfiguration() }
        session.inputs.forEach(session.removeInput)
        guard session.canAddInput(input) else { return false }
        session.addInput(input)
        session.sessionPreset = session.canSetSessionPreset(.hd1280x720) ? .hd1280x720 : .high
        let level = AVCaptureDevice.RotationCoordinator(device: device, previewLayer: nil)
        self.level = level
        turning = level.observe(\.videoRotationAngleForHorizonLevelCapture, options: .initial) { [weak self] level, _ in
            let angle = level.videoRotationAngleForHorizonLevelCapture
            self?.queue.async { [weak self] in self?.turn(angle) }
        }
        return true
    }

    private func turn(_ angle: CGFloat) {
        guard let connection = output.connection(with: .video) else { return }
        if connection.isVideoRotationAngleSupported(angle) { connection.videoRotationAngle = angle }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        if !stopped, let picture = sample.imageBuffer { film?.show(picture) }
    }

    func stop() {
        queue.async { [self] in
            stopped = true
            turning?.invalidate()
            if let failing { NotificationCenter.default.removeObserver(failing) }
            session.stopRunning()
            film = nil
        }
    }
}

/// Whether the system lets apps show the screen, which it does since iOS 27,
/// but not in a simulator.
@MainActor var canShareScreen: Bool {
    #if canImport(ScreenCaptureKit)
        if #available(iOS 27, *) { return SCContentSharingPicker.shared.isAvailable }
    #endif
    return false
}

#if canImport(ScreenCaptureKit)
    /// The system's own dialog for choosing what to show.
    @available(iOS 27, *)
    final class ScreenPicker: NSObject, SCContentSharingPickerObserver, @unchecked Sendable {
        private let chosen: @MainActor (ScreenCapture) -> Void
        private let failed: @MainActor (String) -> Void

        @MainActor init(chosen: @escaping @MainActor (ScreenCapture) -> Void, failed: @escaping @MainActor (String) -> Void) {
            self.chosen = chosen
            self.failed = failed
        }

        @MainActor func present() {
            let picker = SCContentSharingPicker.shared
            // Voice has the microphone, and the camera is shared by itself.
            var choices = SCContentSharingPickerConfiguration()
            choices.showsMicrophoneControl = false
            choices.showsCameraControl = false
            picker.defaultConfiguration = choices
            picker.add(self)
            picker.isActive = true
            picker.present()
        }

        private func close() {
            let picker = SCContentSharingPicker.shared
            picker.remove(self)
            picker.isActive = false
        }

        func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
            let capture = ScreenCapture(filter)
            DispatchQueue.main.async { [self] in
                close()
                chosen(capture)
            }
        }

        func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
            DispatchQueue.main.async { self.close() }
        }

        func contentSharingPickerStartDidFailWithError(_ error: any Error) {
            let reason = error.localizedDescription
            DispatchQueue.main.async { [self] in
                close()
                failed(reason)
            }
        }
    }

    /// What the user chose there, with its sound but without that of this app.
    @available(iOS 27, *)
    final class ScreenCapture: NSObject, ShareSource, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
        // Everything belongs to this queue.
        private let queue = DispatchQueue(label: "screen")
        private let filter: SCContentFilter
        private var stream: SCStream?
        private var film: ShareFilm?
        private var started = false
        private var stopped = false

        init(_ filter: SCContentFilter) { self.filter = filter }

        func begin(_ film: ShareFilm) {
            queue.async { [self] in
                // The client may not want it at all.
                guard !stopped else { return }
                self.film = film
                let scale = CGFloat(filter.pointPixelScale), content = filter.contentRect.size
                let whole = CGSize(width: content.width * scale, height: content.height * scale)
                let isKnown = whole.width >= 2 && whole.height >= 2
                let size = shareSize(width: isKnown ? UInt32(whole.width) : 1080, height: isKnown ? UInt32(whole.height) : 1920)
                let settings = SCStreamConfiguration()
                settings.width = Int(size.width)
                settings.height = Int(size.height)
                settings.capturesAudio = true
                settings.excludesCurrentProcessAudio = true
                settings.sampleRate = 48_000
                settings.channelCount = 1
                let stream = SCStream(filter: filter, configuration: settings, delegate: self)
                self.stream = stream
                do {
                    try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
                    try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: queue)
                } catch { return film.end() }
                stream.startCapture { error in
                    guard error == nil else { return film.end() }
                    self.queue.async {
                        self.started = true
                        if self.stopped { self.close() }
                    }
                }
            }
        }

        func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
            guard !stopped, sample.isValid else { return }
            switch type {
            case .screen: show(sample)
            case .audio: play(sample)
            default: break
            }
        }

        private func show(_ sample: CMSampleBuffer) {
            let all = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
            let about = (all as? [[SCStreamFrameInfo: Any]])?.first
            // Only those that are complete have something new.
            guard let status = about?[.status] as? Int, status == SCFrameStatus.complete.rawValue, let picture = sample.imageBuffer
            else { return }
            let held = (about?[.videoOrientation] as? NSNumber).flatMap { CGImagePropertyOrientation(rawValue: $0.uint32Value) }
            let quarters =
                switch held {
                case .right: 1
                case .down: 2
                case .left: 3
                default: 0
                }
            film?.show(picture, quarters: quarters)
        }

        private func play(_ sample: CMSampleBuffer) {
            guard let format = sample.formatDescription?.audioStreamBasicDescription,
                format.mFormatFlags & kAudioFormatFlagIsFloat != 0, format.mBitsPerChannel == 32
            else { return }
            let samples = try? sample.withAudioBufferList { list, _ -> [Float] in
                guard let first = list.first, let start = first.mData else { return [] }
                let all = UnsafeBufferPointer(
                    start: start.assumingMemoryBound(to: Float.self), count: Int(first.mDataByteSize) / MemoryLayout<Float>.size)
                // One channel is enough.
                return stride(from: 0, to: all.count, by: max(Int(first.mNumberChannels), 1)).map { all[$0] }
            }
            if let samples, !samples.isEmpty { film?.play(samples: samples) }
        }

        // The user or the system ended it.
        func stream(_ stream: SCStream, didStopWithError error: any Error) {
            queue.async { self.film?.end() }
        }

        func stop() {
            queue.async { [self] in
                stopped = true
                film = nil
                // One that is only starting would go on.
                if started { close() }
            }
        }

        private func close() {
            stream?.stopCapture { _ in }
            stream = nil
        }
    }
#endif
