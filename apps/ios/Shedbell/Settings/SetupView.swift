import SwiftUI

/// First run: pair with a shed by scanning the code the Mac shows; typing the address is the fallback.
/// Without a Mac at hand, the demo shows the whole flow on a simulated shed.
struct SetupView: View {
    /// The shed's address, and the pairing code it came from (nil when typed).
    let onConnected: (String, PairingLink?) -> Void
    let onDemo: () -> Void

    @State private var scanning = false
    @State private var manual = false
    /// Set by the scanner; saved once its cover is gone so the switch to the inbox isn't abrupt.
    @State private var paired: ScannedShed?
    @State private var manualAfterScan = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 0) {
                    ShedMark(size: 76)
                        .padding(.top, 48)
                    Text("Connect your shed")
                        .font(.largeTitle.bold())
                        .multilineTextAlignment(.center)
                        .padding(.top, 24)
                    Text("Shedbell rings this iPhone when an agent on your Mac needs a hand, and lets you fix it from here.")
                        .font(.body)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.top, 10)
                        .padding(.horizontal, 8)

                    VStack(alignment: .leading, spacing: 18) {
                        SetupStep(number: 1, title: "Turn on Tailscale on this iPhone",
                                  detail: "Signed in with the same account as your Mac.")
                        SetupStep(number: 2, title: "Open Shedbell on your Mac",
                                  detail: "Choose Pair iPhone to show a code.")
                        SetupStep(number: 3, title: "Scan the code",
                                  detail: "Here, or with the Camera app.")
                    }
                    .padding(20)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color(.secondarySystemBackground),
                                in: RoundedRectangle(cornerRadius: 22, style: .continuous))
                    .padding(.top, 32)

                    Button(action: onDemo) {
                        HStack(spacing: 5) {
                            Text("No Mac at hand?")
                                .foregroundStyle(.secondary)
                            Text("Try the Demo")
                                .fontWeight(.semibold)
                                .foregroundStyle(.tint)
                        }
                        .font(.subheadline)
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .padding(.top, 14)
                    .accessibilityLabel("Try the Demo")
                    .accessibilityHint("Explore Shedbell with a simulated shed, without a Mac.")
                }
                .padding(.horizontal, 24)
                .padding(.bottom, 16)
                .frame(maxWidth: 520)
                .frame(maxWidth: .infinity)
            }
            .scrollBounceBehavior(.basedOnSize)
            .safeAreaInset(edge: .bottom, spacing: 0) { actions }
            .toolbar(.hidden, for: .navigationBar)
            .navigationDestination(isPresented: $manual) {
                ManualAddressView { host in onConnected(host, nil) }
            }
        }
        #if DEBUG
        // Simulator screenshots: `-openScanner YES` opens the scanner right away.
        .onAppear { if UserDefaults.standard.bool(forKey: "openScanner") { scanning = true } }
        #endif
        .fullScreenCover(isPresented: $scanning, onDismiss: scannerDismissed) {
            PairingScannerView(
                onPaired: { link, host in
                    paired = ScannedShed(link: link, host: host)
                    scanning = false
                },
                onManual: {
                    manualAfterScan = true
                    scanning = false
                })
        }
    }

    private var actions: some View {
        VStack(spacing: 6) {
            Button {
                scanning = true
            } label: {
                Label("Scan Pairing Code", systemImage: "qrcode.viewfinder")
                    .font(.body.weight(.semibold))
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .foregroundStyle(Color(.systemBackground)) // the tint is black/white, so the label flips with it
            .controlSize(.large)

            Button("Enter Address Manually") { manual = true }
                .font(.subheadline.weight(.medium))
                .frame(minHeight: 44)
        }
        .padding(.horizontal, 24)
        .padding(.top, 12)
        .padding(.bottom, 8)
        .frame(maxWidth: 520)
        .frame(maxWidth: .infinity)
        .background(Color(.systemBackground))
    }

    private func scannerDismissed() {
        if let paired {
            self.paired = nil
            onConnected(paired.host, paired.link)
        } else if manualAfterScan {
            manualAfterScan = false
            manual = true
        }
    }
}

struct ScannedShed: Equatable {
    let link: PairingLink
    let host: String
}

private struct SetupStep: View {
    let number: Int
    let title: String
    let detail: String

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 14) {
            Text("\(number)")
                .font(.subheadline.weight(.bold).monospacedDigit())
                .foregroundStyle(.tint)
                .frame(width: 28, height: 28)
                .background(Color.accentColor.opacity(0.14), in: Circle())
                .alignmentGuide(.firstTextBaseline) { $0[VerticalAlignment.center] + 5 }
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.body.weight(.semibold))
                Text(detail)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Step \(number): \(title). \(detail)")
    }
}

/// Fallback: type the shed's tailnet IP or MagicDNS name.
struct ManualAddressView: View {
    let onConnected: (String) -> Void

    @StateObject private var check = AddressCheck()
    @State private var address = ""
    @FocusState private var fieldFocused: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Text("Enter the Tailscale address of the Mac your agents run on. You'll find it in the Tailscale menu on the Mac.")
                    .font(.callout)
                    .foregroundStyle(.secondary)

                TextField("100.x.y.z or shed.tailnet.ts.net", text: $address)
                    .shedAddressInput()
                    .focused($fieldFocused)
                    .onSubmit(connect)
                    .padding(.horizontal, 16)
                    .frame(minHeight: 52)
                    .background(Color(.secondarySystemBackground),
                                in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .padding(.top, 20)
                    .onChange(of: address) { check.reset() }
                    .accessibilityLabel("Shed address")

                if let failure = check.failure {
                    Label(failure, systemImage: "exclamationmark.triangle.fill")
                        .font(.footnote)
                        .foregroundStyle(.red)
                        .padding(.top, 12)
                        .transition(.opacity)
                }
            }
            .padding(24)
            .animation(.easeInOut(duration: 0.2), value: check.failure)
        }
        .scrollBounceBehavior(.basedOnSize)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            Button(action: connect) {
                ZStack {
                    Text("Connect").fontWeight(.semibold).opacity(check.isChecking ? 0 : 1)
                    if check.isChecking { ProgressView() }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.borderedProminent)
            .foregroundStyle(Color(.systemBackground)) // the tint is black/white, so the label flips with it
            .controlSize(.large)
            .disabled(address.trimmingCharacters(in: .whitespaces).isEmpty || check.isChecking)
            .padding(.horizontal, 24)
            .padding(.vertical, 12)
            .background(.bar)
        }
        .navigationTitle("Enter Address")
        .navigationBarTitleDisplayMode(.inline)
        .sensoryFeedback(.error, trigger: check.failure) { _, failure in failure != nil }
        .onAppear { fieldFocused = true }
    }

    private func connect() {
        guard !check.isChecking else { return }
        Task {
            if let host = await check.verify(address) { onConnected(host) }
        }
    }
}

extension View {
    /// Traits for typing an IP or hostname.
    func shedAddressInput() -> some View {
        self
            .keyboardType(.URL)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .textContentType(.URL)
            .submitLabel(.go)
    }
}
