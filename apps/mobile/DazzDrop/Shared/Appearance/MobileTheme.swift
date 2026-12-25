import Foundation
import SwiftUI

public enum ThemeFamily: String, CaseIterable, Identifiable, Codable, Sendable {
  case bright
  case frost
  case graphite
  case ember

  public init(from decoder: Decoder) throws {
    let id = try decoder.singleValueContainer().decode(String.self)
    self = Self(rawValue: id) ?? .bright
  }

  public var id: String { rawValue }

  public var title: String {
    switch self {
    case .bright: "Bright"
    case .frost: "Frost"
    case .graphite: "Graphite"
    case .ember: "Ember"
    }
  }

  public var description: String {
    switch self {
    case .bright: LocaleKeys.theme.family.bright.desc.tr()
    case .frost: LocaleKeys.theme.family.frost.desc.tr()
    case .graphite: LocaleKeys.theme.family.graphite.desc.tr()
    case .ember: LocaleKeys.theme.family.ember.desc.tr()
    }
  }

  public func palette(for colorScheme: ColorScheme) -> MobilePalette {
    switch (self, colorScheme) {
    case (.bright, .light): .brightLight
    case (.bright, .dark): .brightDark
    case (.frost, .light): .frostLight
    case (.frost, .dark): .frostDark
    case (.graphite, .light): .graphiteLight
    case (.graphite, .dark): .graphiteDark
    case (.ember, .light): .emberLight
    case (.ember, .dark): .emberDark
    @unknown default: .brightLight
    }
  }
}

public enum ThemeMode: String, CaseIterable, Identifiable, Codable, Sendable {
  case light
  case dark
  case system

  public var id: String { rawValue }

  public var label: String {
    switch self {
    case .light: LocaleKeys.theme.mode.light.tr()
    case .dark: LocaleKeys.theme.mode.dark.tr()
    case .system: LocaleKeys.theme.mode.system.tr()
    }
  }

  public var colorScheme: ColorScheme? {
    switch self {
    case .light: .light
    case .dark: .dark
    case .system: nil
    }
  }
}

public struct MobilePalette: Sendable {
  public let isDark: Bool
  public let grouped: Color
  public let cell: Color
  public let window: Color
  public let inset: Color
  public let fill: Color
  public let fillStrong: Color
  public let separator: Color
  public let hairlineStrong: Color

  public let accent: Color
  public let onAccent: Color
  public let accentText: Color
  public let accentSurface: Color

  public let fg: Color
  public let fgSecondary: Color
  public let fgTertiary: Color
  public let fgMuted: Color
  public let fgFaint: Color

  public let warn: Color
  public let warnFg: Color
  public let warnSurface: Color

  public let dangerFg: Color
  public let dangerSurface: Color
  public let success: Color
  public let highlight: Color
  public let highlightRule: Color

  public var successFg: Color {
    isDark ? success : Color.rgbHex(0x147D56)
  }

  public var successSurface: Color {
    success.opacity(isDark ? 0.16 : 0.12)
  }

  public var cardShadow: Color {
    isDark ? .clear : Color.black.opacity(0.035)
  }

  public init(
    isDark: Bool,
    grouped: Color,
    cell: Color,
    window: Color,
    inset: Color,
    fill: Color,
    fillStrong: Color,
    separator: Color,
    hairlineStrong: Color,
    accent: Color,
    onAccent: Color,
    accentText: Color,
    accentSurface: Color,
    fg: Color,
    fgSecondary: Color,
    fgTertiary: Color,
    fgMuted: Color,
    fgFaint: Color,
    warn: Color,
    warnFg: Color,
    warnSurface: Color,
    dangerFg: Color,
    dangerSurface: Color,
    success: Color,
    highlight: Color? = nil,
    highlightRule: Color? = nil
  ) {
    self.isDark = isDark
    self.grouped = grouped
    self.cell = cell
    self.window = window
    self.inset = inset
    self.fill = fill
    self.fillStrong = fillStrong
    self.separator = separator
    self.hairlineStrong = hairlineStrong
    self.accent = accent
    self.onAccent = onAccent
    self.accentText = accentText
    self.accentSurface = accentSurface
    self.fg = fg
    self.fgSecondary = fgSecondary
    self.fgTertiary = fgTertiary
    self.fgMuted = fgMuted
    self.fgFaint = fgFaint
    self.warn = warn
    self.warnFg = warnFg
    self.warnSurface = warnSurface
    self.dangerFg = dangerFg
    self.dangerSurface = dangerSurface
    self.success = success
    let resolvedHighlight = highlight ?? accent
    self.highlight = resolvedHighlight
    self.highlightRule = highlightRule ?? resolvedHighlight.opacity(isDark ? 0.54 : 0.44)
  }
}

