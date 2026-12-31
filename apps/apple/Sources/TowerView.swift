import SceneKit
import SwiftUI
import simd

struct TowerEntry: View {
    @Environment(Model.self) private var model
    @State private var confirm = false

    var body: some View {
        Button { confirm = true } label: {
            Label("Visit in 3D", systemImage: "building.2").frame(minHeight: 44)
        }
        .alert("Visit the tower?", isPresented: $confirm) {
            Button("Enter tower") { if model.screen.canEnterTower { model.phone.setTower(on: true) } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Others can see you and where you walk, even with panels open. Private calls stay private. Channel voice stops until you join tower voice.")
        }
    }
}

struct TowerView: View {
    @Environment(Model.self) private var model
    @Environment(\.scenePhase) private var phase
    @State private var frame: TowerFrame?
    @State private var panel = false
    @State private var showPlaces = true
    @State private var draft = ""
    @State private var distance: Float = 32
    @GestureState private var zoom: CGFloat = 1
    @GestureState private var push = CGSize.zero
    @FocusState private var typing: Bool

    var body: some View {
        VStack(spacing: 0) {
            if panel {
                HStack {
                    Button { panel = false } label: { Label("Back to tower", systemImage: "chevron.left") }
                    Spacer()
                    Text("Visible in 3D").font(.small).foregroundStyle(Color.system)
                }.padding(.horizontal).frame(minHeight: 46)
                MainView(showPlaces: showPlaces)
            } else {
                header
                ForEach(model.screen.shares, id: \.id) { share in
                    if case .own(let place) = share.id {
                        Button(share.isCamera ? "Stop sharing camera" : "Stop sharing screen") {
                            model.phone.stopShare(place: place)
                        }.foregroundStyle(Color.failed).frame(minHeight: 44)
                    }
                }
                world
                CaptionsView()
                nearby
                if model.screen.place.isPrivate && !model.screen.voice.on {
                    Button("Return to tower chat for voice") { model.phone.closeChannel() }.frame(minHeight: 48)
                } else {
                    VoiceBar()
                }
            }
        }
        .background(Color.side)
        .task(id: phase) {
            guard phase == .active else { return }
            while !Task.isCancelled {
                let next = model.phone.towerFrame(right: panel ? 0 : Float(push.width / 40), down: panel ? 0 : Float(push.height / 40),
                                                  distance: scaled(zoom))
                if !panel && next != frame { frame = next }
                do { try await Task.sleep(for: .milliseconds(panel ? 150 : 33)) } catch { return }
            }
        }
        .onChange(of: panel) {
            typing = false
            if panel { model.phone.walkToRoom(server: "", channel: "") }
            model.phone.towerPanel(open: panel)
        }
        .onChange(of: model.arrivals) { showPlaces = false; panel = true }
        .onChange(of: model.screen.preview) { if model.screen.preview != nil { showPlaces = false; panel = true } }
        .onChange(of: phase) {
            if phase == .background {
                model.phone.towerPanel(open: false)
                model.phone.setTower(on: false)
            }
        }
    }

    private var header: some View {
        HStack(spacing: 8) {
            Button("Exit 3D") { model.phone.setTower(on: false) }.frame(minHeight: 44)
            Spacer(minLength: 0)
            VStack(spacing: 2) {
                Text(frame?.here ?? "Tower").font(.name).foregroundStyle(Color.bright).lineLimit(1)
                Text("Visible in 3D").font(.small).foregroundStyle(Color.system)
            }
            Spacer(minLength: 0)
            Button { showPlaces = true; panel = true } label: {
                Label("Panels", systemImage: "rectangle.split.2x1").frame(minHeight: 44)
            }
            .accessibilityHint("Chat, media, people and settings")
            if !model.screen.shares.isEmpty { Pip() }
        }.padding(.horizontal, 14).padding(.vertical, 4)
    }

