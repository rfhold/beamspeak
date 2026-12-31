import AVFAudio
import Combine
import SwiftUI

struct ConversationView: View {
    @Environment(Model.self) private var model
    let opened: () -> Void
    @State private var people = false
    @State private var height: CGFloat = 600

    var body: some View {
        let screen = model.screen
        VStack(spacing: 0) {
            TroubleView()
            if let tip = screen.tip {
                Text(tip).foregroundStyle(Color.system).padding(.horizontal, 16).padding(.vertical, 12)
                    .frame(maxWidth: .infinity, alignment: .leading).background(Color.plate)
            }
            SharesView(height: height)
            if let preview = screen.preview {
                InvitedView(invitation: preview)
            } else if screen.atHome {
                HomeView(opened: opened)
            } else {
                // Each place has its own, so that nothing gets to another one.
                MessagesView().id(screen.place)
            }
            CaptionsView()
            VoiceBar()
            if screen.inConversation {
                if let closed = screen.place.closed {
                    Text(closed).foregroundStyle(Color.muted).padding(16)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .overlay(alignment: .top) { Color.edge.frame(height: 1) }
                } else {
                    Composer(place: screen.place).id(screen.place)
                }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
        .background(Color.black)
        .navigationTitle(screen.place.title).navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                HStack(spacing: 6) {
                    Sign(glyph, size: 18).foregroundStyle(Color.muted)
                    VStack(spacing: 1) {
                        Text(screen.place.title).font(.ours(17, "Medium")).foregroundStyle(Color.bright).lineLimit(1)
                        if !screen.place.privacy.isEmpty {
                            Text(screen.place.privacy).font(.caption2).foregroundStyle(Color.muted)
                                .lineLimit(1).minimumScaleFactor(0.75)
                        }
                    }
                }
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                if screen.place.isPrivate && (screen.place.canCall || screen.voice.here) { call }
                if screen.inConversation {
                    Button { people = true } label: { Sign(.people) }.accessibilityLabel("People: \(screen.voiceCount)")
                }
            }
        }
        .toolbarBackground(Color.black, for: .navigationBar)
        .onChange(of: screen.place) { people = false }
        .showsFiles()
        .sheet(isPresented: $people) {
            PeopleView {
                people = false
                opened()
            }
        }
    }

    private var glyph: Glyph {
        let screen = model.screen
        if screen.atHome { return .user }
        if screen.place.isPrivate { return .message }
        return screen.room?.private == true ? .lock : .hash
    }

    @ViewBuilder private var call: some View {
        let screen = model.screen
        if screen.voice.here {
            Button("Hang up") { model.phone.leaveVoice() }.tint(.failed)
        } else {
            let ringing = screen.conversations.contains { $0.shown && $0.calling }
            Button(screen.inTower && screen.voice.on ? "Switch to call" : (ringing ? "Join call" : "Call")) {
                model.joinVoice()
            }.disabled(!screen.online)
        }
    }
}

private struct TroubleView: View {
    @Environment(Model.self) private var model
    @State private var link = ""

    var body: some View {
        let screen = model.screen
        if let trouble = screen.trouble ?? (screen.waiting ? screen.status : nil) {
            VStack(alignment: .leading, spacing: 12) {
                Text(trouble).foregroundStyle(screen.trouble == nil || screen.needsSignIn ? Color.system : .failed)
                if screen.needsSignIn {
                    Button("Sign in") { model.signIn() }.buttonStyle(MainButton())
                }
                if screen.needsInvite {
                    Field("Paste your invite link", text: $link, send: use)
                    Button("Use invite", action: use).buttonStyle(MainButton()).disabled(link.isEmpty)
                }
            }
            .padding(16).frame(maxWidth: .infinity, alignment: .leading).background(Color.plate)
        }
    }

    private func use() {
        let link = link.trimmingCharacters(in: .whitespacesAndNewlines)
        if !link.isEmpty { model.phone.openLink(link: link) }
    }
}

