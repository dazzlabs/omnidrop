import SwiftUI

/// Variant D Emerald Teal Receive Hub (`接收`): local device hero with inline rename,
/// discoverable toggle, save directory & auto-accept policy strip, pending offers, and recent received items.
struct ReceiveHubView: View {
  @ObservedObject var store: RuntimeStore

  @State private var isEditingName: Bool = false
  @State private var draftName: String = ""

  private var recentReceived: [Transfer] {
    let incomingActive = store.activeTransfers.filter { $0.direction == .incoming }
    let incomingHistory = store.historyTransfers.filter { $0.direction == .incoming }
    return incomingActive + Array(incomingHistory.prefix(12))
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        receiveHeroCard
        policyStripCard

        if !store.incomingOffers.isEmpty {
          pendingOffersSection
        }

        recentReceivedSection
      }
      .padding(20)
      .frame(maxWidth: 870, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .background(DesignTokens.surfaceStage)
  }

  // MARK: - Hero Card

  private var receiveHeroCard: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack(alignment: .center, spacing: 14) {
        ZStack {
          Circle()
            .fill(DesignTokens.brandTint)
            .frame(width: 56, height: 56)
          Image(systemName: "antenna.radiowaves.left.and.right")
            .font(.system(size: 24, weight: .semibold))
            .foregroundColor(DesignTokens.brandPrimary)
        }

        VStack(alignment: .leading, spacing: 4) {
          HStack(spacing: 8) {
            if isEditingName {
              TextField("输入设备名称", text: $draftName)
                .textFieldStyle(.roundedBorder)
                .frame(maxWidth: 240)
                .onSubmit { saveDisplayName() }
              Button("保存") { saveDisplayName() }
                .buttonStyle(.borderedProminent)
                .tint(DesignTokens.brandPrimary)
                .controlSize(.small)
              Button("取消") { isEditingName = false }
                .controlSize(.small)
            } else {
              Text(store.identity?.displayName ?? "正在初始化...")
                .font(.title2.weight(.semibold))
                .foregroundColor(DesignTokens.inkPrimary)
              Button {
                draftName = store.identity?.displayName ?? ""
                isEditingName = true
              } label: {
                Image(systemName: "pencil")
                  .font(.caption)
                  .foregroundColor(DesignTokens.inkMuted)
              }
              .buttonStyle(.plain)
              .help("修改本机名称")
            }
          }

          HStack(spacing: 8) {
            let discoverable = store.settings?.discoverable ?? true
            let paused = store.settings?.autoAcceptPolicy == .neverReceive
            StatusPillView(
              text: paused
                ? "已暂停接收"
                : (discoverable ? "附近设备可见" : "已隐藏可见性"),
              color: paused
                ? DesignTokens.statusWarning
                : (discoverable ? DesignTokens.statusSuccess : DesignTokens.inkMuted)
            )
            Text("已启用 \(store.enabledAdaptersCount) 种协议")
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
          }
        }

        Spacer()

        if let settings = store.settings {
          Toggle(
            "允许附近发现",
            isOn: Binding(
              get: { settings.discoverable },
              set: { newValue in
                Task { await store.toggleDiscoverable(newValue) }
              }
            )
          )
          .toggleStyle(.switch)
          .tint(DesignTokens.brandPrimary)
        }
      }

