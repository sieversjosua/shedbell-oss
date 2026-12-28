import SwiftUI

/// A broker request never opens a video session, keyboard, clipboard or delayed Done action.
struct ApprovalView: View {
    static func shows(_ requestID: String) -> Bool { requestID.hasPrefix("r_op") }

    let requestID: String
    let shed: any ShedService
    @EnvironmentObject private var model: AppModel
    @Environment(\.verticalSizeClass) private var verticalSizeClass
    @State private var request: LoginApproval?
    @State private var activity: OnePasswordActivity?
    @State private var attempt: UUID?
    /// Loads again when it changes.
    @State private var loads = 0
    @State private var message: String?
    @State private var busy = false
    @State private var ended = false
    @State private var demoChoice = false

    private var compact: Bool { verticalSizeClass == .compact }
    private var isDemo: Bool { shed is DemoShed }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: compact ? 12 : 20) {
                    if ended {
                        ContentUnavailableView("Request closed", systemImage: "clock",
                                               description: Text("Ask the agent to start a new sign-in."))
                    } else if let request {
                        if !compact {
                            Image(systemName: "person.badge.key.fill")
                                .font(.system(size: 44))
                                .foregroundStyle(.tint)
                                .accessibilityHidden(true)
                        }
                        VStack(spacing: 6) {
                            Text(isDemo ? "DEMO · No account connected" : shed.displayName)
                                .font(.subheadline).foregroundStyle(.secondary)
                            Text(request.site).font(.title.bold())
                            Text(request.reason).font(.body)
                        }
                        VStack(alignment: .leading, spacing: 16) {
                            Label("Shedbell fills once. The agent can use the signed-in account.", systemImage: "person.crop.circle")
                            Label("The 1Password grant lasts 30 days. The website sets the session length.", systemImage: "clock")
                        }
                        .font(.subheadline)
                        .foregroundStyle(.primary)
                        .padding().background(Color(.secondarySystemBackground), in: RoundedRectangle(cornerRadius: 18))
                        .multilineTextAlignment(.leading)
                        if !isDemo {
                            Text("Choose 1Password in the share sheet. If it’s missing, check More or update 1Password.")
                                .font(.footnote).foregroundStyle(.secondary)
                        }
                    } else if message == nil {
                        ProgressView("Loading sign-in…")
                    }
                    if let message {
                        Text(message).font(.callout).foregroundStyle(.secondary)
                    }
                }
                .multilineTextAlignment(.center)
                .padding(.horizontal, 24)
                .padding(.vertical, compact ? 8 : 24)
                .frame(maxWidth: 520)
            }
            .frame(maxWidth: .infinity)
            .navigationTitle("Sign in with 1Password")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close", systemImage: "xmark") { model.closeSession() }.disabled(busy)
                }
            }
            .bottomActions(fallback: .background) {
                VStack(spacing: 8) {
                    if ended {
                        Button("Back to Inbox") { model.closeSession() }
                    } else if let request {
                        Button { Task { await present(request) } } label: {
                            Label(isDemo ? "Try sample login" : "Continue with 1Password", systemImage: "key.fill")
                                .fontWeight(.semibold).frame(maxWidth: .infinity)
                        }
                        .prominentButton()
                        .foregroundStyle(Color(.systemBackground))
                        .controlSize(.large)
                        Button("Decline", role: .destructive) { finish(request, approved: false) }
                            .frame(minHeight: 44)
                    } else if message != nil {
                        Button("Try Again") { loads += 1 }
                    }
                }
                .padding(.horizontal, 22)
                .frame(maxWidth: 520)
                .frame(maxWidth: .infinity)
                .disabled(busy)
            }
        }
        .task(id: loads) { await load() }
        .sheet(item: $activity) { $0 }
        .alert("Demo only · No passwords are used", isPresented: $demoChoice) {
            if let request {
                Button("Use alex@example.com") { finish(request, approved: true) }
            }
            Button("Cancel", role: .cancel) {}
        }
        .onDisappear { attempt = nil }
    }

    private func load() async {
        message = nil
        do {
            if let client = shed as? ShedClient {
                request = try await ShedWatch().load(requestID, from: shed) { handle($0) } _: {
                    try await client.approval(id: requestID)
                }
                message = nil
            } else if isDemo, try await shed.request(id: requestID).status == .pending {
                request = LoginApproval(site: "example.com", reason: "View the sample order history.",
                                        accessRequestId: "demo", entryId: "demo", accessRequestReference: "")
            } else {
                ended = true
            }
        } catch is CancellationError {
        } catch { handle(error) }
    }

    private func present(_ request: LoginApproval) async {
        if isDemo { demoChoice = true; return }
        guard !busy, let client = shed as? ShedClient else { return }
        busy = true
        defer { busy = false }
        let token = UUID()
        attempt = token
        message = nil
        do {
            // A prompt may have timed out or been cancelled while this view was open.
            let live = try await client.approval(id: requestID)
            guard attempt == token else { return }
            guard live == request else { ended = true; return }
            activity = try OnePasswordActivity(request: request, item: request.extensionItem()) { outcome in
                guard attempt == token else { return }
                attempt = nil
                activity = nil
                switch outcome {
                case .confirmed: finish(request, approved: true)
                case .cancelled: break
                case .failed: message = "No matching approval received. You can try again or decline."
                }
            }
        } catch {
            attempt = nil
            handle(error)
        }
    }

    private func finish(_ request: LoginApproval, approved: Bool) {
        guard !busy else { return }
        busy = true
        attempt = nil
        Task {
            defer { busy = false }
            do {
                if !approved {
                    try await shed.decline(requestID: requestID, note: nil)
                } else if let client = shed as? ShedClient {
                    try await client.confirmApproval(id: requestID, accessRequestId: request.accessRequestId)
                } else if isDemo {
                    try await shed.resolve(requestID: requestID, note: nil, answer: nil)
                } else { throw ShedError.badResponse }
                guard model.activeSession?.id == requestID, model.activeSession?.shed?.id == shed.id else { return }
                model.closeSession(handled: RequestKey(shed: shed.id, request: requestID))
            } catch { handle(error) }
        }
    }

    private func handle(_ error: Error) {
        switch error {
        case ShedError.server(status: 410, message: _), ShedError.notFound:
            request = nil
            ended = true
            message = nil
        default:
            message = "Couldn’t confirm the request with your shed. Check your connection and try again."
        }
    }
}
