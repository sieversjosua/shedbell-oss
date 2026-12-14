import Foundation

/// Marketing captures of the demo, debug builds only (`-demoCapture YES`): no DEMO badges or demo
/// hints, the sign-in fields prefilled, a single request, and a notification permission prompt so
/// `simctl push` can ring the phone on video. Release builds ignore the flag.
enum DemoCapture {
    #if DEBUG
    static let enabled = UserDefaults.standard.bool(forKey: "demoCapture")
    /// `-demoCaptureAllRequests YES`: keep the code request too (App Store screenshots).
    static let keepsAllRequests = enabled && UserDefaults.standard.bool(forKey: "demoCaptureAllRequests")
    /// `-demoCaptureLandscape YES`: the demo window is a landscape 1120 × 700 browser window, the
    /// shape of a real Mac window, fitted to the phone's width (the website's hero video).
    static let landscape = enabled && UserDefaults.standard.bool(forKey: "demoCaptureLandscape")
    #else
    static let enabled = false
    static let keepsAllRequests = false
    static let landscape = false
    #endif
}
