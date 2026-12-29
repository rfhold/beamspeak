import AVFoundation
import ImageIO
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// No phone shows more pixels at once.
private let viewPixels = 4096
/// How many bytes of files to keep in memory, besides the last one.
private let mostKept = 64 << 20
private let mostPictures = 160 << 20

extension Attachment: Identifiable {}

/// Something that goes along with the next message, once it is read.
@MainActor @Observable
final class Attached: Identifiable {
    fileprivate(set) var name: String
    fileprivate(set) var content: NewFile?
    fileprivate(set) var picture: UIImage?

    fileprivate init(name: String) { self.name = name }
}

/// What the user chose, before anything is known about it.
enum Source: Sendable {
    case file(URL), photo(PhotosPickerItem), picked(Picked)

    fileprivate var name: String {
        switch self {
        case .file(let url): url.lastPathComponent
        case .photo: "Photo"
        case .picked(let picked): picked.name
        }
    }

    fileprivate func load() async -> Picked? {
        switch self {
        case .file(let url):
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            return try? Picked(url)
        case .photo(let item): return try? await item.loadTransferable(type: Picked.self)
        case .picked(let picked): return picked
        }
    }
}

struct Picked: Transferable {
    let name: String
    let size: UInt64
    /// None if no server would take it.
    let data: Data?

    init(name: String, data: Data) {
        self.name = name
        self.size = UInt64(data.count)
        self.data = data
    }

    init(_ url: URL) throws {
        name = url.lastPathComponent
        size = UInt64(try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0)
        data = size > UInt64(fileLimits().bytes) ? nil : try Data(contentsOf: url)
    }

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .movie) { try Picked($0.file) }
        FileRepresentation(importedContentType: .image) { try Picked($0.file) }
        FileRepresentation(importedContentType: .item) { try Picked($0.file) }
    }

    /// The picture that the user has copied.
    @MainActor static var pasted: Picked? {
        let board = UIPasteboard.general
        for (type, name) in [(UTType.jpeg, "picture.jpg"), (.png, "picture.png")] {
            if let data = board.data(forPasteboardType: type.identifier) { return Picked(name: name, data: data) }
        }
        return board.image?.pngData().map { Picked(name: "picture.png", data: $0) }
    }
}

/// The files that the user looks at, saves or is about to send.
@MainActor @Observable
final class Files {
    private var states: [String: FileState] = [:]
    private var pictures: [String: UIImage] = [:]
    private var drafts: [String: [Attached]] = [:]
    /// The oldest are first.
    @ObservationIgnored private var here: [String] = []
    @ObservationIgnored private var drawn: [String] = []
    @ObservationIgnored private var looked: Set<String> = []
    @ObservationIgnored private var saving: Attachment?
    @ObservationIgnored private let phone: Phone

    /// What fills the screen.
    var viewed: Attachment?
    /// What the user can put somewhere.
    var shared: Shared?
    /// Why something cannot go along.
    var problem = ""

    struct Shared: Identifiable {
        let url: URL
        var id: URL { url }
    }

    init(phone: Phone) {
        self.phone = phone
        Temporary.clear()
    }

    func state(_ id: String) -> FileState? { states[id] }

    func data(_ id: String) -> Data? {
        if case .here(let data) = states[id] { data } else { nil }
    }

    func isGone(_ id: String) -> Bool { states[id] == .gone }

    func picture(_ id: String?) -> UIImage? { id.flatMap { pictures[$0] } }

    /// Does no harm if it is on its way.
    func load(_ id: String) {
        if data(id) == nil { phone.loadFile(id: id) }
    }

    /// Wants to show this as a picture.
    func look(_ id: String?) {
        guard let id, pictures[id] == nil else { return }
        looked.insert(id)
        if data(id) == nil { load(id) } else { draw(id) }
    }

    func loaded(_ id: String, _ state: FileState) {
        states[id] = state
        switch state {
        case .loading: break
        case .gone: if saving?.id == id { saving = nil }
        case .here:
            here.removeAll { $0 == id }
            here.append(id)
            var size = here.reduce(0) { $0 + (data($1)?.count ?? 0) }
            while size > mostKept, here.count > 1 {
                let oldest = here.removeFirst()
                size -= data(oldest)?.count ?? 0
                states[oldest] = nil
            }
            if looked.contains(id) { draw(id) }
            if let file = saving, file.id == id { share(file) }
        }
    }

    private func draw(_ id: String) {
        guard let data = data(id), looked.remove(id) != nil else { return }
        Task {
            guard let picture = await decoded(data, most: viewPixels) else { return }
            pictures[id] = picture
            drawn.removeAll { $0 == id }
            drawn.append(id)
            let bytes = { (it: UIImage?) in Int((it?.size.width ?? 0) * (it?.size.height ?? 0)) * 4 }
            var size = drawn.reduce(0) { $0 + bytes(pictures[$1]) }
            while size > mostPictures, drawn.count > 1 {
                let oldest = drawn.removeFirst()
                size -= bytes(pictures[oldest])
                pictures[oldest] = nil
            }
        }
    }

    /// Lets the user put it somewhere, once it is here.
    func save(_ file: Attachment) {
        saving = file
        if data(file.id) == nil { load(file.id) } else { share(file) }
    }

    private func share(_ file: Attachment) {
        saving = nil
        guard let data = data(file.id) else { return }
        shared = (try? Temporary.write(file, data)).map(Shared.init)
    }

    /// What goes along with the next message to this place.
    func attached(_ place: Place) -> [Attached] { drafts[key(place)] ?? [] }

    func detach(_ place: Place, _ item: Attached) { drafts[key(place)]?.removeAll { $0 === item } }

