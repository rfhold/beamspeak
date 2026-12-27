import AVFAudio
import Darwin

private let rate = 48_000.0

/// The microphone and the speakers, as in a phone call.
///
/// One engine does both, so that it can remove the echo. It listens for as long
/// as anything is open: in the background, an app may go on recording but not
/// begin to.
final class PhoneSound: Sound, @unchecked Sendable {
    private let lock = NSRecursiveLock()
    private var running: Running?
    private var microphone: SoundLine?
    private var speaker: SoundLine?
    /// Frames that came while nothing could play them.
    private var owed = 0
    private var observers: [any NSObjectProtocol] = []

    init() {
        let center = NotificationCenter.default
        let watch = { [weak self] (name: Notification.Name, act: @escaping @Sendable (PhoneSound, Notification) -> Void) in
            guard let self else { return }
            observers.append(center.addObserver(forName: name, object: nil, queue: nil) { [weak self] note in
                guard let self else { return }
                act(self, note)
            })
        }
        // Headphones came or went, or a phone call is over.
        watch(.AVAudioEngineConfigurationChange) { sound, _ in sound.restartSoon() }
        watch(AVAudioSession.mediaServicesWereResetNotification) { sound, _ in sound.restartSoon() }
        watch(AVAudioSession.interruptionNotification) { sound, note in
            let kind = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
            if kind == AVAudioSession.InterruptionType.ended.rawValue { sound.restartSoon() } else { sound.stop() }
        }
    }

    func openMicrophone(line: SoundLine) throws {
        guard AVAudioApplication.shared.recordPermission == .granted else {
            throw Problem.Failed(reason: "BeamSpeak may not use the microphone")
        }
        try lock.withLock {
            microphone = line
            if running?.listens != true {
                try start()
            } else {
                running?.input?.use(line)
            }
        }
    }

    func closeMicrophone() {
        close {
            microphone = nil
            running?.input?.use(nil)
        }
    }

    func openSpeaker(line: SoundLine) throws {
        try lock.withLock {
            speaker = line
            owed = 0
            if running == nil { try start() }
        }
    }

    func closeSpeaker() { close { speaker = nil } }

    func play(samples: [Float]) {
        lock.withLock {
            guard let running, let speaker else { return owed += 1 }
            running.play(samples) { speaker.played() }
        }
    }

    private func close(_ forget: () -> Void) {
        lock.withLock {
            forget()
            guard microphone == nil, speaker == nil else { return }
            stop()
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    private func start() throws {
        stop()
        do {
            running = try Running()
            running?.input?.use(microphone)
        } catch {
            throw Problem.Failed(reason: "sound does not work: \(error.localizedDescription)")
        }
        for _ in 0..<owed { speaker?.played() }
        owed = 0
    }

    private func stop() {
        lock.withLock {
            running?.stop()
            running = nil
        }
    }

    /// The engine must not be taken down by its own notification.
    private func restartSoon() {
        DispatchQueue.global().async { [self] in
            lock.withLock {
                guard microphone != nil || speaker != nil else { return }
                do { try start() } catch {
                    // The core tries again after a while.
                    microphone?.failed(reason: error.localizedDescription)
                    speaker?.failed(reason: error.localizedDescription)
                }
            }
        }
    }
}

/// An engine that is on.
private final class Running {
    let listens: Bool
    private(set) var input: MicrophoneQueue?
    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private let format = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 2)!

    init() throws {
        listens = AVAudioApplication.shared.recordPermission == .granted
        let session = AVAudioSession.sharedInstance()
        if listens {
            try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.allowBluetoothHFP, .defaultToSpeaker])
        } else {
            try session.setCategory(.playback, mode: .default)
        }
        try session.setPreferredSampleRate(rate)
        try session.setPreferredIOBufferDuration(0.01)
        try session.setActive(true)
        engine.attach(player)
        if listens { try listen() }
        engine.connect(player, to: engine.mainMixerNode, format: format)
        engine.prepare()
        try engine.start()
        player.play()
    }

    private func listen() throws {
        let input = engine.inputNode
        // This also removes echo and noise.
        try input.setVoiceProcessingEnabled(true)
        let given = input.outputFormat(forBus: 0)
        guard given.sampleRate > 0, given.channelCount > 0 else {
            throw Problem.Failed(reason: "the microphone does not open")
        }
        let queue = MicrophoneQueue(rate: given.sampleRate)
        self.input = queue
        // A tap would hand over a tenth of a second at a time.
        let sink = AVAudioSinkNode { timestamp, count, buffers in
            let began = timestamp.pointee.mHostTime
            let captured = began == 0 ? mach_absolute_time() : began
            let first = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: buffers)).first
            guard let first, let data = first.mData?.assumingMemoryBound(to: Float.self) else { return noErr }
            let step = max(Int(first.mNumberChannels), 1)
            let samples = (0..<Int(count)).map { data[$0 * step] }
            queue.heard(samples, at: captured)
            return noErr
        }
        engine.attach(sink)
        engine.connect(input, to: sink, format: given)
    }

    func play(_ samples: [Float], then done: @escaping @Sendable () -> Void) {
        let count = samples.count / 2
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(count)),
            let sides = buffer.floatChannelData
        else { return done() }
        buffer.frameLength = AVAudioFrameCount(count)
        for at in 0..<count {
            sides[0][at] = samples[2 * at]
            sides[1][at] = samples[2 * at + 1]
        }
        // Stopping calls this as well.
        player.scheduleBuffer(buffer, completionCallbackType: .dataConsumed) { _ in done() }
    }

    func stop() {
        player.stop()
        engine.stop()
    }
}

