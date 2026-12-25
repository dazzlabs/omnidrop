import SwiftUI

/// Variant D Send & Devices Hub (`发送`): 4 quick picker tiles + drag-and-drop staging +
/// active draft banner + online multi-protocol device grid/list + offline trusted devices.
struct SendDevicesView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  let searchText: String
  let onOpenDropShelf: () -> Void

  @State private var isListMode: Bool = false
  @State private var showTextComposer: Bool = false
  @State private var textInput: String = ""
  @State private var isStageDropTargeted: Bool = false

  private var filteredOnline: [Device] {
    let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !query.isEmpty else { return store.onlineDevices }
    return store.onlineDevices.filter {
      $0.displayName.localizedCaseInsensitiveContains(query)
        || $0.supportedProtocols.contains(where: {
          $0.displayName.localizedCaseInsensitiveContains(query)
        })
    }
  }

  private var filteredOfflineTrusted: [Device] {
    let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !query.isEmpty else { return store.offlineTrustedDevices }
    return store.offlineTrustedDevices.filter {
      $0.displayName.localizedCaseInsensitiveContains(query)
    }
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        quickPickerSection
        if let draft = store.activeDraft {
          activeDraftStrip(draft: draft)
        }
        onlineDevicesSection
        if !filteredOfflineTrusted.isEmpty {
          offlineTrustedSection
        }
      }
      .padding(20)
      .frame(maxWidth: 870, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .background(DesignTokens.surfaceStage)
    .sheet(isPresented: $showTextComposer) {
      textComposerSheet
    }
  }

  // MARK: - 4 Quick Picker Tiles + Drop Zone

  private var quickPickerSection: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 10) {
        quickTile(
          title: LocaleKeys.send.tile.files.tr(),
          subtitle: LocaleKeys.send.tile.filesSub.tr(),
          symbol: "doc.badge.plus"
        ) {
          let items = DesktopPlatformServices.pickFiles()
          if !items.isEmpty {
            Task {
              await store.stageItemsInDraft(items)
              onOpenDropShelf()
            }
          }
        }
        quickTile(
          title: LocaleKeys.send.tile.folders.tr(),
          subtitle: LocaleKeys.send.tile.foldersSub.tr(),
          symbol: "folder.badge.plus"
        ) {
          let items = DesktopPlatformServices.pickFolders()
          if !items.isEmpty {
            Task {
              await store.stageItemsInDraft(items)
              onOpenDropShelf()
            }
          }
        }
        quickTile(
          title: LocaleKeys.send.tile.text.tr(),
          subtitle: LocaleKeys.send.tile.textSub.tr(),
          symbol: "text.bubble"
        ) {
          textInput = ""
          showTextComposer = true
        }
        quickTile(
          title: LocaleKeys.send.tile.clipboard.tr(),
          subtitle: LocaleKeys.send.tile.clipboardSub.tr(),
          symbol: "doc.on.clipboard"
        ) {
          Task {
            await store.triggerClipboardSnapshotSend(targetDevice: store.selectedDevice)
            if store.activeDraft != nil {
              onOpenDropShelf()
            }
          }
        }
      }

      HStack(spacing: 8) {
        Image(systemName: "arrow.down.doc")
          .foregroundColor(
            isStageDropTargeted ? DesignTokens.brandPrimary : DesignTokens.inkMuted
          )
        Text(
          isStageDropTargeted
            ? LocaleKeys.send.drop.active.tr()
            : LocaleKeys.send.drop.idle.tr()
        )
        .font(.caption)
        .foregroundColor(
          isStageDropTargeted ? DesignTokens.brandAccent : DesignTokens.inkMuted
        )
        Spacer()
      }
      .padding(.horizontal, 12)
      .padding(.vertical, 9)
      .background(
        isStageDropTargeted ? DesignTokens.brandTint : DesignTokens.surfaceSoft,
        in: RoundedRectangle(cornerRadius: 10)
      )
      .overlay(
        RoundedRectangle(cornerRadius: 10)
          .stroke(
            isStageDropTargeted ? DesignTokens.brandPrimary : DesignTokens.borderSubtle,
            style: StrokeStyle(lineWidth: 1, dash: [4, 3])
          )
      )
      .modifier(
        DeviceDropModifier(isTargeted: $isStageDropTargeted, disabled: false) { items in
          Task {
            await store.stageItemsInDraft(items)
            onOpenDropShelf()
          }
        }
      )
    }
  }

  private func quickTile(
    title: String,
    subtitle: String,
    symbol: String,
    action: @escaping () -> Void
  ) -> some View {
    Button(action: action) {
      HStack(spacing: 10) {
        ZStack {
          RoundedRectangle(cornerRadius: 9)
            .fill(DesignTokens.brandTint)
            .frame(width: 34, height: 34)
          Image(systemName: symbol)
            .font(.system(size: 15, weight: .semibold))
            .foregroundColor(DesignTokens.brandPrimary)
        }
        VStack(alignment: .leading, spacing: 1) {
          Text(title)
            .font(.subheadline.weight(.semibold))
            .foregroundColor(DesignTokens.inkPrimary)
          Text(subtitle)
            .font(.caption2)
            .foregroundColor(DesignTokens.inkMuted)
        }
        Spacer(minLength: 0)
      }
      .padding(11)
      .background(
        DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
      )
      .overlay(
        RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
          .stroke(DesignTokens.borderSubtle, lineWidth: 1)
      )
    }
    .buttonStyle(.plain)
  }

  // MARK: - Active Draft Strip

  private func activeDraftStrip(draft: Transfer) -> some View {
    HStack(spacing: 10) {
      Image(systemName: "tray.full.fill")
        .foregroundColor(DesignTokens.brandPrimary)
      Text(
        LocaleKeys.send.draftStrip.tr(draft.itemCount, DazzDropFormatter.bytes(draft.totalBytes))
      )
      .font(.subheadline.weight(.medium))
      .foregroundColor(DesignTokens.inkPrimary)
      if let targetProto = draft.targetProtocol {
        ProtocolBadgeView(proto: targetProto, highlighted: true)
      }
      Spacer()
      Button(LocaleKeys.tray.openShelf.tr()) {
        onOpenDropShelf()
      }
      .buttonStyle(.borderedProminent)
      .tint(DesignTokens.brandPrimary)
      .controlSize(.small)
      Button(LocaleKeys.common.clear.tr()) {
        Task { await store.clearDraft() }
      }
      .controlSize(.small)
    }
    .padding(12)
    .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 10))
  }

  // MARK: - Online Devices

  private var onlineDevicesSection: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text(LocaleKeys.send.onlineDevices.tr(filteredOnline.count))
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Spacer()
        Button {
          store.showManualProbeModal = true
        } label: {
          Label(LocaleKeys.send.manualConnect.tr(), systemImage: "network")
            .font(.caption)
        }
        .controlSize(.small)

        Button {
          Task { await store.refreshDiscovery() }
        } label: {
          Label(LocaleKeys.common.refresh.tr(), systemImage: "arrow.clockwise")
            .font(.caption)
        }
        .controlSize(.small)

        Picker("", selection: $isListMode) {
          Image(systemName: "square.grid.2x2").tag(false)
          Image(systemName: "list.bullet").tag(true)
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .frame(width: 68)
      }

      if filteredOnline.isEmpty {
        VStack(spacing: 10) {
          Image(systemName: "wifi.exclamationmark")
            .font(.system(size: 28))
            .foregroundColor(DesignTokens.inkMuted.opacity(0.6))
          Text(
            searchText.isEmpty
              ? LocaleKeys.send.emptyOnline.tr()
              : LocaleKeys.send.emptySearch.tr()
          )
          .font(.subheadline.weight(.medium))
          .foregroundColor(DesignTokens.inkMuted)
          Text(LocaleKeys.send.emptyHint.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          HStack(spacing: 10) {
            Button(LocaleKeys.send.refreshDiscovery.tr()) {
              Task { await store.refreshDiscovery() }
            }
            Button(LocaleKeys.send.manualAddress.tr()) {
              store.showManualProbeModal = true
            }
            Button(LocaleKeys.send.pairQr.tr()) {
              store.showPairingModal = true
            }
            .buttonStyle(.borderedProminent)
            .tint(DesignTokens.brandPrimary)
          }
          .controlSize(.small)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 32)
        .background(
          DesignTokens.surfacePaper,
          in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        )
        .overlay(
          RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
            .stroke(DesignTokens.borderSubtle, lineWidth: 1)
        )
      } else if isListMode {
        VStack(spacing: 8) {
          ForEach(filteredOnline) { device in
            deviceCard(for: device)
          }
        }
      } else {
        LazyVGrid(
          columns: [GridItem(.adaptive(minimum: 190, maximum: 260), spacing: 10)],
          spacing: 10
        ) {
          ForEach(filteredOnline) { device in
            deviceCard(for: device)
          }
        }
      }
    }
  }

  // MARK: - Offline Trusted Devices (dazzdrop-only)

  private var offlineTrustedSection: some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack {
        Text(LocaleKeys.send.offlineTrusted.tr(filteredOfflineTrusted.count))
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Text(LocaleKeys.send.offlineTrustedNote.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Spacer()
      }

      LazyVGrid(
        columns: [GridItem(.adaptive(minimum: 230, maximum: 340), spacing: 10)],
        spacing: 10
      ) {
        ForEach(filteredOfflineTrusted) { device in
          deviceCard(for: device)
        }
      }
    }
  }

  private func deviceCard(for device: Device) -> some View {
    DeviceCardView(
      device: device,
      isSelected: store.selectedDeviceId == device.deviceId,
      onSelect: {
        store.selectedDeviceId = device.deviceId
      },
      onDropItems: { items in
        if device.isOnline {
          Task {
            await store.stageItemsInDraft(items)
            store.selectedDeviceId = device.deviceId
            onOpenDropShelf()
          }
        } else {
          Task {
            await store.stageItemsInDraft(items)
            onOpenDropShelf()
          }
        }
      },
      onKeyMismatchTap: {
        let trust = store.trustRecords.first(where: { $0.deviceId == device.deviceId })
        store.keyMismatchAlert = KeyMismatchInfo(
          deviceId: device.deviceId,
          displayName: device.displayName,
          pinnedFingerprint: trust?.keyFingerprint ?? "",
          observedFingerprint: device.keyFingerprint ?? "",
          observedPublicKey: device.publicKey,
          channel: device.availableChannels.first
        )
      }
    )
  }

  // MARK: - Text / Link Composer Sheet

  private var textComposerSheet: some View {
    VStack(alignment: .leading, spacing: 14) {
      Text(LocaleKeys.send.textComposer.title.tr())
        .font(.headline)
        .foregroundColor(DesignTokens.inkPrimary)
      TextEditor(text: $textInput)
        .font(.body)
        .frame(height: 120)
        .padding(6)
        .overlay(
          RoundedRectangle(cornerRadius: 8)
            .stroke(DesignTokens.borderSubtle, lineWidth: 1)
        )
      HStack {
        Spacer()
        Button(LocaleKeys.common.cancel.tr()) { showTextComposer = false }
        Button(LocaleKeys.send.textComposer.addShelf.tr()) {
          let trimmed = textInput.trimmingCharacters(in: .whitespacesAndNewlines)
          guard !trimmed.isEmpty else { return }
          let item: DraftItemInput
          if let url = URL(string: trimmed),
            let scheme = url.scheme?.lowercased(),
            scheme == "http" || scheme == "https",
            url.host != nil
          {
            item = DraftItemInput.link(trimmed)
          } else {
            item = DraftItemInput.text(textInput)
          }
          showTextComposer = false
          Task {
            await store.stageItemsInDraft([item])
            onOpenDropShelf()
          }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .disabled(textInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }
    .padding(20)
    .frame(width: 380)
  }
}
