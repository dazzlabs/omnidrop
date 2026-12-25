import DazzUI
import SwiftUI

/// DazzUI-powered DazzDrop Desktop Main Window (`main_window`):
/// Structured sidebar (`接收` | `发送` | `传输` | `网页` | `设置` + live protocol channel status),
/// DazzUI top toolbar with `SearchField` & action buttons, `Banner` notices,
/// stage + optional detail inspector, native DazzUI `StatusBar`, top-right incoming offer overlay,
/// and modal sheets.
struct DesktopRootView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject var themePrefs: DesktopThemePreferences
  let onOpenDropShelf: () -> Void
  let onConfirmQuit: () -> Void
  let onCancelQuit: () -> Void

  @Environment(\.theme) private var theme
  @State private var searchText: String = ""

  var body: some View {
    let vars = theme.vars

    ZStack(alignment: .topTrailing) {
      VStack(spacing: 0) {
        HStack(spacing: 0) {
          sidebarView
          Rectangle()
            .fill(vars.colorBorder)
            .frame(width: vars.strokeHairline)

          VStack(spacing: 0) {
            topToolbar
            if let notice = store.bannerNotice {
              bannerBar(notice)
            }
            Rectangle()
              .fill(vars.colorBorder)
              .frame(height: vars.strokeHairline)

            HStack(spacing: 0) {
              mainStage
                .frame(maxWidth: .infinity, maxHeight: .infinity)
              if let inspector = activeInspectorView {
                Rectangle()
                  .fill(vars.colorBorder)
                  .frame(width: vars.strokeHairline)
                inspector
              }
            }
          }
        }

        bottomStatusBar
      }
      .background(vars.colorSurface)

      if let topOffer = store.incomingOffers.first {
        IncomingOfferDialog(store: store, offer: topOffer)
          .padding(.top, 56)
          .padding(.trailing, 16)
          .transition(.move(edge: .trailing).combined(with: .opacity))
      }
    }
    .frame(minWidth: 880, minHeight: 580)
    .sheet(isPresented: $store.showPairingModal) {
      PairingModalView(store: store)
        .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
    }
    .sheet(isPresented: $store.showManualProbeModal) {
      ManualProbeModalView(store: store)
        .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
    }
    .sheet(isPresented: $store.showWebSessionModal) {
      WebSessionModalView(store: store)
        .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
    }
    .sheet(item: $store.pinPromptContext) { context in
      PinPromptModalView(store: store, context: context)
        .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
    }
    .sheet(item: $store.keyMismatchAlert) { mismatch in
      KeyMismatchAlertView(store: store, mismatch: mismatch)
        .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
    }
    .alert("确认退出 DazzDrop？", isPresented: $store.showQuitConfirmation) {
      SwiftUI.Button("取消", role: .cancel) {
        onCancelQuit()
      }
      SwiftUI.Button("退出并停止服务", role: .destructive) {
        onConfirmQuit()
      }
    } message: {
      Text(
        "退出应用将停止本地传输服务，并中止当前进行中的传输、网页会话及已连接的命令行会话；如需关闭窗口后继续保持后台运行，仅关闭窗口或改用后台守护模式即可。"
      )
    }
  }

  // MARK: - DazzUI Sidebar

  private var sidebarView: some View {
    let vars = theme.vars

    return VStack(alignment: .leading, spacing: 0) {
      HStack(spacing: vars.spacing2) {
        ZStack {
          RoundedRectangle(cornerRadius: vars.radiusSmall, style: .continuous)
            .fill(vars.colorPrimary[500])
            .frame(width: 28, height: 28)
          Image(systemName: "arrow.up.arrow.down")
            .font(.system(size: 13, weight: .bold))
            .foregroundStyle(Color.white)
        }
        VStack(alignment: .leading, spacing: 1) {
          Text("DazzDrop")
            .font(vars.labelMedium.font)
            .foregroundStyle(vars.colorContent)
          Text(store.identity?.displayName ?? "本机设备")
            .font(vars.captionSmall.font)
            .foregroundStyle(vars.colorContentMuted)
            .lineLimit(1)
        }
        Spacer(minLength: 0)
      }
      .padding(.horizontal, vars.spacing3)
      .padding(.top, vars.spacing3)
      .padding(.bottom, vars.spacing3)

      ScrollView {
        VStack(alignment: .leading, spacing: vars.spacing4) {
          VStack(alignment: .leading, spacing: vars.spacing05) {
            Text("工作台")
              .font(vars.labelTiny.font)
              .foregroundStyle(vars.colorContentMuted)
              .padding(.horizontal, vars.spacing2)
              .padding(.bottom, vars.spacing05)

            navRow(tab: .receive, badgeCount: store.incomingOffers.count, badgeTint: .primary)
            navRow(tab: .send, badgeCount: store.onlineDevices.count, badgeTint: .success)
            navRow(tab: .transfers, badgeCount: store.inFlightTransfers.count, badgeTint: .info)
            navRow(tab: .web, badgeCount: store.activeWebSessions.count, badgeTint: .neutral)
          }

          VStack(alignment: .leading, spacing: vars.spacing1) {
            Text("协议通道")
              .font(vars.labelTiny.font)
              .foregroundStyle(vars.colorContentMuted)
              .padding(.horizontal, vars.spacing2)

            ForEach(store.adapters) { adapter in
              HStack(spacing: vars.spacing15) {
                DazzUI.StatusDot(adapterStatusDot(adapter))
                Text(adapter.id.displayName)
                  .font(vars.captionMedium.font)
                  .foregroundStyle(vars.colorContentSubtle)
                  .lineLimit(1)
                Spacer(minLength: 4)
                if adapter.enabled {
                  DazzUI.Badge(
                    size: .small,
                    variant: .tinted,
                    tint: adapter.status == .available ? .success : .warning
                  ) {
                    Text(adapter.status == .available ? "就绪" : "受限")
                  }
                } else {
                  Text("关闭")
                    .font(vars.captionSmall.font)
                    .foregroundStyle(vars.colorContentFaint)
                }
              }
              .padding(.horizontal, vars.spacing2)
              .padding(.vertical, 3)
            }
          }
        }
        .padding(.horizontal, vars.spacing2)
        .padding(.bottom, vars.spacing3)
      }

      Rectangle()
        .fill(vars.colorBorder)
        .frame(height: vars.strokeHairline)

      VStack(spacing: vars.spacing1) {
        navRow(
          tab: .settings,
          badgeCount: store.hasDegradedEnabledAdapter ? 1 : 0,
          badgeTint: .warning,
          badgeOverride: store.hasDegradedEnabledAdapter ? "!" : nil
        )
      }
      .padding(vars.spacing2)
    }
    .frame(width: 212)
    .background(vars.colorSurfaceChrome)
  }

  private func navRow(
    tab: DesktopTab,
    badgeCount: Int = 0,
    badgeTint: Tint = .primary,
    badgeOverride: String? = nil
  ) -> some View {
    DazzUI.NavItem(
      active: store.selectedTab == tab,
      size: .medium,
      tint: .primary,
      action: { store.selectedTab = tab },
      icon: {
        Image(systemName: tab.symbolName)
          .font(.system(size: 13, weight: .medium))
      },
      label: {
        HStack(spacing: 6) {
          Text(tab.title)
          Spacer(minLength: 4)
          if badgeCount > 0 || badgeOverride != nil {
            DazzUI.Badge(size: .small, variant: .tinted, tint: badgeTint) {
              Text(badgeOverride ?? "\(min(badgeCount, 99))")
            }
          }
        }
      }
    )
  }

  private func adapterStatusDot(_ adapter: ProtocolAdapterState) -> TabStatus {
    guard adapter.enabled else { return .neutral }
    switch adapter.status {
    case .available: return .success
    case .degraded: return .warning
    case .unsupported, .disabled: return .neutral
    }
  }

  // MARK: - DazzUI Top Toolbar

  private var topToolbar: some View {
    let vars = theme.vars

    return HStack(spacing: vars.spacing25) {
      Text(toolbarTitle)
        .font(vars.titleSmall.font)
        .foregroundStyle(vars.colorContent)

      if store.selectedTab == .send || store.selectedTab == .transfers {
        DazzUI.SearchField(
          value: searchText,
          onValueChange: { searchText = $0 },
          placeholder: store.selectedTab == .send ? "搜索设备、短码或协议..." : "搜索传输记录...",
          size: .small,
          hint: { EmptyView() }
        )
        .frame(maxWidth: 250)
      }

      Spacer(minLength: vars.spacing2)

      DazzUI.Button(
        size: .small,
        variant: .outlined,
        tint: .neutral,
        leading: Image(systemName: "tray.full"),
        action: onOpenDropShelf
      ) {
        Text(
          store.activeDraft != nil
            ? "投放架 (\(store.activeDraft?.itemCount ?? 0))" : "投放架"
        )
      }

      if store.selectedTab == .send {
        DazzUI.Button(
          size: .small,
          variant: .outlined,
          tint: .neutral,
          leading: Image(systemName: "network"),
          action: { store.showManualProbeModal = true }
        ) {
          Text("手动探测")
        }
      }

      if store.selectedTab == .send || store.selectedTab == .receive {
        DazzUI.Button(
          size: .small,
          variant: .filled,
          tint: .primary,
          leading: Image(systemName: "qrcode"),
          action: { store.showPairingModal = true }
        ) {
          Text("配对设备")
        }
      }
    }
    .padding(.horizontal, vars.spacing4)
    .frame(height: 50)
    .background(vars.colorSurface)
  }

  private var toolbarTitle: String {
    switch store.selectedTab {
    case .receive: return "接收中心"
    case .send: return "发送与附近设备"
    case .transfers: return "传输与历史"
    case .web: return "网页会话"
    case .settings: return "偏好设置"
    }
  }

  // MARK: - Non-Blocking Banner Notice

  private func bannerBar(_ notice: BannerNotice) -> some View {
    let tint: Tint
    switch notice.tone {
    case .info: tint = .info
    case .success: tint = .success
    case .warning: tint = .warning
    case .error: tint = .danger
    }

    let actionView: AnyView? =
      notice.action != .none
      ? AnyView(
        DazzUI.Button(
          size: .small,
          variant: .outlined,
          tint: tint,
          action: { store.performRecoveryAction(notice.action) }
        ) {
          Text(actionButtonTitle(for: notice.action))
        }
      )
      : nil

    return DazzUI.Banner(
      notice.message,
      title: notice.title,
      tint: tint,
      action: actionView,
      dismissible: true,
      onDismiss: { store.bannerNotice = nil }
    )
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
    let vars = theme.vars

    switch store.phase {
    case .starting:
      VStack(spacing: vars.spacing3) {
        DazzUI.Spinner(size: .medium, tint: .primary, label: "正在启动本地传输服务")
        Text("正在启动本地传输服务...")
          .font(vars.bodySmall.font)
          .foregroundStyle(vars.colorContentMuted)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity)
    case .failed(let err):
      DazzUI.EmptyState(
        title: err.title,
        description: err.message,
        icon: {
          Image(systemName: "exclamationmark.triangle.fill")
            .font(.system(size: 28))
            .foregroundStyle(vars.colorStatusWarning)
        },
        action: {
          DazzUI.Button(
            size: .medium,
            variant: .filled,
            tint: .primary,
            action: { Task { await store.reconnect() } }
          ) {
            Text("重试连接")
          }
        }
      )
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
        SettingsView(store: store, themePrefs: themePrefs)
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

  // MARK: - DazzUI Bottom Status Bar

  private var bottomStatusBar: some View {
    let discoverable = store.settings?.discoverable ?? true

    return DazzUI.StatusBar(interactive: true) {
      DazzUI.StatusBarSection(.leading) {
        DazzUI.StatusBarItem(
          store.identity?.displayName ?? "DazzDrop",
          dot: store.phase == .connected ? .success : .warning
        )
        DazzUI.StatusBarItem(
          discoverable ? "附近可见" : "已隐藏",
          dot: discoverable ? .primary : .neutral,
          help: "点击切换本机可见性",
          action: {
            Task { await store.toggleDiscoverable(!discoverable) }
          }
        )
        DazzUI.StatusBarItem(
          "已启用 \(store.enabledAdaptersCount) 种协议",
          dot: store.hasDegradedEnabledAdapter ? .warning : nil,
          help: "打开协议设置",
          action: { store.navigateToSettings(section: "protocols") }
        )
      }
      DazzUI.StatusBarSection(.trailing) {
        DazzUI.StatusBarItem(
          "\(store.runtimeModeSummary) · \(themePrefs.family.displayName)"
        )
      }
    }
  }
}
