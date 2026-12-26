import DazzUI
import SwiftUI

/// Primary Send tab mirroring Mobile's `SendView`:
/// 1. Local device identity card (click to rename + QR pairing shortcut)
/// 2. Content staging & drag-and-drop card (files, folders, text, clipboard + horizontal item chips)
/// 3. Nearby circular device avatar grid + embedded "Web QR" send button + offline trusted section
struct SendDevicesView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme
  let onOpenDropShelf: () -> Void

  @State private var isStageDropTargeted: Bool = false
  @State private var showTextComposer: Bool = false
  @State private var textInput: String = ""
  @State private var showRenameAlert: Bool = false
  @State private var renameDraft: String = ""
  @State private var confirmPeer: Device? = nil

  private let gridColumns = [
    GridItem(.adaptive(minimum: 112, maximum: 148), spacing: 10)
  ]

  private var draftItems: [TransferItem] {
    store.activeDraft?.items ?? []
  }

  private var hasContentReady: Bool {
    !draftItems.isEmpty
  }

  private var outboundVerificationTransfer: Transfer? {
    store.activeTransfers.first {
      $0.direction == .outgoing && $0.state == .waitingAcceptance && $0.verificationCode != nil
    }
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        // Section 1: Device Display Name
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(LocaleKeys.receive.section.deviceName.tr())
          DesktopIdentityCard(
            store: store,
            mode: .send,
            onTap: {
              renameDraft = store.identity?.displayName ?? ""
              showRenameAlert = true
            },
            onTrailingAction: {
              store.showPairingModal = true
            }
          )
        }

        // Section 2: Content Staging Card (with drag-and-drop + quick pickers)
        contentSelectionCard

        // Section 3: Nearby Devices Circular Grid Card
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(
            LocaleKeys.send.nearby.header.tr(),
            trailing: store.isRefreshingDiscovery
              ? LocaleKeys.common.loading.tr()
              : LocaleKeys.send.nearby.foundCount.tr(store.onlineDevices.count)
          )
          nearbyDevicesCard
        }

        if !store.offlineTrustedDevices.isEmpty {
          offlineTrustedSection
        }
      }
      .padding(.horizontal, DesktopLayout.horizontalInset)
      .padding(.top, 6)
      .padding(.bottom, 86)
      .frame(maxWidth: DesktopLayout.maxStageWidth, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .sheet(isPresented: $showTextComposer) {
      textComposerSheet
    }
    .sheet(item: $confirmPeer) { peer in
      SendConfirmSheet(store: store, device: peer)
    }
    .alert(LocaleKeys.receive.renameHelp.tr(), isPresented: $showRenameAlert) {
      TextField(LocaleKeys.settings.identity.namePlaceholder.tr(), text: $renameDraft)
      SwiftUI.Button(LocaleKeys.common.save.tr()) {
        let trimmed = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
          Task { await store.updateDisplayName(trimmed) }
        }
      }
      SwiftUI.Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
    } message: {
      Text(LocaleKeys.settings.identity.subtitle.tr())
    }
  }

  // MARK: - Section 2: Content Selection & Staging Card

  private var contentSelectionCard: some View {
    let vars = theme.vars

    return DesktopConcentricCard(isHighlighted: isStageDropTargeted) {
      VStack(alignment: .leading, spacing: 14) {
        HStack(alignment: .center, spacing: 14) {
          Circle()
            .fill(hasContentReady ? vars.colorPrimary[500] : vars.colorSurfaceInset)
            .frame(width: 44, height: 44)
            .overlay {
              Image(systemName: hasContentReady ? "paperclip" : "arrow.down.doc")
                .font(.system(size: 18, weight: .semibold))
                .foregroundStyle(hasContentReady ? vars.colorOnAccent : vars.colorContent)
            }

          VStack(alignment: .leading, spacing: 3) {
            Text(
              isStageDropTargeted
                ? LocaleKeys.send.drop.active.tr()
                : (hasContentReady
                  ? LocaleKeys.send.files.titleReady.tr()
                  : LocaleKeys.send.files.titleEmpty.tr())
            )
            .font(.body.weight(.semibold))
            .foregroundStyle(vars.colorContent)

            Text(stagedSummaryText)
              .font(.footnote)
              .foregroundStyle(vars.colorContentMuted)
              .lineLimit(1)
          }

          Spacer(minLength: 4)

          if hasContentReady {
            SwiftUI.Button {
              Task { await store.clearDraft() }
            } label: {
              Text(LocaleKeys.common.clear.tr())
                .font(.caption.weight(.semibold))
                .foregroundStyle(vars.colorContentMuted)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(vars.colorSurfaceInset, in: Capsule())
            }
            .buttonStyle(.plain)
          }
        }

        if hasContentReady {
          ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
              ForEach(draftItems) { item in
                stagedItemChip(item, vars: vars)
              }
            }
          }
        }

        HStack(spacing: 8) {
          quickPickerCapsule(
            title: LocaleKeys.itemKind.directory.tr(),
            symbol: "folder.badge.plus",
            vars: vars
          ) {
            let items = DesktopPlatformServices.pickFolders()
            if !items.isEmpty {
              Task { await store.stageItemsInDraft(items) }
            }
          }

          quickPickerCapsule(
            title: LocaleKeys.itemKind.text.tr(),
            symbol: "text.bubble",
            vars: vars
          ) {
            textInput = ""
            showTextComposer = true
          }

          quickPickerCapsule(
            title: LocaleKeys.shelf.clipboardTag.tr(),
            symbol: "doc.on.clipboard",
            vars: vars
          ) {
            switch DesktopPlatformServices.readClipboardSnapshotOnce() {
            case .empty:
              store.bannerNotice = BannerNotice(
                tone: .info,
                title: LocaleKeys.notice.clipboardEmpty.title.tr(),
                message: LocaleKeys.notice.clipboardEmpty.send.tr(),
                action: .none
              )
            case .items(let items):
              Task { await store.stageItemsInDraft(items) }
            }
          }

          Spacer(minLength: 4)

          SwiftUI.Button {
            let items = DesktopPlatformServices.pickFiles()
            if !items.isEmpty {
              Task { await store.stageItemsInDraft(items) }
            }
          } label: {
            Text(
              hasContentReady
                ? LocaleKeys.send.files.addMore.tr()
                : LocaleKeys.send.files.selectFiles.tr()
            )
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(vars.colorOnAccent)
            .padding(.horizontal, 18)
            .padding(.vertical, 9)
            .background(vars.colorPrimary[500], in: Capsule())
          }
          .buttonStyle(.plain)
        }
      }
      .padding(16)
    }
    .modifier(
      DeviceDropModifier(isTargeted: $isStageDropTargeted, disabled: false) { items in
        Task { await store.stageItemsInDraft(items) }
      }
    )
  }

  private var stagedSummaryText: String {
    guard let draft = store.activeDraft, draft.itemCount > 0 else {
      return LocaleKeys.send.files.subtitleEmpty.tr()
    }
    return
      "\(LocaleKeys.common.itemsCount.tr(draft.itemCount)) · \(DazzDropFormatter.bytes(draft.totalBytes))"
  }

  private func quickPickerCapsule(
    title: String,
    symbol: String,
    vars: ThemeVariables,
    action: @escaping () -> Void
  ) -> some View {
    SwiftUI.Button(action: action) {
      HStack(spacing: 5) {
        Image(systemName: symbol)
          .font(.system(size: 12, weight: .semibold))
        Text(title)
          .font(.caption.weight(.medium))
      }
      .foregroundStyle(vars.colorContentSecondary)
      .padding(.horizontal, 11)
      .padding(.vertical, 7)
      .background(vars.colorSurfaceInset, in: Capsule())
    }
    .buttonStyle(.plain)
  }

  private func stagedItemChip(_ item: TransferItem, vars: ThemeVariables) -> some View {
    HStack(spacing: 6) {
      Image(systemName: item.kind.symbolName)
        .font(.system(size: 11, weight: .semibold))
        .foregroundStyle(vars.colorPrimary[600])

      Text(item.name)
        .font(.caption.weight(.medium))
        .foregroundStyle(vars.colorContent)
        .lineLimit(1)
        .frame(maxWidth: 140, alignment: .leading)

      SwiftUI.Button {
        Task { await store.removeDraftItem(itemId: item.itemId) }
      } label: {
        Image(systemName: "xmark")
          .font(.system(size: 8, weight: .bold))
          .foregroundStyle(vars.colorContentMuted)
          .frame(width: 17, height: 17)
          .background(vars.colorBorder.opacity(0.6), in: Circle())
      }
      .buttonStyle(.plain)
    }
    .padding(.leading, 10)
    .padding(.trailing, 6)
    .padding(.vertical, 6)
    .background(vars.colorSurfaceInset, in: Capsule())
  }

  // MARK: - Section 3: Nearby Circular Device Grid Card

  private var nearbyDevicesCard: some View {
    let vars = theme.vars

    return DesktopConcentricCard {
      VStack(alignment: .leading, spacing: 14) {
        HStack(spacing: 8) {
          if store.isRefreshingDiscovery {
            ProgressView()
              .scaleEffect(0.65)
              .frame(width: 14, height: 14)
          }

          Text(
            hasContentReady
              ? LocaleKeys.send.nearby.tapToSend.tr()
              : LocaleKeys.send.nearby.pickFirst.tr()
          )
          .font(.caption)
          .foregroundStyle(vars.colorContentMuted)
          .lineLimit(2)

          Spacer(minLength: 6)

          SwiftUI.Button {
            if hasContentReady {
              Task { await store.shareActiveDraftToWeb() }
            } else {
              store.bannerNotice = BannerNotice(
                tone: .info,
                title: LocaleKeys.send.nearby.webQr.tr(),
                message: LocaleKeys.send.nearby.webQrEmpty.tr(),
                action: .none
              )
            }
          } label: {
            HStack(spacing: 5) {
              Image(systemName: "qrcode")
                .font(.system(size: 13, weight: .semibold))
              Text(LocaleKeys.send.nearby.webQr.tr())
                .font(.caption.weight(.semibold))
            }
            .foregroundStyle(hasContentReady ? vars.colorPrimary[600] : vars.colorContentFaint)
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(
              hasContentReady ? vars.colorPrimary[500].opacity(0.14) : vars.colorSurfaceInset,
              in: Capsule()
            )
          }
          .buttonStyle(.plain)
        }

        if let verifyTx = outboundVerificationTransfer, let code = verifyTx.verificationCode {
          HStack(spacing: 10) {
            Image(systemName: "checkmark.shield.fill")
              .font(.system(size: 16))
              .foregroundStyle(vars.colorStatusWarning)
            VStack(alignment: .leading, spacing: 2) {
              Text(verifyTx.peerDisplayName ?? LocaleKeys.common.nearbyDevice.tr())
                .font(.caption.weight(.semibold))
                .foregroundStyle(vars.colorContent)
              Text(LocaleKeys.transfers.row.verifyCode.tr())
                .font(.caption2)
                .foregroundStyle(vars.colorContentMuted)
            }
            Spacer()
            Text(code)
              .font(.headline.weight(.bold).monospacedDigit())
              .tracking(3)
              .foregroundStyle(vars.colorStatusWarning)
          }
          .padding(12)
          .background(
            vars.colorStatusWarning.opacity(0.12),
            in: RoundedRectangle(cornerRadius: DesktopLayout.nestedCornerRadius, style: .continuous)
          )
        }

        if store.onlineDevices.isEmpty {
          VStack(spacing: 10) {
            Image(systemName: "antenna.radiowaves.left.and.right")
              .font(.system(size: 26))
              .foregroundStyle(vars.colorContentFaint)
            Text(LocaleKeys.send.emptyOnline.tr())
              .font(.subheadline.weight(.semibold))
              .foregroundStyle(vars.colorContent)
            Text(LocaleKeys.send.emptyHint.tr())
              .font(.caption)
              .foregroundStyle(vars.colorContentMuted)
              .multilineTextAlignment(.center)
              .padding(.horizontal, 12)

            HStack(spacing: 8) {
              SwiftUI.Button(LocaleKeys.send.refreshDiscovery.tr()) {
                Task { await store.refreshDiscovery() }
              }
              .controlSize(.small)

              SwiftUI.Button(LocaleKeys.send.manualAddress.tr()) {
                store.showManualProbeModal = true
              }
              .controlSize(.small)

              SwiftUI.Button(LocaleKeys.send.pairQr.tr()) {
                store.showPairingModal = true
              }
              .buttonStyle(.borderedProminent)
              .tint(vars.colorPrimary[500])
              .controlSize(.small)
            }
            .padding(.top, 4)
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 28)
        } else {
          LazyVGrid(columns: gridColumns, spacing: 14) {
            ForEach(store.onlineDevices) { device in
              NearbyDeviceTileView(
                store: store,
                device: device,
                activeTransfer: store.latestOutgoingTransfer(for: device.deviceId),
                isContentReady: hasContentReady,
                onTap: { handleDeviceTap(device) },
                onInspect: { store.openDeviceDetail(device) },
                onDropItems: { items in
                  Task {
                    _ = await store.sendItems(
                      items, toDevice: device, proto: device.preferredProtocol)
                  }
                }
              )
            }
          }
        }
      }
      .padding(16)
    }
  }

  // MARK: - Offline Trusted Devices

  private var offlineTrustedSection: some View {
    let vars = theme.vars

    return VStack(alignment: .leading, spacing: 8) {
      DesktopSectionHeader(
        LocaleKeys.send.offlineTrusted.tr(store.offlineTrustedDevices.count),
        trailing: LocaleKeys.send.offlineTrustedNote.tr()
      )

      DesktopConcentricCard {
        VStack(spacing: 0) {
          ForEach(Array(store.offlineTrustedDevices.enumerated()), id: \.element.id) {
            idx, device in
            if idx > 0 {
              Rectangle()
                .fill(vars.colorBorderMuted)
                .frame(height: vars.strokeHairline)
                .padding(.leading, 56)
            }

            SwiftUI.Button {
              store.openDeviceDetail(device)
            } label: {
              HStack(spacing: 12) {
                Circle()
                  .fill(vars.colorSurfaceInset)
                  .frame(width: 36, height: 36)
                  .overlay {
                    Image(systemName: device.deviceKind.symbolName)
                      .font(.system(size: 14, weight: .semibold))
                      .foregroundStyle(vars.colorContentMuted)
                  }

                VStack(alignment: .leading, spacing: 2) {
                  Text(device.displayName)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(vars.colorContent)
                  Text(LocaleKeys.device.offlineHint.tr())
                    .font(.caption2)
                    .foregroundStyle(vars.colorContentMuted)
                }

                Spacer()

                Image(systemName: "chevron.right")
                  .font(.caption2.weight(.semibold))
                  .foregroundStyle(vars.colorContentFaint)
              }
              .padding(.horizontal, 14)
              .padding(.vertical, 11)
              .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
          }
        }
      }
    }
  }

  // MARK: - Device Tap Routing (Matching Mobile)

  private func handleDeviceTap(_ device: Device) {
    if device.keyMismatch {
      store.keyMismatchAlert = KeyMismatchInfo(
        deviceId: device.deviceId,
        displayName: device.displayName,
        pinnedFingerprint: device.keyFingerprint ?? LocaleKeys.mismatch.noRecord.tr(),
        observedFingerprint: device.keyFingerprint ?? LocaleKeys.mismatch.noRecord.tr(),
        observedPublicKey: device.publicKey,
        channel: device.availableChannels.first ?? .lanDirect
      )
      return
    }

    if let active = store.latestOutgoingTransfer(for: device.deviceId), active.state.isInFlight {
      Task { await store.cancelTransfer(transferId: active.transferId) }
      return
    }

    guard hasContentReady else {
      store.openDeviceDetail(device)
      return
    }

    let sendable = store.sendableProtocols(for: device)
    let preferredPrecheck = store.precheckCapability(
      itemKinds: draftItems.map(\.kind),
      maxItemBytes: draftItems.map(\.sizeBytes).max() ?? 0,
      proto: device.preferredProtocol,
      device: device
    )

    if sendable.count > 1 || !preferredPrecheck.isAllowed {
      confirmPeer = device
    } else {
      Task {
        _ = await store.submitActiveDraft(
          toDevice: device, proto: device.preferredProtocol)
      }
    }
  }

  // MARK: - Text Composer Sheet

  private var textComposerSheet: some View {
    let vars = theme.vars

    return VStack(alignment: .leading, spacing: 14) {
      Text(LocaleKeys.send.textComposer.title.tr())
        .font(.headline)
        .foregroundStyle(vars.colorContent)
      TextEditor(text: $textInput)
        .font(.body)
        .frame(height: 120)
        .overlay(
          RoundedRectangle(cornerRadius: 10, style: .continuous)
            .stroke(vars.colorBorder, lineWidth: 1)
        )
      HStack {
        Spacer()
        SwiftUI.Button(LocaleKeys.common.cancel.tr()) {
          showTextComposer = false
        }
        SwiftUI.Button(LocaleKeys.common.add.tr()) {
          let trimmed = textInput.trimmingCharacters(in: .whitespacesAndNewlines)
          guard !trimmed.isEmpty else { return }
          let item: DraftItemInput
          if let url = URL(string: trimmed),
            let scheme = url.scheme?.lowercased(),
            scheme == "http" || scheme == "https",
            url.host != nil
          {
            item = .link(trimmed)
          } else {
            item = .text(textInput)
          }
          showTextComposer = false
          Task { await store.stageItemsInDraft([item]) }
        }
        .buttonStyle(.borderedProminent)
        .tint(vars.colorPrimary[500])
        .disabled(textInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }
    .padding(18)
    .frame(width: 400)
  }
}
