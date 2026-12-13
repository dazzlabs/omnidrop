import SwiftUI

#if os(iOS) && canImport(UniformTypeIdentifiers)
  import UniformTypeIdentifiers
#endif

struct NearbySendView: View {
  @ObservedObject var store: MobileRuntimeStore

  @State private var showFileImporter = false
  @State private var showTextComposer = false
  @State private var composerText = ""
  @State private var showProbeSheet = false
  @State private var probeInput = ""
  @State private var isProbing = false
  @State private var showPairingSheet = false
  @State private var pairingInitialMode: PairingSheetMode = .join
  @State private var pairingChallengeFromCard: PairingChallengeDTO?
  @State private var showWebSessionSheet = false
  @State private var selectedTargetDevice: DeviceDTO?

  var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          if let topTransfer = store.activeTransfers.first(where: { $0.state.isInFlight }) {
            compactActiveTransferBar(topTransfer)
          }

          localStatusCard

          if let warning = store.discoveryWarningMessage {
            permissionWarningCard(message: warning)
          } else if !store.degradedAdapters.isEmpty {
            degradedAdaptersBanner
          }

          quickSendSection

          if !store.stagedItems.isEmpty {
            stagedItemsCard
          }

          nearbyDevicesSection
        }
        .padding(16)
      }
      .background(MobileTheme.pageBackground)
      .navigationTitle("附近与发送")
      .toolbar {
        ToolbarItemGroup(placement: .primaryAction) {
          Button {
            pairingInitialMode = .join
            pairingChallengeFromCard = nil
            showPairingSheet = true
          } label: {
            Image(systemName: "qrcode.viewfinder")
          }
          .accessibilityLabel("扫码配对")

          Button {
            showWebSessionSheet = true
          } label: {
            Image(systemName: "globe")
          }
          .accessibilityLabel("免安装网页会话")

          Button {
            showProbeSheet = true
          } label: {
            Image(systemName: "network")
          }
          .accessibilityLabel("手动连接地址")
        }
      }
      .refreshable {
        await store.refreshDiscovery()
      }
      .sheet(isPresented: $showTextComposer) {
        textComposerSheet
      }
      .sheet(isPresented: $showProbeSheet) {
        manualProbeSheet
      }
      .sheet(isPresented: $showPairingSheet) {
        PairingQRSheet(
          store: store,
          initialMode: pairingInitialMode,
          initialChallenge: pairingChallengeFromCard
        )
      }
      .sheet(isPresented: $showWebSessionSheet) {
        WebSessionSheet(store: store)
      }
      .sheet(item: $selectedTargetDevice) { device in
        TargetSendConfirmSheet(store: store, device: device)
      }
      #if os(iOS) && canImport(UniformTypeIdentifiers)
        .fileImporter(
          isPresented: $showFileImporter,
          allowedContentTypes: [.item],
          allowsMultipleSelection: true
        ) { result in
          switch result {
          case .success(let urls):
            store.stageImportedFiles(urls)
          case .failure:
            store.showToast(title: "未能导入所选文件")
          }
        }
      #endif
    }
  }

  // MARK: - Top Compact Active Transfer Bar

  private func compactActiveTransferBar(_ transfer: TransferDTO) -> some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 8) {
        Image(
          systemName: transfer.direction == .outgoing
            ? "arrow.up.circle.fill" : "arrow.down.circle.fill"
        )
        .foregroundStyle(MobileTheme.primary)

        VStack(alignment: .leading, spacing: 2) {
          Text(
            "\(transfer.direction.displayName) · \(transfer.peerDisplayName ?? "附近设备")"
          )
          .font(.subheadline.weight(.semibold))
          .lineLimit(1)

          HStack(spacing: 6) {
            if let proto = transfer.protocolKind {
              MobileBadge(text: proto.displayName)
            }
            Text(transfer.state.displayName)
              .font(.caption)
              .foregroundStyle(.secondary)
            if let speed = store.transferSpeeds[transfer.transferId], speed > 0 {
              Text(MobileFormatters.speed(speed))
                .font(.caption.monospacedDigit())
                .foregroundStyle(.secondary)
            }
          }
        }

        Spacer()

        Button("取消") {
          Task { await store.cancelTransfer(transferId: transfer.transferId) }
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
      }

      if transfer.state == .waitingAcceptance,
        let code = transfer.verificationCode,
        !code.isEmpty
      {
        HStack {
          Text("请与对方核对验证码")
            .font(.caption)
            .foregroundStyle(.secondary)
          Spacer()
          Text(code)
            .font(.system(size: 18, weight: .bold, design: .monospaced))
            .tracking(3)
            .foregroundStyle(MobileTheme.ink)
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(MobileTheme.tint, in: RoundedRectangle(cornerRadius: 8))
        }
      } else {
        ProgressView(value: transfer.progressFraction)
          .tint(MobileTheme.primary)
      }

      if transfer.state.requiresKeepAwake {
        HStack {
          Label("传输期间请保持应用在前台", systemImage: "sun.max")
            .font(.caption2)
            .foregroundStyle(.secondary)
          Spacer()
          Button("查看全部") {
            store.selectedTab = .activity
          }
          .font(.caption2.weight(.semibold))
          .foregroundStyle(MobileTheme.primaryDeep)
        }
      }
    }
    .padding(14)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
        .strokeBorder(MobileTheme.primary.opacity(0.3), lineWidth: 1)
    )
  }

  // MARK: - Local Device & Discoverability Card

  private var localStatusCard: some View {
    let discoverable = store.settings?.discoverable ?? true

    return HStack(spacing: 12) {
      VStack(alignment: .leading, spacing: 6) {
        HStack(spacing: 8) {
          Text(store.identity?.displayName ?? "本机设备")
            .font(.headline)
          Circle()
            .fill(discoverable ? MobileTheme.primary : MobileTheme.muted)
            .frame(width: 8, height: 8)
        }

        HStack(spacing: 8) {
          Button {
            Task {
              var params = SettingsUpdateParams()
              params.discoverable = !discoverable
              _ = await store.updateSettings(params)
            }
          } label: {
            MobileBadge(
              text: discoverable ? "附近设备可见" : "已隐藏可见性",
              systemImage: discoverable ? "eye.fill" : "eye.slash.fill",
              foreground: discoverable ? MobileTheme.primaryDeep : MobileTheme.muted,
              background: discoverable ? MobileTheme.tint : MobileTheme.softSurface
            )
          }
          .buttonStyle(.plain)

          Button {
            store.selectedTab = .settings
          } label: {
            MobileBadge(
              text: "已启用 \(store.enabledAdaptersCount) 项协议",
              systemImage: "slider.horizontal.3",
              foreground: MobileTheme.muted,
              background: MobileTheme.softSurface
            )
          }
          .buttonStyle(.plain)
        }
      }

      Spacer()

      Button {
        Task { await store.refreshDiscovery() }
      } label: {
        Image(systemName: "arrow.clockwise")
          .font(.body.weight(.semibold))
          .foregroundStyle(MobileTheme.primaryDeep)
          .frame(width: 36, height: 36)
          .background(MobileTheme.tint, in: Circle())
      }
      .accessibilityLabel("刷新附近设备")
    }
    .padding(14)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
  }

  private func permissionWarningCard(message: String) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      Label("局域网发现受限", systemImage: "wifi.exclamationmark")
        .font(.subheadline.weight(.semibold))
        .foregroundStyle(MobileTheme.warning)
      Text(message)
        .font(.caption)
        .foregroundStyle(.secondary)
      HStack(spacing: 12) {
        Button("前往系统设置开启") {
          PlatformSystemActions.openSystemSettings()
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(MobileTheme.primaryDeep)

        Button("改用扫码配对") {
          pairingInitialMode = .join
          showPairingSheet = true
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(MobileTheme.primaryDeep)
      }
    }
    .padding(12)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(
      MobileTheme.warningTint,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
    )
  }

  private var degradedAdaptersBanner: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack {
        Label("部分互通协议受限", systemImage: "exclamationmark.triangle.fill")
          .font(.caption.weight(.semibold))
          .foregroundStyle(MobileTheme.warning)
        Spacer()
        Button("查看设置") {
          store.selectedTab = .settings
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(MobileTheme.primaryDeep)
      }
      ForEach(store.degradedAdapters) { adapter in
        if let hint = MobileErrorMapper.adapterReasonHint(code: adapter.statusReasonCode) {
          Text("\(adapter.protocolKind.displayName)：\(hint)")
            .font(.caption2)
            .foregroundStyle(.secondary)
        }
      }
    }
    .padding(12)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(
      MobileTheme.warningTint,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
    )
  }

  // MARK: - Quick Send Picker Tiles

  private var quickSendSection: some View {
    VStack(alignment: .leading, spacing: 10) {
      Text("快速准备发送内容")
        .font(.subheadline.weight(.semibold))
        .foregroundStyle(.secondary)

      HStack(spacing: 10) {
        quickActionTile(title: "选择文件", systemImage: "doc.badge.plus") {
          showFileImporter = true
        }
        quickActionTile(title: "文本或链接", systemImage: "text.bubble") {
          composerText = ""
          showTextComposer = true
        }
        quickActionTile(title: "剪贴板快照", systemImage: "doc.on.clipboard") {
          // Explicit user-initiated one-shot clipboard snapshot only.
          let clip = PlatformClipboard.paste() ?? ""
          store.stageTextOrLink(clip, isClipboardSnapshot: true)
        }
      }
    }
  }

  private func quickActionTile(
    title: String,
    systemImage: String,
    action: @escaping () -> Void
  ) -> some View {
    Button(action: action) {
      VStack(spacing: 8) {
        Image(systemName: systemImage)
          .font(.title3.weight(.semibold))
          .foregroundStyle(MobileTheme.primary)
        Text(title)
          .font(.caption.weight(.semibold))
          .foregroundStyle(.primary)
          .lineLimit(1)
      }
      .frame(maxWidth: .infinity)
      .padding(.vertical, 14)
      .background(
        MobileTheme.cardBackground,
        in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
      )
    }
    .buttonStyle(.plain)
  }

  private var stagedItemsCard: some View {
    let totalBytes = store.stagedItems.reduce(UInt64(0)) { $0 + ($1.sizeBytes ?? 0) }

    return VStack(alignment: .leading, spacing: 10) {
      HStack {
        Label(
          "已选 \(store.stagedItems.count) 项 · \(MobileFormatters.byteCount(totalBytes))",
          systemImage: "tray.full.fill"
        )
        .font(.subheadline.weight(.semibold))
        .foregroundStyle(MobileTheme.primaryDeep)

        Spacer()

        Button("清空") {
          store.stagedItems.removeAll()
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(.secondary)
      }

      ForEach(store.stagedItems) { item in
        HStack(spacing: 8) {
          Image(systemName: item.kind.systemImage)
            .foregroundStyle(MobileTheme.primary)
            .frame(width: 20)
          Text(item.displayTitle)
            .font(.subheadline)
            .lineLimit(1)
          Spacer()
          if let size = item.sizeBytes {
            Text(MobileFormatters.byteCount(size))
              .font(.caption)
              .foregroundStyle(.secondary)
          }
          Button {
            store.removeStagedItem(id: item.id)
          } label: {
            Image(systemName: "xmark.circle.fill")
              .foregroundStyle(.secondary)
          }
          .buttonStyle(.plain)
        }
      }

      Text("点击下方任意附近设备即可选择协议并发起发送。")
        .font(.caption)
        .foregroundStyle(.secondary)
    }
    .padding(14)
    .background(
      MobileTheme.tint.opacity(0.65),
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
    )
  }

  // MARK: - Nearby Devices List

  private var nearbyDevicesSection: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text("附近设备")
          .font(.subheadline.weight(.semibold))
          .foregroundStyle(.secondary)
        Spacer()
        if !store.devices.isEmpty {
          Text("\(store.devices.count) 台在线")
            .font(.caption)
            .foregroundStyle(.secondary)
        }
      }

      if store.devices.isEmpty {
        VStack(spacing: 12) {
          Image(systemName: "dot.radiowaves.left.and.right")
            .font(.system(size: 36))
            .foregroundStyle(MobileTheme.primary)
          Text("正在搜索附近设备")
            .font(.headline)
          Text("请确保对方已打开 OmniDrop 或已开启互通协议，并处于同一局域网或近场范围内。")
            .font(.caption)
            .foregroundStyle(.secondary)
            .multilineTextAlignment(.center)

          HStack(spacing: 10) {
            Button {
              showProbeSheet = true
            } label: {
              Label("手动地址", systemImage: "network")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.bordered)

            Button {
              showWebSessionSheet = true
            } label: {
              Label("网页分享", systemImage: "globe")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(MobileTheme.primary)
          }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 28)
        .padding(.horizontal, 16)
        .background(
          MobileTheme.cardBackground,
          in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
        )
      } else {
        ForEach(store.devices) { device in
          MobileDeviceCard(
            device: device,
            adapterStates: store.adapters,
            onSelect: {
              selectedTargetDevice = device
            },
            onPair: device.supportsOmniDrop
              ? {
                Task {
                  if let challenge = await store.joinPairing(peerDeviceId: device.deviceId) {
                    pairingChallengeFromCard = challenge
                    showPairingSheet = true
                  }
                }
              } : nil
          )
        }
      }
    }
  }

  // MARK: - Auxiliary Sheets

  private var textComposerSheet: some View {
    NavigationStack {
      VStack(alignment: .leading, spacing: 12) {
        Text("输入纯文本或以 https:// 开头的链接")
          .font(.footnote)
          .foregroundStyle(.secondary)
        TextEditor(text: $composerText)
          .frame(minHeight: 160)
          .padding(8)
          .background(
            MobileTheme.cardBackground,
            in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
          )
        Spacer()
      }
      .padding(16)
      .background(MobileTheme.pageBackground)
      .navigationTitle("添加文本或链接")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("取消") { showTextComposer = false }
        }
        ToolbarItem(placement: .confirmationAction) {
          Button("添加") {
            store.stageTextOrLink(composerText, isClipboardSnapshot: false)
            showTextComposer = false
          }
          .disabled(composerText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
      }
    }
  }

  private var manualProbeSheet: some View {
    NavigationStack {
      Form {
        Section {
          TextField("例如：192.168.1.25:53317", text: $probeInput)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled(true)
        } header: {
          Text("设备地址（仅限 OmniDrop 协议）")
        } footer: {
          Text("当自动发现受限时，可直接输入局域网内对方设备的地址与端口进行探测和签名校验。")
        }

        Section {
          Button {
            Task {
              isProbing = true
              let found = await store.probeEndpoint(hostPort: probeInput)
              isProbing = false
              if found != nil {
                probeInput = ""
                showProbeSheet = false
              }
            }
          } label: {
            if isProbing {
              ProgressView()
                .frame(maxWidth: .infinity)
            } else {
              Text("探测并连接")
                .font(.headline)
                .frame(maxWidth: .infinity)
            }
          }
          .disabled(isProbing || probeInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
      }
      .navigationTitle("手动探测设备")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("取消") { showProbeSheet = false }
        }
      }
    }
  }
}

