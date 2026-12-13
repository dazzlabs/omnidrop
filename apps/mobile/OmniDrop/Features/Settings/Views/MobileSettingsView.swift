import SwiftUI

private struct PinConfigSheetTarget: Identifiable {
  let id: String
  let protocolKind: ProtocolKind
  let requirePin: Bool
  let pinConfigured: Bool
}

struct MobileSettingsView: View {
  @ObservedObject var store: MobileRuntimeStore

  @State private var displayNameDraft = ""
  @State private var relayEndpointDraft = ""
  @State private var isSavingName = false
  @State private var isSavingRelay = false
  @State private var pendingDisableProtocol: ProtocolKind?
  @State private var pinConfigTarget: PinConfigSheetTarget?

  var body: some View {
    NavigationStack {
      Form {
        identitySection
        protocolsSection
        receivePolicySection
        discoveryAndNetworkSection
        channelsCapabilitiesSection
      }
      .navigationTitle("设置")
      .onAppear {
        syncDraftFields()
      }
      .onChange(of: store.identity?.displayName) { _, newValue in
        if let newValue, displayNameDraft.isEmpty {
          displayNameDraft = newValue
        }
      }
      .onChange(of: store.settings?.relayEndpoint) { _, newValue in
        if let newValue, relayEndpointDraft.isEmpty {
          relayEndpointDraft = newValue
        }
      }
      .sheet(item: $pinConfigTarget) { target in
        PinPromptSheet(
          store: store,
          mode: .configureReceivePin(
            protocolKind: target.protocolKind,
            requirePin: target.requirePin,
            pinConfigured: target.pinConfigured
          )
        )
      }
      .alert("确认停用此互通协议？", isPresented: disableProtocolAlertBinding) {
        Button("取消", role: .cancel) {
          pendingDisableProtocol = nil
        }
        Button("停用并取消在途传输", role: .destructive) {
          if let proto = pendingDisableProtocol {
            pendingDisableProtocol = nil
            Task { _ = await store.setAdapterEnabled(protocolKind: proto, enabled: false) }
          }
        }
      } message: {
        if let proto = pendingDisableProtocol {
          let count = store.inFlightTransferCount(for: proto)
          Text("停用 \(proto.displayName) 将立即取消该协议当前进行中的 \(count) 项传输并清理未提交暂存文件，已完成文件与历史记录不受影响。")
        }
      }
    }
  }

  private var disableProtocolAlertBinding: Binding<Bool> {
    Binding(
      get: { pendingDisableProtocol != nil },
      set: { if !$0 { pendingDisableProtocol = nil } }
    )
  }

  private func syncDraftFields() {
    if let name = store.identity?.displayName {
      displayNameDraft = name
    }
    if let relay = store.settings?.relayEndpoint {
      relayEndpointDraft = relay
    }
  }

  // MARK: - 1. Identity

  private var identitySection: some View {
    Section("本机身份") {
      HStack {
        TextField("设备名称", text: $displayNameDraft)
          .autocorrectionDisabled(true)
        Button(isSavingName ? "保存中..." : "保存") {
          Task {
            isSavingName = true
            _ = await store.updateDisplayName(displayNameDraft)
            isSavingName = false
          }
        }
        .buttonStyle(.borderedProminent)
        .tint(MobileTheme.primary)
        .controlSize(.small)
        .disabled(
          isSavingName
            || displayNameDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || displayNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
              == store.identity?.displayName
        )
      }

      if let identity = store.identity {
        LabeledContent("设备类型", value: identity.deviceKind.displayName)

        VStack(alignment: .leading, spacing: 6) {
          HStack {
            Text("本机身份指纹")
              .font(.subheadline)
            Spacer()
            Button {
              PlatformClipboard.copy(identity.keyFingerprint)
              store.showToast(title: "已复制本机指纹")
            } label: {
              Label("复制", systemImage: "doc.on.doc")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.bordered)
            .controlSize(.mini)
          }
          Text(identity.keyFingerprint)
            .font(.caption.monospaced())
            .foregroundStyle(.secondary)
            .textSelection(.enabled)
        }
      }
    }
  }

  // MARK: - 2. Protocols & Interop

  private var protocolsSection: some View {
    Section {
      ForEach(orderedAdapters) { adapter in
        adapterRow(adapter)
      }
    } header: {
      Text("互通协议")
    } footer: {
      Text("OmniDrop 为核心协议并始终启用；第三方互通协议由本机硬件与系统权限动态评估，且入站传输一律需要手动确认。")
    }
  }

  private var orderedAdapters: [ProtocolAdapterStateDTO] {
    let order: [ProtocolKind] = [.omnidrop, .localsend, .quickShare, .airdrop]
    return store.adapters.sorted { lhs, rhs in
      let li = order.firstIndex(of: lhs.protocolKind) ?? 99
      let ri = order.firstIndex(of: rhs.protocolKind) ?? 99
      return li < ri
    }
  }

