import SwiftUI

/// Variant D Emerald Teal Main Window (`main_window`):
/// Compact vertical icon-rail sidebar (`接收` | `发送` | `传输` | `网页` + bottom `设置`),
/// top toolbar, stage + optional 260px detail inspector, persistent 44px bottom status bar,
/// top-right incoming offer card overlay, and modal sheets.
struct DesktopRootView: View {
  @ObservedObject var store: RuntimeStore
  let onOpenDropShelf: () -> Void
  let onConfirmQuit: () -> Void
  let onCancelQuit: () -> Void

  @State private var searchText: String = ""

  var body: some View {
    ZStack(alignment: .topTrailing) {
      VStack(spacing: 0) {
        HStack(spacing: 0) {
          iconRailSidebar
          Divider()
          VStack(spacing: 0) {
            topToolbar
            if let notice = store.bannerNotice {
              bannerBar(notice)
            }
            Divider()
            HStack(spacing: 0) {
              mainStage
                .frame(maxWidth: .infinity, maxHeight: .infinity)
              if let inspector = activeInspectorView {
                Divider()
                inspector
              }
            }
          }
        }
        Divider()
        bottomStatusBar
      }
      .background(DesignTokens.surfaceStage)

      if let topOffer = store.incomingOffers.first {
        IncomingOfferDialog(store: store, offer: topOffer)
          .padding(.top, 54)
          .padding(.trailing, 16)
          .transition(.move(edge: .trailing).combined(with: .opacity))
      }
    }
    .frame(minWidth: 840, minHeight: 560)
    .sheet(isPresented: $store.showPairingModal) {
      PairingModalView(store: store)
    }
    .sheet(isPresented: $store.showManualProbeModal) {
      ManualProbeModalView(store: store)
    }
    .sheet(isPresented: $store.showWebSessionModal) {
      WebSessionModalView(store: store)
    }
    .sheet(item: $store.pinPromptContext) { context in
      PinPromptModalView(store: store, context: context)
    }
    .sheet(item: $store.keyMismatchAlert) { mismatch in
      KeyMismatchAlertView(store: store, mismatch: mismatch)
    }
    .alert("确认退出 OmniDrop？", isPresented: $store.showQuitConfirmation) {
      Button("取消", role: .cancel) {
        onCancelQuit()
      }
      Button("退出并停止服务", role: .destructive) {
        onConfirmQuit()
      }
    } message: {
      Text(
        "退出应用将停止本地传输服务，并中止当前进行中的传输、网页会话及已连接的命令行会话；如需关闭窗口后继续保持后台运行，仅关闭窗口或改用后台守护模式即可。"
      )
    }
  }

  // MARK: - Vertical Icon Rail Sidebar

  private var iconRailSidebar: some View {
    VStack(spacing: 8) {
      ZStack {
        RoundedRectangle(cornerRadius: 11)
          .fill(DesignTokens.brandPrimary)
          .frame(width: 38, height: 38)
        Image(systemName: "arrow.up.arrow.down")
          .font(.system(size: 16, weight: .bold))
          .foregroundColor(.white)
      }
      .padding(.top, 14)
      .padding(.bottom, 8)

      railButton(tab: .receive, badgeCount: store.incomingOffers.count)
      railButton(tab: .send, badgeCount: store.onlineDevices.count)
      railButton(tab: .transfers, badgeCount: store.inFlightTransfers.count)
      railButton(tab: .web, badgeCount: store.activeWebSessions.count)

      Spacer()

      railButton(
        tab: .settings, badgeCount: store.hasDegradedEnabledAdapter ? 1 : 0,
        isWarning: store.hasDegradedEnabledAdapter
      )
      .padding(.bottom, 12)
    }
    .frame(width: DesignTokens.railWidth)
    .background(DesignTokens.surfaceSoft)
  }

