import SwiftUI

extension Share {
    fileprivate var number: UInt32? { if case .other(let number) = id { number } else { nil } }
    fileprivate var place: UInt32? { if case .own(let place) = id { place } else { nil } }
    fileprivate var glyph: Glyph { isCamera ? .camera : .screen }
}

/// What people in voice show each other, whatever else is in view.
struct SharesView: View {
    @Environment(Model.self) private var model
    /// How high the whole page is.
    let height: CGFloat
    @State private var filled = false

    var body: some View {
        let shares = model.screen.shares
        let offers = shares.filter { $0.number != nil && $0.watching == .not }
        let large = shares.first { $0.watching == .full && $0.number != nil }
        let rest = shares.filter { !offers.contains($0) && $0 != large }
        VStack(spacing: 0) {
            ForEach(offers, id: \.id) { Offer(share: $0) }
            if let large { Large(share: large, most: height * 0.4) { filled = true } }
            if !rest.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(alignment: .top, spacing: 8) { ForEach(rest, id: \.id) { Small(share: $0) } }
                        .padding(.horizontal, 16).padding(.vertical, 8)
                }
            }
        }
        .overlay(alignment: .bottom) { if !shares.isEmpty { Color.edge.frame(height: 1) } }
        .onChange(of: large?.id) { before, now in if before != nil && before != now { filled = false } }
        .fullScreenCover(isPresented: $filled) { Filled(id: large?.id).environment(model) }
    }
}

/// Nothing of it arrives before the user asks for it.
private struct Offer: View {
    @Environment(Model.self) private var model
    let share: Share

    var body: some View {
        HStack(spacing: 10) {
            Sign(share.glyph).foregroundStyle(Color.system)
            Text(share.title).foregroundStyle(Color.bright).lineLimit(2)
            Spacer(minLength: 4)
            Button("Watch") { if let number = share.number { model.phone.watch(number: number) } }.buttonStyle(MainButton())
        }
        .padding(.horizontal, 16).padding(.vertical, 6).background(Color.plate)
    }
}

private struct Large: View {
    @Environment(Model.self) private var model
    let share: Share
    let most: CGFloat
    let fill: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            Button(action: fill) {
                Moving(share: share).frame(maxWidth: .infinity, maxHeight: most).background(Color.black).contentShape(.rect)
            }
            .buttonStyle(.plain).accessibilityLabel(share.title).accessibilityHint("Fills the screen")
            About(share: share) {
                GlyphButton(.maximize, "Fill the screen", .bright, act: fill)
                GlyphButton(.close, "Stop watching", .bright) {
                    if let number = share.number { model.phone.stopWatching(number: number) }
                }
            }
            .padding(.leading, 16).padding(.trailing, 4).background(Color.plate)
        }
        // Nobody touches the screen while they watch.
        .onAppear { UIApplication.shared.isIdleTimerDisabled = true }
        .onDisappear { UIApplication.shared.isIdleTimerDisabled = false }
    }
}

/// Another one that the user watches, or one of their own.
private struct Small: View {
    @Environment(Model.self) private var model
    let share: Share

    var body: some View {
        VStack(spacing: 0) {
            if let number = share.number {
                Button { model.phone.watch(number: number) } label: { picture.contentShape(.rect) }
                    .buttonStyle(.plain).accessibilityLabel(share.title).accessibilityHint("Enlarges it")
            } else {
                picture.accessibilityElement().accessibilityLabel("What you share").accessibilityAddTraits(.isImage)
            }
            About(share: share) {
                if let number = share.number {
                    GlyphButton(.close, "Stop watching", .bright) { model.phone.stopWatching(number: number) }
                }
                if let place = share.place {
                    if share.isCamera && CameraCapture.canFlip {
                        GlyphButton(.flip, "Use the other camera", .bright) { model.shares.flipCamera() }
                    }
                    GlyphButton(.close, "Stop sharing", .failed) { model.phone.stopShare(place: place) }
                }
            }
            .padding(.leading, 10)
        }
        .frame(width: 256).background(Color.plate, in: .rect(cornerRadius: 10)).clipShape(.rect(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.edge))
    }

    private var picture: some View {
        Moving(share: share).frame(width: 256, height: 128).background(Color.black)
    }
}

private struct About<Buttons: View>: View {
    let share: Share
    @ViewBuilder let buttons: Buttons

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                Text(share.title).foregroundStyle(Color.bright).lineLimit(1)
                if !share.audience.isEmpty { Text(share.audience).foregroundStyle(Color.muted).lineLimit(2) }
            }
            .font(.small)
            Spacer(minLength: 4)
            buttons
        }
        .frame(minHeight: 48)
    }
}

/// Its last picture, as large as fits.
private struct Moving: View {
    @Environment(Model.self) private var model
    let share: Share

    var body: some View {
        if let picture = model.shares.pictures[share.id] {
            Image(decorative: picture, scale: 1).resizable().interpolation(.medium).scaledToFit()
        } else {
            ZStack {
                Color.black.aspectRatio(16 / 9, contentMode: .fit)
                if share.number != nil { Text("Waiting for the picture").foregroundStyle(Color.muted) }
            }
        }
    }
}

private struct Filled: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let id: ShareId?

    var body: some View {
        let share = model.screen.shares.first { $0.id == id }
        VStack(spacing: 0) {
            Zoom(picture: id.flatMap { model.shares.pictures[$0] }.map { UIImage(cgImage: $0) })
                .accessibilityElement().accessibilityLabel(share?.title ?? "").accessibilityAddTraits(.isImage)
            HStack(spacing: 0) {
                Text(share?.title ?? "").foregroundStyle(Color.bright).lineLimit(1)
                Spacer(minLength: 8)
                Button("Stop watching") {
                    if let number = share?.number { model.phone.stopWatching(number: number) }
                    dismiss()
                }
                .frame(minHeight: 44)
                GlyphButton(.close, "Back", .bright) { dismiss() }
            }
            .padding(.leading, 16).padding(.trailing, 4).padding(.vertical, 6)
        }
        .background(Color.black.ignoresSafeArea())
        .font(.ours()).foregroundStyle(Color.body).tint(.you)
    }
}

/// Lets the user choose what to show the others in voice.
struct ShareButton: View {
    @Environment(Model.self) private var model

    var body: some View {
        Menu {
            if canShareScreen { Button("Share your screen") { model.shares.shareScreen() } }
            Button("Share your camera") { model.shares.shareCamera() }
        } label: {
            Sign(.screen).foregroundStyle(Color.muted).frame(width: 44, height: 44).contentShape(.rect)
        }
        .accessibilityLabel("Share your screen or camera")
    }
}
