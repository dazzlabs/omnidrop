import DazzUI
import SwiftUI

/// Comprehensive Desktop Settings view (`设置`) bound to `identity`, `settings`, and `adapters`.
struct SettingsView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject var themePrefs: DesktopThemePreferences = .shared
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme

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
      .padding(.horizontal, DesktopLayout.horizontalInset)
      .padding(.top, 6)
      .padding(.bottom, 28)
      .frame(maxWidth: DesktopLayout.maxStageWidth, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .onAppear { syncFormFromStore() }
    .onChange(of: store.identity?.displayName) { _ in syncFormFromStore() }
    .onChange(of: store.settings?.updatedAt) { _ in syncFormFromStore() }
    .alert(
      LocaleKeys.settings.protocols.disableAlertTitle.tr(adapterToDisable?.displayName ?? ""),
      isPresented: Binding(
        get: { adapterToDisable != nil },
        set: { if !$0 { adapterToDisable = nil } }
      )
    ) {
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) { adapterToDisable = nil }
      Button(LocaleKeys.settings.protocols.disableConfirm.tr(), role: .destructive) {
        if let proto = adapterToDisable {
          Task { await store.setAdapterEnabled(proto, enabled: false) }
        }
        adapterToDisable = nil
      }
    } message: {
      Text(LocaleKeys.settings.protocols.disableMessage.tr())
    }
  }

  // MARK: - 0. DazzUI Appearance, Theme & Language

  private var appearanceSection: some View {
    settingsCard(
      title: LocaleKeys.settings.appearance.title.tr(),
      subtitle: LocaleKeys.settings.appearance.subtitle.tr()
    ) {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          Text(LocaleKeys.settings.appearance.themeFamily.tr())
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          Picker(LocaleKeys.settings.appearance.themeFamily.tr(), selection: $themePrefs.family) {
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
          Text(LocaleKeys.settings.appearance.modeLabel.tr())
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          Picker(LocaleKeys.settings.appearance.modeLabel.tr(), selection: $themePrefs.mode) {
            Text(LocaleKeys.settings.appearance.mode.system.tr()).tag(AppearanceMode.system)
            Text(LocaleKeys.settings.appearance.mode.light.tr()).tag(AppearanceMode.light)
            Text(LocaleKeys.settings.appearance.mode.dark.tr()).tag(AppearanceMode.dark)
          }
          .pickerStyle(.segmented)
          .labelsHidden()
          .frame(width: 240)
        }

        HStack(spacing: 10) {
          Text(LocaleKeys.settings.appearance.language.tr())
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          Picker(
            LocaleKeys.settings.appearance.language.tr(),
            selection: Binding(
              get: { appLocale.languageCode },
              set: { appLocale.setLocale($0) }
            )
          ) {
            ForEach(AppLocale.supportedLanguages) { lang in
              Text(lang.nativeName).tag(lang.code)
            }
          }
          .labelsHidden()
          .frame(width: 180)
        }
      }
    }
  }

  // MARK: - 1. Local Identity

  private var identitySection: some View {
    settingsCard(
      title: LocaleKeys.settings.identity.title.tr(),
      subtitle: LocaleKeys.settings.identity.subtitle.tr()
    ) {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          Text(LocaleKeys.settings.identity.deviceName.tr())
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          TextField(LocaleKeys.settings.identity.namePlaceholder.tr(), text: $displayNameInput)
            .textFieldStyle(.roundedBorder)
            .frame(maxWidth: 280)
          Button(LocaleKeys.settings.identity.saveName.tr()) {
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
          Text(LocaleKeys.settings.identity.fingerprint.tr())
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
            .frame(width: 96, alignment: .leading)
          Text(store.identity?.keyFingerprint ?? LocaleKeys.common.loading.tr())
            .font(.caption.monospaced())
            .foregroundColor(DesignTokens.inkMuted)
            .textSelection(.enabled)
            .lineLimit(1)
            .truncationMode(.middle)
          Spacer()
          Button(
            copiedFingerprint
              ? LocaleKeys.common.copied.tr()
              : LocaleKeys.settings.identity.copyFingerprint.tr()
          ) {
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
      title: LocaleKeys.settings.protocols.title.tr(),
      subtitle: LocaleKeys.settings.protocols.subtitle.tr()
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
          Text(LocaleKeys.settings.protocols.coreBadge.tr())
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
            Button(LocaleKeys.settings.protocols.openSystemSettings.tr()) {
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
            LocaleKeys.settings.protocols.requirePin.tr(),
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

          Text(
            config?.pinConfigured == true
              ? LocaleKeys.settings.protocols.pinSet.tr()
              : LocaleKeys.settings.protocols.pinUnset.tr()
          )
          .font(.caption2)
          .foregroundColor(
            config?.pinConfigured == true ? DesignTokens.brandAccent : DesignTokens.inkMuted
          )

          Button(
            config?.pinConfigured == true
              ? LocaleKeys.settings.protocols.updatePin.tr()
              : LocaleKeys.settings.protocols.setPin.tr()
          ) {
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
    settingsCard(
      title: LocaleKeys.settings.receive.title.tr(),
      subtitle: LocaleKeys.settings.receive.subtitle.tr()
    ) {
      VStack(alignment: .leading, spacing: 14) {
        HStack(spacing: 10) {
          Text(LocaleKeys.settings.receive.directory.tr())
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
          Button(LocaleKeys.settings.receive.changeDir.tr()) {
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
            Text(LocaleKeys.settings.receive.policy.tr())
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
          Text(LocaleKeys.settings.receive.thirdPartyNote.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
            .padding(.leading, 106)
        }

        if store.settings?.autoAcceptPolicy == .trustedOnly {
          HStack(spacing: 10) {
            Text(LocaleKeys.settings.receive.autoAcceptLimit.tr())
              .font(.subheadline)
              .frame(width: 96, alignment: .leading)
            TextField(
              LocaleKeys.settings.receive.limitPlaceholder.tr(),
              text: $maxAutoAcceptMBInput
            )
            .textFieldStyle(.roundedBorder)
            .frame(width: 170)
            Text("MB")
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
            Button(LocaleKeys.common.save.tr()) {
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
            Text(LocaleKeys.settings.receive.conflict.tr())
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
            Text(LocaleKeys.settings.receive.overwriteWarn.tr())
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
    settingsCard(
      title: LocaleKeys.settings.network.title.tr(),
      subtitle: LocaleKeys.settings.network.subtitle.tr()
    ) {
      VStack(alignment: .leading, spacing: 12) {
        Toggle(
          LocaleKeys.settings.network.discoverable.tr(),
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
          LocaleKeys.settings.network.webSessions.tr(),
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
            LocaleKeys.settings.network.encryptedRelay.tr(),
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
            Text(LocaleKeys.settings.network.relayOffNote.tr())
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
          }
        }

        HStack(spacing: 10) {
          Text(LocaleKeys.settings.network.relayServer.tr())
            .font(.subheadline)
            .frame(width: 96, alignment: .leading)
          TextField("dazzdrop.dazzlabs.io", text: $relayEndpointInput)
            .textFieldStyle(.roundedBorder)
            .frame(maxWidth: 280)
          Button(LocaleKeys.settings.network.saveAddress.tr()) {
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
    settingsCard(
      title: LocaleKeys.settings.timeout.title.tr(),
      subtitle: LocaleKeys.settings.timeout.subtitle.tr()
    ) {
      VStack(alignment: .leading, spacing: 12) {
        HStack(spacing: 10) {
          Text(LocaleKeys.settings.timeout.offerTimeout.tr())
            .font(.subheadline)
            .frame(width: 96, alignment: .leading)
          TextField("60", text: $offerTimeoutInput)
            .textFieldStyle(.roundedBorder)
            .frame(width: 100)
          Text(LocaleKeys.settings.timeout.secondsUnit.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          Button(LocaleKeys.common.save.tr()) {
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
            Text(LocaleKeys.settings.timeout.historyLimit.tr())
              .font(.subheadline)
              .frame(width: 96, alignment: .leading)
            TextField("200", text: $keepHistoryLimitInput)
              .textFieldStyle(.roundedBorder)
              .frame(width: 100)
            Text(LocaleKeys.settings.timeout.entriesUnit.tr())
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
            Button(LocaleKeys.common.save.tr()) {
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
          Text(LocaleKeys.settings.timeout.historyNote.tr())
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
    let vars = theme.vars
    return DesktopConcentricCard {
      VStack(alignment: .leading, spacing: 12) {
        VStack(alignment: .leading, spacing: 2) {
          Text(title)
            .font(.headline)
            .foregroundStyle(vars.colorContent)
          Text(subtitle)
            .font(.caption)
            .foregroundStyle(vars.colorContentMuted)
        }
        Rectangle()
          .fill(vars.colorBorderMuted)
          .frame(height: vars.strokeHairline)
        content()
      }
      .padding(16)
    }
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
