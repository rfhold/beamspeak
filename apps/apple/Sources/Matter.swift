import SwiftUI

let terms = URL(string: "https://beamspeak.io/terms")!
let privacy = URL(string: "https://beamspeak.io/privacy")!

/// What the user is about to do to someone, or to a message of theirs.
struct Matter {
    enum Act: String { case report = "Report", block = "Block", delete = "Delete" }

    let act: Act
    let place: Place
    let name: String
    let user: String
    var number: UInt64 = 0
    var text = ""

    var title: String { act == .delete ? "Delete this message?" : "\(act.rawValue) \(name)?" }

    var meaning: String {
        switch act {
        case .report:
            "The owners of this server will see your report\(text.isEmpty ? "" : " with this message"), and who sent it. "
                + "They can answer you in private."
        case .block:
            "You will not see or hear them or their agents any more. They are not told, and can still follow what you say "
                + "in channels."
        case .delete: "It goes away for everyone."
        }
    }
}

extension View {
    /// Asks whether the user means it.
    func asks(about matter: Binding<Matter?>) -> some View { modifier(Asking(matter: matter)) }
}

private struct Asking: ViewModifier {
    @Environment(Model.self) private var model
    @Binding var matter: Matter?
    @State private var reason = ""

    func body(content: Content) -> some View {
        content.alert(
            matter?.title ?? "", isPresented: Binding { matter != nil } set: { if !$0 { matter = nil } }, presenting: matter
        ) { it in
            if it.act == .report { TextField("What is wrong? (optional)", text: $reason) }
            Button(it.act.rawValue, role: .destructive) { act(it) }
            Button("Cancel", role: .cancel) { reason = "" }
        } message: {
            Text($0.meaning)
        }
    }

    private func act(_ it: Matter) {
        switch it.act {
        case .report: model.phone.report(place: it.place, user: it.user, number: it.number, text: it.text, reason: reason)
        case .block: model.phone.block(user: it.user, handle: it.name, blocked: true)
        case .delete: model.phone.erase(place: it.place, number: it.number)
        }
        reason = ""
    }
}

struct RulesView: View {
    var body: some View {
        HStack(spacing: 20) {
            Link("Terms", destination: terms)
            Link("Privacy", destination: privacy)
        }
        .font(.small).tint(.muted).frame(minHeight: 44)
    }
}