  private func railButton(tab: DesktopTab, badgeCount: Int = 0, isWarning: Bool = false)
    -> some View
  {
    let selected = store.selectedTab == tab
    return Button {
      store.selectedTab = tab
    } label: {
      ZStack(alignment: .topTrailing) {
        VStack(spacing: 4) {
          Image(systemName: tab.symbolName)
            .font(.system(size: 17, weight: selected ? .semibold : .regular))
          Text(tab.title)
            .font(.caption2.weight(selected ? .semibold : .medium))
        }
        .foregroundColor(selected ? DesignTokens.brandAccent : DesignTokens.inkMuted)
        .frame(width: 58, height: 50)
        .background(
          selected ? DesignTokens.brandTint : Color.clear,
          in: RoundedRectangle(cornerRadius: 10)
        )

        if badgeCount > 0 {
          Text(isWarning ? "!" : "\(min(badgeCount, 99))")
            .font(.system(size: 9, weight: .bold))
            .foregroundColor(.white)
            .padding(.horizontal, 5)
            .padding(.vertical, 1)
            .background(
              isWarning ? DesignTokens.statusWarning : DesignTokens.brandPrimary,
              in: RoundedRectangle(cornerRadius: 999)
            )
            .offset(x: -2, y: 2)
        }
      }
    }
    .buttonStyle(.plain)
  }

  // MARK: - Top Toolbar