public enum MobileMetrics {
  public static let horizontalInset: CGFloat = 14
  public static let cardCornerRadius: CGFloat = 26
  public static let nestedCornerRadius: CGFloat = 17
  public static let highlightRuleHeight: CGFloat = 2
}

extension Color {
  public static func rgbHex(_ hex: UInt32, alpha: Double = 1.0) -> Color {
    let r = Double((hex >> 16) & 0xFF) / 255.0
    let g = Double((hex >> 8) & 0xFF) / 255.0
    let b = Double(hex & 0xFF) / 255.0
    return Color(.sRGB, red: r, green: g, blue: b, opacity: alpha)
  }
}

extension MobilePalette {
  public static let brightLight = MobilePalette(
    isDark: false,
    grouped: Color.rgbHex(0xF4F3EE),
    cell: Color.rgbHex(0xFFFFFF),
    window: Color.rgbHex(0xFBFAF7),
    inset: Color.rgbHex(0xF0EFE9),
    fill: Color.rgbHex(0xE9E7DF),
    fillStrong: Color.rgbHex(0xDFDDD3),
    separator: Color.rgbHex(0x111C2E, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0x111C2E, alpha: 0.15),
    accent: Color.rgbHex(0x111C2E),
    onAccent: Color.rgbHex(0xD6FF3F),
    accentText: Color.rgbHex(0x111C2E),
    accentSurface: Color.rgbHex(0xECF4C8),
    fg: Color.rgbHex(0x111C2E),
    fgSecondary: Color.rgbHex(0x111C2E, alpha: 0.78),
    fgTertiary: Color.rgbHex(0x111C2E, alpha: 0.66),
    fgMuted: Color.rgbHex(0x111C2E, alpha: 0.52),
    fgFaint: Color.rgbHex(0x111C2E, alpha: 0.36),
    warn: Color.rgbHex(0xD4831A),
    warnFg: Color.rgbHex(0x7A4709),
    warnSurface: Color.rgbHex(0xFDF4E3),
    dangerFg: Color.rgbHex(0xA62F23),
    dangerSurface: Color.rgbHex(0xFBEEEC),
    success: Color.rgbHex(0x1B8F5E),
    highlight: Color.rgbHex(0xD6FF3F),
    highlightRule: Color.rgbHex(0xC5F028)
  )

  public static let brightDark = MobilePalette(
    isDark: true,
    grouped: Color.rgbHex(0x0C1422),
    cell: Color.rgbHex(0x142034),
    window: Color.rgbHex(0x111C2E),
    inset: Color.rgbHex(0x17243A),
    fill: Color.rgbHex(0x1C2B44),
    fillStrong: Color.rgbHex(0x263858),
    separator: Color.rgbHex(0xFBFAF7, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0xFBFAF7, alpha: 0.16),
    accent: Color.rgbHex(0xD6FF3F),
    onAccent: Color.rgbHex(0x111C2E),
    accentText: Color.rgbHex(0xD6FF3F),
    accentSurface: Color.rgbHex(0xD6FF3F, alpha: 0.12),
    fg: Color.rgbHex(0xFBFAF7),
    fgSecondary: Color.rgbHex(0xFBFAF7, alpha: 0.80),
    fgTertiary: Color.rgbHex(0xFBFAF7, alpha: 0.64),
    fgMuted: Color.rgbHex(0xFBFAF7, alpha: 0.50),
    fgFaint: Color.rgbHex(0xFBFAF7, alpha: 0.32),
    warn: Color.rgbHex(0xFFB86B),
    warnFg: Color.rgbHex(0xFFCF9C),
    warnSurface: Color.rgbHex(0xFFB86B, alpha: 0.12),
    dangerFg: Color.rgbHex(0xFF8F8F),
    dangerSurface: Color.rgbHex(0xFF6B6B, alpha: 0.13),
    success: Color.rgbHex(0x34D399)
  )

