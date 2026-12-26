import LocalAuthentication
import SwiftUI

/// "Sign in to github.com?" or "Save a passkey for github.com?", then Face ID.
struct PasskeySheet: View {
    let prompt: PasskeyPrompt
    @State private var chosen: Passkey.ID?
    @State private var height: CGFloat = 320
    @Environment(\.dismiss) private var dismiss

    private var isNew: Bool { prompt.question?.kind == .make }
    private var passkey: Passkey? { prompt.choices.first { $0.id == chosen } ?? prompt.choices.first }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack(spacing: 10) {
                Image(systemName: "person.badge.key.fill")
                    .font(.subheadline)
                    .frame(width: 32, height: 32)
                    .background(Theme.soft, in: Circle())
                    .accessibilityHidden(true)
                Text("Passkey")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(Theme.muted)
                Spacer()
                Button { dismiss() } label: { Image(systemName: "xmark") }
                    .buttonStyle(RoundChromeButtonStyle())
                    .accessibilityLabel("Close")
            }

            Text(isNew ? "Save a passkey for \(prompt.question?.site ?? "")?" : "Sign in to \(prompt.question?.site ?? "")?")
                .font(.title3.weight(.semibold))
                .fixedSize(horizontal: false, vertical: true)

            accounts

            if let problem = prompt.problem {
                Label(problem, systemImage: "exclamationmark.circle")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
            } else if isNew {
                Text("It stays on this iPhone. Next time you can sign in from anywhere, without a QR code.")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
                    .fixedSize(horizontal: false, vertical: true)
            }

            Button {
                Task { await prompt.confirm(passkey) }
            } label: {
                if prompt.isWorking {
                    ProgressView().tint(.white)
                } else {
                    Label(isNew ? "Save with \(OwnerCheck.current.name)" : "Sign in with \(OwnerCheck.current.name)", systemImage: OwnerCheck.current.symbol)
                }
            }
            .buttonStyle(PrimaryButtonStyle())
            .disabled(prompt.isWorking)
        }
        .foregroundStyle(.black)
        .padding(.horizontal, 20)
        .padding(.top, 20)
        .padding(.bottom, 12)
        .onGeometryChange(for: CGFloat.self, of: { $0.size.height }) { height = $0 }
        .presentationDetents([.height(height)])
        .modifier(FinishSheet.PlainSheet())
        // Whose sign-in this is has to be readable over any window: more white in the glass.
        .presentationBackground { Rectangle().fill(.regularMaterial).overlay(Theme.card.opacity(0.75)) }
    }

    private var accounts: some View {
        VStack(spacing: 0) {
            if isNew {
                account(prompt.question?.user.map { $0.name.isEmpty ? $0.displayName : $0.name } ?? "", selected: false)
            }
            ForEach(prompt.choices) { choice in
                if prompt.choices.count == 1 {
                    account(choice.account, selected: false)
                } else {
                    let selected = choice.id == passkey?.id
                    Button { chosen = choice.id } label: { account(choice.account, selected: selected) }
                        .buttonStyle(.plain)
                        .accessibilityAddTraits(selected ? .isSelected : [])
                }
            }
        }
        .background(Theme.soft, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
    }

    private func account(_ name: String, selected: Bool) -> some View {
        HStack {
            Text(name)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer()
            if selected { Image(systemName: "checkmark").fontWeight(.semibold) }
        }
        .padding(.horizontal, 16)
        .frame(minHeight: 52)
        .contentShape(Rectangle())
    }
}

/// What this iPhone checks its owner with, for button labels.
enum OwnerCheck {
    static var biometrics: (name: String, symbol: String)? {
        let context = LAContext()
        guard context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil) else { return nil }
        return switch context.biometryType {
        case .touchID: ("Touch ID", "touchid")
        default: ("Face ID", "faceid")
        }
    }

    static let current = biometrics ?? (name: "Passcode", symbol: "lock.fill")
}

/// A passkey prompt Shedbell can't answer: says why, and the way out from afar comes first.
struct PasskeyDeadEnd: View {
    /// Nil: a Mac's QR code, which doesn't tell the site.
    let site: String?
    let shedName: String
    /// The QR code's link, which iOS can answer when this iPhone is near.
    let nearby: (() -> Void)?
    let otherWay: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text(site.map { "No passkey for \($0) in Shedbell" } ?? "This QR code only works nearby")
                    .font(.subheadline.weight(.semibold))
                Text("Other passkeys need this iPhone within Bluetooth range of \(shedName). From afar, sign in another way.")
                    .font(.footnote)
                    .foregroundStyle(Theme.muted)
            }
            .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Button("Another way", action: otherWay)
                    .buttonStyle(PrimaryButtonStyle(height: 44))
                if let nearby {
                    Button("I’m nearby", action: nearby)
                        .buttonStyle(SoftButtonStyle(height: 44))
                }
            }
        }
        .foregroundStyle(.black)
        .padding(16)
        .frame(maxWidth: 440)
        .background(Theme.card, in: RoundedRectangle(cornerRadius: 24, style: .continuous))
        .shadow(color: .black.opacity(0.16), radius: 16, y: 4)
        .padding(.horizontal, 12)
    }
}

/// Settings: the passkeys on this iPhone, to look at and to delete.
struct PasskeySection: View {
    private let store = PasskeyStore.shared

    var body: some View {
        if !store.passkeys.isEmpty {
            Section {
                ForEach(store.passkeys) { passkey in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(passkey.sudoHost.map { "sudo on \($0)" } ?? passkey.site)
                        Text(passkey.account)
                            .font(.footnote)
                            .foregroundStyle(Color.secondary)
                        if let fingerprint = passkey.sudoFingerprint {
                            Text(fingerprint)
                                .font(.caption.monospaced())
                                .textSelection(.enabled)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
                .onDelete { offsets in
                    offsets.map { store.passkeys[$0] }.forEach(store.remove)
                }
            } header: {
                Text("Passkeys")
            } footer: {
                Text("Only on this iPhone, not in iCloud or backups: keep another way to sign in. Swipe to delete one, and remove it on its website too.")
            }
        }
    }
}
