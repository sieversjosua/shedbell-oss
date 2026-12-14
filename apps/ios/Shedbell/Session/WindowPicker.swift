import SwiftUI

/// Lets the user point the running session at another window on the shed, or the whole screen,
/// when the agent's hint picked the wrong one (e.g. a sign-in that opened in another browser).
struct WindowPicker: View {
    let load: () async throws -> [ShedWindow]
    let choose: (UInt32?) async -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var windows: [ShedWindow] = []
    @State private var error: String?
    @State private var loading = true

    var body: some View {
        NavigationStack {
            List {
                Section {
                    row(icon: "display", title: "Whole screen", subtitle: "Everything, including dialogs") {
                        await choose(nil)
                    }
                }
                Section("Windows") {
                    if loading {
                        ProgressView().frame(maxWidth: .infinity)
                    } else if let error {
                        Text(error).foregroundStyle(.secondary)
                    } else {
                        ForEach(windows) { window in
                            row(icon: "macwindow",
                                title: window.title.isEmpty ? window.app : window.title,
                                subtitle: window.title.isEmpty ? nil : window.app) {
                                await choose(window.id)
                            }
                        }
                    }
                }
            }
            .navigationTitle("Show")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
            .task {
                do { windows = try await load() } catch { self.error = error.localizedDescription }
                loading = false
            }
        }
        .presentationDetents([.medium, .large])
    }

    private func row(icon: String, title: String, subtitle: String?, action: @escaping () async -> Void) -> some View {
        Button {
            Task {
                await action()
                dismiss()
            }
        } label: {
            HStack(spacing: 12) {
                Image(systemName: icon).frame(width: 24).foregroundStyle(.secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).lineLimit(1)
                    if let subtitle {
                        Text(subtitle).font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
        }
        .foregroundStyle(.primary)
    }
}
