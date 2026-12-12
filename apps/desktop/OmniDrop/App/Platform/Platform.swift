import Foundation

/// Identifies the runtime platform hosting the desktop application.
enum Platform: Sendable, Equatable {
  case macOS
  case windows
  case linux
  case harmony
  case browser

  static let current: Platform = {
    #if os(macOS)
      return .macOS
    #elseif os(WASI)
      return .browser
    #elseif CROSS_SWIFTUI_HARMONY
      return .harmony
    #elseif os(Windows)
      return .windows
    #else
      return .linux
    #endif
  }()

  static var isMacOS: Bool { current == .macOS }
  static var isWindows: Bool { current == .windows }
  static var isLinux: Bool { current == .linux }
  static var isHarmony: Bool { current == .harmony }
  static var isBrowser: Bool { current == .browser }

  var displayName: String {
    switch self {
    case .macOS: "macOS"
    case .windows: "Windows"
    case .linux: "Linux"
    case .harmony: "HarmonyOS"
    case .browser: "Browser"
    }
  }
}
