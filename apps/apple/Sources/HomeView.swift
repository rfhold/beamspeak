import SwiftUI

/// Where the user begins: their contacts, and who may find or ask them.
struct HomeView: View {
    @Environment(Model.self) private var model
    let opened: () -> Void
    @State private var matter: Matter?

    var body: some View {
        let screen = model.screen, book = screen.book, phone = model.phone
        ScrollView {
            VStack(alignment: .leading, spacing: 8) {
                if screen.inTower {
                    Text("Your position stays visible in the tower while you use these panels.").foregroundStyle(Color.system)
                } else {
                    Text("Choose a channel to read and talk. Reading is quiet. Writing, joining voice or entering the tower makes you visible.")
                        .foregroundStyle(Color.muted)
                    if screen.canEnterTower { TowerEntry() }
                }
                if book.available && book.known && book.people.isEmpty {
                    Text("No contacts yet. Nobody can write to you in private until you accept them.")
                        .foregroundStyle(Color.muted)
                }
                known("Requests", book.asking) { face in
                    button("Decline", face) { phone.contact(act: .decline(user: face.user)) }.tint(.muted)
                    button("Accept", face) { phone.contact(act: .ask(user: face.user)) }.buttonStyle(MainButton())
                }
                known("Contacts", book.people) { face in
                    if face.online { Text("Online").font(.small).foregroundStyle(Color.system) }
                    if screen.hasDirects {
                        GlyphButton(.message, "Write to \(face.name) in private") {
                            phone.writeToContact(user: face.user)
                            opened()
                        }
                    }
                    options(face)
                }
                known("Asked", book.asked) { face in
                    button("Take back", face) { phone.contact(act: .remove(user: face.user)) }
                }
                known("Blocked", book.blocked) { face in
                    button("Unblock", face) { phone.block(user: face.user, handle: face.handle, blocked: false) }
                }
                if book.available {
                    Section(title: "Add a contact")
                    AddingView { matter = Matter(act: $0, place: screen.place, name: "", user: "") }
                    Section(title: "What others can see")
                    VisibleView()
                }
                Section(title: "Notifications")
                Button("Manage messages, mentions and calls") { model.manageNotifications() }
                    .frame(minHeight: 44)
            }
            .frame(maxWidth: 600).padding(16).frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .asks(about: $matter)
    }

    @ViewBuilder private func known(
        _ title: String, _ people: [Face], @ViewBuilder acts: @escaping (Face) -> some View
    ) -> some View {
        if !people.isEmpty {
            Section(title: title)
            Panel { ForEach(people, id: \.user) { face in Someone(face: face) { acts(face) } } }
        }
    }

    /// Says whom it is about, as there are others like it.
    private func button(_ label: String, _ face: Face, act: @escaping () -> Void) -> some View {
        Button(label, action: act).accessibilityLabel("\(label) \(face.name)")
    }

    private func options(_ face: Face) -> some View {
        let ask = { (act: Matter.Act) in
            matter = Matter(act: act, place: model.screen.place, name: face.handle, user: face.user)
        }
        return Menu {
            Button("Remove contact", role: .destructive) { ask(.remove) }
            Button("Block", role: .destructive) { ask(.block) }
        } label: {
            Sign(.more).foregroundStyle(Color.muted).frame(width: 44, height: 44).contentShape(.rect)
        }
        .accessibilityLabel("Options for \(face.name)")
    }
}

private struct Panel<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 12) { content }
            .padding(14).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.plate, in: .rect(cornerRadius: 10))
    }
}

private struct Someone<Acts: View>: View {
    let face: Face
    @ViewBuilder let acts: Acts

    var body: some View {
        HStack(spacing: 12) {
            Dots(face: face)
            Text(face.name).foregroundStyle(Color.bright).lineLimit(1)
            Spacer(minLength: 4)
            acts
        }
        .frame(minHeight: 44)
    }
}

private struct AddingView: View {
    @Environment(Model.self) private var model
    let ask: (Matter.Act) -> Void
    @State private var link = ""

