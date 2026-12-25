import SwiftUI

@main
struct DazzDropApp: App {
  @StateObject private var appState = AppState.live()

  var body: some Scene {
    WindowGroup("DazzDrop") {
      MobileRootView()
        .environmentObject(appState)
    }
  }
}
