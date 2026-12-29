import SwiftUI

let terms = URL(string: "https://beamspeak.io/terms")!
let privacy = URL(string: "https://beamspeak.io/privacy")!

/// What the user is about to do to someone, to a message or channel, or to
/// their contact link.
struct Matter {
    enum Act: String {
        case report = "Report", block = "Block", delete = "Delete", remove = "Remove", giveUp = "Give up"
        case newLink = "Replace", endLink = "Turn off"
    }

    let act: Act
    let place: Place
    let name: String
    let user: String
    var number: UInt64 = 0
    var text = ""

    var title: String {
        switch act {
        case .report, .block: "\(act.rawValue) \(name)?"
        case .delete: "Delete this message?"
        case .remove: "Remove \(name) from your contacts?"
        case .giveUp: "Give up access to #\(name)?"
        case .newLink: "Replace your contact link?"
        case .endLink: "Turn off your contact link?"
        }
    }

    var meaning: String {
        switch act {
        case .report:
            "The server and its owners will see your report\(text.isEmpty && number == 0 ? "" : " with this message"), and who sent it. "
                + "They can answer only if they are your contacts."
        case .block:
            "You will not see or hear them or their agents any more, and they stop being a contact. They are not told, "
                + "and can still follow what you say in channels."
        case .delete: "It goes away for everyone."
        case .remove:
            "You can no longer write to or call each other, on any server. Both of you keep what was written."
        case .giveUp: "You need a new invite to come back."
        case .newLink: "The old one stops working."
        case .endLink: "It stops working."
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
        case .remove: model.phone.contact(act: .remove(user: it.user))
        case .giveUp: model.phone.giveUp(channel: it.name)
        case .newLink: model.phone.contact(act: .link(on: true))
        case .endLink: model.phone.contact(act: .link(on: false))
        }
        reason = ""
    }
}

/// What the user can do about someone, for a menu.
struct AboutView: View {
    @Environment(Model.self) private var model
    let relation: Relation
    let user: String
    let name: String
    /// For what they have to be sure of.
    let ask: (Matter.Act) -> Void

    var body: some View {
        let phone = model.phone
        switch relation {
        case .stranger: Button("Ask to be a contact") { phone.contact(act: .ask(user: user)) }
        case .asking: Button("Accept as a contact") { phone.contact(act: .ask(user: user)) }
        case .asked: Button("Take back contact request") { phone.contact(act: .remove(user: user)) }
        case .contact:
            Button("Write in private") { phone.writeToContact(user: user) }
            Button("Remove contact", role: .destructive) { ask(.remove) }
        case .unknown, .blocked: EmptyView()
        }
        Button("Report", role: .destructive) { ask(.report) }
        if relation == .blocked {
            Button("Unblock") { phone.block(user: user, handle: name, blocked: false) }
        } else {
            Button("Block", role: .destructive) { ask(.block) }
        }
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
