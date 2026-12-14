import SwiftUI

@main
struct ShedbellApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    var body: some Scene {
        WindowGroup {
            RootView()
                .onOpenURL { appDelegate.model.open(url: $0) }
                .environmentObject(appDelegate.model)
                .environmentObject(appDelegate.model.push)
                .environmentObject(appDelegate.model.inbox)
                .environmentObject(appDelegate.model.store)
        }
    }
}
