import SwiftUI

/// Everything once a server was chosen: a list of places beside a conversation,
/// or on small screens one of the two.
struct MainView: View {
    @Environment(Model.self) private var model
    @State private var column = NavigationSplitViewColumn.detail

    init(showPlaces: Bool = false) {
        _column = State(initialValue: showPlaces ? .sidebar : .detail)
    }

    var body: some View {
        NavigationSplitView(preferredCompactColumn: $column) {
            PlacesView { column = .detail }
        } detail: {
            ConversationView { column = .detail }
        }
        .navigationSplitViewStyle(.balanced)
        .onChange(of: model.arrivals) { column = .detail }
    }
}

extension Screen {
    /// The channel in view, if there is one.
    var room: Room? { sites.first { $0.url == place.server }?.rooms.first { $0.name == place.channel } }
    /// Whether there are messages in view.
    var inConversation: Bool { !atHome && preview == nil }
}

/// Servers, channels and private conversations.
struct PlacesView: View {
    @Environment(Model.self) private var model
    let opened: () -> Void
    @State private var channel = ""
    @State private var person = ""
    @State private var panel: PlacePanel?

    var body: some View {
        let screen = model.screen
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 2) {
                entry(.user, screen.homeTitle, screen.atHome && screen.preview == nil, news: !screen.book.asking.isEmpty, "") {
                    model.phone.showHome()
                }
                .padding(.top, 8)
                if screen.canEnterTower && !screen.inTower { TowerEntry() }
                ForEach(screen.sites, id: \.url) { site in
                    Section(title: site.name, unread: site.unread)
                    if !site.shown {
                        Button(screen.inTower ? "Leave tower and open \(site.name)" : "Open \(site.name)") {
                            model.phone.show(url: site.url, channel: "")
                            opened()
                        }.frame(minHeight: 44)
                    }
                    ForEach(site.rooms, id: \.name) { room in
                        let notes = [room.remembered ? "Shortcut" : "", room.talking ? "in voice" : ""]
                        entry(room.private ? .lock : .hash, room.name, room.shown, news: room.mentioned,
                              notes.filter { !$0.isEmpty }.joined(separator: " · ")) {
                            model.phone.show(url: site.url, channel: room.name)
                        }
                        .accessibilityLabel(room.name)
                        .accessibilityValue((notes + [room.mentioned ? "Mentioned" : "", room.private ? "Private" : ""])
                            .filter { !$0.isEmpty }.joined(separator: ", "))
                        .accessibilityHint(room.remembered ? "This shortcut is for your account. Members can still open the channel by name." : "")
                        .disabled(screen.inTower && site.url != screen.home)
                    }
                }
                if let site = screen.sites.first(where: \.shown) {
                    if !screen.isGuest {
                        Field("Open a channel", text: $channel) {
                            let name = channelName(channel)
                            guard !name.isEmpty, model.screen.sites.contains(where: { $0.shown && $0.url == site.url }) else { return }
                            model.phone.show(url: site.url, channel: name)
                            channel = ""
                            opened()
                        }
                        .padding(.top, 8)
                        Text("Open by name to read quietly. Shortcuts are saved to your account.")
                            .font(.small).foregroundStyle(Color.muted).padding(4)
                    }
                    if screen.canCreateChannel {
                        Button { panel = .create(site.url) } label: { Label("Create channel", systemImage: "plus") }
                            .frame(minHeight: 44)
                    }
                    if screen.canManage || screen.canInvite {
                        Button { panel = .members(site.url) } label: {
                            Label(screen.canManage ? "Members" : "Invite people", systemImage: "person.2")
                        }.frame(minHeight: 44)
                    }
                }
                if screen.canManageServers {
                    Button { panel = .servers(screen.home) } label: { Label("Servers", systemImage: "server.rack") }
                        .frame(minHeight: 44)
                }
                if screen.hasDirects { directs }
                VStack(alignment: .leading, spacing: 0) {
                    if let value = screen.accountLink, isWeb(url: value), let link = URL(string: value) {
                        Link("My account", destination: link).frame(minHeight: 44)
                    }
                    if let value = screen.deleteAccountLink, isWeb(url: value), let link = URL(string: value) {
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
        .onChange(of: screen.sites.first(where: \.shown)?.url) { channel = ""; person = ""; panel = nil }
        .sheet(item: $panel) { $0.view }
    }

    @ViewBuilder private var directs: some View {
        Section(title: "Private")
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

/// Makes a link into a channel, or without one into the server.
struct InviteView: View {
    @Environment(Model.self) private var model
    let members: Members
    var channel: String { members.channel }
    @State private var people = 1.0
    @State private var history = false

    var body: some View {
        SwiftUI.Section(channel.isEmpty ? "Invite to this server" : "Invite to #\(channel)") {
            if let invite = model.screen.invite, invite.channel == channel {
                Text(invite.note).font(.small).foregroundStyle(Color.muted)
                Text(invite.link).font(.small).foregroundStyle(Color.bright).textSelection(.enabled)
                ShareLink("Send link", item: invite.link)
                Button("Copy link") { UIPasteboard.general.string = invite.link }
                Button("Done") { model.phone.dismissInvite() }
            } else {
                let count = Int(people)
                Text(count == 1 ? "A link for one person" : "A link for \(count) people").foregroundStyle(Color.muted)
                Slider(value: $people, in: 1...100, step: 1) { Text("How many people") }
                if !channel.isEmpty && model.screen.isOwner { Toggle("Show what was kept before", isOn: $history) }
                Button("Create invite") {
                    guard model.screen.members == members else { return }
                    model.phone.manage(members: members, act: .invite(people: UInt32(count), history: history))
                    history = false
                }
                .buttonStyle(MainButton()).disabled(!model.screen.online)
            }
        }
    }
}

/// Who can hear the user here, and what else there is to the channel.
struct PeopleView: View {
    @Environment(Model.self) private var model
    let close: () -> Void
    @State private var matter: Matter?
    @State private var access = false

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                Text(model.screen.voiceCount).foregroundStyle(Color.muted)
                ForEach(model.screen.groups, id: \.title) { group in
                    VStack(alignment: .leading, spacing: 0) {
                        Section(title: group.title)
                        ForEach(Array(group.people.enumerated()), id: \.offset) { row($0.element) }
                    }
                }
                if model.screen.canSilence {
                    Button(model.screen.silenced ? "Turn notifications on here" : "Turn notifications off here") {
                        model.phone.silence(on: !model.screen.silenced)
                    }
                    .frame(minHeight: 44).padding(.top, 12)
                }
                let place = model.screen.place
                Button(place.isPrivate ? "Close conversation" : "Close channel") {
                    guard model.screen.place == place else { return }
                    close()
                    model.phone.closeChannel()
                }.frame(minHeight: 44)
                if let room = model.screen.room, !place.isPrivate {
                    if room.remembered {
                        Text("This shortcut is for your account. Members can still open the channel by name.")
                            .font(.small).foregroundStyle(Color.muted)
                    } else if room.canInvite || room.granted || model.screen.isOwner {
                        Button("Access and invites") { access = true }
                            .frame(minHeight: 44).disabled(!model.screen.online)
                    }
                }
                RetentionView()
            }
            .padding(20)
        }
        .background(Color.side)
        .asks(about: $matter)
        .sheet(isPresented: $access) {
            MembersView(server: model.screen.place.server, channel: model.screen.place.channel)
                .id(model.screen.place)
        }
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
            // An agent of the user needs no consent.
            if model.screen.hasDirects, !face.isMe, !face.handle.isEmpty, face.relation == .contact || face.user.isEmpty {
                GlyphButton(.message, "Write to \(face.name) in private") {
                    close()
                    model.phone.writeTo(people: face.handle)
                }
            }
            if !face.user.isEmpty { options(face) }
        }
        .frame(minHeight: 48)
    }

    private func options(_ face: Face) -> some View {
        Menu {
            AboutView(relation: face.relation, user: face.user, name: face.handle) { act in
                matter = Matter(act: act, place: model.screen.place, name: face.name, user: face.user)
            }
        } label: {
            Sign(.more).foregroundStyle(Color.muted).frame(width: 44, height: 44).contentShape(.rect)
        }
        .accessibilityLabel("Options for \(face.name)")
    }
}