/// Target device confirmation sheet with explicit per-transfer protocol override & live capability precheck.
private struct TargetSendConfirmSheet: View {
  @ObservedObject var store: MobileRuntimeStore
  let device: DeviceDTO
  @Environment(\.dismiss) private var dismiss

  @State private var selectedProtocol: ProtocolKind
  @State private var inlineQuickText = ""
  @State private var isSending = false

  init(store: MobileRuntimeStore, device: DeviceDTO) {
    self.store = store
    self.device = device
    self._selectedProtocol = State(initialValue: device.preferredProtocol)
  }

  private var effectiveItems: [DraftItemInput] {
    if !store.stagedItems.isEmpty {
      return store.stagedItems
    }
    let trimmed = inlineQuickText.trimmingCharacters(in: .whitespacesAndNewlines)
    if trimmed.isEmpty { return [] }
    let isLink =
      URL(string: trimmed).flatMap { url in
        let scheme = url.scheme?.lowercased()
        return (scheme == "http" || scheme == "https") && url.host != nil
      } ?? false
    return [
      DraftItemInput(
        kind: isLink ? .link : .text,
        name: isLink ? trimmed : "快捷文本",
        inlineText: trimmed,
        mimeType: isLink ? "text/uri-list" : "text/plain",
        sizeBytes: UInt64(trimmed.utf8.count),
        isClipboardSnapshot: false
      )
    ]
  }

