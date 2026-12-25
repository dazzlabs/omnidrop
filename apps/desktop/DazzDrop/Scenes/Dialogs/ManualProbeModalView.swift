import SwiftUI

/// DazzDrop-only manual host:port endpoint probe modal for restricted LAN networks.
struct ManualProbeModalView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.dismiss) private var dismiss

  @State private var hostInput: String = ""
  @State private var portInput: String = ""
  @State private var isProbing: Bool = false
  @State private var validationHint: String? = nil

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text(LocaleKeys.probe.title.tr())
            .font(.title3.weight(.semibold))
            .foregroundColor(DesignTokens.inkPrimary)
          Text(LocaleKeys.probe.subtitle.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        Spacer()
      }

      VStack(alignment: .leading, spacing: 10) {
        VStack(alignment: .leading, spacing: 4) {
          Text(LocaleKeys.probe.hostLabel.tr())
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          TextField(LocaleKeys.probe.hostPlaceholder.tr(), text: $hostInput)
            .textFieldStyle(.roundedBorder)
        }

        VStack(alignment: .leading, spacing: 4) {
          Text(LocaleKeys.probe.portLabel.tr())
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          TextField(LocaleKeys.probe.portPlaceholder.tr(), text: $portInput)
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
        Button(LocaleKeys.common.cancel.tr()) {
          store.showManualProbeModal = false
          dismiss()
        }
        Button(isProbing ? LocaleKeys.probe.probing.tr() : LocaleKeys.probe.connect.tr()) {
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
      validationHint = LocaleKeys.probe.invalidInput.tr()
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