private struct MessagesView: View {
    @Environment(Model.self) private var model
    @State private var matter: Matter?
    @State private var atEnd = true

    var body: some View {
        let screen = model.screen
        ScrollViewReader { reader in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        if screen.hasEarlier {
                            ProgressView().frame(maxWidth: .infinity).padding(8).onAppear { loadEarlier(reader) }
                        }
                        rows(model.log.dropLast(12))
                    }
                    // With the iPad keyboard up, a lazy stack can leave the last row blank.
                    rows(model.log.suffix(12))
                    Color.clear.frame(height: 1)
                        .onGeometryChange(for: Bool.self) { geometry in
                            guard let bounds = geometry.bounds(of: .scrollView) else { return true }
                            return bounds.maxY >= -24
                        } action: { atEnd = $0 }
                }
                .padding(.vertical, 8)
            }
            .defaultScrollAnchor(.bottom)
            .overlay(alignment: .bottomTrailing) {
                if !atEnd, let latest = model.log.last?.id {
                    Button { reader.scrollTo(latest, anchor: .bottom) } label: {
                        Image(systemName: "arrow.down").frame(width: 44, height: 44).background(.regularMaterial, in: Circle())
                    }.padding(10).accessibilityLabel("Jump to latest")
                }
            }
            .asks(about: $matter)
            .scrollDismissesKeyboard(.interactively)
            .onChange(of: model.log.last?.id) { _, latest in
                if atEnd, let latest { reader.scrollTo(latest, anchor: .bottom) }
            }
            // The keyboard and the captions take room from it.
            .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { _ in
                if let latest = model.log.last?.id { reader.scrollTo(latest, anchor: .bottom) }
            }
            // What was at the top stays in view when others come before it.
            .onChange(of: model.log.first?.id) { before, _ in
                if let before { reader.scrollTo(before, anchor: .top) }
                if model.screen.hasEarlier { loadEarlier(reader) }
            }
        }
    }

    private func rows(_ lines: ArraySlice<Line>) -> some View {
        ForEach(lines, id: \.id) { MessageView(line: $0) { matter = $0 }.id($0.id) }
    }

    private func loadEarlier(_ reader: ScrollViewProxy) {
        if !model.screen.loadingEarlier { model.phone.loadEarlier() }
    }
}

private struct MessageView: View {
    @Environment(Model.self) private var model
    let line: Line
    let ask: (Matter) -> Void

    var body: some View {
        if line.name.isEmpty {
            Text(line.text).font(.small).foregroundStyle(Color.muted).padding(.horizontal, 16).padding(.vertical, 4)
        } else {
            HStack(alignment: .top, spacing: 12) {
                if line.heading { Dots(face: faceOf(name: line.name)).padding(.top, 3) } else { Color.clear.frame(width: 28, height: 1) }
                VStack(alignment: .leading, spacing: 0) {
                    if line.heading {
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(line.name).font(.name).foregroundStyle(Color(hue: line.hue)).lineLimit(1)
                            Text(Date(timeIntervalSince1970: Double(line.timeMs) / 1000), style: .time)
                                .font(.small).foregroundStyle(Color.muted)
                        }
                    }
                    if line.missedCall {
                        HStack(spacing: 6) {
                            Sign(.hangUp, size: 16)
                            Text(line.text)
                        }
                        .foregroundStyle(Color.failed)
                    } else if !line.text.isEmpty {
                        MessageText(text: line.text)
                    }
                    if !line.files.isEmpty { MessageFiles(files: line.files) }
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 16).padding(.vertical, 2)
            .background(line.mentionsMe ? Color.you.opacity(0.07) : .clear)
            .contentShape(.rect)
            .contextMenu {
                if !line.missedCall && !line.text.isEmpty {
                    Button("Copy text") { UIPasteboard.general.string = line.text }
                }
                ForEach(line.files) { file in Button("Save \(file.name)") { model.files.save(file) } }
                if !line.author.isEmpty {
                    AboutView(relation: line.relation, user: line.author, name: line.name) { ask(matter($0)) }
                }
                if line.mayErase { Button("Delete", role: .destructive) { ask(matter(.delete)) } }
            }
            .padding(.top, line.heading ? 10 : 0)
            // The buttons of files have to be reachable.
            .accessibilityElement(children: line.files.isEmpty ? .combine : .contain)
        }
    }

