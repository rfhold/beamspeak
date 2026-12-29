import AVKit
import PhotosUI
import SwiftUI

/// How large pictures are in messages, at most.
private let room: CGFloat = 320

struct MessageFiles: View {
    let files: [Attachment]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(files) { file in
                switch file.kind {
                case .image where file.glimpse != nil: PictureView(file: file)
                case .image, .other: Card(file: file)
                case .video, .sound: MediaView(file: file)
                }
            }
        }
        .padding(.vertical, 4)
    }
}

/// A picture that loads by itself. It has its place before it is there.
private struct Frame<Over: View>: View {
    @Environment(Model.self) private var model
    let file: Attachment
    let label: String
    let act: () -> Void
    @ViewBuilder let over: Over

    var body: some View {
        let known = file.width > 0 && file.height > 0
        let (width, height) = known ? (CGFloat(file.width), CGFloat(file.height)) : (3, 2)
        let shown = known ? max(64, min(room, width, room * width / height)) : room
        Button(action: act) {
            ZStack {
                Color.plate
                if let picture = model.files.picture(file.glimpse) {
                    Image(uiImage: picture).resizable().scaledToFit()
                    over
                } else if let glimpse = file.glimpse, model.files.isGone(glimpse) {
                    Text("Not available any more").font(.small).foregroundStyle(Color.muted)
                }
            }
            .aspectRatio(min(max(width / height, 0.2), 5), contentMode: .fit)
            .frame(maxWidth: shown).clipShape(.rect(cornerRadius: 10)).contentShape(.rect)
        }
        .buttonStyle(.plain).accessibilityLabel("\(label) \(file.name), \(file.about)")
        // Asks for it again when the connection is back.
        .task(id: model.screen.online) {
            if model.screen.online { model.files.look(file.glimpse) }
        }
    }
}

private struct PictureView: View {
    @Environment(Model.self) private var model
    let file: Attachment

    var body: some View {
        Frame(file: file, label: "Open") {
            let files = model.files
            if let glimpse = file.glimpse, files.isGone(glimpse) { files.look(glimpse) } else { files.viewed = file }
        } over: {
        }
    }
}

/// A video or sound, which only loads if the user wants to play it.
private struct MediaView: View {
    @Environment(Model.self) private var model
    let file: Attachment
    @State private var wanted = false

    var body: some View {
        let data = model.files.data(file.id)
        if wanted, let data {
            if file.kind == .video { VideoView(file: file, data: data) } else { SoundView(file: file, data: data) }
        } else {
            if file.glimpse != nil {
                Frame(file: file, label: "Play", act: play) {
                    Sign(.play).foregroundStyle(.white).frame(width: 48, height: 48)
                        .background(.black.opacity(0.65), in: .circle)
                }
            }
            if file.glimpse == nil || wanted { card }
        }
    }

    private var card: some View {
        var begin: (() -> Void)?
        if file.glimpse == nil { begin = play }
        return Card(file: file, play: begin)
    }

    private func play() {
        wanted = true
        model.files.load(file.id)
    }
}

/// Names a file, and tells how it goes with it.
private struct Card: View {
    @Environment(Model.self) private var model
    let file: Attachment
    var play: (() -> Void)?

    var body: some View {
        HStack(spacing: play == nil ? 12 : 4) {
            if let play {
                GlyphButton(.play, "Play \(file.name)", .you, act: play)
            } else {
                Sign(.file).foregroundStyle(Color.muted).padding(.leading, 14)
            }
            AboutFile(file: file)
            Spacer(minLength: 4)
            GlyphButton(.download, "Save \(file.name)") { model.files.save(file) }
        }
        .padding(.vertical, 6).frame(maxWidth: room)
        .background(Color.plate, in: .rect(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.edge))
    }
}

private struct AboutFile: View {
    @Environment(Model.self) private var model
    let file: Attachment

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(file.name).foregroundStyle(Color.bright).lineLimit(1).truncationMode(.middle)
            Text(note).font(.small).foregroundStyle(Color.muted).lineLimit(1)
        }
        .accessibilityElement(children: .combine)
    }

    private var note: String {
        switch model.files.state(file.id) {
        case .loading(let percent): "Loading, \(percent)%"
        case .gone: "Not available any more"
        case .here, nil: file.about
        }
    }
}

private struct Unplayable: View {
    let file: Attachment

    var body: some View {
        Card(file: file)
        Text("It cannot be played here, but you can save it.").font(.small).foregroundStyle(Color.muted)
    }
}

private struct VideoView: View {
    @Environment(Model.self) private var model
    let file: Attachment
    let data: Data
    @State private var player: AVPlayer?
    @State private var url: URL?
    @State private var failed = false

