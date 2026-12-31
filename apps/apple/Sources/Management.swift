import SwiftUI

func channelName(_ text: String) -> String {
    let name = text.trimmingCharacters(in: .whitespacesAndNewlines)
    return String(name.drop(while: { $0 == "#" })).trimmingCharacters(in: .whitespacesAndNewlines)
}

enum PlacePanel: Hashable, Identifiable {
    case create(String), members(String), servers(String)
    var id: Self { self }

    @MainActor @ViewBuilder var view: some View {
        switch self {
        case .create(let server): CreateChannel(server: server)
        case .members(let server): MembersView(server: server, channel: "")
        case .servers(let home): ServersView(home: home)
        }
    }
}

private struct SettingsSheet<Content: View>: View {
    @Environment(\.dismiss) private var dismiss
    let title: String
    @ViewBuilder let content: Content

    var body: some View {
        NavigationStack {
            Form { content }
                .scrollContentBackground(.hidden).background(Color.side)
                .scrollDismissesKeyboard(.interactively)
                .navigationTitle(title).navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Close") { dismiss() } }
                }
        }
    }
}

private struct CreateChannel: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let server: String
    @State private var name = ""
    @State private var restricted = true
    @State private var problem: String?
    @State private var opening: String?

    var body: some View {
        SettingsSheet(title: "Create channel") {
            SwiftUI.Section(host(server)) {
                TextField("Channel name", text: $name)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .onChange(of: name) { problem = nil }
                Toggle("Invite only", isOn: $restricted)
                Text(restricted ? "Only owners and people let in can enter. Existing history stays."
                     : "Every member can find the channel and read its existing history.")
                    .font(.small).foregroundStyle(Color.muted)
            }
            if let problem { Text(problem).foregroundStyle(Color.failed) }
            Button("Create channel") {
                let value = channelName(name)
                if restricted { create(value, restricted: true) } else { opening = value }
            }.disabled(channelName(name).isEmpty || !model.screen.canCreateChannel)
        }
        .alert("List this channel for every member?", isPresented: showing($opening), presenting: opening) { value in
            Button("Create channel") { create(value, restricted: false) }
            Button("Cancel", role: .cancel) {}
        } message: { Text("Every member can read any messages already kept in #\($0).") }
    }

    private func create(_ value: String, restricted: Bool) {
        problem = model.phone.createChannel(server: server, name: value, private: restricted)
        if problem == nil { dismiss() }
    }
}

private func showing<T: Sendable>(_ item: Binding<T?>) -> Binding<Bool> {
    Binding { item.wrappedValue != nil } set: { if !$0 { item.wrappedValue = nil } }
}

struct MembersView: View {
    @Environment(Model.self) private var model
    let server: String
    let channel: String

    var body: some View {
        SettingsSheet(title: channel.isEmpty ? "Members" : "#\(channel)") {
            if let members = model.screen.members, members.server == server, members.channel == channel {
                AccessForm(members: members)
            } else {
                Text("Access details unavailable. Close and reopen to refresh.").foregroundStyle(Color.muted)
            }
        }
        .onAppear { model.phone.watchMembers(server: server, channel: channel, watch: true) }
        .onDisappear { model.phone.watchMembers(server: server, channel: channel, watch: false) }
    }
}