    var body: some View {
        let book = model.screen.book, phone = model.phone
        Panel {
            Text(
                "You can write to and call each other once both of you accept. In a channel, the options of a message "
                    + "also let you ask its author."
            )
            .font(.small).foregroundStyle(Color.muted)
            Field("Contact or invite link", text: $link, send: open)
            if model.screen.inTower {
                Text("Opening an invite leaves the tower.").font(.small).foregroundStyle(Color.muted)
            }
            if !link.isEmpty { Button("Open link", action: open).buttonStyle(MainButton()) }
            if let owner = book.invited {
                Someone(face: owner) {}
                HStack(spacing: 16) {
                    Button("Ask to be a contact") { phone.contact(act: .askInvited) }.buttonStyle(MainButton())
                    Button("Not now") { phone.contact(act: .dismiss) }.tint(.muted)
                }
            }
            if let problem = book.problem { Text(problem).foregroundStyle(Color.failed) }
            Text("Whoever has your link can ask to be your contact. You decide who is.")
                .font(.small).foregroundStyle(Color.muted)
            if book.link.isEmpty {
                Button("Create my contact link") { phone.contact(act: .link(on: true)) }.buttonStyle(MainButton())
            } else {
                Text(book.link).font(.small).foregroundStyle(Color.bright).textSelection(.enabled)
                Button("Copy link") { UIPasteboard.general.string = book.link }
                HStack(spacing: 16) {
                    ShareLink("Send link", item: book.link).buttonStyle(MainButton())
                    if let page = URL(string: book.link) { Link("Show QR code", destination: page) }
                }
                HStack(spacing: 24) {
                    Button("Replace link") { ask(.newLink) }.tint(.muted)
                    Button("Turn off") { ask(.endLink) }.tint(.failed)
                }
                .frame(minHeight: 44)
            }
        }
    }

    private func open() {
        let wanted = link.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !wanted.isEmpty else { return }
        model.phone.openLink(link: wanted)
        link = ""
    }
}

private struct VisibleView: View {
    @Environment(Model.self) private var model
    @State private var name = ""

    var body: some View {
        let screen = model.screen, book = screen.book, phone = model.phone
        Panel {
            Toggle(
                "Show my contacts when I am online, but not where",
                isOn: Binding { book.sharesStatus } set: { phone.contact(act: .shareStatus(on: $0)) })
            if !screen.isGuest && screen.online {
                Toggle(
                    "Let members of this server find me by name",
                    isOn: Binding { book.discoverable } set: { phone.setDiscoverable(on: $0) })
                Field("Find a member by name", text: $name) { phone.searchPeople(text: name) }
                if let found = book.found {
                    if found.isEmpty {
                        Text("Nobody by that name lets others find them here.").foregroundStyle(Color.muted)
                    }
                    ForEach(found, id: \.user) { face in Someone(face: face) { standing(face) } }
                }
            }
        }
    }

    @ViewBuilder private func standing(_ face: Face) -> some View {
        switch face.relation {
        case .stranger, .asking:
            let label = face.relation == .asking ? "Accept" : "Ask"
            Button(label) { model.phone.contact(act: .ask(user: face.user)) }.accessibilityLabel("\(label) \(face.name)")
        case .contact: Text("Contact").foregroundStyle(Color.muted)
        case .asked: Text("Asked").foregroundStyle(Color.muted)
        case .blocked: Text("Blocked").foregroundStyle(Color.muted)
        case .unknown: EmptyView()
        }
    }
}

/// What an invite leads to, before the user accepts it.
struct InvitedView: View {
    @Environment(Model.self) private var model
    let invitation: Invitation

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text(invitation.title).font(.ours(22, "Medium")).foregroundStyle(Color.bright)
                Text(invitation.text)
                if model.screen.inTower { Text("After accepting, open the channel from Channels.") }
                HStack(spacing: 20) {
                    Button("Accept invite") { model.phone.acceptInvite() }.buttonStyle(MainButton())
                        .disabled(model.screen.waiting)
                    Button("Not now") { model.phone.declineInvite() }.tint(.muted)
                }
            }
            .frame(maxWidth: 600, alignment: .leading).padding(16).frame(maxWidth: .infinity)
        }
    }
}