/// Change destinations in sample order. Each line gets its own resampler.
private final class MicrophoneQueue: @unchecked Sendable {
    private let queue = DispatchQueue(label: "microphone", qos: .userInteractive)
    private let rate: Double
    private var receiver: (SoundLine, Resampler, UInt64)?

    init(rate: Double) { self.rate = rate }

    func use(_ line: SoundLine?) {
        let start = mach_absolute_time()
        queue.async { [self] in
            receiver = line.map { ($0, Resampler(from: rate), start) }
        }
    }

    func heard(_ samples: [Float], at captured: UInt64) {
        queue.async { [self] in
            guard let (line, resampler, start) = receiver, captured >= start else { return }
            line.recorded(samples: resampler.convert(samples))
        }
    }
}

/// Bluetooth microphones have rates of their own. Used on one queue only.
private final class Resampler: @unchecked Sendable {
    private let from: AVAudioFormat
    private let to = AVAudioFormat(standardFormatWithSampleRate: rate, channels: 1)!
    private let converter: AVAudioConverter?

    init(from given: Double) {
        from = AVAudioFormat(standardFormatWithSampleRate: given, channels: 1)!
        converter = given == rate ? nil : AVAudioConverter(from: from, to: to)
    }

    func convert(_ samples: [Float]) -> [Float] {
        guard let converter, let source = AVAudioPCMBuffer(samples, from) else { return samples }
        let room = AVAudioFrameCount(Double(samples.count) * rate / from.sampleRate) + 32
        guard let result = AVAudioPCMBuffer(pcmFormat: to, frameCapacity: room) else { return [] }
        nonisolated(unsafe) var next: AVAudioPCMBuffer? = source
        converter.convert(to: result, error: nil) { _, status in
            defer { next = nil }
            status.pointee = next == nil ? .noDataNow : .haveData
            return next
        }
        return Array(UnsafeBufferPointer(start: result.floatChannelData![0], count: Int(result.frameLength)))
    }
}

extension AVAudioPCMBuffer {
    /// One channel of samples.
    convenience init?(_ samples: [Float], _ format: AVAudioFormat) {
        self.init(pcmFormat: format, frameCapacity: AVAudioFrameCount(samples.count))
        frameLength = AVAudioFrameCount(samples.count)
        guard let channel = floatChannelData?[0] else { return nil }
        for (at, sample) in samples.enumerated() { channel[at] = sample }
    }
}
