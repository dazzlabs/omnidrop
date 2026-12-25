import DazzUI
import SwiftUI

/// Comprehensive Desktop Settings view (`设置`) bound to `identity`, `settings`, and `adapters`.
struct SettingsView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject var themePrefs: DesktopThemePreferences = .shared

  @State private var displayNameInput: String = ""
  @State private var copiedFingerprint: Bool = false
  @State private var relayEndpointInput: String = ""
  @State private var maxAutoAcceptMBInput: String = ""
  @State private var offerTimeoutInput: String = ""
  @State private var keepHistoryLimitInput: String = ""
  @State private var adapterToDisable: ProtocolKind? = nil

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        appearanceSection
        identitySection
        protocolsSection
        receiveSection
        networkSection
        timeoutHistorySection
      }
      .padding(20)
      .frame(maxWidth: 820, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .background(DesignTokens.surfaceStage)
    .onAppear { syncFormFromStore() }
    .onChange(of: store.identity?.displayName) { _ in syncFormFromStore() }
    .onChange(of: store.settings?.updatedAt) { _ in syncFormFromStore() }
    .alert(
      "停用 \(adapterToDisable?.displayName ?? "") 协议？",
      isPresented: Binding(
        get: { adapterToDisable != nil },
        set: { if !$0 { adapterToDisable = nil } }
      )
    ) {
      Button("取消", role: .cancel) { adapterToDisable = nil }
      Button("确认停用", role: .destructive) {
        if let proto = adapterToDisable {
          Task { await store.setAdapterEnabled(proto, enabled: false) }
        }
        adapterToDisable = nil
      }
    } message: {
      Text("当前存在使用该协议的进行中传输，停用将立即取消这些传输。")
    }
  }

  // MARK: - 0. DazzUI Appearance & Theme

  private var appearanceSection: some View {
    settingsCard(title: "外观与主题 (DazzUI)", subtitle: "切换 DazzUI 六套手绘主题与明暗外观模式") {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          Text("主题族")
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          Picker("主题族", selection: $themePrefs.family) {
            ForEach(DazzDropThemeFamily.allCases) { family in
              Text(family.displayName).tag(family)
            }
          }
          .labelsHidden()
          .frame(width: 160)
          DazzUI.Badge(size: .small, variant: .tinted, tint: .primary) {
            Text(themePrefs.family.displayName)
          }
        }

        HStack(spacing: 10) {
          Text("外观模式")
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          Picker("外观模式", selection: $themePrefs.mode) {
            Text("跟随系统").tag(AppearanceMode.system)
            Text("浅色").tag(AppearanceMode.light)
            Text("深色").tag(AppearanceMode.dark)
          }
          .pickerStyle(.segmented)
          .labelsHidden()
          .frame(width: 240)
        }
      }
    }
  }

  // MARK: - 1. Local Identity

  private var identitySection: some View {
    settingsCard(title: "本机身份", subtitle: "设备名称将同步显示在所有已启用协议的发现广播中") {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          Text("设备名称")
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          TextField("输入设备名称", text: $displayNameInput)
            .textFieldStyle(.roundedBorder)
            .frame(maxWidth: 280)
          Button("保存名称") {
            let trimmed = displayNameInput.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !trimmed.isEmpty else { return }
            Task { await store.updateDisplayName(trimmed) }
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
          .controlSize(.small)
          .disabled(
            displayNameInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
              || displayNameInput.trimmingCharacters(in: .whitespacesAndNewlines)
                == store.identity?.displayName
          )
        }

        HStack(alignment: .center, spacing: 10) {
          Text("身份指纹")
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          Text(store.identity?.keyFingerprint ?? "正在加载...")
            .font(.caption.monospaced())
            .foregroundColor(DesignTokens.inkMuted)
            .textSelection(.enabled)
            .lineLimit(1)
            .truncationMode(.middle)
          Spacer()
          Button(copiedFingerprint ? "已复制" : "复制指纹") {
            if let fp = store.identity?.keyFingerprint {
              DesktopPlatformServices.copyToClipboard(fp)
              copiedFingerprint = true
              DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                copiedFingerprint = false
              }
            }
          }
          .controlSize(.small)
        }
      }
    }
  }

  // MARK: - 2. Protocols & Interop

  private var protocolsSection: some View {
    settingsCard(
      title: "协议与互通",
      subtitle: "按本机硬件与系统权限动态呈现协议能力；第三方协议每次接收均强制手动确认"
    ) {
      VStack(spacing: 12) {
        ForEach(store.adapters) { adapter in
          protocolRow(adapter)
          if adapter.id != store.adapters.last?.id {
            Divider()
          }
        }
      }
    }
  }

  private func protocolRow(_ adapter: ProtocolAdapterState) -> some View {
    let config = store.settings?.protocolConfigs.first(where: {
      $0.`protocol` == adapter.`protocol`
    })
    let reason = RuntimeErrorMapper.adapterReasonDescription(
      adapter.statusReasonCode,
      status: adapter.status
    )

    return VStack(alignment: .leading, spacing: 8) {
      HStack(alignment: .center, spacing: 10) {
        VStack(alignment: .leading, spacing: 3) {
          HStack(spacing: 8) {
            Text(adapter.`protocol`.displayName)
              .font(.subheadline.weight(.semibold))
              .foregroundColor(DesignTokens.inkPrimary)
            StatusPillView(
              text: adapter.status.displayName,
              color: adapterStatusColor(adapter.status)
            )
            Text(adapter.directionSupport.displayName)
              .font(.caption2)
              .padding(.horizontal, 7)
              .padding(.vertical, 2)
              .foregroundColor(DesignTokens.inkMuted)
              .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 999))
          }
          Text(adapter.`protocol`.shortDescription)
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }

        Spacer()

        if adapter.`protocol`.isNative {
          Text("核心协议（始终开启）")
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.brandAccent)
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 999))
        } else {
          Toggle(
            "",
            isOn: Binding(
              get: { adapter.enabled && adapter.status != .unsupported },
              set: { nextEnabled in
                if !nextEnabled && store.hasInFlightTransfers(for: adapter.`protocol`) {
                  adapterToDisable = adapter.`protocol`
                } else {
                  Task { await store.setAdapterEnabled(adapter.`protocol`, enabled: nextEnabled) }
                }
              }
            )
          )
          .labelsHidden()
          .toggleStyle(.switch)
          .tint(DesignTokens.brandPrimary)
          .disabled(adapter.status == .unsupported)
        }
      }

      if let reason, adapter.status != .available {
        HStack(spacing: 8) {
          Image(
            systemName: adapter.status == .degraded
              ? "exclamationmark.triangle.fill" : "info.circle"
          )
          .font(.caption)
          .foregroundColor(
            adapter.status == .degraded ? DesignTokens.statusWarning : DesignTokens.inkMuted
          )
          Text(reason)
            .font(.caption)
            .foregroundColor(DesignTokens.inkPrimary)
          Spacer()
          if adapter.statusReasonCode == "ADAPTER_BLUETOOTH_REQUIRED"
            || adapter.statusReasonCode == "DISCOVERY_PERMISSION_DENIED"
            || adapter.statusReasonCode == "ADAPTER_WIFI_DIRECT_UNAVAILABLE"
          {
            Button("前往系统设置") {
              DesktopPlatformServices.openSystemSettings()
            }
            .font(.caption)
            .buttonStyle(.link)
          }
        }
        .padding(8)
        .background(
          adapter.status == .degraded ? DesignTokens.statusWarningTint : DesignTokens.surfaceSoft,
          in: RoundedRectangle(cornerRadius: 8)
        )
      }

      // Conditional PIN protection strictly when `capabilities.supports_pin_verification == true`
      if adapter.capabilities.supportsPinVerification, adapter.enabled,
        adapter.status != .unsupported
      {
        HStack(spacing: 10) {
          Toggle(
            "接收时要求发送方输入 PIN 码",
            isOn: Binding(
              get: { config?.requirePin ?? false },
              set: { enablePin in
                if enablePin {
                  if config?.pinConfigured == true {
                    Task {
                      _ = await store.configureProtocolPin(
                        proto: adapter.`protocol`,
                        requirePin: true,
                        newPin: nil
                      )
                    }
                  } else {
                    store.pinPromptContext = PinPromptContext(
                      mode: .configureReceivePin(proto: adapter.`protocol`),
                      peerDisplayName: nil,
                      errorHint: nil
                    )
                  }
                } else {
                  Task {
                    _ = await store.configureProtocolPin(
                      proto: adapter.`protocol`,
                      requirePin: false,
                      newPin: nil
                    )
                  }
                }
              }
            )
          )
          .font(.caption)

          Spacer()

          Text(config?.pinConfigured == true ? "已设置 PIN 码" : "尚未设置 PIN 码")
            .font(.caption2)
            .foregroundColor(
              config?.pinConfigured == true ? DesignTokens.brandAccent : DesignTokens.inkMuted
            )

          Button(config?.pinConfigured == true ? "更新 PIN 码" : "设置 PIN 码") {
            store.pinPromptContext = PinPromptContext(
              mode: .configureReceivePin(proto: adapter.`protocol`),
              peerDisplayName: nil,
              errorHint: nil
            )
          }
          .controlSize(.small)
        }
        .padding(10)
        .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
      }
    }
  }

  // MARK: - 3. Receive & Storage

  private var receiveSection: some View {
    settingsCard(title: "接收与存储", subtitle: "适用于全部协议适配器的统一路径安全保存策略") {
      VStack(alignment: .leading, spacing: 14) {
        HStack(spacing: 10) {
          Text("接收目录")
            .font(.subheadline)
            .frame(width: 96, alignment: .leading)
          Text(
            ((store.settings?.receiveDirectory ?? DesktopPlatformServices.defaultReceiveDirectory())
              as NSString).abbreviatingWithTildeInPath
          )
          .font(.caption)
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(1)
          .truncationMode(.middle)
          Spacer()
          Button("更改目录...") {
            if let picked = DesktopPlatformServices.pickReceiveDirectory(
              initialPath: store.settings?.receiveDirectory
            ) {
              var patch = SettingsUpdatePatch()
              patch.receiveDirectory = picked
              Task { _ = await store.updateSettings(patch) }
            }
          }
          .controlSize(.small)
        }

        VStack(alignment: .leading, spacing: 6) {
          HStack(spacing: 10) {
            Text("接收策略")
              .font(.subheadline)
              .frame(width: 96, alignment: .leading)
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
                Text(policy.displayName).tag(policy)
              }
            }
            .labelsHidden()
          }
          Text("说明：第三方互通协议始终需要人工确认，不参与自动接收。")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
            .padding(.leading, 106)
        }

        if store.settings?.autoAcceptPolicy == .trustedOnly {
          HStack(spacing: 10) {
            Text("自动接收上限")
              .font(.subheadline)
              .frame(width: 96, alignment: .leading)
            TextField("留空表示不限（MB）", text: $maxAutoAcceptMBInput)
              .textFieldStyle(.roundedBorder)
              .frame(width: 170)
            Text("MB")
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
            Button("保存") {
              var patch = SettingsUpdatePatch()
              let trimmed = maxAutoAcceptMBInput.trimmingCharacters(in: .whitespacesAndNewlines)
              if trimmed.isEmpty {
                patch.maxAutoAcceptBytes = .clear
              } else if let mb = UInt64(trimmed), mb > 0 {
                patch.maxAutoAcceptBytes = .set(mb * 1024 * 1024)
              }
              Task { _ = await store.updateSettings(patch) }
            }
            .controlSize(.small)
          }
        }

        VStack(alignment: .leading, spacing: 6) {
          HStack(spacing: 10) {
            Text("冲突处理")
              .font(.subheadline)
              .frame(width: 96, alignment: .leading)
            Picker(
              "",
              selection: Binding(
                get: { store.settings?.conflictPolicy ?? .autoRename },
                set: { policy in
                  var patch = SettingsUpdatePatch()
                  patch.conflictPolicy = policy
                  Task { _ = await store.updateSettings(patch) }
                }
              )
            ) {
              ForEach(ConflictPolicy.allCases) { policy in
                Text(policy.displayName).tag(policy)
              }
            }
            .labelsHidden()
          }
          if store.settings?.conflictPolicy == .overwrite {
            Text("注意：覆盖现有文件不可撤销，原同名文件将被直接替换。")
              .font(.caption)
              .foregroundColor(DesignTokens.statusWarning)
              .padding(.leading, 106)
          }
        }
      }
    }
  }

  // MARK: - 4. Discovery & Network

  private var networkSection: some View {
    settingsCard(title: "发现与网络", subtitle: "控制设备可见性、免安装网页会话与加密中继") {
      VStack(alignment: .leading, spacing: 12) {
        Toggle(
          "允许附近设备发现（同步覆盖全部已启用协议）",
          isOn: Binding(
            get: { store.settings?.discoverable ?? true },
            set: { val in
              Task { await store.toggleDiscoverable(val) }
            }
          )
        )
        .toggleStyle(.switch)
        .tint(DesignTokens.brandPrimary)

        Toggle(
          "允许免安装网页会话（仅 DazzDrop）",
          isOn: Binding(
            get: { store.settings?.allowWebSessions ?? true },
            set: { val in
              var patch = SettingsUpdatePatch()
              patch.allowWebSessions = val
              Task { _ = await store.updateSettings(patch) }
            }
          )
        )
        .toggleStyle(.switch)
        .tint(DesignTokens.brandPrimary)

        VStack(alignment: .leading, spacing: 4) {
          Toggle(
            "允许加密中继（局域网不可达时跨网端到端加密传输）",
            isOn: Binding(
              get: { store.settings?.allowEncryptedRelay ?? true },
              set: { val in
                var patch = SettingsUpdatePatch()
                patch.allowEncryptedRelay = val
                Task { _ = await store.updateSettings(patch) }
              }
            )
          )
          .toggleStyle(.switch)
          .tint(DesignTokens.brandPrimary)

          if store.settings?.allowEncryptedRelay == false {
            Text("关闭后将禁用 DazzDrop 跨网中继与跨网网页会话，不影响同一局域网和近场直连。")
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
          }
        }

        HStack(spacing: 10) {
          Text("中继服务器")
            .font(.subheadline)
            .frame(width: 96, alignment: .leading)
          TextField("dazzdrop.dazzlabs.io", text: $relayEndpointInput)
            .textFieldStyle(.roundedBorder)
            .frame(maxWidth: 280)
          Button("保存地址") {
            let trimmed = relayEndpointInput.trimmingCharacters(in: .whitespacesAndNewlines)
            var patch = SettingsUpdatePatch()
            patch.relayEndpoint = trimmed.isEmpty ? .clear : .set(trimmed)
            Task { _ = await store.updateSettings(patch) }
          }
          .controlSize(.small)
        }
      }
    }
  }

  // MARK: - 5. Timeout & History

  private var timeoutHistorySection: some View {
    settingsCard(title: "超时与历史", subtitle: "调整等待确认时限与本地历史记录保留数量") {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          Text("确认超时")
            .font(.subheadline)
            .frame(width: 96, alignment: .leading)
          TextField("60", text: $offerTimeoutInput)
            .textFieldStyle(.roundedBorder)
            .frame(width: 100)
          Text("秒")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          Button("保存") {
            if let sec = UInt32(offerTimeoutInput.trimmingCharacters(in: .whitespacesAndNewlines)),
              sec > 0
            {
              var patch = SettingsUpdatePatch()
              patch.offerTimeoutSeconds = sec
              Task { _ = await store.updateSettings(patch) }
            }
          }
          .controlSize(.small)
        }

        VStack(alignment: .leading, spacing: 4) {
          HStack(spacing: 10) {
            Text("历史保留上限")
              .font(.subheadline)
              .frame(width: 96, alignment: .leading)
            TextField("200", text: $keepHistoryLimitInput)
              .textFieldStyle(.roundedBorder)
              .frame(width: 100)
            Text("条")
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
            Button("保存") {
              if let limit = UInt32(
                keepHistoryLimitInput.trimmingCharacters(in: .whitespacesAndNewlines)
              ) {
                var patch = SettingsUpdatePatch()
                patch.keepHistoryLimit = limit
                Task { _ = await store.updateSettings(patch) }
              }
            }
            .controlSize(.small)
          }
          Text("超出上限淘汰旧记录时仅移除列表项，不会删除磁盘上的已保存文件。")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
            .padding(.leading, 106)
        }
      }
    }
  }

  private func settingsCard<Content: View>(
    title: String,
    subtitle: String,
    @ViewBuilder content: () -> Content
  ) -> some View {
    VStack(alignment: .leading, spacing: 12) {
      VStack(alignment: .leading, spacing: 2) {
        Text(title)
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Text(subtitle)
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
      Divider()
      content()
    }
    .padding(16)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }

  private func adapterStatusColor(_ status: AdapterStatus) -> Color {
    switch status {
    case .available: return DesignTokens.statusSuccess
    case .degraded: return DesignTokens.statusWarning
    case .unsupported, .disabled: return DesignTokens.inkMuted
    }
  }

  private func syncFormFromStore() {
    if let name = store.identity?.displayName, displayNameInput.isEmpty || displayNameInput != name
    {
      displayNameInput = name
    }
    if let settings = store.settings {
      relayEndpointInput = settings.relayEndpoint ?? ""
      if let bytes = settings.maxAutoAcceptBytes {
        maxAutoAcceptMBInput = String(max(1, bytes / (1024 * 1024)))
      } else {
        maxAutoAcceptMBInput = ""
      }
      offerTimeoutInput = String(settings.offerTimeoutSeconds)
      keepHistoryLimitInput = String(settings.keepHistoryLimit)
    }
  }
}
