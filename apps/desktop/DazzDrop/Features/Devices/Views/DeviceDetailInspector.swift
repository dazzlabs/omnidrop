import DazzUI
import SwiftUI

/// Right-hand 260px inspector for a selected `Device`: protocol selection, capability precheck,
/// quick send actions, and strict `dazzdrop`-only trust/pairing management.
struct DeviceDetailInspector: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme
  let device: Device

  @State private var chosenProtocol: ProtocolKind = .dazzdrop
  @State private var showBlockConfirm: Bool = false

  private var sendableProtocols: [ProtocolKind] {
    store.sendableProtocols(for: device)
  }

  private var trustRecord: TrustRecord? {
    store.trustRecords.first(where: { $0.deviceId == device.deviceId })
  }

  var body: some View {
    ScrollView {
      DesktopConcentricCard {
        VStack(alignment: .leading, spacing: 14) {
          headerSection
          Divider()
          protocolsSection
          if device.isOnline && !device.keyMismatch && device.trustLevel != .blocked {
            Divider()
            quickSendSection
          }
          Divider()
          trustSection
        }
        .padding(18)
      }
      .padding(.horizontal, DesktopLayout.horizontalInset)
      .padding(.top, 6)
      .padding(.bottom, 28)
      .frame(maxWidth: DesktopLayout.maxStageWidth, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .onAppear {
      chosenProtocol = device.preferredProtocol
    }
    .onChange(of: device.deviceId) { _ in
      chosenProtocol = device.preferredProtocol
    }
    .alert(LocaleKeys.device.block.title.tr(), isPresented: $showBlockConfirm) {
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
      Button(LocaleKeys.device.block.confirm.tr(), role: .destructive) {
        Task { await store.setTrustLevel(device: device, level: .blocked) }
      }
    } message: {
      Text(LocaleKeys.device.block.message.tr())
    }
  }

  private var headerSection: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack {
        Image(systemName: device.deviceKind.symbolName)
          .font(.title3)
          .foregroundColor(DesignTokens.brandPrimary)
        VStack(alignment: .leading, spacing: 2) {
          Text(device.displayName)
            .font(.headline)
            .foregroundColor(DesignTokens.inkPrimary)
            .lineLimit(2)
          Text(device.deviceKind.displayName)
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        Spacer()
        SwiftUI.Button {
          store.popRoute()
        } label: {
          Image(systemName: "xmark")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        .buttonStyle(.plain)
      }

      HStack(spacing: 6) {
        StatusPillView(
          text: device.isOnline ? LocaleKeys.common.online.tr() : LocaleKeys.common.offline.tr(),
          color: device.isOnline ? DesignTokens.statusSuccess : DesignTokens.inkMuted
        )
        if device.supportsDazzDrop {
          StatusPillView(
            text: device.trustLevel.displayName,
            color: device.trustLevel == .trusted
              ? DesignTokens.brandPrimary
              : (device.trustLevel == .blocked ? DesignTokens.statusDanger : DesignTokens.inkMuted)
          )
        }
      }
    }
  }

  private var protocolsSection: some View {
    VStack(alignment: .leading, spacing: 8) {
      Text(LocaleKeys.device.inspector.protocols.tr())
        .font(.caption.weight(.semibold))
        .foregroundColor(DesignTokens.inkMuted)

      if sendableProtocols.count > 1 && device.isOnline {
        Picker(LocaleKeys.device.inspector.sendProtocol.tr(), selection: $chosenProtocol) {
          ForEach(sendableProtocols, id: \.self) { proto in
            Text(
              proto.displayName
                + (proto == device.preferredProtocol
                  ? LocaleKeys.common.recommendedSuffix.tr() : "")
            )
            .tag(proto)
          }
        }
        .font(.caption)
      } else {
        HStack(spacing: 6) {
          ForEach(device.supportedProtocols, id: \.self) { proto in
            ProtocolBadgeView(proto: proto, highlighted: proto == device.preferredProtocol)
          }
        }
      }

      if !device.availableChannels.isEmpty {
        HStack(spacing: 6) {
          ForEach(device.availableChannels, id: \.self) { ch in
            Label(ch.displayName, systemImage: ch.symbolName)
              .font(.caption2)
              .foregroundColor(DesignTokens.inkMuted)
          }
        }
      }
    }
  }

  private var quickSendSection: some View {
    let dirCheck = store.precheckCapability(
      itemKinds: [.directory], proto: chosenProtocol, device: device)
    let textCheck = store.precheckCapability(
      itemKinds: [.text], proto: chosenProtocol, device: device)

    return VStack(alignment: .leading, spacing: 8) {
      Text(LocaleKeys.device.inspector.sendVia.tr(chosenProtocol.displayName))
        .font(.caption.weight(.semibold))
        .foregroundColor(DesignTokens.inkMuted)

      Button {
        let items = DesktopPlatformServices.pickFiles()
        if !items.isEmpty {
          Task { _ = await store.sendItems(items, toDevice: device, proto: chosenProtocol) }
        }
      } label: {
        Label(LocaleKeys.device.inspector.sendFiles.tr(), systemImage: "doc.fill")
          .frame(maxWidth: .infinity, alignment: .leading)
      }
      .buttonStyle(.borderedProminent)
      .tint(DesignTokens.brandPrimary)

      Button {
        let items = DesktopPlatformServices.pickFolders()
        if !items.isEmpty {
          Task { _ = await store.sendItems(items, toDevice: device, proto: chosenProtocol) }
        }
      } label: {
        Label(LocaleKeys.device.inspector.sendFolders.tr(), systemImage: "folder.fill")
          .frame(maxWidth: .infinity, alignment: .leading)
      }
      .disabled(!dirCheck.isAllowed)

      Button {
        Task { await store.triggerClipboardSnapshotSend(targetDevice: device) }
      } label: {
        Label(LocaleKeys.device.inspector.sendClipboard.tr(), systemImage: "doc.on.clipboard")
          .frame(maxWidth: .infinity, alignment: .leading)
      }

      if !dirCheck.isAllowed || !textCheck.isAllowed {
        Text(
          [
            dirCheck.isAllowed
              ? nil : LocaleKeys.device.inspector.noFolders.tr(chosenProtocol.displayName),
            textCheck.isAllowed
              ? nil : LocaleKeys.device.inspector.noText.tr(chosenProtocol.displayName),
          ]
          .compactMap { $0 }
          .joined(separator: " · ")
        )
        .font(.caption2)
        .foregroundColor(DesignTokens.statusWarning)
      }
    }
  }

  @ViewBuilder
  private var trustSection: some View {
    if device.isPureThirdParty || device.deviceKind == .webGuest {
      // Pure third-party devices and ephemeral web guests never expose pairing/trust controls.
      VStack(alignment: .leading, spacing: 6) {
        Text(LocaleKeys.device.inspector.securityTitle.tr())
          .font(.caption.weight(.semibold))
          .foregroundColor(DesignTokens.inkMuted)
        Text(LocaleKeys.device.inspector.thirdPartyNote.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
          .padding(10)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
      }
    } else {
      VStack(alignment: .leading, spacing: 8) {
        Text(LocaleKeys.device.inspector.dazzdropTrust.tr())
          .font(.caption.weight(.semibold))
          .foregroundColor(DesignTokens.inkMuted)

        if let fp = trustRecord?.keyFingerprint ?? device.keyFingerprint, !fp.isEmpty {
          VStack(alignment: .leading, spacing: 2) {
            Text(LocaleKeys.settings.identity.fingerprint.tr())
              .font(.caption2)
              .foregroundColor(DesignTokens.inkMuted)
            Text(fp)
              .font(.caption2.monospaced())
              .foregroundColor(DesignTokens.inkPrimary)
              .textSelection(.enabled)
          }
          .padding(8)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
        }

        if device.trustLevel == .untrusted && device.isOnline {
          Button(LocaleKeys.device.inspector.pairTrust.tr()) {
            Task { await store.joinPairing(peerDevice: device) }
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
          .frame(maxWidth: .infinity)
        }

        if device.trustLevel == .trusted {
          Button(LocaleKeys.device.inspector.untrust.tr()) {
            Task { await store.setTrustLevel(device: device, level: .untrusted) }
          }
          .frame(maxWidth: .infinity)
        }

        if device.trustLevel == .blocked {
          Button(LocaleKeys.device.inspector.unblock.tr()) {
            Task { await store.setTrustLevel(device: device, level: .untrusted) }
          }
          .frame(maxWidth: .infinity)
        } else {
          Button(LocaleKeys.device.inspector.block.tr(), role: .destructive) {
            showBlockConfirm = true
          }
          .frame(maxWidth: .infinity)
        }

        if trustRecord != nil {
          Button(LocaleKeys.device.inspector.removeTrust.tr(), role: .destructive) {
            Task { await store.removeTrust(deviceId: device.deviceId) }
          }
          .font(.caption)
          .buttonStyle(.link)
          .foregroundColor(DesignTokens.statusDanger)
        }
      }
    }
  }
}
