import SwiftUI

#if os(iOS) && canImport(UIKit)
  import UIKit
#endif

private enum MobileGlobalModal: Identifiable {
  case keyMismatch(MockKeyMismatchAlert)
  case incomingOffer(MockIncomingOffer)
  case pinRetry(MockPinRetryContext)
  case webSession
  case pairing

  var id: String {
    switch self {
    case .keyMismatch(let alert): "keyMismatch:\(alert.id)"
    case .incomingOffer(let offer): "incomingOffer:\(offer.id)"
    case .pinRetry(let ctx): "pinRetry:\(ctx.id.uuidString)"
    case .webSession: "webSession"
    case .pairing: "pairing"
    }
  }
}

public struct MobileRootView: View {
  @EnvironmentObject private var appState: AppState

  public init() {}

  public var body: some View {
    MobileRootContentView(
      receiveController: appState.receiveController,
      sendController: appState.sendController
    )
  }
}

private struct MobileRootContentView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject var receiveController: ReceiveTransferController
  @ObservedObject var sendController: SendTransferController
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.colorScheme) private var systemColorScheme
  @StateObject private var tabBarVisibility = MobileTabBarVisibility()
  @State private var isKeyboardVisible = false

  private var effectiveScheme: ColorScheme {
    appState.themeMode.colorScheme ?? systemColorScheme
  }

  private var showsFloatingTabBar: Bool {
    !tabBarVisibility.isHidden && !isKeyboardVisible
  }

  var body: some View {
    let palette = appState.themeFamily.palette(for: effectiveScheme)

    ZStack(alignment: .bottom) {
      mainTabShell(palette: palette)

      if let toast = appState.toast {
        MobileToastBanner(toast.text, icon: toast.icon, isError: toast.isError)
          .padding(.horizontal, 20)
          .padding(.bottom, showsFloatingTabBar ? 82 : 24)
          .transition(.move(edge: .bottom).combined(with: .opacity))
          .zIndex(50)
      }
    }
    .animation(.spring(response: 0.3, dampingFraction: 0.86), value: appState.toast?.id)
    .tint(palette.accentText)
    .environment(\.mobilePalette, palette)
    .environment(\.mobileTabBarVisibility, tabBarVisibility)
    .environment(\.locale, Locale(identifier: appLocale.languageCode))
    .mobilePreferredColorScheme(appState.themeMode.colorScheme)
    .task {
      await appState.bootstrap()
    }
    .sheet(item: activeModalBinding) { modal in
      switch modal {
      case .keyMismatch(let alert):
        KeyMismatchAlertSheet(alert: alert)
          .environment(\.mobilePalette, palette)
      case .incomingOffer(let offer):
        IncomingOfferSheet(offer: offer)
          .environment(\.mobilePalette, palette)
      case .pinRetry(let context):
        PinPromptSheet(mode: .outboundTransfer(context))
          .environment(\.mobilePalette, palette)
      case .webSession:
        WebSessionSheet()
          .environment(\.mobilePalette, palette)
      case .pairing:
        PairingQRSheet()
          .environment(\.mobilePalette, palette)
      }
    }
  }

  private var activeModalBinding: Binding<MobileGlobalModal?> {
    Binding(
      get: {
        // Strict priority order: KeyMismatch > IncomingOffer > PinRetry > WebSession > Pairing.
        if let alert = appState.activeKeyMismatch {
          return .keyMismatch(alert)
        }
        if let offer = receiveController.presentedIncomingOfferSheet {
          return .incomingOffer(offer)
        }
        if let pin = sendController.pendingPinRetry {
          return .pinRetry(pin)
        }
        if appState.showingWebSessionSheet {
          return .webSession
        }
        if appState.showingPairingSheet || appState.activePairingChallenge != nil {
          return .pairing
        }
        return nil
      },
      set: { newValue in
        guard newValue == nil else { return }
        if appState.activeKeyMismatch != nil {
          // Non-dismissible; explicit button inside sheet clears it.
          return
        }
        if receiveController.presentedIncomingOfferSheet != nil {
          receiveController.presentedIncomingOfferSheet = nil
        } else if sendController.pendingPinRetry != nil {
          sendController.pendingPinRetry = nil
        } else if appState.showingWebSessionSheet {
          appState.showingWebSessionSheet = false
        } else if appState.showingPairingSheet || appState.activePairingChallenge != nil {
          appState.showingPairingSheet = false
          appState.activePairingChallenge = nil
        }
      }
    )
  }

  @ViewBuilder
  private func mainTabShell(palette: MobilePalette) -> some View {
    #if os(iOS)
      VStack(spacing: 0) {
        TabView(
          selection: Binding(
            get: { appState.tab },
            set: { appState.selectTab($0) }
          )
        ) {
          ReceiveView()
            .tag(MobileTab.receive)
            .mobileHideSystemTabBar()

          SendView()
            .tag(MobileTab.send)
            .mobileHideSystemTabBar()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)

        if showsFloatingTabBar {
          MobileFloatingTabBar(
            selection: Binding(
              get: { appState.tab },
              set: { appState.selectTab($0) }
            ),
            receiveBadgeCount: receiveController.pendingIncomingOffer != nil ? 1 : 0,
            sendBadgeCount: sendController.inFlightCount
          )
          .transition(.move(edge: .bottom).combined(with: .opacity))
        }
      }
      .background(palette.grouped.ignoresSafeArea())
      #if canImport(UIKit)
        .onReceive(
          NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)
        ) { notification in
          if let frame = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect,
            frame.height > 0
          {
            isKeyboardVisible = true
          }
        }
        .onReceive(
          NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)
        ) { _ in
          isKeyboardVisible = false
        }
      #endif
    #else
      TabView(
        selection: Binding(
          get: { appState.tab },
          set: { appState.selectTab($0) }
        )
      ) {
        ReceiveView()
          .tabItem {
            Label {
              Text(MobileTab.receive.label)
            } icon: {
              MobileTab.receive.symbol(selected: appState.tab == .receive).image
            }
          }
          .tag(MobileTab.receive)

        SendView()
          .tabItem {
            Label {
              Text(MobileTab.send.label)
            } icon: {
              MobileTab.send.symbol(selected: appState.tab == .send).image
            }
          }
          .tag(MobileTab.send)
      }
    #endif
  }
}

