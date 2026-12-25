import SwiftUI

@main
struct OmniDropApp: App {
  @StateObject private var appState = AppState.live()

  var body: some Scene {
    WindowGroup("OmniDrop") {
      MobileRootView()
        .environmentObject(appState)
    }
  }
}
