import SwiftUI

/// Right-hand 260px inspector for a selected `Device`: protocol selection, capability precheck,
/// quick send actions, and strict `dazzdrop`-only trust/pairing management.
struct DeviceDetailInspector: View {
  @ObservedObject var store: RuntimeStore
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
      .padding(14)
    }
    .frame(width: DesignTokens.inspectorWidth)
    .background(DesignTokens.surfacePaper)
    .onAppear {
      chosenProtocol = device.preferredProtocol
    }
    .onChange(of: device.deviceId) { _ in
      chosenProtocol = device.preferredProtocol
    }
    .alert("屏蔽此设备？", isPresented: $showBlockConfirm) {
      Button("取消", role: .cancel) {}
      Button("屏蔽设备", role: .destructive) {
        Task { await store.setTrustLevel(device: device, level: .blocked) }
      }
    } message: {
      Text("屏蔽后将立即中止与该设备的进行中传输，并静默拦截后续连接请求。")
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
        Button {
          store.selectedDeviceId = nil
        } label: {
          Image(systemName: "xmark")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        .buttonStyle(.plain)
      }

      HStack(spacing: 6) {
        StatusPillView(
          text: device.isOnline ? "在线" : "离线",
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
      Text("支持的协议与通道")
        .font(.caption.weight(.semibold))
        .foregroundColor(DesignTokens.inkMuted)

      if sendableProtocols.count > 1 && device.isOnline {
        Picker("发送协议", selection: $chosenProtocol) {
          ForEach(sendableProtocols, id: \.self) { proto in
            Text(proto.displayName + (proto == device.preferredProtocol ? "（推荐）" : ""))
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
      Text("向此设备发送（\(chosenProtocol.displayName)）")
        .font(.caption.weight(.semibold))
        .foregroundColor(DesignTokens.inkMuted)

      Button {
        let items = DesktopPlatformServices.pickFiles()
        if !items.isEmpty {
          Task { _ = await store.sendItems(items, toDevice: device, proto: chosenProtocol) }
        }
      } label: {
        Label("发送文件...", systemImage: "doc.fill")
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
        Label("发送文件夹...", systemImage: "folder.fill")
          .frame(maxWidth: .infinity, alignment: .leading)
      }
      .disabled(!dirCheck.isAllowed)

      Button {
        Task { await store.triggerClipboardSnapshotSend(targetDevice: device) }
      } label: {
        Label("发送剪贴板快照", systemImage: "doc.on.clipboard")
          .frame(maxWidth: .infinity, alignment: .leading)
      }

      if !dirCheck.isAllowed || !textCheck.isAllowed {
        Text(
          [
            dirCheck.isAllowed ? nil : "\(chosenProtocol.displayName) 不支持发送文件夹",
            textCheck.isAllowed ? nil : "\(chosenProtocol.displayName) 不支持发送纯文本",
          ]
          .compactMap { $0 }
          .joined(separator: "；")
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
        Text("安全与信任")
          .font(.caption.weight(.semibold))
          .foregroundColor(DesignTokens.inkMuted)
        Text("该设备仅通过第三方协议发现，每次接收均需手动确认，不支持长期信任配对。")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
          .padding(10)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
      }
    } else {
      VStack(alignment: .leading, spacing: 8) {
        Text("DazzDrop 身份与信任")
          .font(.caption.weight(.semibold))
          .foregroundColor(DesignTokens.inkMuted)

        if let fp = trustRecord?.keyFingerprint ?? device.keyFingerprint, !fp.isEmpty {
          VStack(alignment: .leading, spacing: 2) {
            Text("身份指纹")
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
          Button("配对信任") {
            Task { await store.joinPairing(peerDevice: device) }
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
          .frame(maxWidth: .infinity)
        }

        if device.trustLevel == .trusted {
          Button("取消信任") {
            Task { await store.setTrustLevel(device: device, level: .untrusted) }
          }
          .frame(maxWidth: .infinity)
        }

        if device.trustLevel == .blocked {
          Button("解除屏蔽") {
            Task { await store.setTrustLevel(device: device, level: .untrusted) }
          }
          .frame(maxWidth: .infinity)
        } else {
          Button("屏蔽此设备", role: .destructive) {
            showBlockConfirm = true
          }
          .frame(maxWidth: .infinity)
        }

        if trustRecord != nil {
          Button("移除信任记录", role: .destructive) {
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