    private func matter(_ act: Matter.Act) -> Matter {
        Matter(act: act, place: model.screen.place, name: line.name, user: line.author, number: line.number, text: line.text)
    }
}

private struct MessageText: View {
    @Environment(Model.self) private var model
    let text: String

    var body: some View {
        let linked = linkMentions(text: text)
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        let formatted = (try? AttributedString(markdown: linked, options: options)) ?? AttributedString(text)
        Text(formatted).tint(.system)
            .environment(\.openURL, OpenURLAction { url in
                let value = url.absoluteString
                if value.hasPrefix("mention:"), model.screen.hasDirects {
                    let name = String(value.dropFirst("mention:".count))
                    guard !name.isEmpty, openMention(text: "@\(name)") == name else { return .discarded }
                    model.phone.writeTo(people: name)
                    return .handled
                }
                return isWeb(url: value) && url.host != nil ? .systemAction : .discarded
            })
    }
}

struct CaptionsView: View {
    @Environment(Model.self) private var model

    var body: some View {
        if !model.screen.captions.isEmpty {
            VStack(alignment: .leading, spacing: 2) {
                ForEach(Array(model.screen.captions.suffix(3).enumerated()), id: \.offset) { _, caption in
                    HStack(alignment: .top, spacing: 8) {
                        Text(caption.name).font(.name).foregroundStyle(Color(hue: caption.hue))
                        Text(caption.text).foregroundStyle(Color.bright)
                    }
                }
            }
            .padding(.horizontal, 16).padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading).background(Color.plate)
        }
    }
}

struct VoiceBar: View {
    @Environment(Model.self) private var model

    var body: some View {
        let screen = model.screen, voice = screen.voice
        // A private conversation has its call button at the top.
        let canJoin = !screen.place.isPrivate && (screen.inConversation || screen.inTower)
        if voice.on || canJoin {
            HStack(spacing: 0) {
                VStack(alignment: .leading, spacing: 0) {
                    if voice.on {
                        Button {
                            model.openVoice()
                        } label: {
                            Text(voice.connecting ? "Joining \(voice.title)" : voice.title).font(.name).lineLimit(1)
                                .foregroundStyle(voice.speaking ? Color.you : .system)
                        }.disabled(voice.here || (screen.inTower && voice.call == nil)).accessibilityHint("Return to voice")
                    }
                    Text(voice.summary).font(.small).foregroundStyle(Color.muted).lineLimit(2)
                }
                Spacer(minLength: 8)
                if voice.on {
                    if !voice.here && canJoin && !screen.inTower {
                        Button("Talk here") { model.joinVoice() }.padding(.horizontal, 8)
                    }
                    if screen.canShare { ShareButton() }
                    MicrophonePicker()
                    GlyphButton(
                        .captions, voice.captions ? "Stop showing what you say as text" : "Show what you say as text",
                        voice.captions ? .you : .muted
                    ) { model.setCaptions(!voice.captions) }
                    GlyphButton(voice.muted ? .micOff : .mic, voice.muted ? "Unmute" : "Mute", voice.muted ? .failed : .you) {
                        model.phone.setMuted(muted: !voice.muted)
                    }
                    GlyphButton(.hangUp, "Leave voice", .failed) { model.phone.leaveVoice() }
                } else {
                    Button(screen.inTower ? "Join tower voice" : "Join voice") { model.joinVoice() }
                        .buttonStyle(MainButton()).disabled(!screen.online)
                        .padding(.trailing, 10)
                }
            }
            .padding(.leading, 16).padding(.trailing, 4).frame(minHeight: 54)
            .overlay(alignment: .top) { Color.edge.frame(height: 1) }
        }
    }
}

