import SwiftUI

@main
struct OmniDropApp: App {
  @StateObject private var store = MobileRuntimeStore()
  @Environment(\.scenePhase) private var scenePhase

  var body: some Scene {
    WindowGroup("OmniDrop") {
      MobileRootView(store: store)
        .tint(MobileTheme.primary)
        .task {
          await store.startIfNeeded()
        }
        .onChange(of: scenePhase) { _, newPhase in
          Task {
            await store.handleScenePhaseChange(newPhase)
          }
        }
    }
  }
}