  public static let frostLight = MobilePalette(
    isDark: false,
    grouped: Color.rgbHex(0xEEF4F6),
    cell: Color.rgbHex(0xFFFFFF),
    window: Color.rgbHex(0xFAFCFD),
    inset: Color.rgbHex(0xE8F0F3),
    fill: Color.rgbHex(0xE3EDF0),
    fillStrong: Color.rgbHex(0xD4E3E8),
    separator: Color.rgbHex(0x0F2530, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0x0F2530, alpha: 0.15),
    accent: Color.rgbHex(0x008A79),
    onAccent: Color.rgbHex(0xFFFFFF),
    accentText: Color.rgbHex(0x007567),
    accentSurface: Color.rgbHex(0xE2F7F3),
    fg: Color.rgbHex(0x0F2530),
    fgSecondary: Color.rgbHex(0x2F4C5A),
    fgTertiary: Color.rgbHex(0x4E6A78),
    fgMuted: Color.rgbHex(0x6B8694),
    fgFaint: Color.rgbHex(0x9BB0BA),
    warn: Color.rgbHex(0xD9822B),
    warnFg: Color.rgbHex(0x8A4F10),
    warnSurface: Color.rgbHex(0xFDF5E8),
    dangerFg: Color.rgbHex(0xB33128),
    dangerSurface: Color.rgbHex(0xFBECEB),
    success: Color.rgbHex(0x1A9B6C)
  )

  public static let frostDark = MobilePalette(
    isDark: true,
    grouped: Color.rgbHex(0x0B1419),
    cell: Color.rgbHex(0x132028),
    window: Color.rgbHex(0x101B22),
    inset: Color.rgbHex(0x182832),
    fill: Color.rgbHex(0x1C2D38),
    fillStrong: Color.rgbHex(0x253B49),
    separator: Color.rgbHex(0xE6F4FA, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0xE6F4FA, alpha: 0.15),
    accent: Color.rgbHex(0x2DD4BF),
    onAccent: Color.rgbHex(0x082026),
    accentText: Color.rgbHex(0x5EEAD4),
    accentSurface: Color.rgbHex(0x2DD4BF, alpha: 0.14),
    fg: Color.rgbHex(0xECF6FA),
    fgSecondary: Color.rgbHex(0xBDD3DE),
    fgTertiary: Color.rgbHex(0x8EAAB8),
    fgMuted: Color.rgbHex(0x6E8C9B),
    fgFaint: Color.rgbHex(0x5B7785),
    warn: Color.rgbHex(0xFFB86B),
    warnFg: Color.rgbHex(0xFFCF9C),
    warnSurface: Color.rgbHex(0xFFB86B, alpha: 0.12),
    dangerFg: Color.rgbHex(0xFF8F8F),
    dangerSurface: Color.rgbHex(0xFF6B6B, alpha: 0.13),
    success: Color.rgbHex(0x34D399)
  )

  public static let graphiteLight = MobilePalette(
    isDark: false,
    grouped: Color.rgbHex(0xF2F2F4),
    cell: Color.rgbHex(0xFFFFFF),
    window: Color.rgbHex(0xFAFAFB),
    inset: Color.rgbHex(0xECECEF),
    fill: Color.rgbHex(0xE6E6EB),
    fillStrong: Color.rgbHex(0xD9D9E0),
    separator: Color.rgbHex(0x18181B, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0x18181B, alpha: 0.15),
    accent: Color.rgbHex(0x27272A),
    onAccent: Color.rgbHex(0xFFFFFF),
    accentText: Color.rgbHex(0x18181B),
    accentSurface: Color.rgbHex(0xEBEBEF),
    fg: Color.rgbHex(0x18181B),
    fgSecondary: Color.rgbHex(0x3F3F46),
    fgTertiary: Color.rgbHex(0x52525B),
    fgMuted: Color.rgbHex(0x71717A),
    fgFaint: Color.rgbHex(0xA1A1AA),
    warn: Color.rgbHex(0xD9822B),
    warnFg: Color.rgbHex(0x8A4F10),
    warnSurface: Color.rgbHex(0xFDF5E8),
    dangerFg: Color.rgbHex(0xB33128),
    dangerSurface: Color.rgbHex(0xFBECEB),
    success: Color.rgbHex(0x1A9B6C)
  )