private struct MicrophonePicker: View {
    @Environment(Model.self) private var model
    @State private var inputs: [AVAudioSessionPortDescription] = []
    @State private var selected: String?

    var body: some View {
        SwiftUI.Group {
            if inputs.count > 1 {
                Menu {
                    ForEach(inputs, id: \.uid) { input in
                        Button {
                            do { try AVAudioSession.sharedInstance().setPreferredInput(input) }
                            catch { model.notice = error.localizedDescription }
                            refresh()
                        } label: {
                            if input.uid == selected { Label(input.portName, systemImage: "checkmark") }
                            else { Text(input.portName) }
                        }
                    }
                } label: {
                    Image(systemName: "headphones").frame(width: 44, height: 44)
                }.accessibilityLabel("Microphone")
            } else { Color.clear.frame(width: 0, height: 0) }
        }
        .onAppear(perform: refresh)
        .onReceive(NotificationCenter.default.publisher(for: AVAudioSession.routeChangeNotification)
            .receive(on: RunLoop.main)) { _ in refresh() }
    }

    private func refresh() {
        let audio = AVAudioSession.sharedInstance()
        inputs = audio.availableInputs ?? []
        selected = audio.currentRoute.inputs.first?.uid
    }
}

private struct Composer: View {
    @Environment(Model.self) private var model
    let place: Place
    @State private var draft = ""
    @State private var dropping = false

    var body: some View {
        let attached = model.files.attached(place), canAttach = model.screen.canAttach
        let excess = excessBytes(text: draft)
        let ready = excess == 0 && model.screen.online && attached.allSatisfy { $0.content != nil } && !(text.isEmpty && attached.isEmpty)
        VStack(spacing: 0) {
            if excess > 0 { Text("\(excess) bytes over the message limit").font(.small).foregroundStyle(Color.failed) }
            if !suggested.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack {
                        ForEach(suggested, id: \.self) { handle in
                            Button("@\(handle)") { complete(handle) }.frame(minHeight: 40).padding(.horizontal, 8)
                        }
                    }
                }
                .padding(.horizontal, 12)
            }
            Outgoing(place: place)
            HStack(alignment: .bottom, spacing: 0) {
                if canAttach { AttachButton(place: place) }
                TextField(hint, text: $draft, prompt: Text(hint).foregroundStyle(Color.muted), axis: .vertical)
                    .lineLimit(1...6).foregroundStyle(Color.bright).padding(.vertical, 11)
                GlyphButton(.send, "Send", ready ? .you : .muted, act: send).disabled(!ready)
            }
            .padding(.leading, canAttach ? 0 : 14)
            .background(Color.plate, in: .rect(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(dropping ? Color.system : .white.opacity(0.13)))
            .padding(.horizontal, 12).padding(.vertical, 8)
        }
        .dropDestination(for: Picked.self) { items, _ in
            if canAttach { model.files.attach(place, items.map(Source.picked)) }
            return canAttach
        } isTargeted: {
            dropping = $0 && canAttach
        }
    }

    private var text: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var hint: String { place.isPrivate ? "Message \(place.title)" : "Message #\(place.title)" }

    /// A mention that is being typed at the end.
    private var typed: String? { openMention(text: draft) }

    private var suggested: [String] { typed.map { model.phone.suggest(typed: $0) } ?? [] }

    private func complete(_ handle: String) {
        guard let typed else { return }
        draft = draft.dropLast(typed.count) + "\(handle) "
    }

    private func send() {
        let files = model.files.attached(place).compactMap(\.content)
        let sent = files.isEmpty
            ? model.phone.say(place: place, text: text) : model.phone.sendFiles(place: place, text: text, files: files)
        guard sent else { return }
        draft = ""
        model.files.sent(place)
    }
}
