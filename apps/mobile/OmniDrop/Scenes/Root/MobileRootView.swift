import SwiftUI

struct MobileRootView: View {
  private let version = MobileRuntimeClient.runtimeVersion()
  private let pingResult = MobileRuntimeClient.ping()
  private let greeting = MobileRuntimeClient.greet(name: "Mobile")

  var body: some View {
    VStack(spacing: 16) {
      Spacer()

      Text("OmniDrop")
        .font(.largeTitle)
        .fontWeight(.bold)

      Text(greeting)
        .font(.body)
        .multilineTextAlignment(.center)
        .foregroundStyle(.secondary)

      VStack(alignment: .leading, spacing: 8) {
        HStack {
          Text("Platform")
            .foregroundStyle(.secondary)
          Spacer()
          Text(MobilePlatform.current.displayName)
            .fontWeight(.medium)
        }
        HStack {
          Text("Runtime Version")
            .foregroundStyle(.secondary)
          Spacer()
          Text(version)
            .fontWeight(.medium)
        }
        HStack {
          Text("Ping")
            .foregroundStyle(.secondary)
          Spacer()
          Text(pingResult)
            .fontWeight(.medium)
        }
      }
      .padding(16)
      .frame(maxWidth: 320)
      .background(Color.gray.opacity(0.12), in: RoundedRectangle(cornerRadius: 12))

      Spacer()
    }
    .padding(24)
  }
}