    var body: some View {
        if failed {
            Unplayable(file: file)
        } else {
            let known = file.width > 0 && file.height > 0
            VideoPlayer(player: player)
                .aspectRatio(known ? max(CGFloat(file.width) / CGFloat(file.height), 0.5) : 1.5, contentMode: .fit)
                .frame(maxWidth: room).clipShape(.rect(cornerRadius: 10))
                .task(start)
                .onDisappear {
                    player?.pause()
                    player = nil
                    if let url { Temporary.remove(url) }
                }
        }
    }

    @Sendable private func start() async {
        guard let url = try? Temporary.write(file, data) else { return failed = true }
        self.url = url
        let asset = AVURLAsset(url: url)
        guard (try? await asset.load(.isPlayable)) == true else {
            Temporary.remove(url)
            return failed = true
        }
        model.prepareToPlay()
        player = AVPlayer(playerItem: AVPlayerItem(asset: asset))
        player?.play()
    }
}

private struct SoundView: View {
    @Environment(Model.self) private var model
    let file: Attachment
    let data: Data
    @State private var player: AVAudioPlayer?
    @State private var playing = false
    @State private var failed = false
    @State private var at = 0.0

    var body: some View {
        if failed {
            Unplayable(file: file)
        } else {
            VStack(alignment: .leading, spacing: 0) {
                Text(file.name).foregroundStyle(Color.bright).lineLimit(1).truncationMode(.middle)
                    .padding(.horizontal, 14).padding(.top, 8)
                HStack(spacing: 0) {
                    GlyphButton(playing ? .pause : .play, playing ? "Pause" : "Play", .you) {
                        playing.toggle()
                        if playing { player?.play() } else { player?.pause() }
                    }
                    Slider(value: Binding { at } set: { seek($0) }, in: 0...max(player?.duration ?? 1, 0.1)) {
                        Text("Position in \(file.name)")
                    }
                    GlyphButton(.download, "Save \(file.name)") { model.files.save(file) }
                }
            }
            .frame(maxWidth: room).background(Color.plate, in: .rect(cornerRadius: 10))
            .task {
                model.prepareToPlay()
                player = try? AVAudioPlayer(data: data)
                playing = player?.play() ?? false
                failed = !playing
            }
            .task(id: playing) {
                while playing, !Task.isCancelled, let player {
                    at = player.currentTime
                    if !player.isPlaying { (playing, at) = (false, 0) }
                    try? await Task.sleep(for: .milliseconds(200))
                }
            }
            .onDisappear { player?.stop() }
        }
    }

    private func seek(_ to: Double) {
        at = to
        player?.currentTime = to
    }
}

/// Shows a picture as large as there is room, at first only its preview.
private struct Viewer: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let file: Attachment

    var body: some View {
        let files = model.files
        VStack(spacing: 0) {
            Zoom(picture: files.picture(file.id) ?? files.picture(file.glimpse))
                .accessibilityElement().accessibilityLabel(file.name).accessibilityAddTraits(.isImage)
            HStack(spacing: 0) {
                AboutFile(file: file)
                Spacer(minLength: 8)
                GlyphButton(.download, "Save", .bright) { files.save(file) }
                GlyphButton(.close, "Close", .bright) { dismiss() }
            }
            .padding(.leading, 16).padding(.trailing, 4).padding(.vertical, 6)
        }
        .background(Color.black.ignoresSafeArea())
        .task(id: model.screen.online) { if model.screen.online { files.look(file.id) } }
        .sharing(true)
        .font(.ours()).foregroundStyle(Color.body).tint(.you)
    }
}

struct Zoom: UIViewRepresentable {
    let picture: UIImage?

    func makeUIView(context: Context) -> ZoomView { ZoomView() }

    func updateUIView(_ view: ZoomView, context: Context) { view.picture.image = picture }
}

final class ZoomView: UIScrollView, UIScrollViewDelegate {
    let picture = UIImageView()
    private var room = CGSize.zero

    init() {
        super.init(frame: .zero)
        delegate = self
        maximumZoomScale = 8
        showsHorizontalScrollIndicator = false
        showsVerticalScrollIndicator = false
        contentInsetAdjustmentBehavior = .never
        picture.contentMode = .scaleAspectFit
        addSubview(picture)
        let tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
        tap.numberOfTapsRequired = 2
        addGestureRecognizer(tap)
    }

    required init?(coder: NSCoder) { nil }

    override func layoutSubviews() {
        super.layoutSubviews()
        // Also when the phone is turned.
        guard bounds.size != room else { return }
        room = bounds.size
        zoomScale = 1
        picture.frame = CGRect(origin: .zero, size: room)
        contentSize = room
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { picture }

    @objc private func tapped(_ tap: UITapGestureRecognizer) {
        guard zoomScale == 1 else { return setZoomScale(1, animated: true) }
        let at = tap.location(in: picture), size = CGSize(width: room.width / 3, height: room.height / 3)
        zoom(to: CGRect(x: at.x - size.width / 2, y: at.y - size.height / 2, width: size.width, height: size.height), animated: true)
    }
}

extension View {
    /// Shows what the user opens or saves.
    func showsFiles() -> some View { modifier(Showing()) }

