import SwiftUI

/// Primary Send tab:
/// Interop tip banner -> Device identity card -> Select files card -> Nearby devices grid + QR action.
public struct SendView: View {
  @EnvironmentObject private var appState: AppState

  public init() {}

  public var body: some View {
    SendContentView(sendController: appState.sendController)
  }
}

private struct SendContentView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject var sendController: SendTransferController
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette

  @State private var navigationPath: [MobileSettingsRoute] = []
  @State private var showingContentPicker = false
  @State private var showingInteropGuide = false
  @State private var showingRenameAlert = false
  @State private var renameDraft = ""
  @State private var confirmPeer: MockNearbyDevice?

  private let gridColumns = [
    GridItem(.flexible(), spacing: 8),
    GridItem(.flexible(), spacing: 8),
    GridItem(.flexible(), spacing: 8),
  ]

  private var hasContentReady: Bool {
    !sendController.stagedItems.isEmpty
  }

  private var outboundVerificationTransfer: MockTransferRecord? {
    sendController.outgoingTransfersByPeer.values.first {
      $0.state == .waitingAcceptance && $0.verificationCode != nil
    }
  }

  var body: some View {
    NavigationStack(path: $navigationPath) {
      ScrollView {
        VStack(alignment: .leading, spacing: 18) {
          if !appState.interopBannerDismissed {
            InteropTipBanner(
              onDismiss: {
                withAnimation(.easeInOut(duration: 0.22)) {
                  appState.interopBannerDismissed = true
                }
              },
              onLearnMore: {
                showingInteropGuide = true
              }
            )
            .transition(.opacity.combined(with: .move(edge: .top)))
          }

          // Section 1: Device display name
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader(LocaleKeys.receive.section.deviceName.tr())
            DeviceIdentityCard(
              mode: .send,
              onTap: {
                renameDraft = appState.deviceDisplayName
                showingRenameAlert = true
              },
              onTrailingAction: {
                appState.showingPairingSheet = true
              }
            )
          }

          // Section 2: Select files to share
          FileSelectionCard(sendController: sendController) {
            showingContentPicker = true
          }

          // Section 3: Send to nearby devices
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader(
              LocaleKeys.send.nearby.header.tr(),
              trailing: sendController.isScanningNearby
                ? LocaleKeys.send.nearby.refreshing.tr()
                : LocaleKeys.send.nearby.foundCount.tr(appState.visibleNearbyDevices.count)
            )

            nearbyDevicesCard
          }
        }
        .padding(.horizontal, MobileMetrics.horizontalInset)
        .padding(.top, 8)
        .padding(.bottom, 24)
      }
      .background(palette.grouped.ignoresSafeArea())
      .mobileScrollEdgeSoft()
      .navigationTitle(LocaleKeys.app.name.tr())
      .mobilePrimaryTitle()
      .toolbar {
        toolbarItems
      }
      .mobileSettingsNavigation()
      .sheet(isPresented: $showingContentPicker) {
        ContentPickerSheet()
          .environment(\.mobilePalette, palette)
      }
      .sheet(isPresented: $showingInteropGuide) {
        InteropGuideSheet()
          .environment(\.mobilePalette, palette)
      }
      .sheet(item: $confirmPeer) { peer in
        SendConfirmSheet(peer: peer)
          .environment(\.mobilePalette, palette)
      }
      .alert(LocaleKeys.send.rename.title.tr(), isPresented: $showingRenameAlert) {
        TextField(LocaleKeys.send.rename.placeholder.tr(), text: $renameDraft)
        Button(LocaleKeys.common.save.tr()) {
          let trimmed = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
          if !trimmed.isEmpty {
            appState.deviceDisplayName = trimmed
            appState.showToast(LocaleKeys.toast.deviceRenamed.tr(trimmed))
          }
        }
        Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
      } message: {
        Text(LocaleKeys.send.rename.message.tr())
      }
    }
  }

  @ToolbarContentBuilder
  private var toolbarItems: some ToolbarContent {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        ToolbarItem(placement: .primaryAction) {
          Button {
            appState.triggerNearbyRefresh()
          } label: {
            MobileIcon(.refresh, size: 18)
              .foregroundColor(palette.fg)
          }
          .accessibilityLabel(LocaleKeys.send.nearby.refreshA11y.tr())
        }

        ToolbarSpacer(.fixed, placement: .primaryAction)

        ToolbarItem(placement: .primaryAction) {
          MobileSettingsGearButton {
            navigationPath.append(.root)
          }
        }
      } else {
        ToolbarItemGroup(placement: .primaryAction) {
          Button {
            appState.triggerNearbyRefresh()
          } label: {
            MobileIcon(.refresh, size: 18)
              .foregroundColor(palette.fg)
          }
          .accessibilityLabel(LocaleKeys.send.nearby.refreshA11y.tr())

          MobileSettingsGearButton {
            navigationPath.append(.root)
          }
        }
      }
    #else
      ToolbarItemGroup(placement: .primaryAction) {
        Button {
          appState.triggerNearbyRefresh()
        } label: {
          MobileIcon(.refresh, size: 18)
            .foregroundColor(palette.fg)
        }
        .accessibilityLabel("刷新附近设备")

        MobileSettingsGearButton {
          navigationPath.append(.root)
        }
      }
    #endif
  }

  private var nearbyDevicesCard: some View {
    MobileConcentricCard {
      VStack(alignment: .leading, spacing: 14) {
        // Top utility bar inside the card
        HStack(spacing: 8) {
          if sendController.isScanningNearby {
            ProgressView()
              .scaleEffect(0.8)
            Text(LocaleKeys.send.nearby.scanning.tr())
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          } else {
            Text(
              hasContentReady
                ? LocaleKeys.send.nearby.tapToSend.tr()
                : LocaleKeys.send.nearby.pickFirst.tr()
            )
            .font(.caption)
            .foregroundColor(palette.fgMuted)
          }

          Spacer()

          Button {
            if hasContentReady {
              appState.startMockWebSession(mode: .sendToWeb)
            } else {
              appState.showToast(LocaleKeys.toast.pickFilesForQr.tr(), icon: .qrCode)
            }
          } label: {
            HStack(spacing: 5) {
              MobileIcon(.qrCode, size: 15)
              Text(LocaleKeys.send.nearby.qrButton.tr())
                .font(.caption.weight(.semibold))
            }
            .foregroundColor(hasContentReady ? palette.accentText : palette.fgFaint)
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(hasContentReady ? palette.accentSurface : palette.fill, in: Capsule())
          }
          .buttonStyle(.plain)
          .accessibilityLabel(LocaleKeys.send.nearby.qrA11y.tr())
        }

        if let verifyTx = outboundVerificationTransfer, let code = verifyTx.verificationCode {
          HStack(spacing: 10) {
            MobileIcon(.shieldCheck, size: 17)
              .foregroundColor(palette.warnFg)
            VStack(alignment: .leading, spacing: 2) {
              Text(LocaleKeys.send.nearby.waitingConfirm.tr(verifyTx.peerDisplayName))
                .font(.caption.weight(.semibold))
                .foregroundColor(palette.fg)
              Text(LocaleKeys.send.nearby.verifyCodeHint.tr())
                .font(.caption2)
                .foregroundColor(palette.fgMuted)
            }
            Spacer()
            Text(code)
              .font(.headline.weight(.bold).monospacedDigit())
              .tracking(3)
              .foregroundColor(palette.warnFg)
          }
          .padding(12)
          .background(
            palette.warnSurface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        }

        if appState.visibleNearbyDevices.isEmpty {
          VStack(spacing: 10) {
            MobileIcon(.proximity, size: 28)
              .foregroundColor(palette.fgFaint)
            Text(LocaleKeys.send.nearby.emptyTitle.tr())
              .font(.subheadline.weight(.semibold))
              .foregroundColor(palette.fg)
            Text(LocaleKeys.send.nearby.emptySubtitle.tr())
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }
          .frame(maxWidth: .infinity)
          .padding(.vertical, 32)
        } else {
          LazyVGrid(columns: gridColumns, spacing: 14) {
            ForEach(appState.visibleNearbyDevices) { device in
              NearbyDeviceTile(
                device: device,
                activeTransfer: sendController.outgoingTransfersByPeer[device.id],
                isContentReady: hasContentReady
              ) {
                handleDeviceTap(device)
              }
            }
          }
        }
      }
      .padding(16)
    }
  }

  private func handleDeviceTap(_ device: MockNearbyDevice) {
    if let active = appState.outgoingTransfersByPeer[device.id], active.state.isInFlight {
      appState.cancelOutgoingTransfer(peerId: device.id)
      return
    }

    guard hasContentReady else {
      appState.showToast(LocaleKeys.toast.pickFilesFirst.tr(), icon: .paperclip)
      return
    }

    let preferredCheck = appState.precheckSend(
      items: appState.stagedItems,
      to: device,
      via: device.preferredProtocol
    )

    if device.supportedProtocols.count > 1 || !preferredCheck.isAllowed {
      confirmPeer = device
    } else {
      appState.startMockSend(to: device, protocolKind: device.preferredProtocol)
    }
  }
}
