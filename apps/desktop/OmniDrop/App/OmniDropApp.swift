import SwiftUI

@main
struct OmniDropApp: App {
  var body: some Scene {
    WindowGroup("OmniDrop") {
      DesktopRootView()
    }
    .defaultSize(width: 720, height: 480)
  }
}
