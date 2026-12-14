import SwiftUI

struct RootView: View {
    @EnvironmentObject private var push: PushRegistrar
    @EnvironmentObject private var model: AppModel
    @EnvironmentObject private var store: ShedStore

    var body: some View {
        Group {
            if let demo = model.demo {
                InboxView(sheds: [demo])
                    .transition(.opacity)
            } else if store.sheds.isEmpty {
                SetupView(onConnected: { model.pair(host: $0, link: $1) }, onDemo: { model.enterDemo() })
                    .transition(.opacity)
            } else {
                InboxView(sheds: model.sheds)
                    .transition(.opacity)
            }
        }
        .animation(.easeInOut(duration: 0.25), value: store.sheds.isEmpty)
        .animation(.easeInOut(duration: 0.25), value: model.demo != nil)
        .sheet(item: $model.incomingPairing) { incoming in
            PairingSheet(incoming: incoming) { link, host in
                model.pair(host: host, link: link)
                model.incomingPairing = nil
            }
        }
        // Register for pushes with every paired shed, and with each one paired later.
        .onChange(of: store.hosts) { push.shedsChanged(store.hosts) }
        .task(id: store.sheds.isEmpty) {
            push.shedsChanged(store.hosts)
            // Ask for notifications once there is a shed to register with.
            #if DEBUG
            if UserDefaults.standard.bool(forKey: "mockSession") || MockSheds.enabled { return } // screenshots: no prompt
            #endif
            if !store.sheds.isEmpty { await push.start() }
        }
    }
}
