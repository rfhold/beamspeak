import AVFAudio
import AudioToolbox
import UIKit
import UserNotifications

private let callCategory = "call"
private let answerAction = "answer"
private let declineAction = "decline"

/// Tells of messages and calls while the user looks elsewhere, and rings.
@MainActor
final class Notices: NSObject, UNUserNotificationCenterDelegate {
    enum Choice { case open, answer, decline }

    /// What the user chose on a notification, with a server and a scope.
    var chosen: ((Choice, String, String) -> Void)?
    private let center = UNUserNotificationCenter.current()
    /// The calls that have a notification.
    private var shown: Set<String> = []
    private var bell: AVAudioPlayer?
    private var shaking: Task<Void, Never>?

    override init() {
        super.init()
        center.delegate = self
        let actions = [
            UNNotificationAction(identifier: declineAction, title: "Decline"),
            // Voice can only begin in the foreground.
            UNNotificationAction(identifier: answerAction, title: "Answer", options: .foreground),
        ]
        center.setNotificationCategories([
            UNNotificationCategory(identifier: callCategory, actions: actions, intentIdentifiers: [])
        ])
        // Left from before the app was stopped.
        center.removeAllDeliveredNotifications()
    }

    /// The system asks the user only once.
    func ask() {
        center.requestAuthorization(options: [.alert, .sound]) { @Sendable _, _ in }
    }

    func manage() {
        Task {
            let settings = await center.notificationSettings()
            if settings.authorizationStatus == .notDetermined {
                ask()
            } else if let url = URL(string: UIApplication.openNotificationSettingsURLString) {
                await UIApplication.shared.open(url)
            }
        }
    }

    func alert(_ it: Notice) {
        show(it.tag, it.title, it.body, server: it.server, scope: it.scope)
    }

    func calm(_ tag: String) { clear([tag]) }

    /// Rings, or shows the calls outside of the app while it is not in front.
    func follow(_ screen: Screen, inFront: Bool) {
        let calls = screen.ringing.filter { !$0.quiet }
        let outside = inFront ? [] : calls
        let now = Set(outside.map(\.id))
        clear(Array(shown.subtracting(now)))
        for call in outside where !shown.contains(call.id) {
            show(call.id, call.title, "", server: call.server, scope: call.scope, category: callCategory)
        }
        shown = now
        // In voice, the core makes a softer sound.
        ring(inFront && !calls.isEmpty && !screen.voice.on, inVoice: screen.voice.on)
    }

    private func ring(_ on: Bool, inVoice: Bool) {
        guard on != (shaking != nil) else { return }
        let session = AVAudioSession.sharedInstance()
        guard on else {
            shaking?.cancel()
            shaking = nil
            bell?.stop()
            bell = nil
            // Voice uses the same session.
            if !inVoice { try? session.setActive(false, options: .notifyOthersOnDeactivation) }
            return
        }
        // Silent if the user has set the phone to that.
        try? session.setCategory(.soloAmbient, mode: .default)
        try? session.setActive(true)
        bell = try? AVAudioPlayer(data: ringTone())
        bell?.numberOfLoops = -1
        bell?.play()
        shaking = Task {
            while !Task.isCancelled {
                AudioServicesPlaySystemSound(kSystemSoundID_Vibrate)
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }

    private func show(_ tag: String, _ title: String, _ body: String, server: String, scope: String, category: String = "") {
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        content.sound = .default
        content.categoryIdentifier = category
        content.userInfo = ["server": server, "scope": scope]
        center.add(UNNotificationRequest(identifier: tag, content: content, trigger: nil))
    }

    private func clear(_ tags: [String]) {
        guard !tags.isEmpty else { return }
        center.removePendingNotificationRequests(withIdentifiers: tags)
        center.removeDeliveredNotifications(withIdentifiers: tags)
    }

    // There are only any while the user looks elsewhere, such as at a system dialog.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list, .sound])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let place = response.notification.request.content.userInfo
        let choice: Choice =
            switch response.actionIdentifier {
            case answerAction: .answer
            case declineAction: .decline
            default: .open
            }
        if let server = place["server"] as? String, let scope = place["scope"] as? String {
            Task { @MainActor in chosen?(choice, server, scope) }
        }
        completionHandler()
    }
}