    private var world: some View {
        GeometryReader { size in
            ZStack {
                if let frame {
                    TowerScene(frame: frame)
                        .gesture(MagnifyGesture().updating($zoom) { value, state, _ in
                            state = value.magnification
                        }.onEnded { distance = scaled($0.magnification) })
                        .onTapGesture { typing = false }
                    TowerLabels(frame: frame, size: size.size) { user in
                        model.phone.writeToContact(user: user)
                        showPlaces = false
                        panel = true
                    }
                    VStack {
                        controls(frame)
                        if !frame.problem.isEmpty {
                            Text(frame.problem).padding(8).background(.thinMaterial, in: .rect(cornerRadius: 10))
                        }
                        Spacer()
                        if !typing {
                            HStack(alignment: .bottom) {
                                stick
                                Spacer()
                                VStack(spacing: 0) {
                                    Button { distance = max(9, distance - 4) } label: {
                                        Image(systemName: "plus.magnifyingglass").frame(width: 44, height: 44)
                                    }.accessibilityLabel("Zoom in")
                                    Button { distance = min(70, distance + 4) } label: {
                                        Image(systemName: "minus.magnifyingglass").frame(width: 44, height: 44)
                                    }.accessibilityLabel("Zoom out")
                                }.background(.ultraThinMaterial, in: Capsule())
                            }
                        }
                    }.padding(10)
                } else {
                    ProgressView("Entering tower")
                }
            }.frame(width: size.size.width, height: size.size.height).clipped()
        }
    }

    private func scaled(_ factor: CGFloat) -> Float { min(70, max(9, distance / Float(factor))) }

    private func controls(_ frame: TowerFrame) -> some View {
        HStack {
            Menu {
                if frame.onLift {
                    ForEach(0..<Int(frame.floors), id: \.self) { floor in
                        Button("Floor \(floor + 1)") { model.phone.sendLift(floor: UInt32(floor)) }
                    }
                } else {
                    Button("Call lift to floor \(frame.floor + 1)") { model.phone.sendLift(floor: frame.floor) }
                }
            } label: {
                Label(frame.moving ? "Lift → \(frame.destination + 1)" : "Floor \(frame.floor + 1)", systemImage: "arrow.up.arrow.down")
            }
            Spacer()
            Menu {
                ForEach(frame.labels.filter { !$0.channel.isEmpty }, id: \.self) { room in
                    Button("\(room.text) · \(host(room.server))") {
                        model.phone.walkToRoom(server: room.server, channel: room.channel)
                    }
                }
                Button("Stop walking") { model.phone.walkToRoom(server: "", channel: "") }
            } label: {
                Label("Walk to", systemImage: "figure.walk")
            }
        }
        .frame(minHeight: 44).padding(.horizontal, 14)
        .background(.ultraThinMaterial, in: Capsule()).disabled(frame.floors == 0)
    }

    private var stick: some View {
        let scale = 40 / max(40, hypot(push.width, push.height))
        return ZStack {
            Circle().fill(.ultraThinMaterial)
            Circle().stroke(Color.you.opacity(0.5))
            Image(systemName: "arrow.up.and.down.and.arrow.left.and.right").foregroundStyle(Color.muted)
            Circle().fill(Color.you.opacity(0.85)).frame(width: 32, height: 32)
                .offset(x: push.width * scale, y: push.height * scale)
        }
        .frame(width: 112, height: 112)
        .contentShape(Circle())
        .gesture(DragGesture(minimumDistance: 0).updating($push) { value, state, _ in state = value.translation })
        .accessibilityElement().accessibilityLabel("Walk")
        .accessibilityHint("Drag to walk. Drag past the circle to run, or choose Walk to.")
    }

    private var nearby: some View {
        HStack {
            TextField("Say something nearby", text: $draft)
                .focused($typing).submitLabel(.send).onSubmit(say)
            GlyphButton(.send, "Say nearby", .you, act: say)
                .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .padding(.leading, 14).background(Color.plate, in: .rect(cornerRadius: 12)).padding(10)
        .disabled(frame?.problem.isEmpty != true)
    }

    private func say() {
        guard frame?.problem.isEmpty == true else { return }
        model.phone.sayNearby(text: draft)
        draft = ""
        typing = false
    }
}

private extension TowerPoint {
    var vector: SIMD3<Float> { [x, y, z] }
}

private func color(_ rgb: UInt32) -> UIColor {
    UIColor(red: CGFloat(rgb >> 16 & 255) / 255, green: CGFloat(rgb >> 8 & 255) / 255,
            blue: CGFloat(rgb & 255) / 255, alpha: 1)
}

private struct TowerScene: UIViewRepresentable {
    let frame: TowerFrame

    func makeUIView(context: Context) -> SCNView {
        let view = SCNView()
        let scene = SCNScene()
        let camera = SCNNode()
        camera.camera = SCNCamera()
        camera.camera?.projectionDirection = .vertical
        camera.camera?.zFar = 500
        scene.rootNode.addChildNode(camera)
        view.scene = scene
        view.pointOfView = camera
        view.autoenablesDefaultLighting = true
        view.backgroundColor = UIColor(red: 0.04, green: 0.055, blue: 0.09, alpha: 1)
        view.antialiasingMode = .multisampling2X
        return view
    }