    /// Only one view at a time can do that.
    fileprivate func sharing(_ active: Bool) -> some View { modifier(Sharing(active: active)) }
}

private struct Showing: ViewModifier {
    @Environment(Model.self) private var model

    func body(content: Content) -> some View {
        @Bindable var files = model.files
        content.sharing(files.viewed == nil)
            .fullScreenCover(item: $files.viewed) { Viewer(file: $0).environment(model) }
    }
}

private struct Sharing: ViewModifier {
    @Environment(Model.self) private var model
    let active: Bool

    func body(content: Content) -> some View {
        let files = model.files
        let shared = Binding { active ? files.shared : nil } set: { files.shared = $0 }
        content.sheet(item: shared) { it in
            ShareSheet(url: it.url).presentationDetents([.medium, .large]).onDisappear { Temporary.remove(it.url) }
        }
    }
}

/// Saves to the photos or files, or gives it to another app.
private struct ShareSheet: UIViewControllerRepresentable {
    let url: URL

    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: [url], applicationActivities: nil)
    }

    func updateUIViewController(_ controller: UIActivityViewController, context: Context) {}
}

/// Lets the user choose files for the next message.
struct AttachButton: View {
    @Environment(Model.self) private var model
    @Environment(\.scenePhase) private var phase
    let place: Place
    @State private var photos = false
    @State private var documents = false
    @State private var canPaste = false
    @State private var chosen: [PhotosPickerItem] = []

    var body: some View {
        Menu {
            Button("Photos and videos") { photos = true }
            Button("Files") { documents = true }
            if canPaste {
                Button("Paste picture") {
                    if let picked = Picked.pasted { model.files.attach(place, [.picked(picked)]) }
                }
            }
        } label: {
            Sign(.paperclip).foregroundStyle(Color.muted).frame(width: 44, height: 44).contentShape(.rect)
        }
        .accessibilityLabel("Add files")
        // Others cannot show the format of its camera.
        .photosPicker(
            isPresented: $photos, selection: $chosen, maxSelectionCount: Int(fileLimits().files),
            matching: .any(of: [.images, .videos]), preferredItemEncoding: .compatible
        )
        .onChange(of: chosen) { _, items in
            guard !items.isEmpty else { return }
            model.files.attach(place, items.map(Source.photo))
            chosen = []
        }
        .fileImporter(isPresented: $documents, allowedContentTypes: [.item], allowsMultipleSelection: true) {
            if case .success(let urls) = $0 { model.files.attach(place, urls.map(Source.file)) }
        }
        // This does not look at the content, so nobody is asked.
        .onChange(of: phase, initial: true) { canPaste = UIPasteboard.general.hasImages }
        .onReceive(NotificationCenter.default.publisher(for: UIPasteboard.changedNotification)) { _ in
            canPaste = UIPasteboard.general.hasImages
        }
    }
}

/// What goes along with the next message, and what is on its way.
struct Outgoing: View {
    @Environment(Model.self) private var model
    let place: Place

    var body: some View {
        let files = model.files, attached = files.attached(place), sending = model.screen.sending
        if !files.problem.isEmpty {
            Text(files.problem).font(.small).foregroundStyle(Color.failed)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 16).padding(.top, 6)
        }
        if !attached.isEmpty || !sending.isEmpty {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(sending, id: \.id) { it in
                        chip(nil, it.name, "Sending, \(it.percent)%", "Do not send \(it.name)") {
                            model.phone.cancelSending(place: place, id: it.id)
                        }
                    }
                    ForEach(attached) { it in
                        chip(it.picture, it.name, it.content == nil ? "Reading" : "", "Remove \(it.name)") {
                            files.detach(place, it)
                        }
                    }
                }
                .padding(.horizontal, 12)
            }
            .padding(.top, 6)
        }
    }

    private func chip(
        _ picture: UIImage?, _ name: String, _ note: String, _ label: String, remove: @escaping () -> Void
    ) -> some View {
        HStack(spacing: 8) {
            if let picture {
                Image(uiImage: picture).resizable().scaledToFill().frame(width: 36, height: 36).clipShape(.rect(cornerRadius: 6))
            } else {
                Sign(.file).foregroundStyle(Color.muted)
            }
            VStack(alignment: .leading, spacing: 0) {
                Text(name).lineLimit(1).truncationMode(.middle)
                if !note.isEmpty { Text(note).foregroundStyle(Color.muted) }
            }
            .font(.small).frame(maxWidth: 140)
            Button(action: remove) {
                Sign(.close, size: 16).foregroundStyle(Color.muted).frame(width: 44, height: 44).contentShape(.rect)
            }
            .buttonStyle(.plain).accessibilityLabel(label)
        }
        .padding(.leading, 8)
        .background(Color.plate, in: .rect(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.edge))
    }
}
