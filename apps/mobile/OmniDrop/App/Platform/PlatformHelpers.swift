import Foundation

#if canImport(UIKit)
  import UIKit
#endif

public enum MobilePlatform: Sendable, Equatable {
  case iOS
  case android
  case harmony
  case other

  public static let current: MobilePlatform = {
    #if os(iOS)
      return .iOS
    #elseif os(Android)
      return .android
    #elseif CROSS_SWIFTUI_HARMONY
      return .harmony
    #else
      return .other
    #endif
  }()

  public var displayName: String {
    switch self {
    case .iOS: return "iOS"
    case .android: return "Android"
    case .harmony: return "HarmonyOS"
    case .other: return "Mobile"
    }
  }
}

public enum PlatformClipboard {
  public static func copy(_ text: String) {
    #if canImport(UIKit)
      UIPasteboard.general.string = text
    #else
      _ = text
    #endif
  }

  public static func paste() -> String? {
    #if canImport(UIKit)
      return UIPasteboard.general.string
    #else
      return nil
    #endif
  }
}