      if !store.adapters.isEmpty {
        HStack(spacing: 8) {
          ForEach(store.adapters) { adapter in
            HStack(spacing: 4) {
              Circle()
                .fill(adapterDotColor(adapter))
                .frame(width: 6, height: 6)
              Text(adapter.`protocol`.displayName)
                .font(.caption2.weight(.medium))
                .foregroundColor(
                  adapter.enabled ? DesignTokens.inkPrimary : DesignTokens.inkMuted
                )
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
            .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 999))
          }
          Spacer()
          Button("协议设置") {
            store.navigateToSettings(section: "protocols")
          }
          .font(.caption)
          .buttonStyle(.link)
        }
      }
    }
    .padding(18)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }

  // MARK: - Save Folder & Policy Strip

  private var policyStripCard: some View {
    HStack(spacing: 16) {
      VStack(alignment: .leading, spacing: 4) {
        Text("默认接收文件夹")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        HStack(spacing: 6) {
          Image(systemName: "folder.fill")
            .foregroundColor(DesignTokens.brandPrimary)
            .font(.caption)
          Text(
            ((store.settings?.receiveDirectory ?? DesktopPlatformServices.defaultReceiveDirectory())
              as NSString).abbreviatingWithTildeInPath
          )
          .font(.subheadline.weight(.medium))
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(1)
          .truncationMode(.middle)
        }
      }

      Spacer()

      Button("更改目录") {
        if let picked = DesktopPlatformServices.pickReceiveDirectory(
          initialPath: store.settings?.receiveDirectory
        ) {
          var patch = SettingsUpdatePatch()
          patch.receiveDirectory = picked
          Task { _ = await store.updateSettings(patch) }
        }
      }
      .controlSize(.small)

      Divider()
        .frame(height: 28)

      VStack(alignment: .leading, spacing: 4) {
        Text("入站确认策略")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Picker(
          "",
          selection: Binding(
            get: { store.settings?.autoAcceptPolicy ?? .alwaysAsk },
            set: { policy in
              var patch = SettingsUpdatePatch()
              patch.autoAcceptPolicy = policy
              Task { _ = await store.updateSettings(patch) }
            }
          )
        ) {
          ForEach(AutoAcceptPolicy.allCases) { policy in
            Text(policy.shortLabel).tag(policy)
          }
        }
        .labelsHidden()
        .frame(width: 150)
      }
    }
    .padding(14)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }

  // MARK: - Pending Offers

  private var pendingOffersSection: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text("待确认接收 (\(store.incomingOffers.count))")
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Spacer()
      }

      ForEach(store.incomingOffers) { offer in
        HStack(spacing: 12) {
          Image(systemName: "tray.and.arrow.down.fill")
            .foregroundColor(DesignTokens.brandPrimary)
          VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
              Text(offer.resolvedPeerName)
                .font(.subheadline.weight(.semibold))
                .foregroundColor(DesignTokens.inkPrimary)
              ProtocolBadgeView(proto: offer.`protocol`, highlighted: offer.`protocol`.isNative)
            }
            Text(
              "共 \(offer.transfer.itemCount) 项 · \(OmniDropFormatter.bytes(offer.transfer.totalBytes))"
            )
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          }
          Spacer()
          Button("拒绝") {
            Task { await store.rejectOffer(offer) }
          }
          .controlSize(.small)
          if offer.resolvedVerificationCode == nil {
            Button("接收") {
              Task { await store.acceptOffer(offer) }
            }
            .buttonStyle(.borderedProminent)
            .tint(DesignTokens.brandPrimary)
            .controlSize(.small)
          } else {
            Text("请在右上角核验码卡片确认")
              .font(.caption2)
              .foregroundColor(DesignTokens.statusWarning)
          }
        }
        .padding(12)
        .background(DesignTokens.brandTint.opacity(0.65), in: RoundedRectangle(cornerRadius: 10))
      }
    }
  }

  // MARK: - Recent Received

  private var recentReceivedSection: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text("最近接收")
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Spacer()
        Button("查看全部记录") {
          store.selectedTab = .transfers
        }
        .font(.caption)
        .buttonStyle(.link)
      }

      if recentReceived.isEmpty {
        VStack(spacing: 8) {
          Image(systemName: "tray")
            .font(.system(size: 28))
            .foregroundColor(DesignTokens.inkMuted.opacity(0.6))
          Text("暂无接收记录")
            .font(.subheadline.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          Text("附近设备向本机发送文件、文件夹或文本时，会立即显示在这里。")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 36)
        .background(
          DesignTokens.surfacePaper,
          in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        )
        .overlay(
          RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
            .stroke(DesignTokens.borderSubtle, lineWidth: 1)
        )
      } else {
        VStack(spacing: 8) {
          ForEach(recentReceived) { transfer in
            TransferRowView(
              store: store,
              transfer: transfer,
              isSelected: store.selectedTransferId == transfer.transferId,
              onSelect: {
                store.selectedTransferId = transfer.transferId
                Task { await store.loadTransferDetail(transferId: transfer.transferId) }
              }
            )
          }
        }
      }
    }
  }

  private func saveDisplayName() {
    let trimmed = draftName.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    isEditingName = false
    Task { await store.updateDisplayName(trimmed) }
  }

  private func adapterDotColor(_ adapter: ProtocolAdapterState) -> Color {
    if !adapter.enabled || adapter.status == .disabled { return DesignTokens.inkMuted }
    switch adapter.status {
    case .available: return DesignTokens.statusSuccess
    case .degraded: return DesignTokens.statusWarning
    case .unsupported, .disabled: return DesignTokens.inkMuted
    }
  }
}
