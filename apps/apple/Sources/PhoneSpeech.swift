import AVFAudio
import Speech

/// Captions of what the user says, by the device's own speech recognition.
/// Where that would need Apple's servers, there are none.
final class PhoneSpeech: Speech, @unchecked Sendable {
    // Used on the thread for captions only.
    private var hearing: Hearing?

    /// Asks the user for permission. Returns why there can be no captions.
    static func problem() async -> String? {
        let status = await withCheckedContinuation { done in
            SFSpeechRecognizer.requestAuthorization { @Sendable in done.resume(returning: $0) }
        }
        guard status == .authorized else { return "allow speech recognition in the Settings app" }
        do { _ = try recognizer() } catch { return reason(error) }
        return nil
    }

    fileprivate static func recognizer() throws -> SFSpeechRecognizer {
        let locale = Locale.current
        guard let recognizer = SFSpeechRecognizer(locale: locale) ?? SFSpeechRecognizer(),
            recognizer.supportsOnDeviceRecognition
        else {
            let language = locale.localizedString(forIdentifier: locale.identifier) ?? "your language"
            throw Problem.Failed(reason: "this device cannot recognize \(language) by itself")
        }
        return recognizer
    }

    fileprivate static func reason(_ error: any Error) -> String {
        if case let Problem.Failed(reason) = error { return reason }
        return error.localizedDescription
    }

    func begin() throws { hearing = Hearing(try Self.recognizer()) }

    func hear(samples: [Float]) throws -> String? { try hearing?.hear(samples) }

    func finish() throws -> String {
        defer { cancel() }
        return try hearing?.finish() ?? ""
    }

    func cancel() {
        hearing?.cancel()
        hearing = nil
    }
}

/// One utterance.
private final class Hearing: @unchecked Sendable {
    private let recognizer: SFSpeechRecognizer
    private let request = SFSpeechAudioBufferRecognitionRequest()
    private let format = AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1)!
    private var task: SFSpeechRecognitionTask?
    private let done = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var text = ""
    private var told = ""
    private var problem: String?

    init(_ recognizer: SFSpeechRecognizer) {
        self.recognizer = recognizer
        // Or else its answers would wait for the user interface.
        recognizer.queue = OperationQueue()
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = true
        request.addsPunctuation = true
        task = recognizer.recognitionTask(with: request) { [weak self] result, error in
            self?.take(result?.bestTranscription.formattedString, isLast: result?.isFinal ?? false, error)
        }
    }

    private func take(_ now: String?, isLast: Bool, _ error: (any Error)?) {
        lock.withLock {
            if let now, !now.isEmpty { text = now }
            if let error = error as NSError? {
                // Nothing that sounded like words.
                let silent = error.domain == "kAFAssistantErrorDomain" && error.code == 1110
                if !silent && text.isEmpty { problem = error.localizedDescription }
            }
        }
        if isLast || error != nil { done.signal() }
    }

    /// Returns the text so far, if it is another one.
    func hear(_ samples: [Float]) throws -> String? {
        if let buffer = AVAudioPCMBuffer(samples, format) { request.append(buffer) }
        return try lock.withLock {
            if let problem { throw Problem.Failed(reason: problem) }
            guard text != told else { return nil }
            told = text
            return text
        }
    }

    func finish() throws -> String {
        request.endAudio()
        guard done.wait(timeout: .now() + 15) == .success else {
            throw Problem.Failed(reason: "speech recognition does not answer")
        }
        return try lock.withLock {
            if let problem { throw Problem.Failed(reason: problem) }
            return text
        }
    }

    func cancel() { task?.cancel() }
}
