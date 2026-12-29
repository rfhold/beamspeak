import AVFoundation
import CoreGraphics
import Observation

/// What people in voice show each other: the pictures that arrive, and what
/// this device captures.
@MainActor @Observable
final class Shares {
    private(set) var pictures: [ShareId: CGImage] = [:]
    /// Why nothing is shared.
    @ObservationIgnored var failed: (String) -> Void = { _ in }
    @ObservationIgnored private let phone: Phone
    /// As long as these exist, no others have their addresses.
    @ObservationIgnored private var last: [ShareId: Still] = [:]
    @ObservationIgnored private var wanted: [ShareId] = []
    @ObservationIgnored private var camera: CameraCapture?
    @ObservationIgnored private var picker: AnyObject?

    /// Nobody sees them while another app is in front.
    @ObservationIgnored var visible = true {
        didSet { if visible != oldValue { look() } }
    }

    init(phone: Phone) { self.phone = phone }

    func follow(_ shares: [Share]) {
        let now = shares.map(\.id)
        guard now != wanted else { return }
        wanted = now
        look()
    }

    func look() {
        let ids = visible ? wanted : []
        for id in pictures.keys where !ids.contains(id) { forget(id) }
        for id in ids {
            guard let still = phone.picture(id: id) else {
                forget(id)
                continue
            }
            if last[id]?.address() == still.address() { continue }
            guard let picture = still.image() else { continue }
            last[id] = still
            pictures[id] = picture
        }
    }

    private func forget(_ id: ShareId) {
        last[id] = nil
        if pictures[id] != nil { pictures[id] = nil }
    }

    func shareCamera() {
        Task {
            guard await AVCaptureDevice.requestAccess(for: .video) else {
                return failed("BeamSpeak may not use the camera. You can change that in Settings.")
            }
            guard AVCaptureDevice.default(for: .video) != nil else { return failed("There is no camera.") }
            let capture = CameraCapture()
            capture.begin(phone.share(isCamera: true, hasSound: false, source: capture))
            camera = capture
        }
    }

    func flipCamera() { camera?.flip() }

    /// The system asks what to show.
    func shareScreen() {
        #if canImport(ScreenCaptureKit)
            guard #available(iOS 27, *) else { return }
            let picker = ScreenPicker { [phone] capture in
                capture.begin(phone.share(isCamera: false, hasSound: true, source: capture))
            } failed: { [weak self] reason in
                self?.failed("Nothing is shared. \(reason)")
            }
            self.picker = picker
            picker.present()
        #endif
    }
}

extension Still {
    /// Shows its pixels without copying them, and keeps it for as long as that is needed.
    fileprivate func image() -> CGImage? {
        let width = Int(width()), height = Int(height())
        guard let start = UnsafeRawPointer(bitPattern: UInt(address())),
            let space = CGColorSpace(name: CGColorSpace.sRGB),
            let pixels = CGDataProvider(
                dataInfo: Unmanaged.passRetained(self).toOpaque(), data: start, size: Int(length()),
                releaseData: { still, _, _ in if let still { Unmanaged<Still>.fromOpaque(still).release() } })
        else { return nil }
        let order = CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.noneSkipFirst.rawValue
        return CGImage(
            width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4, space: space,
            bitmapInfo: CGBitmapInfo(rawValue: order), provider: pixels, decode: nil, shouldInterpolate: true,
            intent: .defaultIntent)
    }
}
