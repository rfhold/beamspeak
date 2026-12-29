import SwiftUI

// As in the other clients.
extension Color {
    static let side = Color(hex: 0x09090b)
    static let plate = Color(hex: 0x111114)
    static let raised = Color(hex: 0x17181b)
    static let edge = Color(hex: 0x1c1d20)
    static let body = Color(hex: 0xc4c7cd)
    static let muted = Color(hex: 0x9599a2)
    static let bright = Color(hex: 0xf1f3f7)
    /// Where the user is, and what they can do.
    static let you = Color(hex: 0xfaf5eb)
    /// What the app reports.
    static let system = Color(hex: 0xb3c7e6)
    static let failed = Color(hex: 0xff7a69)

    init(hex: UInt32) {
        let part = { (shift: UInt32) in Double((hex >> shift) & 0xff) / 255 }
        self.init(red: part(16), green: part(8), blue: part(0))
    }

    /// The color of a name: HSL with a saturation of 0.5 and a lightness of 0.75.
    init(hue: Float) {
        self.init(hue: Double(hue), saturation: 0.25 / 0.875, brightness: 0.875)
    }
}

extension Font {
    static func ours(_ size: CGFloat = 16, _ weight: String = "Regular") -> Font {
        .custom("NotoSans-\(weight)", size: size, relativeTo: size < 15 ? .footnote : .body)
    }
    static let small = ours(13)
    static let name = ours(16, "Medium")
}

/// Outlines from Lucide, as in the other clients.
enum Glyph: String {
    case mic, micOff = "mic-off", call = "phone", hangUp = "phone-off", captions, user, people = "users", send
    case hash, lock, message = "message-circle", leave = "log-out", server, more = "ellipsis", voice = "audio-lines"
    case paperclip, file, download, play, pause, close = "x"
    case screen = "monitor-up", camera = "video", flip = "repeat", maximize
}

struct Sign: View {
    let glyph: Glyph
    var size: CGFloat = 20

    init(_ glyph: Glyph, size: CGFloat = 20) {
        self.glyph = glyph
        self.size = size
    }

    var body: some View {
        Image(glyph.rawValue).renderingMode(.template).resizable().frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

struct GlyphButton: View {
    let glyph: Glyph
    let label: String
    var color = Color.muted
    let act: () -> Void

    init(_ glyph: Glyph, _ label: String, _ color: Color = .muted, act: @escaping () -> Void) {
        self.glyph = glyph
        self.label = label
        self.color = color
        self.act = act
    }

    var body: some View {
        Button(action: act) {
            Sign(glyph).foregroundStyle(color).frame(width: 44, height: 44).contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }
}

/// The pattern of dots that stands for a name.
struct Dots: View {
    let face: Face
    var size: CGFloat = 28

    var body: some View {
        Canvas { context, area in
            let across = Int(Double(face.dots.count).squareRoot())
            guard across > 0 else { return }
            let step = area.width / CGFloat(across)
            for (index, lit) in face.dots.enumerated() {
                let at = CGPoint(x: CGFloat(index % across) * step, y: CGFloat(index / across) * step)
                let dot = CGRect(origin: at, size: CGSize(width: step, height: step)).insetBy(dx: step * 0.12, dy: step * 0.12)
                let color = Color(hue: face.hue)
                context.fill(Path(ellipseIn: dot), with: .color(lit ? color : color.opacity(0.13)))
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// Something is new here.
struct Pip: View {
    var body: some View { Circle().fill(Color.system).frame(width: 7, height: 7).accessibilityLabel("New") }
}

/// What comes next in a list or on a page.
struct Section: View {
    let title: String
    var unread = false

    var body: some View {
        HStack(spacing: 8) {
            Text(title).font(.ours(14, "Medium")).foregroundStyle(Color.muted)
            if unread { Pip() }
        }
        .padding(.top, 18).padding(.bottom, 4).padding(.leading, 4).accessibilityAddTraits(.isHeader)
    }
}

/// The one thing to do next.
struct MainButton: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    var wide = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.name).foregroundStyle(enabled ? Color.black : Color.muted)
            .padding(.horizontal, 16).frame(maxWidth: wide ? .infinity : nil, minHeight: 40)
            .background(enabled ? Color.you : Color.raised, in: .rect(cornerRadius: 10))
            .opacity(configuration.isPressed ? 0.8 : 1)
    }
}

struct Field: View {
    let label: String
    @Binding var text: String
    var send: () -> Void

    init(_ label: String, text: Binding<String>, send: @escaping () -> Void = {}) {
        self.label = label
        _text = text
        self.send = send
    }

    var body: some View {
        TextField(label, text: $text, prompt: Text(label).foregroundStyle(Color.muted))
            .textInputAutocapitalization(.never).autocorrectionDisabled().submitLabel(.go).onSubmit(send)
            .foregroundStyle(Color.bright).padding(12).frame(minHeight: 46)
            .background(Color.plate, in: .rect(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(.white.opacity(0.13)))
    }
}

func host(_ url: String) -> String {
    let rest = url.components(separatedBy: "://").last ?? url
    return rest.components(separatedBy: "/").first ?? rest
}