    func sent(_ place: Place) {
        drafts[key(place)] = nil
        problem = ""
    }

    func attach(_ place: Place, _ sources: [Source]) {
        problem = ""
        let most = Int(fileLimits().files)
        for source in sources {
            guard attached(place).count < most else {
                problem = "A message can have \(most) files"
                return
            }
            let item = Attached(name: source.name)
            drafts[key(place), default: []].append(item)
            Task {
                let picked = await source.load()
                let trouble = picked.map { phone.checkFile(name: $0.name, size: $0.size) } ?? "\(item.name) cannot be read"
                guard trouble == nil, let picked, let data = picked.data else {
                    detach(place, item)
                    problem = trouble ?? "\(item.name) is too large"
                    return
                }
                item.name = picked.name
                let (content, picture) = await described(name: picked.name, data: data)
                item.picture = picture
                item.content = content
            }
        }
    }

    private func key(_ place: Place) -> String { "\(place.server)\n\(place.channel)" }
}

/// For players and other apps, which need a file. Nothing stays there.
enum Temporary {
    private static let folder = URL.temporaryDirectory.appending(path: "files")

    static func clear() { try? FileManager.default.removeItem(at: folder) }

    static func write(_ file: Attachment, _ data: Data) throws -> URL {
        try write(name: file.name, type: file.mediaType, data)
    }

    static func write(name: String, type: String, _ data: Data) throws -> URL {
        let own = folder.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: own, withIntermediateDirectories: true)
        var url = own.appending(path: name.replacingOccurrences(of: "/", with: "_"))
        // Players go by that.
        if url.pathExtension.isEmpty, let usual = UTType(mimeType: type)?.preferredFilenameExtension {
            url.appendPathExtension(usual)
        }
        try data.write(to: url, options: .completeFileProtectionUnlessOpen)
        return url
    }

    static func remove(_ url: URL) { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
}

/// The right way up, with at most so many pixels on each side.
private nonisolated func decoded(_ data: Data, most: Int) async -> UIImage? {
    guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
    let about = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
    let side = { (key: CFString) in Double(about?[key] as? UInt32 ?? 0) }
    let pixels = side(kCGImagePropertyPixelWidth) * side(kCGImagePropertyPixelHeight)
    guard pixels <= Double(mostPixels(bytes: UInt64(data.count))) else { return nil }
    return thumbnail(source, most: most).map { UIImage(cgImage: $0) }
}

private nonisolated func thumbnail(_ source: CGImageSource, most: Int) -> CGImage? {
    let options: [CFString: Any] = [
        kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true,
        kCGImageSourceShouldCacheImmediately: true, kCGImageSourceThumbnailMaxPixelSize: most,
    ]
    return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
}

/// What to send, and a picture of it for the user.
private nonisolated func described(name: String, data: Data) async -> (NewFile, UIImage?) {
    let known = UTType(filenameExtension: (name as NSString).pathExtension)?.preferredMIMEType
    let type = known ?? mediaTypeOf(name: name)
    var file = NewFile(name: name, mediaType: type, data: data, preview: nil, width: 0, height: 0, durationMs: 0)
    var picture: CGImage?
    let limits = fileLimits()
    switch type.split(separator: "/").first {
    case "image":
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { break }
        picture = thumbnail(source, most: Int(limits.previewPixels))
        let about = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        guard picture != nil, let width = about?[kCGImagePropertyPixelWidth] as? UInt32,
            let height = about?[kCGImagePropertyPixelHeight] as? UInt32
        else { break }
        // Photos are often stored on their side.
        let turned = (about?[kCGImagePropertyOrientation] as? UInt32 ?? 1) > 4
        (file.width, file.height) = turned ? (height, width) : (width, height)
    case "video", "audio":
        guard let url = try? Temporary.write(name: name, type: type, data) else { break }
        defer { Temporary.remove(url) }
        let asset = AVURLAsset(url: url)
        let seconds = (try? await asset.load(.duration).seconds) ?? 0
        if seconds.isFinite, seconds > 0 { file.durationMs = UInt32(min(seconds * 1000, 4e9)) }
        guard type.hasPrefix("video/") else { break }
        let frames = AVAssetImageGenerator(asset: asset)
        frames.appliesPreferredTrackTransform = true
        // The first picture is often black.
        let time = CMTime(seconds: min(1, seconds / 10), preferredTimescale: 600)
        picture = try? await frames.image(at: time).image
        (file.width, file.height) = (UInt32(picture?.width ?? 0), UInt32(picture?.height ?? 0))
    default: break
    }
    guard let picture else { return (file, nil) }
    let small = type.hasPrefix("image/") && data.count <= Int(limits.previewBytes)
    if !small { file.preview = preview(picture, limits) }
    return (file, UIImage(cgImage: picture))
}

/// Without transparency, so on white.
private nonisolated func preview(_ picture: CGImage, _ limits: FileLimits) -> Data? {
    let scale = min(1, Double(limits.previewPixels) / Double(max(picture.width, picture.height)))
    let side = { (length: Int) in max(1, (Double(length) * scale).rounded()) }
    let area = CGRect(x: 0, y: 0, width: side(picture.width), height: side(picture.height))
    let format = UIGraphicsImageRendererFormat()
    format.scale = 1
    format.opaque = true
    let flat = UIGraphicsImageRenderer(bounds: area, format: format).image { context in
        UIColor.white.setFill()
        context.fill(area)
        UIImage(cgImage: picture).draw(in: area)
    }
    let tries = [0.8, 0.6, 0.4, 0.2].lazy.compactMap { flat.jpegData(compressionQuality: $0) }
    return tries.first { $0.count <= Int(limits.previewBytes) }
}