/// Floating two-tab capsule navigation bar (Receive / Send).
private struct MobileFloatingTabBar: View {
  @Environment(\.mobilePalette) private var palette
  @Binding var selection: MobileTab
  let receiveBadgeCount: Int
  let sendBadgeCount: Int
  @Namespace private var activePillNamespace

  var body: some View {
    HStack(spacing: 6) {
      ForEach(MobileTab.allCases) { tab in
        let isSelected = selection == tab
        let badge = tab == .receive ? receiveBadgeCount : sendBadgeCount

        Button {
          guard selection != tab else { return }
          withAnimation(.spring(response: 0.28, dampingFraction: 0.84)) {
            selection = tab
          }
        } label: {
          HStack(spacing: 7) {
            ZStack(alignment: .topTrailing) {
              MobileIcon(tab.symbol(selected: isSelected), size: 17)
              if badge > 0 && !isSelected {
                Circle()
                  .fill(palette.warn)
                  .frame(width: 7, height: 7)
                  .offset(x: 4, y: -3)
              }
            }

            Text(tab.label)
              .font(.subheadline.weight(isSelected ? .semibold : .medium))
              .lineLimit(1)
          }
          .foregroundColor(isSelected ? palette.onAccent : palette.fg)
          .frame(maxWidth: .infinity, minHeight: 46)
          .padding(.vertical, 3)
          .background {
            if isSelected {
              Capsule()
                .fill(palette.accent)
                .matchedGeometryEffect(id: "mobileFloatingTabSelection", in: activePillNamespace)
            }
          }
          .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(tab.label)
        .accessibilityIdentifier("mobile.tab.\(tab.rawValue)")
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : [.isButton])
      }
    }
    .padding(5)
    .background(palette.cell, in: Capsule())
    .overlay(
      Capsule()
        .stroke(palette.isDark ? palette.hairlineStrong : palette.separator, lineWidth: 0.75)
    )
    .shadow(
      color: Color.black.opacity(palette.isDark ? 0.36 : 0.08),
      radius: 14,
      x: 0,
      y: 6
    )
    .padding(.horizontal, MobileMetrics.horizontalInset)
    .padding(.top, 6)
    .padding(.bottom, 6)
    .accessibilityElement(children: .contain)
    .accessibilityLabel(LocaleKeys.tab.mainNavigation.tr())
  }
}
