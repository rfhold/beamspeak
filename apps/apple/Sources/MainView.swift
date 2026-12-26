import SwiftUI

/// Everything once a server was chosen: a list of places beside a conversation,
/// or on small screens one of the two.
struct MainView: View {
    @State private var column = NavigationSplitViewColumn.detail

    var body: some View {
        NavigationSplitView(preferredCompactColumn: $column) {
            PlacesView { column = .detail }
        } detail: {
            ConversationView { column = .detail }
        }
        .navigationSplitViewStyle(.balanced)
    }
}

/// Servers, channels and private conversations.
struct PlacesView: View {
    @Environment(Model.self) private var model
    let opened: () -> Void
    @State private var channel = ""
    @State private var person = ""
    @State private var people = 1.0

    var body: some View {
        let screen = model.screen
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 2) {
                ForEach(screen.sites, id: \.url) { site in
                    section(site.name, unread: site.unread)
                    ForEach(site.rooms, id: \.name) { room in
                        entry(.hash, room.name, room.shown, news: room.mentioned, room.talking ? "in voice" : "") {
                            model.phone.show(url: site.url, channel: room.name)
                        }
                    }
                }
                Field("Join a channel", text: $channel) {
                    let name = channel.trimmingCharacters(in: CharacterSet(charactersIn: "# "))
                    guard !name.isEmpty else { return }
                    model.phone.show(url: screen.sites.first(where: \.shown)?.url ?? screen.place.server, channel: name)
                    channel = ""
                    opened()
                }
                .padding(.top, 8)
                if screen.hasDirects { directs }
                if screen.canInvite { invite }
                if !screen.blocked.isEmpty { blocked }
                VStack(alignment: .leading, spacing: 0) {
                    if let link = screen.deleteAccountLink.flatMap(URL.init) {
                        Link("Delete my account", destination: link).tint(.failed).frame(minHeight: 44)
                    }
                    RulesView()
                }
                .padding(.top, 18).padding(.leading, 4)
            }
            .padding(.horizontal, 12).padding(.bottom, 24)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Color.side)
        .navigationTitle(host(screen.home)).navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 0) {
                    Text(host(screen.home)).font(.name).foregroundStyle(Color.bright).lineLimit(1)
                    Text(screen.status).font(.small).foregroundStyle(Color.muted)
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button { model.phone.disconnect() } label: { Sign(.leave) }.accessibilityLabel("Leave this server")
            }
        }
        .toolbarBackground(Color.side, for: .navigationBar)
    }

    @ViewBuilder private var directs: some View {
        section("Private", unread: false)
        ForEach(model.screen.conversations, id: \.scope) { it in
            entry(.message, it.name, it.shown, news: it.unread || it.calling, it.calling ? "in a call" : "") {
                model.phone.showDirect(scope: it.scope)
            }
        }
        Field("Write to @name", text: $person) {
            guard !person.trimmingCharacters(in: .whitespaces).isEmpty else { return }
            model.phone.writeTo(people: person)
            person = ""
            opened()
        }
        .padding(.top, 8)
    }

    @ViewBuilder private var invite: some View {
        section("Invite", unread: false)
        if let link = model.screen.invite {
            Text(model.screen.inviteNote).font(.small).foregroundStyle(Color.muted)
            Text(link).font(.small).foregroundStyle(Color.bright).textSelection(.enabled)
            HStack {
                ShareLink("Send link", item: link).buttonStyle(MainButton())
                Button("Done") { model.phone.dismissInvite() }.padding(.horizontal, 12)
            }
            .padding(.top, 8)
        } else {
            let count = Int(people)
            Text(count == 1 ? "A link for one person" : "A link for \(count) people").foregroundStyle(Color.muted)
            Slider(value: $people, in: 1...100, step: 1) { Text("How many people") }
            Button("Create invite") { model.phone.createInvite(people: UInt32(count)) }
                .buttonStyle(MainButton()).disabled(!model.screen.online)
        }
    }

    @ViewBuilder private var blocked: some View {
        section("Blocked", unread: false)
        ForEach(model.screen.blocked, id: \.user) { face in
            HStack {
                Text(face.name).lineLimit(1)
                Spacer(minLength: 4)
                Button("Unblock") { model.phone.block(user: face.user, handle: face.handle, blocked: false) }
            }
            .padding(.horizontal, 12).frame(minHeight: 44)
        }
    }

    private func section(_ title: String, unread: Bool) -> some View {
        HStack(spacing: 8) {
            Text(title).font(.ours(14, "Medium")).foregroundStyle(Color.muted)
            if unread { Pip() }
        }
        .padding(.top, 18).padding(.bottom, 4).padding(.leading, 4).accessibilityAddTraits(.isHeader)
    }

    private func entry(
        _ glyph: Glyph, _ name: String, _ shown: Bool, news: Bool, _ note: String, open: @escaping () -> Void
    ) -> some View {
        Button {
            open()
            opened()
        } label: {
            HStack(spacing: 10) {
                Sign(glyph, size: 18).foregroundStyle(shown ? Color.you : .muted)
                Text(name).font(.ours(16, news ? "Bold" : "Regular")).lineLimit(1)
                    .foregroundStyle(shown || news ? Color.bright : .body)
                Spacer(minLength: 4)
                if !note.isEmpty { Text(note).font(.small).foregroundStyle(Color.system) }
                if news { Pip() }
            }
            .padding(.horizontal, 12).frame(minHeight: 44)
            .background(shown ? Color.raised : .clear, in: .rect(cornerRadius: 10)).contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(shown ? .isSelected : [])
    }
}