  private var topToolbar: some View {
    HStack(spacing: 12) {
      Text(toolbarTitle)
        .font(.title3.weight(.semibold))
        .foregroundColor(DesignTokens.inkPrimary)

      if store.selectedTab == .send || store.selectedTab == .transfers {
        HStack(spacing: 6) {
          Image(systemName: "magnifyingglass")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          TextField(
            store.selectedTab == .send ? "搜索设备或协议..." : "搜索传输记录...",
            text: $searchText
          )
          .textFieldStyle(.plain)
          .font(.subheadline)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .frame(maxWidth: 230)
        .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
      }

      Spacer()

      Button {
        onOpenDropShelf()
      } label: {
        HStack(spacing: 5) {
          Image(systemName: "tray.full")
          Text(
            store.activeDraft != nil
              ? "投放架 (\(store.activeDraft?.itemCount ?? 0))" : "投放架"
          )
        }
        .font(.caption.weight(.medium))
      }
      .controlSize(.small)

      if store.selectedTab == .send || store.selectedTab == .receive {
        Button {
          store.showPairingModal = true
        } label: {
          Label("配对设备", systemImage: "qrcode")
            .font(.caption.weight(.medium))
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .controlSize(.small)
      }
    }
    .padding(.horizontal, 18)
    .frame(height: 52)
    .background(DesignTokens.surfacePaper)
  }

  private var toolbarTitle: String {
    switch store.selectedTab {
    case .receive: return "接收中心"
    case .send: return "发送与附近设备"
    case .transfers: return "传输与历史"
    case .web: return "网页会话"
    case .settings: return "设置"
    }
  }

  // MARK: - Non-Blocking Banner Notice

  private func bannerBar(_ notice: BannerNotice) -> some View {
    let tint: Color
    let accent: Color
    switch notice.tone {
    case .info:
      tint = DesignTokens.brandTint
      accent = DesignTokens.brandAccent
    case .success:
      tint = DesignTokens.brandTint
      accent = DesignTokens.statusSuccess
    case .warning:
      tint = DesignTokens.statusWarningTint
      accent = DesignTokens.statusWarning
    case .error:
      tint = DesignTokens.statusDangerTint
      accent = DesignTokens.statusDanger
    }

    return HStack(spacing: 10) {
      Image(systemName: notice.tone == .error ? "exclamationmark.circle.fill" : "info.circle.fill")
        .foregroundColor(accent)
      VStack(alignment: .leading, spacing: 1) {
        Text(notice.title)
          .font(.caption.weight(.semibold))
          .foregroundColor(DesignTokens.inkPrimary)
        Text(notice.message)
          .font(.caption2)
          .foregroundColor(DesignTokens.inkMuted)
          .lineLimit(2)
      }
      Spacer()
      if notice.action != .none {
        Button(actionButtonTitle(for: notice.action)) {
          store.performRecoveryAction(notice.action)
        }
        .controlSize(.small)
      }
      Button {
        store.bannerNotice = nil
      } label: {
        Image(systemName: "xmark")
          .font(.caption2)
          .foregroundColor(DesignTokens.inkMuted)
      }
      .buttonStyle(.plain)
    }
    .padding(.horizontal, 16)
    .padding(.vertical, 8)
    .background(tint)
  }

  private func actionButtonTitle(for action: ErrorRecoveryAction) -> String {
    switch action {
    case .openSettingsProtocols: return "协议设置"
    case .openSettingsNetwork: return "网络设置"
    case .openSettingsReceive: return "接收设置"
    case .openSystemSettings: return "系统设置"
    case .reconnectRuntime: return "重新连接"
    case .retry: return "知道了"
    case .none: return ""
    }
  }

  // MARK: - Stage & Right Inspector

  @ViewBuilder
  private var mainStage: some View {
    switch store.phase {
    case .starting:
      VStack(spacing: 12) {
        ProgressView()
          .tint(DesignTokens.brandPrimary)
        Text("正在启动本地传输服务...")
          .font(.subheadline)
          .foregroundColor(DesignTokens.inkMuted)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    case .failed(let err):
      VStack(spacing: 12) {
        Image(systemName: "exclamationmark.triangle.fill")
          .font(.system(size: 32))
          .foregroundColor(DesignTokens.statusWarning)
        Text(err.title)
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Text(err.message)
          .font(.subheadline)
          .foregroundColor(DesignTokens.inkMuted)
        Button("重试连接") {
          Task { await store.reconnect() }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
      }
      .padding(32)
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    case .connected, .reconnecting:
      switch store.selectedTab {
      case .receive:
        ReceiveHubView(store: store)
      case .send:
        SendDevicesView(store: store, searchText: searchText, onOpenDropShelf: onOpenDropShelf)
      case .transfers:
        TransfersHistoryView(store: store, searchText: searchText)
      case .web:
        WebSessionView(store: store)
      case .settings:
        SettingsView(store: store)
      }
    }
  }

  private var activeInspectorView: AnyView? {
    switch store.selectedTab {
    case .send:
      if let device = store.selectedDevice {
        return AnyView(DeviceDetailInspector(store: store, device: device))
      }
      return nil
    case .receive, .transfers:
      if let transfer = store.selectedTransfer {
        return AnyView(TransferDetailInspector(store: store, transfer: transfer))
      }
      return nil
    case .web, .settings:
      return nil
    }
  }

  // MARK: - Persistent 44px Bottom Status Bar

  private var bottomStatusBar: some View {
    HStack(spacing: 12) {
      HStack(spacing: 6) {
        Circle()
          .fill(store.phase == .connected ? DesignTokens.statusSuccess : DesignTokens.statusWarning)
          .frame(width: 7, height: 7)
        Text(store.identity?.displayName ?? "OmniDrop")
          .font(.caption.weight(.semibold))
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(1)
      }

      Divider()
        .frame(height: 16)

      Button {
        let current = store.settings?.discoverable ?? true
        Task { await store.toggleDiscoverable(!current) }
      } label: {
        StatusPillView(
          text: (store.settings?.discoverable ?? true) ? "附近可见" : "已隐藏",
          color: (store.settings?.discoverable ?? true)
            ? DesignTokens.brandPrimary : DesignTokens.inkMuted
        )
      }
      .buttonStyle(.plain)

      Button {
        store.navigateToSettings(section: "protocols")
      } label: {
        HStack(spacing: 4) {
          Text("已启用 \(store.enabledAdaptersCount) 种协议")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          if store.hasDegradedEnabledAdapter {
            Image(systemName: "exclamationmark.triangle.fill")
              .font(.caption2)
              .foregroundColor(DesignTokens.statusWarning)
          }
        }
      }
      .buttonStyle(.plain)

      Spacer()

      HStack(spacing: 6) {
        Image(systemName: store.isHostingRuntime ? "desktopcomputer" : "link.circle")
          .font(.caption2)
          .foregroundColor(DesignTokens.inkMuted)
        Text(store.runtimeModeSummary)
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
    }
    .padding(.horizontal, 16)
    .frame(height: DesignTokens.statusBarHeight)
    .background(DesignTokens.surfacePaper)
  }
}