  private var precheck: SendPrecheckResult {
    store.precheckSend(items: effectiveItems, to: device, protocol: selectedProtocol)
  }

  var body: some View {
    NavigationStack {
      Form {
        Section("目标设备") {
          HStack(spacing: 12) {
            Image(systemName: device.deviceKind.systemImage)
              .font(.title3)
              .foregroundStyle(MobileTheme.primaryDeep)
            VStack(alignment: .leading, spacing: 2) {
              Text(device.displayName)
                .font(.headline)
              Text(device.deviceKind.displayName)
                .font(.caption)
                .foregroundStyle(.secondary)
            }
          }
        }

        Section {
          ForEach(device.orderedProtocols, id: \.self) { proto in
            let itemCheck = store.precheckSend(items: effectiveItems, to: device, protocol: proto)
            let adapter = store.adapterState(for: proto)
            let localDisabled =
              adapter != nil
              && (!adapter!.enabled || adapter!.status == .unsupported
                || !adapter!.directionSupport.canSend)

            Button {
              selectedProtocol = proto
            } label: {
              HStack {
                VStack(alignment: .leading, spacing: 3) {
                  HStack(spacing: 6) {
                    Text(proto.displayName)
                      .font(.subheadline.weight(.semibold))
                      .foregroundStyle(localDisabled ? .secondary : .primary)
                    if proto == device.preferredProtocol {
                      MobileBadge(text: "默认推荐")
                    }
                  }
                  if let adapter {
                    Text(adapter.statusSummary)
                      .font(.caption)
                      .foregroundStyle(.secondary)
                  }
                  if !effectiveItems.isEmpty && !itemCheck.isAllowed, let reason = itemCheck.reason
                  {
                    Text(reason)
                      .font(.caption2)
                      .foregroundStyle(MobileTheme.danger)
                  }
                }
                Spacer()
                if selectedProtocol == proto {
                  Image(systemName: "checkmark.circle.fill")
                    .foregroundStyle(MobileTheme.primary)
                }
              }
            }
            .disabled(localDisabled)
          }
        } header: {
          Text("本次传输协议")
        } footer: {
          Text("发送开始后协议将锁定，失败时不会静默切换至第三方协议。")
        }

        if store.stagedItems.isEmpty {
          Section("快速发送文本或链接") {
            TextField("输入文本或链接（或返回先选择文件）", text: $inlineQuickText)
          }
        } else {
          Section("待发内容（\(store.stagedItems.count) 项）") {
            ForEach(store.stagedItems) { item in
              HStack {
                Image(systemName: item.kind.systemImage)
                  .foregroundStyle(MobileTheme.primary)
                Text(item.displayTitle)
                  .lineLimit(1)
                Spacer()
                if let size = item.sizeBytes {
                  Text(MobileFormatters.byteCount(size))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
              }
            }
          }
        }

        if !effectiveItems.isEmpty && !precheck.isAllowed {
          Section {
            VStack(alignment: .leading, spacing: 8) {
              Label(precheck.reason ?? "当前协议不兼容所选内容", systemImage: "exclamationmark.triangle.fill")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(MobileTheme.danger)

              if let suggested = precheck.suggestedProtocol {
                Button("改用 \(suggested.displayName) 发送") {
                  selectedProtocol = suggested
                }
                .font(.footnote.weight(.semibold))
                .foregroundStyle(MobileTheme.primaryDeep)
              }
            }
          }
        }

        Section {
          Button {
            Task {
              isSending = true
              let ok = await store.sendItems(
                effectiveItems,
                to: device,
                protocol: selectedProtocol,
                clearStagedOnSuccess: !store.stagedItems.isEmpty
              )
              isSending = false
              if ok {
                dismiss()
              }
            }
          } label: {
            if isSending {
              ProgressView()
                .frame(maxWidth: .infinity)
            } else {
              Text("通过 \(selectedProtocol.displayName) 发送")
                .font(.headline)
                .frame(maxWidth: .infinity)
            }
          }
          .disabled(isSending || !precheck.isAllowed)
        }
      }
      .navigationTitle("确认发送")
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("取消") { dismiss() }
        }
      }
    }
  }
}