  public static let graphiteDark = MobilePalette(
    isDark: true,
    grouped: Color.rgbHex(0x111113),
    cell: Color.rgbHex(0x1C1C1F),
    window: Color.rgbHex(0x18181B),
    inset: Color.rgbHex(0x222226),
    fill: Color.rgbHex(0x27272C),
    fillStrong: Color.rgbHex(0x35353B),
    separator: Color.rgbHex(0xFFFFFF, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0xFFFFFF, alpha: 0.15),
    accent: Color.rgbHex(0xE4E4E7),
    onAccent: Color.rgbHex(0x18181B),
    accentText: Color.rgbHex(0xF4F4F5),
    accentSurface: Color.rgbHex(0xFFFFFF, alpha: 0.10),
    fg: Color.rgbHex(0xF4F4F5),
    fgSecondary: Color.rgbHex(0xD4D4D8),
    fgTertiary: Color.rgbHex(0xA1A1AA),
    fgMuted: Color.rgbHex(0x82828C),
    fgFaint: Color.rgbHex(0x6A6A73),
    warn: Color.rgbHex(0xFFB86B),
    warnFg: Color.rgbHex(0xFFCF9C),
    warnSurface: Color.rgbHex(0xFFB86B, alpha: 0.12),
    dangerFg: Color.rgbHex(0xFF8F8F),
    dangerSurface: Color.rgbHex(0xFF6B6B, alpha: 0.13),
    success: Color.rgbHex(0x34D399)
  )

  public static let emberLight = MobilePalette(
    isDark: false,
    grouped: Color.rgbHex(0xF7F2ED),
    cell: Color.rgbHex(0xFFFFFF),
    window: Color.rgbHex(0xFCF9F6),
    inset: Color.rgbHex(0xF2EAE2),
    fill: Color.rgbHex(0xEFE5DC),
    fillStrong: Color.rgbHex(0xE4D6C9),
    separator: Color.rgbHex(0x2B1810, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0x2B1810, alpha: 0.15),
    accent: Color.rgbHex(0xD95826),
    onAccent: Color.rgbHex(0xFFFFFF),
    accentText: Color.rgbHex(0xB84418),
    accentSurface: Color.rgbHex(0xFDEEE7),
    fg: Color.rgbHex(0x2B1810),
    fgSecondary: Color.rgbHex(0x573A2E),
    fgTertiary: Color.rgbHex(0x745649),
    fgMuted: Color.rgbHex(0x917366),
    fgFaint: Color.rgbHex(0xB8A197),
    warn: Color.rgbHex(0xD4831A),
    warnFg: Color.rgbHex(0x8A4F10),
    warnSurface: Color.rgbHex(0xFDF4E3),
    dangerFg: Color.rgbHex(0xB33128),
    dangerSurface: Color.rgbHex(0xFBECEB),
    success: Color.rgbHex(0x1A9B6C)
  )

