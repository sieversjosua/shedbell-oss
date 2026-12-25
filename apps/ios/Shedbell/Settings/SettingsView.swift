import SwiftUI

struct SettingsView: View {
    @EnvironmentObject private var push: PushRegistrar
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var store: ShedStore
    @EnvironmentObject private var inbox: InboxModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    @StateObject private var check = AddressCheck()
    @State private var draft = ""
    @State private var saved = false
    @State private var scanning = false

    var body: some View {
        NavigationStack {
            Form {
                if model.demo != nil { demoSection }

                Section {
                    ForEach(store.sheds) { shed in
                        ShedRow(shed: shed, reachability: model.demo == nil ? inbox.reachability[shed.host] : nil)
                    }
                    .onDelete { offsets in
                        for host in offsets.map({ store.sheds[$0].host }) { model.unpair(host: host) }
                    }
                    Button {
                        scanning = true
                    } label: {
                        Label(store.sheds.isEmpty ? "Scan Pairing Code" : "Pair Another Shed", systemImage: "qrcode.viewfinder")
                    }
                } header: {
                    Text(store.sheds.count > 1 ? "Sheds" : "Shed")
                } footer: {
                    Text(store.sheds.isEmpty
                         ? "Scan the code from Shedbell on your Mac."
                         : "Scan the code from Shedbell on another Mac to add it. Swipe a shed to remove it.")
                }

                Section {
                    TextField("100.x.y.z or shed.tailnet.ts.net", text: $draft)
                        .shedAddressInput()
                        .onSubmit(save)
                        .onChange(of: draft) {
                            check.reset()
                            if ShedAddress.normalize(draft) != savedHost { saved = false }
                        }
                    Button(action: save) {
                        HStack {
                            Label(saved ? "Added" : "Add Shed", systemImage: "plus.circle")
                            Spacer()
                            if check.isChecking {
                                ProgressView()
                            } else if saved {
                                Image(systemName: "checkmark").foregroundStyle(.green)
                            }
                        }
                    }
                    .disabled(!canSave)
                } header: {
                    Text("Add by Address")
                } footer: {
                    if let failure = check.failure {
                        Text(failure).foregroundStyle(.red)
                    } else {
                        Text("A shed's Tailscale IP or MagicDNS name.")
                    }
                }

                Section {
                    LabeledContent {
                        Text(permissionLabel)
                    } label: {
                        Label("Permission", systemImage: push.authorization == .denied ? "bell.slash" : "bell.badge")
                    }
                    LabeledContent {
                        Text(registrationLabel)
                    } label: {
                        Label("Shed Registration", systemImage: "antenna.radiowaves.left.and.right")
                    }
                    if push.authorization == .denied {
                        Button {
                            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                        } label: {
                            Label("Open iOS Settings", systemImage: "arrow.up.forward.app")
                        }
                    }
                } header: {
                    Text("Notifications")
                } footer: {
                    if let failures = registrationFailures {
                        Text(failures)
                    }
                }

                PasskeySection()

                if model.demo == nil { demoSection }

                Section {
                    LabeledContent {
                        Text(Self.version)
                    } label: {
                        Label("Version", systemImage: "info.circle")
                    }
                }
            }
            .navigationTitle("Settings")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .fullScreenCover(isPresented: $scanning) {
                PairingScannerView { link, host in
                    model.pair(host: host, link: link)
                    scanning = false
                }
            }
            .task { await push.refreshAuthorization() }
        }
    }

    /// On top while the demo runs, at the bottom otherwise.
    private var demoSection: some View {
        Section {
            if model.demo != nil {
                Button {
                    model.enterDemo()
                    dismiss()
                } label: {
                    Label("Restart Demo", systemImage: "arrow.counterclockwise")
                }
                Button(role: .destructive) {
                    model.leaveDemo()
                    dismiss()
                } label: {
                    Label("Leave Demo", systemImage: "xmark.circle")
                }
            } else {
                Button {
                    model.enterDemo()
                    dismiss()
                } label: {
                    Label("Try the Demo", systemImage: "play.circle")
                }
            }
        } header: {
            HStack(spacing: 8) {
                Text("Demo")
                if model.demo != nil { DemoPill() }
            }
        } footer: {
            if model.demo != nil {
                Text("You're exploring a simulated shed. The requests and the Mac window run on this iPhone; nothing is sent anywhere.")
            } else {
                Text("Try Shedbell with a simulated shed and Mac window on this iPhone. Your paired sheds stay as they are.")
            }
        }
    }

    private var canSave: Bool {
        let host = ShedAddress.normalize(draft)
        return !host.isEmpty && host != savedHost && !check.isChecking
    }

    /// The address last added here.
    @State private var savedHost: String?

    private func save() {
        guard canSave else { return }
        Task {
            guard let host = await check.verify(draft) else { return }
            model.pair(host: host, link: nil)
            draft = host
            savedHost = host
            saved = true
        }
    }

    private var permissionLabel: String {
        switch push.authorization {
        case .authorized, .provisional, .ephemeral: "Allowed"
        case .denied: "Off"
        case .notDetermined: "Not asked yet"
        @unknown default: "Unknown"
        }
    }

    private var registrationLabel: String {
        switch push.registration {
        case .idle: "Waiting"
        case .registering: "Registering…"
        case .registered: "Registered"
        case .failed: "Failed"
        }
    }

    /// Which sheds couldn't be registered with, and why.
    private var registrationFailures: String? {
        let lines = store.sheds.compactMap { shed -> String? in
            guard case .failed(let reason) = push.registrations[shed.host] else { return nil }
            return store.sheds.count > 1 ? "\(shed.displayName): \(reason)" : reason
        }
        return lines.isEmpty ? nil : lines.joined(separator: "\n")
    }

    private static var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "?"
        let build = info?["CFBundleVersion"] as? String ?? "?"
        return "\(short) (\(build))"
    }
}

/// A paired shed: its name, address and Tailscale account, and whether it answers.
private struct ShedRow: View {
    let shed: PairedShed
    /// Nil while the demo runs (real sheds aren't polled then).
    let reachability: InboxModel.Reachability?

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            MachineGlyph(name: shed.displayName)
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(shed.displayName)
                        .font(.body)
                        .foregroundStyle(Color.primary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if let reachability { status(reachability) }
                }
                Group {
                    Text(shed.host)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    if let owner = shed.owner {
                        Label(owner, systemImage: "person.crop.circle")
                            .labelStyle(.compact)
                            .lineLimit(1)
                    }
                }
                .font(.footnote)
                .foregroundStyle(Color.secondary)
                if case .unreachable(let message) = reachability {
                    Text(message)
                        .font(.footnote)
                        .foregroundStyle(Color.orange)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 2)
                }
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }

    private func status(_ reachability: InboxModel.Reachability) -> some View {
        switch reachability {
        case .checking: StatusDot(label: "Checking", color: .gray)
        case .reachable: StatusDot(label: "Online", color: .green)
        case .unreachable: StatusDot(label: "Unreachable", color: .orange)
        }
    }
}