/// Who is here.
struct PeopleView: View {
    @Environment(Model.self) private var model
    let write: (String) -> Void
    @State private var matter: Matter?

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                Text(model.screen.headCount).foregroundStyle(Color.muted)
                ForEach(model.screen.groups, id: \.title) { group in
                    VStack(alignment: .leading, spacing: 0) {
                        Text(group.title).font(.ours(14, "Medium")).foregroundStyle(Color.muted)
                            .padding(.top, 18).padding(.bottom, 4)
                        ForEach(Array(group.people.enumerated()), id: \.offset) { row($0.element) }
                    }
                }
            }
            .padding(20)
        }
        .background(Color.side)
        .asks(about: $matter)
        .presentationDetents([.medium, .large]).presentationDragIndicator(.visible)
    }

    private func row(_ face: Face) -> some View {
        HStack(spacing: 12) {
            Dots(face: face)
            Text(face.name).lineLimit(1).foregroundStyle(face.speaking ? Color.bright : .body)
            Spacer(minLength: 4)
            if face.blocked {
                Text("Blocked").font(.small).foregroundStyle(Color.failed)
            } else if face.muted {
                Sign(.micOff).foregroundStyle(Color.failed).accessibilityHidden(false).accessibilityLabel("Muted")
            } else if face.inVoice {
                Sign(.voice).foregroundStyle(face.speaking ? Color.you : .muted)
                    .accessibilityHidden(false).accessibilityLabel(face.speaking ? "Talking" : "In voice")
            }
            if model.screen.hasDirects, !face.isMe, !face.blocked, !face.handle.isEmpty {
                GlyphButton(.message, "Write to \(face.name) in private") { write(face.handle) }
            }
            if !face.user.isEmpty { options(face) }
        }
        .frame(minHeight: 48)
    }

    private func options(_ face: Face) -> some View {
        let ask = { (act: Matter.Act) in
            matter = Matter(act: act, place: model.screen.place, name: face.name, user: face.user)
        }
        return Menu {
            Button("Report", role: .destructive) { ask(.report) }
            if face.blocked {
                Button("Unblock") { model.phone.block(user: face.user, handle: face.handle, blocked: false) }
            } else {
                Button("Block", role: .destructive) { ask(.block) }
            }
        } label: {
            Sign(.more).foregroundStyle(Color.muted).frame(width: 44, height: 44).contentShape(.rect)
        }
        .accessibilityLabel("Options for \(face.name)")
    }
}
