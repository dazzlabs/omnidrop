import SwiftUI

/// DazzDrop-only manual host:port endpoint probe modal for restricted LAN networks.
struct ManualProbeModalView: View {
  @ObservedObject var store: RuntimeStore
  @Environment(\.dismiss) private var dismiss

  @State private var hostInput: String = ""
  @State private var portInput: String = ""
  @State private var isProbing: Bool = false
  @State private var validationHint: String? = nil

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text("手动连接设备")
            .font(.title3.weight(.semibold))
            .foregroundColor(DesignTokens.inkPrimary)
          Text("仅适用于 DazzDrop 设备，适合局域网广播受限时直接探测")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        Spacer()
      }

      VStack(alignment: .leading, spacing: 10) {
        VStack(alignment: .leading, spacing: 4) {
          Text("主机地址或 IP")
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          TextField("例如：192.168.1.24 或 host:port", text: $hostInput)
            .textFieldStyle(.roundedBorder)
        }

        VStack(alignment: .leading, spacing: 4) {
          Text("端口号")
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          TextField("例如：53317", text: $portInput)
            .textFieldStyle(.roundedBorder)
        }
      }

      if let hint = validationHint {
        Text(hint)
          .font(.caption)
          .foregroundColor(DesignTokens.statusDanger)
      }

      HStack {
        Spacer()
        Button("取消") {
          store.showManualProbeModal = false
          dismiss()
        }
        Button(isProbing ? "探测中..." : "连接探测") {
          submitProbe()
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .disabled(isProbing || hostInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }
    .padding(22)
    .frame(width: DesignTokens.modalWidth)
  }

  private func submitProbe() {
    validationHint = nil
    var rawHost = hostInput.trimmingCharacters(in: .whitespacesAndNewlines)
    var rawPort = portInput.trimmingCharacters(in: .whitespacesAndNewlines)

    // Support pasting "host:port" directly into the host field.
    if rawPort.isEmpty, let colonIdx = rawHost.lastIndex(of: ":"), !rawHost.contains("]") {
      let hostPart = String(rawHost[..<colonIdx])
      let portPart = String(rawHost[rawHost.index(after: colonIdx)...])
      if UInt16(portPart) != nil {
        rawHost = hostPart
        rawPort = portPart
      }
    }

    guard !rawHost.isEmpty, let port = UInt16(rawPort), port > 0 else {
      validationHint = "请输入有效的主机地址与 1–65535 范围内的端口号。"
      return
    }

    isProbing = true
    Task {
      let result = await store.probeEndpoint(host: rawHost, port: port)
      isProbing = false
      if result != nil {
        store.showManualProbeModal = false
        dismiss()
      }
    }
  }
}
