import SwiftUI

/// Top-right Settings gear button shared across primary tabs.
public struct MobileSettingsGearButton: View {
  @Environment(\.mobilePalette) private var palette
  public let onOpen: (() -> Void)?

  public init(onOpen: (() -> Void)? = nil) {
    self.onOpen = onOpen
  }

  public var body: some View {
    if let onOpen {
      Button(action: onOpen) {
        MobileIcon(.settings, size: 19)
          .foregroundColor(palette.fg)
      }
      .accessibilityLabel(LocaleKeys.settings.title.tr())
    } else {
      NavigationLink(value: MobileSettingsRoute.root) {
        MobileIcon(.settings, size: 19)
          .foregroundColor(palette.fg)
      }
      .accessibilityLabel(LocaleKeys.settings.title.tr())
    }
  }
}

/// Tracks active pushed secondary views so the floating bottom tab bar
/// hides smoothly across nested navigation and restores cleanly on pop.
@MainActor
final class MobileTabBarVisibility: ObservableObject {
  @Published private(set) var isHidden = false
  private var hiddenTokens: Set<UUID> = []

  func setHidden(_ hidden: Bool, token: UUID) {
    if hidden {
      hiddenTokens.insert(token)
    } else {
      hiddenTokens.remove(token)
    }
    let nextHidden = !hiddenTokens.isEmpty
    if isHidden != nextHidden {
      isHidden = nextHidden
    }
  }
}

private struct MobileTabBarVisibilityKey: EnvironmentKey {
  static let defaultValue: MobileTabBarVisibility? = nil
}

extension EnvironmentValues {
  var mobileTabBarVisibility: MobileTabBarVisibility? {
    get { self[MobileTabBarVisibilityKey.self] }
    set { self[MobileTabBarVisibilityKey.self] = newValue }
  }
}

private struct MobileTabBarHiddenRegistrationModifier: ViewModifier {
  @Environment(\.mobileTabBarVisibility) private var visibility
  @State private var token = UUID()

  func body(content: Content) -> some View {
    content
      .onAppear {
        visibility?.setHidden(true, token: token)
      }
      .onDisappear {
        visibility?.setHidden(false, token: token)
      }
  }
}

private struct MobileSettingsNavigationModifier: ViewModifier {
  func body(content: Content) -> some View {
    content
      .mobileHideSystemTabBar()
      .navigationDestination(for: MobileSettingsRoute.self) { route in
        destinationView(for: route)
          .mobileHideTabBar()
          .mobileHideSystemTabBar()
          .modifier(MobileTabBarHiddenRegistrationModifier())
      }
  }

  @ViewBuilder
  private func destinationView(for route: MobileSettingsRoute) -> some View {
    switch route {
    case .root:
      SettingsView()
    case .visibility:
      VisibilitySettingsView()
    case .protocols:
      ProtocolsSettingsView()
    case .trustedDevices:
      TrustedDevicesView()
    case .appearance:
      AppearanceSettingsView()
    case .transferStorage:
      TransferStorageSettingsView()
    case .recentFiles:
      RecentFilesView()
    case .about:
      AboutSettingsView()
    }
  }
}

extension View {
  @ViewBuilder
  func mobileHideSystemTabBar() -> some View {
    #if os(iOS)
      if #available(iOS 18.0, *) {
        self.toolbarVisibility(.hidden, for: .tabBar)
      } else {
        self.toolbar(.hidden, for: .tabBar)
      }
    #else
      self
    #endif
  }

  @ViewBuilder
  func mobilePrimaryTitle(compact: Bool = false) -> some View {
    #if os(iOS)
      toolbarTitleDisplayMode(compact ? .inline : .inlineLarge)
    #else
      toolbarTitleDisplayMode(compact ? .inline : .large)
    #endif
  }

  /// Registers hierarchical Settings & Recent Files routes on a tab's `NavigationStack`
  /// and hides the floating bottom bar while pushed.
  public func mobileSettingsNavigation() -> some View {
    modifier(MobileSettingsNavigationModifier())
  }
}