  @ViewBuilder
  private func adapterRow(_ adapter: ProtocolAdapterStateDTO) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(alignment: .center, spacing: 10) {
        Image(systemName: adapter.protocolKind.systemImage)
          .foregroundStyle(adapterStatusColor(adapter.status))
          .frame(width: 24)

        VStack(alignment: .leading, spacing: 2) {
          HStack(spacing: 6) {
            Text(adapter.protocolKind.displayName)
              .font(.headline)
            if adapter.protocolKind == .omnidrop {
              MobileBadge(text: "核心协议（始终启用）")
            }
          }
          Text(adapter.statusSummary)
            .font(.caption)
            .foregroundStyle(adapterStatusColor(adapter.status))
        }

        Spacer()

        // Core `omnidrop` protocol MUST NEVER render an off switch.
        if adapter.protocolKind != .omnidrop {
          Toggle(
            "",
            isOn: Binding(
              get: { adapter.enabled && adapter.status != .unsupported },
              set: { newValue in
                if !newValue && store.inFlightTransferCount(for: adapter.protocolKind) > 0 {
                  pendingDisableProtocol = adapter.protocolKind
                } else {
                  Task {
                    _ = await store.setAdapterEnabled(
                      protocolKind: adapter.protocolKind,
                      enabled: newValue
                    )
                  }
                }
              }
            )
          )
          .labelsHidden()
          .tint(MobileTheme.primary)
          .disabled(adapter.status == .unsupported)
        }
      }

      if let reasonHint = MobileErrorMapper.adapterReasonHint(code: adapter.statusReasonCode),
        adapter.status == .degraded || adapter.status == .unsupported
      {
        HStack {
          Text(reasonHint)
            .font(.caption)
            .foregroundStyle(.secondary)
          Spacer()
          if adapter.statusReasonCode == "ADAPTER_BLUETOOTH_REQUIRED"
            || adapter.statusReasonCode == "DISCOVERY_PERMISSION_DENIED"
          {
            Button("前往系统设置") {
              PlatformSystemActions.openSystemSettings()
            }
            .font(.caption.weight(.semibold))
            .foregroundStyle(MobileTheme.primaryDeep)
          }
        }
      }

