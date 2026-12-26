import DazzUI
import SwiftUI

/// Mobile-aligned compact dual-mode Desktop Main Window (`main_window`):
/// - Clean top header with large app title + circular icon actions (no 5-tab sidebar)
/// - Push-style sub-page stack (`visibility`, `recentFiles`, `settings`, `webSessions`, detail views)
/// - Floating bottom capsule two-tab switcher (`接收` | `发送`) on root tabs
/// - Non-blocking DazzUI banner, top-right incoming offer card (when away from Receive),
///   minimal bottom status bar, and strict modal hierarchy.
struct DesktopRootView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject var themePrefs: DesktopThemePreferences
  @ObservedObject private var appLocale = AppLocale.shared
  let onOpenDropShelf: () -> Void
  let onConfirmQuit: () -> Void
  let onCancelQuit: () -> Void

  @Environment(\.theme) private var theme
  @State private var searchText: String = ""

  private var isAtRoot: Bool {
    store.routeStack.isEmpty
  }

  private var showsFloatingOfferOverlay: Bool {
    guard !store.incomingOffers.isEmpty else { return false }
    // On the root Receive tab, ReceiveRadarCardView renders the offer inline.
    if isAtRoot && store.selectedTab == .receive {
      return false
    }
    return true
  }

  var body: some View {
    let vars = theme.vars

    ZStack(alignment: .topTrailing) {
      VStack(spacing: 0) {
        topHeaderBar

        if let notice = store.bannerNotice {
          bannerBar(notice)
            .padding(.horizontal, DesktopLayout.horizontalInset)
            .padding(.bottom, 8)
        }

        ZStack(alignment: .bottom) {
          mainStage
            .frame(maxWidth: .infinity, maxHeight: .infinity)

          if isAtRoot && (store.phase == .connected || store.phase == .reconnecting) {
            DesktopFloatingTabBar(
              selection: Binding(
                get: { store.selectedTab },
                set: { store.selectTab($0) }
              ),
              receiveBadgeCount: store.incomingOffers.count,
              sendBadgeCount: store.inFlightOutgoingCount
            )
            .transition(.move(edge: .bottom).combined(with: .opacity))
          }
        }

        bottomStatusBar
      }
      .background(vars.colorSurfaceGrouped)

      if showsFloatingOfferOverlay, let topOffer = store.incomingOffers.first {
        IncomingOfferDialog(store: store, offer: topOffer)
          .padding(.top, 60)
          .padding(.trailing, 16)
          .transition(.move(edge: .trailing).combined(with: .opacity))
      }
    }
    .frame(minWidth: 460, minHeight: 620)
    .animation(.spring(response: 0.28, dampingFraction: 0.86), value: store.routeStack)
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
    .alert(LocaleKeys.quit.title.tr(), isPresented: $store.showQuitConfirmation) {
      SwiftUI.Button(LocaleKeys.common.cancel.tr(), role: .cancel) {
        onCancelQuit()
      }
      SwiftUI.Button(LocaleKeys.quit.confirm.tr(), role: .destructive) {
        onConfirmQuit()
      }
    } message: {
      Text(LocaleKeys.quit.message.tr())
    }
  }

  // MARK: - Top Header Bar

  private var topHeaderBar: some View {
    let vars = theme.vars

    return HStack(spacing: 10) {
      if let route = store.currentRoute {
        SwiftUI.Button {
          store.popRoute()
        } label: {
          HStack(spacing: 5) {
            Image(systemName: "chevron.left")
              .font(.system(size: 12, weight: .bold))
            Text(LocaleKeys.common.back.tr())
              .font(.subheadline.weight(.semibold))
          }
          .foregroundStyle(vars.colorContent)
          .padding(.horizontal, 12)
          .padding(.vertical, 7)
          .background(vars.colorSurfaceRaised, in: Capsule())
          .overlay(
            Capsule().stroke(vars.colorBorderMuted, lineWidth: vars.strokeHairline)
          )
        }
        .buttonStyle(.plain)

        Text(routeTitle(route))
          .font(.title3.weight(.bold))
          .foregroundStyle(vars.colorContent)
          .lineLimit(1)

        Spacer(minLength: 8)

        routeTrailingActions(route)
      } else {
        Text(LocaleKeys.app.name.tr())
          .font(.system(size: 24, weight: .bold))
          .foregroundStyle(vars.colorContent)

        Spacer(minLength: 8)

        rootTrailingActions
      }
    }
    .padding(.horizontal, DesktopLayout.horizontalInset)
    .padding(.top, 14)
    .padding(.bottom, 10)
    .frame(maxWidth: DesktopLayout.maxStageWidth)
    .frame(maxWidth: .infinity)
  }

  @ViewBuilder
  private var rootTrailingActions: some View {
    HStack(spacing: 8) {
      if store.selectedTab == .receive {
        DesktopCircleIconButton(
          symbol: "qrcode.viewfinder",
          helpText: LocaleKeys.toolbar.pairDevice.tr()
        ) {
          store.showPairingModal = true
        }
      } else {
        DesktopCircleIconButton(
          symbol: "arrow.clockwise",
          helpText: LocaleKeys.send.refreshDiscovery.tr()
        ) {
          Task { await store.refreshDiscovery() }
        }

        DesktopCircleIconButton(
          symbol: "network",
          helpText: LocaleKeys.toolbar.manualProbe.tr()
        ) {
          store.showManualProbeModal = true
        }
      }

      DesktopCircleIconButton(
        symbol: "tray.full",
        helpText: LocaleKeys.app.dropShelf.tr(),
        badgeCount: Int(store.activeDraft?.itemCount ?? 0),
        action: onOpenDropShelf
      )

      DesktopCircleIconButton(
        symbol: "gearshape",
        helpText: LocaleKeys.nav.tab.settings.tr(),
        badgeCount: store.hasDegradedEnabledAdapter ? 1 : 0
      ) {
        store.navigateToSettings()
      }
    }
  }

  @ViewBuilder
  private func routeTrailingActions(_ route: DesktopRoute) -> some View {
    switch route {
    case .recentFiles:
      DazzUI.SearchField(
        value: searchText,
        onValueChange: { searchText = $0 },
        placeholder: LocaleKeys.toolbar.search.transfers.tr(),
        size: .small,
        hint: { EmptyView() }
      )
      .frame(maxWidth: 200)
    case .webSessions:
      DesktopCircleIconButton(
        symbol: "plus",
        helpText: LocaleKeys.web.createButton.tr()
      ) {
        store.focusedWebSessionId = nil
        store.showWebSessionModal = true
      }
    default:
      EmptyView()
    }
  }

  private func routeTitle(_ route: DesktopRoute) -> String {
    switch route {
    case .visibility: return LocaleKeys.receive.visibility.title.tr()
    case .recentFiles: return LocaleKeys.receive.recent.cardTitle.tr()
    case .settings: return LocaleKeys.toolbar.title.settings.tr()
    case .webSessions: return LocaleKeys.toolbar.title.web.tr()
    case .deviceDetail(let deviceId):
      return store.devices.first(where: { $0.deviceId == deviceId })?.displayName
        ?? LocaleKeys.common.nearbyDevice.tr()
    case .transferDetail:
      return LocaleKeys.transfers.inspector.title.tr()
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
    .frame(maxWidth: DesktopLayout.maxStageWidth)
  }

  private func actionButtonTitle(for action: ErrorRecoveryAction) -> String {
    switch action {
    case .openSettingsProtocols: return LocaleKeys.recovery.openProtocols.tr()
    case .openSettingsNetwork: return LocaleKeys.recovery.openNetwork.tr()
    case .openSettingsReceive: return LocaleKeys.recovery.openReceive.tr()
    case .openSystemSettings: return LocaleKeys.recovery.openSystem.tr()
    case .reconnectRuntime: return LocaleKeys.recovery.reconnect.tr()
    case .retry: return LocaleKeys.common.gotIt.tr()
    case .none: return ""
    }
  }

  // MARK: - Main Stage

  @ViewBuilder
  private var mainStage: some View {
    let vars = theme.vars

    switch store.phase {
    case .starting:
      VStack(spacing: vars.spacing3) {
        DazzUI.Spinner(size: .medium, tint: .primary, label: LocaleKeys.status.startingRuntime.tr())
        Text(LocaleKeys.status.startingRuntime.tr())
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
            Text(LocaleKeys.status.retryConnect.tr())
          }
        }
      )
      .frame(maxWidth: .infinity, maxHeight: .infinity)

    case .connected, .reconnecting:
      if let route = store.currentRoute {
        routeDestination(route)
      } else {
        switch store.selectedTab {
        case .receive:
          ReceiveHubView(store: store)
        case .send:
          SendDevicesView(store: store, onOpenDropShelf: onOpenDropShelf)
        }
      }
    }
  }

  @ViewBuilder
  private func routeDestination(_ route: DesktopRoute) -> some View {
    switch route {
    case .visibility:
      VisibilitySettingsView(store: store)
    case .recentFiles:
      TransfersHistoryView(store: store, searchText: searchText)
    case .settings:
      SettingsView(store: store, themePrefs: themePrefs)
    case .webSessions:
      WebSessionView(store: store)
    case .deviceDetail(let deviceId):
      if let device = store.devices.first(where: { $0.deviceId == deviceId }) {
        DeviceDetailInspector(store: store, device: device)
      } else {
        Color.clear.onAppear { store.popRoute() }
      }
    case .transferDetail(let transferId):
      if let transfer =
        store.transferDetails[transferId]
        ?? store.activeTransfers.first(where: { $0.transferId == transferId })
        ?? store.historyTransfers.first(where: { $0.transferId == transferId })
      {
        TransferDetailInspector(store: store, transfer: transfer)
      } else {
        Color.clear.onAppear { store.popRoute() }
      }
    }
  }

  // MARK: - Minimal Bottom Status Bar

  private var bottomStatusBar: some View {
    let discoverable = store.settings?.discoverable ?? true

    return DazzUI.StatusBar(interactive: true) {
      DazzUI.StatusBarSection(.leading) {
        DazzUI.StatusBarItem(
          discoverable ? LocaleKeys.status.visibleNearby.tr() : LocaleKeys.status.hidden.tr(),
          dot: discoverable ? .success : .neutral,
          help: LocaleKeys.status.toggleVisibilityHelp.tr(),
          action: {
            Task { await store.toggleDiscoverable(!discoverable) }
          }
        )
        DazzUI.StatusBarItem(
          LocaleKeys.status.protocolsEnabled.tr(store.enabledAdaptersCount),
          dot: store.hasDegradedEnabledAdapter ? .warning : nil,
          help: LocaleKeys.status.openProtocolSettingsHelp.tr(),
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

/// Floating two-tab capsule switcher (`接收` | `发送`) mirroring Mobile's `MobileFloatingTabBar`,
/// powered by active DazzUI theme tokens.
private struct DesktopFloatingTabBar: View {
  @Environment(\.theme) private var theme
  @Binding var selection: DesktopTab
  let receiveBadgeCount: Int
  let sendBadgeCount: Int
  @Namespace private var activePillNamespace

  var body: some View {
    let vars = theme.vars

    HStack(spacing: 6) {
      ForEach(DesktopTab.allCases) { tab in
        let isSelected = selection == tab
        let badge = tab == .receive ? receiveBadgeCount : sendBadgeCount

        SwiftUI.Button {
          guard selection != tab else { return }
          withAnimation(.spring(response: 0.28, dampingFraction: 0.84)) {
            selection = tab
          }
        } label: {
          HStack(spacing: 7) {
            ZStack(alignment: .topTrailing) {
              Image(systemName: tab.symbolName(selected: isSelected))
                .font(.system(size: 15, weight: .semibold))
              if badge > 0 && !isSelected {
                Circle()
                  .fill(vars.colorStatusWarning)
                  .frame(width: 7, height: 7)
                  .offset(x: 4, y: -3)
              }
            }

            Text(tab.title)
              .font(.subheadline.weight(isSelected ? .semibold : .medium))
              .lineLimit(1)
          }
          .foregroundStyle(isSelected ? vars.colorOnAccent : vars.colorContent)
          .frame(maxWidth: .infinity, minHeight: 42)
          .padding(.vertical, 2)
          .background {
            if isSelected {
              Capsule()
                .fill(vars.colorPrimary[500])
                .matchedGeometryEffect(id: "desktopFloatingTabSelection", in: activePillNamespace)
            }
          }
          .contentShape(Capsule())
        }
        .buttonStyle(.plain)
      }
    }
    .padding(5)
    .background(vars.colorSurfaceRaised, in: Capsule())
    .overlay(
      Capsule()
        .stroke(vars.colorBorder, lineWidth: vars.strokeHairline)
    )
    .shadow(color: Color.black.opacity(0.14), radius: 14, x: 0, y: 6)
    .frame(maxWidth: 320)
    .padding(.horizontal, DesktopLayout.horizontalInset)
    .padding(.bottom, 14)
  }
}
