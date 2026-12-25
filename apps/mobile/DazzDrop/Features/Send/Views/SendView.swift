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

          // Section 1: 设备的显示名称
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader("设备的显示名称")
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

          // Section 2: 选择要分享的文件
          FileSelectionCard(sendController: sendController) {
            showingContentPicker = true
          }

          // Section 3: 发送到附近的设备
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader(
              "发送到附近的设备",
              trailing: sendController.isScanningNearby
                ? "正在刷新…" : "已发现 \(appState.visibleNearbyDevices.count) 台"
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
      .navigationTitle("DazzDrop")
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
      .alert("修改设备名称", isPresented: $showingRenameAlert) {
        TextField("设备名称", text: $renameDraft)
        Button("保存") {
          let trimmed = renameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
          if !trimmed.isEmpty {
            appState.deviceDisplayName = trimmed
            appState.showToast("设备名称已更新为「\(trimmed)」")
          }
        }
        Button("取消", role: .cancel) {}
      } message: {
        Text("附近设备在发现或接收时会看到这个名称。")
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
          .accessibilityLabel("刷新附近设备")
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
          .accessibilityLabel("刷新附近设备")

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
            Text("正在扫描附近设备…")
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          } else {
            Text(hasContentReady ? "轻点设备即可发送" : "请先选择要分享的文件")
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }

          Spacer()

          Button {
            if hasContentReady {
              appState.startMockWebSession(mode: .sendToWeb)
            } else {
              appState.showToast("请先选择要分享的文件，再生成二维码", icon: .qrCode)
            }
          } label: {
            HStack(spacing: 5) {
              MobileIcon(.qrCode, size: 15)
              Text("二维码")
                .font(.caption.weight(.semibold))
            }
            .foregroundColor(hasContentReady ? palette.accentText : palette.fgFaint)
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(hasContentReady ? palette.accentSurface : palette.fill, in: Capsule())
          }
          .buttonStyle(.plain)
          .accessibilityLabel("使用二维码分享")
        }

        if let verifyTx = outboundVerificationTransfer, let code = verifyTx.verificationCode {
          HStack(spacing: 10) {
            MobileIcon(.shieldCheck, size: 17)
              .foregroundColor(palette.warnFg)
            VStack(alignment: .leading, spacing: 2) {
              Text("正在等待 \(verifyTx.peerDisplayName) 确认")
                .font(.caption.weight(.semibold))
                .foregroundColor(palette.fg)
              Text("请核对对方屏幕显示的短核验码一致")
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
            Text("未发现附近设备")
              .font(.subheadline.weight(.semibold))
              .foregroundColor(palette.fg)
            Text("请确认对方已开启接收页面或位于同一局域网")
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
      appState.showToast("请先选择要分享的文件或文本", icon: .paperclip)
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
