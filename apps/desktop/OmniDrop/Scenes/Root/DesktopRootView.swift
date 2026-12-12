import SwiftUI

struct DesktopRootView: View {
  @State private var version = RuntimeClient.runtimeVersion()
  @State private var pingResult = RuntimeClient.ping()
  @State private var greeting = RuntimeClient.greet(name: "Desktop")

  var body: some View {
    VStack(spacing: 16) {
      Text("OmniDrop")
        .font(.largeTitle.weight(.semibold))

      Text(greeting)
        .font(.body)
        .foregroundStyle(.secondary)

      VStack(alignment: .leading, spacing: 6) {
        Text("Platform: \(Platform.current.displayName)")
        Text("Runtime Version: \(version)")
        Text("Ping: \(pingResult)")
      }
      .font(.callout.monospaced())
      .padding(14)
      .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 10))

      Button("Refresh") {
        version = RuntimeClient.runtimeVersion()
        pingResult = RuntimeClient.ping()
        greeting = RuntimeClient.greet(name: "Desktop")
      }
    }
    .padding(32)
    .frame(minWidth: 420, minHeight: 280)
  }
}