private struct AccessForm: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let members: Members
    private var server: Bool { members.channel.isEmpty }
    private var target: String { server ? host(members.server) : "#\(members.channel)" }
    private struct Decision {
        let question: String
        let label: String
        let snapshot: Members
        let act: MemberAct
    }
    @State private var decision: Decision?
    @State private var changed = false

    var body: some View {
        SwiftUI.Group {
            SwiftUI.Section(host(members.server)) {
                Text(explanation).font(.small).foregroundStyle(Color.muted)
                if members.loading { ProgressView("Loading access…") }
                if changed { Text("Access changed. Review the current settings and try again.").foregroundStyle(Color.failed) }
                if let tip = model.screen.tip { Text(tip).foregroundStyle(Color.system) }
            }
            if members.canInvite { InviteView(members: members) }
            if !members.inviting.isEmpty { rules }
            people
            invites
            if members.granted {
                Button("Give up my access", role: .destructive) {
                    ask("Give up access to \(target)? You’ll need a new invite.", "Give up", .giveUp)
                }
            }
            if !server && !members.loading && model.screen.isOwner && !members.inviting.isEmpty {
                Button("Delete channel", role: .destructive) {
                    ask("Delete \(target), every message and all access for everyone?", "Delete channel", .deleteChannel)
                }
            }
        }
        .alert(decision?.question ?? "", isPresented: showing($decision), presenting: decision) { item in
            Button(item.label, role: .destructive) {
                guard item.snapshot == model.screen.members else { changed = true; return }
                model.phone.manage(members: item.snapshot, act: item.act)
                switch item.act {
                case .deleteChannel, .giveUp: dismiss()
                default: break
                }
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    private var explanation: String {
        if server { return "An invite makes someone a server member. Private channels and contacts stay separate." }
        return members.private ? "Only owners and people let in can enter. Invites give access to this channel only."
            : "Every member can enter. An invite gives a guest access to this channel only."
    }

    private func ask(_ question: String, _ label: String, _ act: MemberAct) {
        decision = Decision(question: question, label: label, snapshot: members, act: act)
    }

    private func apply(_ act: MemberAct) {
        guard model.screen.members == members else { changed = true; return }
        changed = false
        model.phone.manage(members: members, act: act)
    }

    @ViewBuilder private var rules: some View {
        SwiftUI.Section("Access") {
            if !server {
                Toggle("Invite only", isOn: Binding { members.private } set: { restricted in
                    if restricted { apply(.entry(private: true)) }
                    else { ask("Open \(target) to every member, including all kept messages?", "Open to everyone", .entry(private: false)) }
                })
            }
            choices("Who can invite others", members.inviting, members.policies) { apply(.inviting(policy: $0)) }
            Text(server ? "Owners always can. Guests cannot." : "Owners always can. Guests must be selected.")
                .font(.small).foregroundStyle(Color.muted)
            ForEach(members.inviters, id: \.user) { person in
                Toggle(isOn: Binding { person.selected } set: { apply(.select(user: person.user, selected: $0)) }) {
                    identity(person)
                }.accessibilityLabel("Allow \(person.name) to invite others")
            }
        }
        if let permissions = members.permissions {
            SwiftUI.Section("Files and sharing") {
                choices("Send files", permissions.files, permissions.choices) { apply(.files(choice: $0)) }
                choices("Share screens and cameras", permissions.sharing, permissions.choices) { apply(.sharing(choice: $0)) }
                Picker("File space", selection: Binding { permissions.space } set: { apply(.space(bytes: $0)) }) {
                    ForEach(permissions.spaces, id: \.bytes) { Text($0.label).tag($0.bytes) }
                }
                Text("\(permissions.used) used").font(.small).foregroundStyle(Color.muted)
            }
        }
    }

    private func choices(_ title: String, _ current: String, _ options: [String], select: @escaping @MainActor @Sendable (String) -> Void) -> some View {
        Picker(title, selection: Binding(get: { current }, set: select)) {
            ForEach(options, id: \.self) { Text($0).tag($0) }
        }
    }

    private func identity(_ person: AccessPerson) -> some View {
        VStack(alignment: .leading) {
            Text(person.isMe ? "\(person.name) (you)" : person.name).foregroundStyle(Color.bright)
            Text([person.handle, person.note].filter { !$0.isEmpty }.joined(separator: " · "))
                .font(.small).foregroundStyle(Color.muted)
        }
    }

    @ViewBuilder private var people: some View {
        if !members.people.isEmpty {
            SwiftUI.Section(server ? "People with access" : "People let in") {
                ForEach(members.people, id: \.user) { person in
                    HStack {
                        identity(person)
                        Spacer()
                        if person.removable {
                            Button("Remove", role: .destructive) {
                                ask("Remove \(person.name) from \(target)? They’ll need a new invite.", "Remove", .remove(user: person.user))
                            }.buttonStyle(.borderless).accessibilityLabel("Remove \(person.name)")
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private var invites: some View {
        if !members.invites.isEmpty {
            SwiftUI.Section("Open invites") {
                ForEach(members.invites, id: \.code) { invite in
                    let name = String((invite.code.hasPrefix("ch-") ? String(invite.code.dropFirst(3)) : invite.code).prefix(8))
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Invite \(name)").foregroundStyle(Color.bright)
                        Text(invite.note).font(.small).foregroundStyle(invite.ending ? Color.failed : Color.muted)
                        HStack {
                            Button("Copy link") { UIPasteboard.general.string = invite.link }
                                .accessibilityLabel("Copy link for invite \(name)")
                            Spacer()
                            Button("Cancel invite", role: .destructive) {
                                ask("Cancel invite \(name) to \(target)?", "Cancel invite", .cancel(code: invite.code))
                            }.accessibilityLabel("Cancel invite \(name)")
                        }.frame(minHeight: 44).buttonStyle(.borderless)
                    }
                }
            }
        }
    }
}

struct RetentionView: View {
    @Environment(Model.self) private var model
    private struct Change {
        let place: Place
        let before: String
        let choice: Retention
    }
    @State private var change: Change?

    var body: some View {
        let screen = model.screen
        if !screen.keep.isEmpty {
            Menu {
                ForEach(screen.retention, id: \.label) { choice in
                    Button(choice.label) {
                        if choice.confirmation != nil {
                            change = Change(place: screen.place, before: screen.keep, choice: choice)
                        } else {
                            model.phone.setKeep(place: screen.place, before: screen.keep, after: choice.label, confirmed: false)
                        }
                    }.disabled(choice.label == screen.keep)
                }
            } label: {
                HStack {
                    Text("Keep messages")
                    Spacer()
                    Text(screen.keep)
                    if !screen.retention.isEmpty { Image(systemName: "chevron.up.chevron.down") }
                }.frame(minHeight: 44)
            }
            .disabled(screen.retention.isEmpty)
            .alert("Keep messages: \(change?.choice.label ?? "")", isPresented: showing($change), presenting: change) { item in
                Button("Delete messages", role: .destructive) {
                    model.phone.setKeep(place: item.place, before: item.before, after: item.choice.label, confirmed: true)
                }
                Button("Cancel", role: .cancel) {}
            } message: { Text($0.choice.confirmation ?? "") }
        }
    }
}

private struct ServersView: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let home: String
    @State private var url = ""
    @State private var name = ""
    @State private var replacement = ""
    private struct Edit {
        let site: Site
        let version: UInt64
        let removing: Bool
    }
    @State private var edit: Edit?

    var body: some View {
        let screen = model.screen
        SettingsSheet(title: "Servers") {
            SwiftUI.Section("Add a server") {
                Text("Everyone here sees these servers. Connections go through \(host(home)). Each server controls who gets in.")
                    .foregroundStyle(Color.muted).font(.small)
                TextField("Name (optional)", text: $name)
                TextField("wss://host", text: $url).keyboardType(.URL)
                    .textInputAutocapitalization(.never).autocorrectionDisabled()
                    .accessibilityLabel("Address of the server")
                Button("Add server") {
                    apply(.add(name: name, url: url), screen.layoutVersion)
                }.disabled(url.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            if let problem = screen.serversProblem { Text(problem).foregroundStyle(Color.failed) }
            ForEach(screen.towerSlots.indices, id: \.self) { index in
                let slot = screen.towerSlots[index]
                if slot.occupied {
                    SwiftUI.Section(slot.label) {
                        if screen.towerSlots.count > 1 {
                            Menu("Move or swap server") {
                                ForEach(screen.towerSlots.indices, id: \.self) { to in
                                    if index != to {
                                        Button(screen.towerSlots[to].label) {
                                            apply(.swap(from: UInt32(index), to: UInt32(to)), screen.layoutVersion)
                                        }
                                    }
                                }
                            }
                        }
                        ForEach(slot.rooms.indices, id: \.self) { room in
                            Menu("#" + slot.rooms[room]) {
                                ForEach([-1, 1], id: \.self) { step in
                                    if slot.rooms.indices.contains(room + step) {
                                        Button(step < 0 ? "Closer to lift" : "Farther from lift") {
                                            apply(.moveRoom(slot: UInt32(index), from: UInt32(room), to: UInt32(room + step)), screen.layoutVersion)
                                        }
                                    }
                                }
                            }.disabled(slot.rooms.count < 2)
                        }
                    }
                }
            }
            SwiftUI.Section("Servers · \(screen.sites.count)") {
                ForEach(Array(screen.sites.enumerated()), id: \.element.url) { index, site in
                    row(site, index, screen)
                }
            }
        }
        .onChange(of: screen.layoutVersion) {
            if screen.sites.contains(where: { $0.url == url.trimmingCharacters(in: .whitespacesAndNewlines) }) {
                name = ""; url = ""
            }
        }
        .onChange(of: screen.canManageServers) { if !screen.canManageServers { dismiss() } }
        .alert(edit?.removing == true ? "Remove \(edit?.site.name ?? "")?" : "Rename server",
               isPresented: showing($edit), presenting: edit) { item in
            if item.removing {
                Button("Remove", role: .destructive) { apply(.remove(url: item.site.url), item.version) }
            } else {
                TextField("Name of the server", text: $replacement)
                Button("Rename") { apply(.rename(url: item.site.url, name: replacement), item.version) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { item in
            Text(item.removing ? "Everyone on this server will leave it." : item.site.url)
        }
    }

    private func row(_ site: Site, _ index: Int, _ screen: Screen) -> some View {
        HStack {
            VStack(alignment: .leading) {
                Text(site.name).font(.name)
                Text(site.url == home ? "This server" : site.url).font(.small).foregroundStyle(Color.muted)
            }
            Spacer()
            if site.canRename || site.url != home {
                Menu {
                    if site.canRename {
                        Button("Rename") {
                            replacement = site.name
                            edit = Edit(site: site, version: screen.layoutVersion, removing: false)
                        }
                    }
                    if site.url != home {
                        if index > 1 {
                            Button("Move up") { apply(.shift(url: site.url, later: false), screen.layoutVersion) }
                        }
                        if index + 1 < screen.sites.count {
                            Button("Move down") { apply(.shift(url: site.url, later: true), screen.layoutVersion) }
                        }
                        Button("Remove", role: .destructive) {
                            edit = Edit(site: site, version: screen.layoutVersion, removing: true)
                        }
                    }
                } label: { Image(systemName: "ellipsis.circle").frame(width: 44, height: 44) }
                    .accessibilityLabel("Options for \(site.name)")
            }
        }
    }

    private func apply(_ action: ServerAct, _ version: UInt64) {
        guard model.screen.canManageServers, home == model.screen.home else { return }
        model.phone.changeServers(home: home, version: version, act: action)
    }
}
