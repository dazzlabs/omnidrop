import Foundation

/// Persistent visibility scope when background discoverability is enabled.
public enum VisibilityScope: String, CaseIterable, Identifiable, Codable, Sendable {
  case trustedOnly = "trusted_only"
  case everyoneTenMinutes = "everyone_10m"
  case everyoneAlways = "everyone_always"

  public var id: String { rawValue }

  public var title: String {
    switch self {
    case .trustedOnly: "仅已信任设备"
    case .everyoneTenMinutes: "所有人（10 分钟内）"
    case .everyoneAlways: "始终对附近可见"
    }
  }

  public var subtitle: String {
    switch self {
    case .trustedOnly: "仅限已完成密钥钉扎的 OmniDrop 信任设备"
    case .everyoneTenMinutes: "10 分钟内对附近的所有人可见"
    case .everyoneAlways: "持续对附近设备可见，陌生请求仍需手动确认"
    }
  }

  public var shortSummary: String {
    switch self {
    case .trustedOnly: "仅信任设备可见"
    case .everyoneTenMinutes: "对所有人可见（10 分钟内）"
    case .everyoneAlways: "始终对附近可见"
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
      return "已暂停接收内容"
    }
    if discoverable {
      return scope.shortSummary
    }
    if tab == .receive {
      return "暂时对所有人可见"
    }
    return "任何人都不可以"
  }

  public static func persistentSummary(
    discoverable: Bool,
    scope: VisibilityScope,
    autoAcceptPolicy: AutoAcceptPolicy
  ) -> String {
    if autoAcceptPolicy == .neverReceive {
      return "已暂停接收"
    }
    guard discoverable else {
      return "任何人都不可以"
    }
    return scope.shortSummary
  }
}