    func makeCoordinator() -> Nodes { Nodes() }

    @MainActor final class Nodes {
        var geometry: [SCNNode] = []
        var previous: [TowerPart] = []
    }

    func updateUIView(_ view: SCNView, context: Context) {
        guard let camera = view.pointOfView, let scene = view.scene else { return }
        camera.camera?.fieldOfView = CGFloat(frame.verticalFovDegrees)
        camera.simdPosition = frame.eye.vector
        camera.simdLook(at: frame.focus.vector)
        let nodes = context.coordinator
        while nodes.geometry.count > frame.parts.count { nodes.geometry.removeLast().removeFromParentNode() }
        for (index, part) in frame.parts.enumerated() {
            let old = index < nodes.previous.count ? nodes.previous[index] : nil
            if part == old { continue }
            if index == nodes.geometry.count {
                let node = SCNNode()
                scene.rootNode.addChildNode(node)
                nodes.geometry.append(node)
            }
            let node = nodes.geometry[index]
            if old?.shape != part.shape {
                switch part.shape {
                case .box: node.geometry = SCNBox(width: 1, height: 1, length: 1, chamferRadius: 0)
                case .cylinder: node.geometry = SCNCylinder(radius: 0.5, height: 1)
                case .sphere: node.geometry = SCNSphere(radius: 0.5)
                }
                node.geometry?.firstMaterial = SCNMaterial()
            }
            node.geometry?.firstMaterial?.diffuse.contents = color(part.rgb)
            node.simdPosition = part.center.vector
            node.simdScale = part.size.vector
        }
        nodes.previous = frame.parts
    }
}

private struct TowerLabels: View {
    @Environment(Model.self) private var model
    let frame: TowerFrame
    let size: CGSize
    let write: (String) -> Void

    var body: some View {
        let forward = simd_normalize(frame.focus.vector - frame.eye.vector)
        let right = simd_normalize(simd_cross(forward, SIMD3<Float>(0, 1, 0)))
        let up = simd_cross(right, forward)
        let focal = size.height / (2 * tan(CGFloat(frame.verticalFovDegrees) * .pi / 360))
        ZStack {
            ForEach(Array(frame.labels.enumerated()), id: \.offset) { _, label in
                let offset = label.at.vector - frame.eye.vector
                let depth = simd_dot(forward, offset)
                if depth > 0 {
                    let scale = focal / CGFloat(depth)
                    let x = size.width / 2 + scale * CGFloat(simd_dot(offset, right))
                    let y = size.height / 2 - scale * CGFloat(simd_dot(offset, up))
                    if x >= 0 && x <= size.width && y >= 0 && y <= size.height {
                        caption(label).position(x: x, y: y).zIndex(1 / Double(depth))
                    }
                }
            }
        }.frame(width: size.width, height: size.height)
    }

    @ViewBuilder private func caption(_ label: TowerLabel) -> some View {
        if let share = label.share, let picture = model.shares.pictures[share] {
            Image(decorative: picture, scale: 1).resizable().scaledToFit()
                .frame(width: 116, height: 66).background(Color.black).clipShape(.rect(cornerRadius: 6))
                .accessibilityElement().accessibilityLabel(label.text)
        } else if !label.channel.isEmpty {
            Button {
                model.phone.walkToRoom(server: label.server, channel: label.channel)
            } label: { tag(label).frame(minHeight: 44) }
                .accessibilityLabel("Walk to \(label.text)")
        } else if !label.user.isEmpty && model.screen.hasDirects && model.screen.book.people.contains(where: { $0.user == label.user }) {
            Button { write(label.user) } label: { tag(label).frame(minHeight: 44) }
                .accessibilityLabel("Write to \(label.text) in private")
        } else {
            tag(label).allowsHitTesting(false)
        }
    }

    private func tag(_ label: TowerLabel) -> some View {
        HStack(spacing: 4) {
            if label.speaking { Image(systemName: "waveform").accessibilityLabel("Speaking") }
            else if label.muted { Image(systemName: "mic.slash").accessibilityLabel("Muted") }
            else if label.audible { Image(systemName: "speaker.wave.1").accessibilityLabel("In earshot") }
            Text(label.text).lineLimit(2)
        }
        .font(.caption.weight(.semibold)).foregroundStyle(Color(uiColor: color(label.rgb)))
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, 7).padding(.vertical, 3).background(Color.black.opacity(0.8), in: .rect(cornerRadius: 7))
        .frame(maxWidth: 164)
    }
}
