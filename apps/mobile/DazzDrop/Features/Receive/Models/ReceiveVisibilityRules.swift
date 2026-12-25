import Foundation

/// Persistent visibility scope when background discoverability is enabled.
public enum VisibilityScope: String, CaseIterable, Identifiable, Codable, Sendable {
  case trustedOnly = "trusted_only"
  case everyoneTenMinutes = "everyone_10m"
  case everyoneAlways = "everyone_always"

  public var id: String { rawValue }

  public var title: String {
    switch self {
    case .trustedOnly: LocaleKeys.visibility.trustedOnly.title.tr()
    case .everyoneTenMinutes: LocaleKeys.visibility.everyone10m.title.tr()
    case .everyoneAlways: LocaleKeys.visibility.everyoneAlways.title.tr()
    }
  }

  public var subtitle: String {
    switch self {
    case .trustedOnly: LocaleKeys.visibility.trustedOnly.subtitle.tr()
    case .everyoneTenMinutes: LocaleKeys.visibility.everyone10m.subtitle.tr()
    case .everyoneAlways: LocaleKeys.visibility.everyoneAlways.subtitle.tr()
    }
  }

  public var shortSummary: String {
    switch self {
    case .trustedOnly: LocaleKeys.visibility.trustedOnly.short.tr()
    case .everyoneTenMinutes: LocaleKeys.visibility.everyone10m.short.tr()
    case .everyoneAlways: LocaleKeys.visibility.everyoneAlways.short.tr()
    }
  }
}

/// Pure rules for temporary Receive-tab discoverability and status summaries.
public enum ReceiveVisibilityRules {
  public static let temporaryVisibilityDuration: TimeInterval = 600

  public static func isTemporarilyVisible(
    tab: MobileTab,
    discoverable: Bool,
    autoAcceptPolicy: AutoAcceptPolicy
  ) -> Bool {
    tab == .receive && autoAcceptPolicy != .neverReceive && !discoverable
  }

  public static func isEffectivelyVisible(
    tab: MobileTab,
    discoverable: Bool,
    autoAcceptPolicy: AutoAcceptPolicy
  ) -> Bool {
    guard autoAcceptPolicy != .neverReceive else { return false }
    return discoverable || tab == .receive
  }

  public static func receiveCardSummary(
    tab: MobileTab,
    discoverable: Bool,
    scope: VisibilityScope,
    autoAcceptPolicy: AutoAcceptPolicy
  ) -> String {
    if autoAcceptPolicy == .neverReceive {
      return LocaleKeys.visibility.pausedContent.tr()
    }
    if discoverable {
      return scope.shortSummary
    }
    if tab == .receive {
      return LocaleKeys.visibility.tempEveryone.tr()
    }
    return LocaleKeys.visibility.nobody.tr()
  }

  public static func persistentSummary(
    discoverable: Bool,
    scope: VisibilityScope,
    autoAcceptPolicy: AutoAcceptPolicy
  ) -> String {
    if autoAcceptPolicy == .neverReceive {
      return LocaleKeys.visibility.pausedShort.tr()
    }
    guard discoverable else {
      return LocaleKeys.visibility.nobody.tr()
    }
    return scope.shortSummary
  }
}