      // Render PIN settings strictly when `capabilities.supportsPinVerification == true`.
      if adapter.capabilities.supportsPinVerification,
        let cfg = store.settings?.config(for: adapter.protocolKind)
      {
        Divider()
        HStack {
          VStack(alignment: .leading, spacing: 2) {
            Text("接收时需要 PIN 校验")
              .font(.subheadline)
            Text(
              cfg.requirePin
                ? "已开启 · PIN \(cfg.pinConfigured ? "已设置" : "未设置")"
                : "未开启 · PIN \(cfg.pinConfigured ? "已设置" : "未设置")"
            )
            .font(.caption)
            .foregroundStyle(.secondary)
          }
          Spacer()
          Button("配置 PIN") {
            pinConfigTarget = PinConfigSheetTarget(
              id: adapter.protocolKind.rawValue,
              protocolKind: adapter.protocolKind,
              requirePin: cfg.requirePin,
              pinConfigured: cfg.pinConfigured
            )
          }
          .buttonStyle(.bordered)
          .controlSize(.small)
          .tint(MobileTheme.primary)
          .disabled(!adapter.enabled || adapter.status == .unsupported)
        }
      }
    }
    .padding(.vertical, 4)
  }

  private func adapterStatusColor(_ status: AdapterStatus) -> Color {
    switch status {
    case .available: return MobileTheme.primary
    case .degraded: return MobileTheme.warning
    case .unsupported, .disabled: return MobileTheme.muted
    }
  }

  // MARK: - 3. Receive Policy & Conflict

  private var receivePolicySection: some View {
    Section {
      if let settings = store.settings {
        Picker(
          "入站接收策略",
          selection: Binding(
            get: { settings.autoAcceptPolicy },
            set: { newPolicy in
              Task {
                var params = SettingsUpdateParams()
                params.autoAcceptPolicy = newPolicy
                _ = await store.updateSettings(params)
              }
            }
          )
        ) {
          ForEach(AutoAcceptPolicy.allCases) { policy in
            Text(policy.displayName).tag(policy)
          }
        }

        Text(settings.autoAcceptPolicy.descriptionText)
          .font(.caption)
          .foregroundStyle(.secondary)

        if settings.autoAcceptPolicy == .trustedOnly {
          Picker(
            "自动接收单次大小上限",
            selection: Binding<UInt64>(
              get: { settings.maxAutoAcceptBytes ?? 0 },
              set: { newVal in
                Task {
                  var params = SettingsUpdateParams()
                  if newVal == 0 {
                    params.clearMaxAutoAcceptBytes = true
                  } else {
                    params.maxAutoAcceptBytes = newVal
                  }
                  _ = await store.updateSettings(params)
                }
              }
            )
          ) {
            Text("不限制").tag(UInt64(0))
            Text("10 MB").tag(UInt64(10 * 1024 * 1024))
            Text("50 MB").tag(UInt64(50 * 1024 * 1024))
            Text("200 MB").tag(UInt64(200 * 1024 * 1024))
            Text("1 GB").tag(UInt64(1024 * 1024 * 1024))
          }
        }

        Picker(
          "同名文件冲突策略",
          selection: Binding(
            get: { settings.conflictPolicy },
            set: { newPolicy in
              Task {
                var params = SettingsUpdateParams()
                params.conflictPolicy = newPolicy
                _ = await store.updateSettings(params)
              }
            }
          )
        ) {
          ForEach(ConflictPolicy.allCases) { policy in
            Text(policy.displayName).tag(policy)
          }
        }

        LabeledContent("默认保存位置", value: "文件 / OmniDrop")
      }
    } header: {
      Text("接收与存储")
    }
  }

  // MARK: - 4. Discovery & Network

  private var discoveryAndNetworkSection: some View {
    Section {
      if let settings = store.settings {
        Toggle(
          "允许附近设备发现本机",
          isOn: Binding(
            get: { settings.discoverable },
            set: { newVal in
              Task {
                var params = SettingsUpdateParams()
                params.discoverable = newVal
                _ = await store.updateSettings(params)
              }
            }
          )
        )
        .tint(MobileTheme.primary)

        Toggle(
          "允许开启免安装网页会话",
          isOn: Binding(
            get: { settings.allowWebSessions },
            set: { newVal in
              Task {
                var params = SettingsUpdateParams()
                params.allowWebSessions = newVal
                _ = await store.updateSettings(params)
              }
            }
          )
        )
        .tint(MobileTheme.primary)

        Toggle(
          "允许跨网端到端加密中继",
          isOn: Binding(
            get: { settings.allowEncryptedRelay },
            set: { newVal in
              Task {
                var params = SettingsUpdateParams()
                params.allowEncryptedRelay = newVal
                _ = await store.updateSettings(params)
              }
            }
          )
        )
        .tint(MobileTheme.primary)

        if settings.allowEncryptedRelay {
          HStack {
            TextField("中继服务器地址", text: $relayEndpointDraft)
              .textInputAutocapitalization(.never)
              .autocorrectionDisabled(true)
            Button(isSavingRelay ? "保存中" : "更新") {
              Task {
                isSavingRelay = true
                var params = SettingsUpdateParams()
                let trimmed = relayEndpointDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty {
                  params.relayEndpoint = trimmed
                  let ok = await store.updateSettings(params)
                  if ok { store.showToast(title: "中继地址已更新") }
                }
                isSavingRelay = false
              }
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .disabled(
              isSavingRelay
                || relayEndpointDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || relayEndpointDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                  == (settings.relayEndpoint ?? "")
            )
          }
        }

        Picker(
          "等待确认超时",
          selection: Binding(
            get: { settings.offerTimeoutSeconds },
            set: { newVal in
              Task {
                var params = SettingsUpdateParams()
                params.offerTimeoutSeconds = newVal
                _ = await store.updateSettings(params)
              }
            }
          )
        ) {
          Text("30 秒").tag(UInt32(30))
          Text("60 秒").tag(UInt32(60))
          Text("120 秒").tag(UInt32(120))
          Text("300 秒").tag(UInt32(300))
        }

        Picker(
          "历史记录保留上限",
          selection: Binding(
            get: { settings.keepHistoryLimit },
            set: { newVal in
              Task {
                var params = SettingsUpdateParams()
                params.keepHistoryLimit = newVal
                _ = await store.updateSettings(params)
              }
            }
          )
        ) {
          Text("50 条").tag(UInt32(50))
          Text("200 条").tag(UInt32(200))
          Text("500 条").tag(UInt32(500))
        }
      }
    } header: {
      Text("发现与网络")
    } footer: {
      Text("可见性总开关将同时控制 OmniDrop 与所有已启用的第三方互通协议。")
    }
  }

  // MARK: - 5. Channel Capabilities Summary

  private var channelsCapabilitiesSection: some View {
    Section("传输通道能力") {
      ForEach(store.channelCapabilities) { cap in
        HStack {
          Label(cap.channel.displayName, systemImage: cap.channel.systemImage)
            .font(.subheadline)
          Spacer()
          if cap.e2eEncrypted {
            MobileBadge(text: "端到端加密")
          }
        }
      }

      LabeledContent("运行时版本", value: MobileRuntimeClient.runtimeVersion())
    }
  }
}
