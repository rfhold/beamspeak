import SwiftUI

/// Asks which server to connect to.
struct WelcomeView: View {
    @Environment(Model.self) private var model
    @State private var alias = ""
    @State private var server = ""

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Image("wordmark").resizable().scaledToFit().accessibilityLabel("BeamSpeak")
                    Text("Talk and write with everyone on a server.").foregroundStyle(Color.muted)
                    Field("Your name (optional)", text: $alias)
                    Field("Server address or invite link", text: $server) { connect(server) }.keyboardType(.URL)
                    Button("Connect") { connect(server) }.buttonStyle(MainButton(wide: true)).disabled(address.isEmpty)
                    VStack(alignment: .leading, spacing: 0) {
                        Text("By connecting you agree to the terms, which do not tolerate abuse.").font(.small)
                            .foregroundStyle(Color.muted)
                        RulesView()
                    }
                    if let trouble = model.screen.trouble { Text(trouble).foregroundStyle(Color.failed) }
                    if model.screen.recent.count > 1 { recent }
                }
                .frame(maxWidth: 420).padding(24).frame(maxWidth: .infinity)
            }
            .defaultScrollAnchor(.center).scrollDismissesKeyboard(.interactively)
        }
        .onAppear {
            alias = model.screen.alias
            server = model.screen.recent.first ?? ""
        }
    }

    private var address: String { server.trimmingCharacters(in: .whitespaces) }

    private var recent: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Recent servers").font(.small).foregroundStyle(Color.muted)
            ForEach(model.screen.recent, id: \.self) { url in
                Button { connect(url) } label: {
                    HStack(spacing: 12) {
                        Sign(.server).foregroundStyle(Color.muted)
                        Text(host(url)).lineLimit(1)
                        Spacer()
                    }
                    .frame(minHeight: 44).contentShape(.rect)
                }
                .buttonStyle(.plain)
            }
        }
    }

    private func connect(_ url: String) {
        let url = url.trimmingCharacters(in: .whitespaces)
        guard !url.isEmpty else { return }
        model.phone.connect(server: url, alias: alias.trimmingCharacters(in: .whitespaces))
    }
}
