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
    @Environment(\.scenePhase) private var phase

    var body: some View {
        VStack(spacing: 0) {
            CallsView()
            if model.screen.inTower { TowerView() }
            else if model.screen.connected { MainView() }
            else { WelcomeView() }
        }
        .background(Color.black.ignoresSafeArea())
        .onChange(of: phase, initial: true) { model.attend(phase == .active) }
    }
}

/// Those that the user can answer, whatever else is in view.
private struct CallsView: View {
    @Environment(Model.self) private var model

    var body: some View {
        ForEach(model.screen.ringing, id: \.id) { call in
            HStack(spacing: 12) {
                Dots(face: faceOf(name: call.name))
                VStack(alignment: .leading, spacing: 0) {
                    Text(call.title).foregroundStyle(Color.bright)
                    if model.screen.voice.on {
                        Text("If you answer, you leave the voice that you are in").font(.small).foregroundStyle(Color.muted)
                    }
                    if model.screen.inTower && call.server != model.screen.home {
                        Text("Answering on another server leaves the tower.").font(.small)
                    }
                }
                Spacer(minLength: 4)
                Button("Decline") { model.phone.decline(server: call.server, scope: call.scope) }
                    .tint(.failed).frame(minHeight: 44)
                Button("Answer") { model.answer(server: call.server, scope: call.scope) }.buttonStyle(MainButton())
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
            .background(Color.raised)
        }
    }
}

/// Owns the client, which lives as long as the app.
@MainActor @Observable
final class Model {
    let phone: Phone
    let files: Files
    let shares: Shares
    private(set) var screen: Screen
    private(set) var log: [Line] = []
    /// What to tell the user once.
    var notice: String?
    /// Counts how often something led to a conversation from outside of it.
    private(set) var arrivals = 0
    @ObservationIgnored private let notices = Notices()
    @ObservationIgnored private var inFront = true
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
        files = Files(phone: phone)
        shares = Shares(phone: phone)
        screen = phone.screen()
        news.tell = { [weak self] in self?.look() }
        news.alert = { [weak self] in self?.notices.alert($0) }
        news.calm = { [weak self] in self?.notices.calm($0) }
        news.file = { [weak self] in self?.files.loaded($0, $1) }
        news.show = { [weak self] in self?.shares.look() }
        shares.failed = { [weak self] in self?.notice = $0 }
        notices.chosen = { [weak self] in self?.follow($0, server: $1, scope: $2) }
        look()
    }

    private func look() {
        let now = phone.screen()
        if now.logVersion != screen.logVersion || now.place != screen.place { log = phone.log() }
        screen = now
        shares.follow(now.shares)
        notices.follow(now, inFront: inFront)
    }

    /// Whether the user looks at the app.
    func attend(_ on: Bool) {
        inFront = on
        phone.setAttentive(on: on)
        shares.visible = on
        notices.follow(screen, inFront: on)
    }

    private func follow(_ choice: Notices.Choice, server: String, scope: String) {
        switch choice {
        case .answer: answer(server: server, scope: scope)
        case .decline: phone.decline(server: server, scope: scope)
        case .open:
            phone.open(server: server, scope: scope)
            arrivals += 1
        }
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

    func joinVoice() {
        let target = screen.place, tower = screen.inTower
        enterVoice { phone in
            let now = phone.screen()
            if now.inTower == tower && now.place == target { phone.joinVoice() }
        }
    }

    func answer(server: String, scope: String) {
        arrivals += 1
        enterVoice { $0.answer(server: server, scope: scope) }
    }

    func openVoice() {
        let voice = screen.voice
        follow(.open, server: voice.server, scope: voice.call ?? voice.channel)
    }

    func manageNotifications() {
        notices.manage()
    }

    /// Asks for the microphone first. Without it, the user can still listen.
    private func enterVoice(_ enter: @escaping (Phone) -> Void) {
        Task {
            _ = await AVAudioApplication.requestRecordPermission()
            enter(phone)
            // Last, as nobody should wait for this.
            notices.ask()
        }
    }

    /// Files can be heard even if the phone is silent. In voice, that is so already.
    func prepareToPlay() {
        if !screen.voice.on { try? AVAudioSession.sharedInstance().setCategory(.playback) }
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
    nonisolated(unsafe) var alert: (@MainActor (Notice) -> Void)?
    nonisolated(unsafe) var calm: (@MainActor (String) -> Void)?
    nonisolated(unsafe) var file: (@MainActor (String, FileState) -> Void)?
    nonisolated(unsafe) var show: (@MainActor () -> Void)?
    private let lock = NSLock()
    private var waiting = false
    private var developing = false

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

    func pictures() {
        let first = lock.withLock {
            defer { developing = true }
            return !developing
        }
        guard first else { return }
        Task { @MainActor in
            lock.withLock { developing = false }
            show?()
        }
    }

    // Unlike tasks, these keep their order.
    func alert(notice: Notice) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.alert?(notice) } }
    }

    func calm(tag: String) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.calm?(tag) } }
    }

    func file(id: String, state: FileState) {
        DispatchQueue.main.async { MainActor.assumeIsolated { self.file?(id, state) } }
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