  public static let emberDark = MobilePalette(
    isDark: true,
    grouped: Color.rgbHex(0x160F0C),
    cell: Color.rgbHex(0x221713),
    window: Color.rgbHex(0x1C130F),
    inset: Color.rgbHex(0x291C17),
    fill: Color.rgbHex(0x2F211B),
    fillStrong: Color.rgbHex(0x3D2C24),
    separator: Color.rgbHex(0xFFF2EB, alpha: 0.09),
    hairlineStrong: Color.rgbHex(0xFFF2EB, alpha: 0.15),
    accent: Color.rgbHex(0xF97316),
    onAccent: Color.rgbHex(0x1A0F0A),
    accentText: Color.rgbHex(0xFB923C),
    accentSurface: Color.rgbHex(0xF97316, alpha: 0.14),
    fg: Color.rgbHex(0xFAF3EE),
    fgSecondary: Color.rgbHex(0xDFCCC2),
    fgTertiary: Color.rgbHex(0xB9A094),
    fgMuted: Color.rgbHex(0x967D71),
    fgFaint: Color.rgbHex(0x7A655B),
    warn: Color.rgbHex(0xFFB86B),
    warnFg: Color.rgbHex(0xFFCF9C),
    warnSurface: Color.rgbHex(0xFFB86B, alpha: 0.12),
    dangerFg: Color.rgbHex(0xFF8F8F),
    dangerSurface: Color.rgbHex(0xFF6B6B, alpha: 0.13),
    success: Color.rgbHex(0x34D399)
  )
}

private struct MobilePaletteKey: EnvironmentKey {
  static let defaultValue = MobilePalette.brightLight
}

extension EnvironmentValues {
  public var mobilePalette: MobilePalette {
    get { self[MobilePaletteKey.self] }
    set { self[MobilePaletteKey.self] = newValue }
  }
}

public struct ProtocolBrand: Sendable {
  public let background: Color
  public let foreground: Color
  public let badgeColor: Color
  public let shortLabel: String

  public static func brand(for protocolKind: ProtocolKind, palette: MobilePalette) -> ProtocolBrand
  {
    switch protocolKind {
    case .dazzdrop:
      ProtocolBrand(
        background: palette.accentSurface,
        foreground: palette.accentText,
        badgeColor: Color.rgbHex(0x008A79),
        shortLabel: LocaleKeys.protocol.dazzdrop.short.tr()
      )
    case .quickShare:
      ProtocolBrand(
        background: Color.rgbHex(0x2563EB, alpha: palette.isDark ? 0.18 : 0.11),
        foreground: palette.isDark ? Color.rgbHex(0x93C5FD) : Color.rgbHex(0x1D4ED8),
        badgeColor: Color.rgbHex(0x2563EB),
        shortLabel: LocaleKeys.protocol.quickShare.short.tr()
      )
    case .airdrop:
      ProtocolBrand(
        background: Color.rgbHex(0x0EA5E9, alpha: palette.isDark ? 0.18 : 0.11),
        foreground: palette.isDark ? Color.rgbHex(0x7DD3FC) : Color.rgbHex(0x0369A1),
        badgeColor: Color.rgbHex(0x0284C7),
        shortLabel: LocaleKeys.protocol.airdrop.short.tr()
      )
    case .localsend:
      ProtocolBrand(
        background: Color.rgbHex(0x16A34A, alpha: palette.isDark ? 0.18 : 0.11),
        foreground: palette.isDark ? Color.rgbHex(0x86EFAC) : Color.rgbHex(0x15803D),
        badgeColor: Color.rgbHex(0x16A34A),
        shortLabel: LocaleKeys.protocol.localsend.name.tr()
      )
    }
  }
}

public enum MobileFormatters {
  public static func byteCount(_ bytes: UInt64) -> String {
    let formatter = ByteCountFormatter()
    formatter.allowedUnits = [.useBytes, .useKB, .useMB, .useGB, .useTB]
    formatter.countStyle = .file
    return formatter.string(fromByteCount: Int64(min(bytes, UInt64(Int64.max))))
  }

  public static func speed(_ bytesPerSecond: UInt64) -> String {
    if bytesPerSecond == 0 {
      return LocaleKeys.common.calculating.tr()
    }
    return "\(byteCount(bytesPerSecond))/s"
  }

  public static func countdownString(until date: Date, now: Date = Date()) -> String {
    let remaining = max(0, Int(date.timeIntervalSince(now)))
    if remaining == 0 { return LocaleKeys.common.expired.tr() }
    let minutes = remaining / 60
    let seconds = remaining % 60
    if minutes > 0 {
      return String(format: "%d:%02d", minutes, seconds)
    }
    return LocaleKeys.common.secondsCount.tr(seconds)
  }
}
