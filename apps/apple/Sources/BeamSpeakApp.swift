import AVFAudio
import AuthenticationServices
import Speech
import SwiftUI

@main
struct BeamSpeakApp: App {
    @State private var model = try? Model()

    var body: some Scene {
        WindowGroup {
            SwiftUI.Group {
                if let model {
                    FirstView()
                        .environment(model)
                        .alert(
                            "BeamSpeak", isPresented: .constant(model.notice != nil), presenting: model.notice,
                            actions: { _ in Button("OK") { model.notice = nil } }, message: { Text($0) }
                        )
                } else {
                    VStack(alignment: .leading, spacing: 16) {
                        Text("Can’t open your BeamSpeak keys").foregroundStyle(Color.failed)
                        Text("Unlock your device and try again. Deleting the app could permanently remove access to older messages.")
                        Button("Try again") { model = try? Model() }.buttonStyle(MainButton(wide: true))
                    }
                    .frame(maxWidth: 420).padding(24).frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(Color.black.ignoresSafeArea())
                }
            }
            .font(.ours())
            .foregroundStyle(Color.body)
            .tint(.you)
        }
    }
}

private struct FirstView: View {
    @Environment(Model.self) private var model

    var body: some View {
        if model.screen.connected { MainView() } else { WelcomeView() }
    }
}

/// Owns the client, which lives as long as the app.
@MainActor @Observable
final class Model {
    let phone: Phone
    private(set) var screen: Screen
    private(set) var log: [Line] = []
    /// What to tell the user once.
    var notice: String?
    @ObservationIgnored private var signingIn: ASWebAuthenticationSession?
    @ObservationIgnored private let anchor = Anchor()

    init() throws {
        let news = News()
        var folder = URL.applicationSupportDirectory.appending(path: "BeamSpeak")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
        phone = try Phone(
            directory: folder.path(percentEncoded: false), seed: DeviceKey.load(in: folder),
            sound: PhoneSound(), speech: PhoneSpeech(), listener: news)
        screen = phone.screen()
        news.tell = { [weak self] in self?.look() }
        look()
    }

    private func look() {
        let now = phone.screen()
        if now.logVersion != screen.logVersion || now.place != screen.place { log = phone.log() }
        screen = now
    }

    func signIn() {
        guard let link = phone.signInLink(device: UIDevice.current.model), let url = URL(string: link) else { return }
        let session = ASWebAuthenticationSession(url: url, callbackURLScheme: "io.beamspeak") { [weak self] address, error in
            let address = address?.absoluteString
            let cancelled = (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin
            let problem = cancelled ? nil : error?.localizedDescription
            Task { @MainActor in
                if let address { _ = self?.phone.signedIn(address: address) }
                if let problem { self?.notice = problem }
            }
        }
        session.presentationContextProvider = anchor
        signingIn = session
        session.start()
    }

    /// Asks for the microphone first. Without it, the user can still listen.
    func joinVoice() {
        Task {
            _ = await AVAudioApplication.requestRecordPermission()
            phone.joinVoice()
        }
    }

    func setCaptions(_ on: Bool) {
        guard on else { return phone.setCaptions(on: false) }
        Task {
            if let problem = await PhoneSpeech.problem() {
                notice = "No captions: \(problem)."
            } else {
                phone.setCaptions(on: true)
            }
        }
    }
}

/// Many changes at once are drawn once.
private final class News: Listener, @unchecked Sendable {
    // Set once, before anything can change.
    nonisolated(unsafe) var tell: (@MainActor () -> Void)?
    private let lock = NSLock()
    private var waiting = false

    func changed() {
        let first = lock.withLock {
            defer { waiting = true }
            return !waiting
        }
        guard first else { return }
        Task { @MainActor in
            lock.withLock { waiting = false }
            tell?()
        }
    }
}

private final class Anchor: NSObject, ASWebAuthenticationPresentationContextProviding {
    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        MainActor.assumeIsolated {
            let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            return scenes.compactMap(\.keyWindow).first ?? ASPresentationAnchor()
        }
    }
}
