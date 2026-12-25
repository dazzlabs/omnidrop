import DazzUI
import SwiftUI

/// The six hand-drawn DazzUI theme families selectable in DazzDrop Desktop.
enum DazzDropThemeFamily: String, CaseIterable, Identifiable {
  case lime
  case cobalt
  case frost
  case graphite
  case ember
  case nocturne

  var id: String { rawValue }

  var displayName: String {
    switch self {
    case .lime: return "Lime"
    case .cobalt: return "Cobalt"
    case .frost: return "Frost"
    case .graphite: return "Graphite"
    case .ember: return "Ember"
    case .nocturne: return "Nocturne"
    }
  }
}

/// Persisted DazzUI theme family & appearance preference for DazzDrop Desktop.
@MainActor
final class DesktopThemePreferences: ObservableObject {
  static let shared = DesktopThemePreferences()

  private static let familyKey = "dazzdrop.desktop.dazzui.themeFamily"
  private static let modeKey = "dazzdrop.desktop.dazzui.appearanceMode"

  @Published var family: DazzDropThemeFamily {
    didSet { UserDefaults.standard.set(family.rawValue, forKey: Self.familyKey) }
  }

  @Published var mode: AppearanceMode {
    didSet { UserDefaults.standard.set(mode.rawValue, forKey: Self.modeKey) }
  }

  private init() {
    let savedFamily = UserDefaults.standard.string(forKey: Self.familyKey)
    self.family = savedFamily.flatMap(DazzDropThemeFamily.init(rawValue:)) ?? .cobalt
    let savedMode = UserDefaults.standard.string(forKey: Self.modeKey)
    self.mode = savedMode.flatMap(AppearanceMode.init(rawValue:)) ?? .system
  }
}

#if os(macOS) && canImport(AppKit)
  import AppKit
#endif

#if os(macOS) && canImport(CoreImage)
  import CoreImage
  import CoreImage.CIFilterBuiltins
#endif

/// Variant D Emerald Teal design system tokens with adaptive light/dark support.
enum DesignTokens {
  // MARK: - Brand Palette (Variant D Emerald Teal)

  /// Primary emerald teal (`#009C89`).
  static let brandPrimary = Color(red: 0.0 / 255.0, green: 156.0 / 255.0, blue: 137.0 / 255.0)

  /// Deep emerald teal accent (`#007C6D`).
  static let brandAccent = Color(red: 0.0 / 255.0, green: 124.0 / 255.0, blue: 109.0 / 255.0)

  /// Soft emerald tint (`#E2F7F3` in light mode, translucent teal in dark mode).
  static let brandTint: Color = adaptiveColor(
    light: (226, 247, 243, 1.0),
    dark: (0, 156, 137, 0.22)
  )

  /// Primary ink color (`#142E34` light, soft off-white dark).
  static let inkPrimary: Color = adaptiveColor(
    light: (20, 46, 52, 1.0),
    dark: (236, 244, 244, 1.0)
  )

  /// Secondary muted ink (`#6B707B` light, muted slate dark).
  static let inkMuted: Color = adaptiveColor(
    light: (107, 112, 123, 1.0),
    dark: (158, 168, 178, 1.0)
  )

  /// Main window stage background (`#FEFFFF` light, deep charcoal dark).
  static let surfaceStage: Color = adaptiveColor(
    light: (254, 255, 255, 1.0),
    dark: (24, 27, 31, 1.0)
  )

  /// Elevated card/paper surface (`#FFFFFF` light, elevated dark slate dark).
  static let surfacePaper: Color = adaptiveColor(
    light: (255, 255, 255, 1.0),
    dark: (34, 38, 44, 1.0)
  )

  /// Soft rail / subtle inset container surface (`#F1F3F6` light, subtle dark gray dark).
  static let surfaceSoft: Color = adaptiveColor(
    light: (241, 243, 246, 1.0),
    dark: (42, 47, 54, 1.0)
  )

  /// Subtle hairline border color.
  static let borderSubtle: Color = adaptiveColor(
    light: (218, 224, 229, 0.9),
    dark: (70, 78, 88, 0.6)
  )

  // MARK: - Semantic Status Colors

  static let statusSuccess = Color(red: 16.0 / 255.0, green: 158.0 / 255.0, blue: 112.0 / 255.0)
  static let statusWarning = Color(red: 217.0 / 255.0, green: 130.0 / 255.0, blue: 19.0 / 255.0)
  static let statusWarningTint: Color = adaptiveColor(
    light: (255, 246, 232, 1.0),
    dark: (217, 130, 19, 0.2)
  )

  /// High-severity danger red (`#9D2F22`) and surface tint (`#FFEEE9`) for key mismatch & destructive alerts.
  static let statusDanger = Color(red: 157.0 / 255.0, green: 47.0 / 255.0, blue: 34.0 / 255.0)
  static let statusDangerTint: Color = adaptiveColor(
    light: (255, 238, 233, 1.0),
    dark: (157, 47, 34, 0.24)
  )

  // MARK: - Layout Metrics

  static let railWidth: CGFloat = 76
  static let inspectorWidth: CGFloat = 260
  static let statusBarHeight: CGFloat = 44
  static let dropShelfWidth: CGFloat = 368
  static let trayPopoverWidth: CGFloat = 340
  static let modalWidth: CGFloat = 400
  static let cornerRadiusCard: CGFloat = 12
  static let cornerRadiusControl: CGFloat = 8
  static let cornerRadiusPill: CGFloat = 999

  // MARK: - Helpers

  private static func adaptiveColor(
    light: (Double, Double, Double, Double),
    dark: (Double, Double, Double, Double)
  ) -> Color {
    #if os(macOS) && canImport(AppKit)
      let nsColor = NSColor(name: nil) { appearance in
        let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        let tuple = isDark ? dark : light
        return NSColor(
          srgbRed: tuple.0 / 255.0,
          green: tuple.1 / 255.0,
          blue: tuple.2 / 255.0,
          alpha: tuple.3
        )
      }
      return Color(nsColor: nsColor)
    #else
      return Color(
        red: light.0 / 255.0,
        green: light.1 / 255.0,
        blue: light.2 / 255.0,
        opacity: light.3
      )
    #endif
  }
}

// MARK: - Display Formatting Helpers

enum DazzDropFormatter {
  private static let byteFormatter: ByteCountFormatter = {
    let formatter = ByteCountFormatter()
    formatter.allowedUnits = [.useBytes, .useKB, .useMB, .useGB, .useTB]
    formatter.countStyle = .file
    return formatter
  }()

  static func bytes(_ value: UInt64) -> String {
    byteFormatter.string(fromByteCount: Int64(clamping: value))
  }

  static func speed(_ bytesPerSecond: UInt64) -> String {
    guard bytesPerSecond > 0 else { return LocaleKeys.common.calculating.tr() }
    return "\(bytes(bytesPerSecond))/s"
  }

  static func countdown(until timestampMs: UInt64, now: Date = Date()) -> String {
    let nowMs = UInt64(max(0, now.timeIntervalSince1970 * 1000))
    guard timestampMs > nowMs else { return LocaleKeys.common.expired.tr() }
    let remainingSec = Int((timestampMs - nowMs) / 1000)
    if remainingSec >= 60 {
      let mins = remainingSec / 60
      let secs = remainingSec % 60
      return LocaleKeys.common.minutesSeconds.tr(mins, String(format: "%02d", secs))
    }
    return LocaleKeys.common.seconds.tr(remainingSec)
  }

  static func timestamp(_ timestampMs: UInt64) -> String {
    let date = Date(timeIntervalSince1970: TimeInterval(timestampMs) / 1000.0)
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: AppLocale.shared.languageCode)
    if Calendar.current.isDateInToday(date) {
      formatter.dateFormat = "HH:mm"
    } else {
      formatter.dateFormat = "MM-dd HH:mm"
    }
    return formatter.string(from: date)
  }
}

// MARK: - Local QR Code Image View

struct QRCodeImageView: View {
  let payload: String
  var size: CGFloat = 168

  var body: some View {
    #if os(macOS) && canImport(CoreImage) && canImport(AppKit)
      if let image = generateQRImage(from: payload) {
        Image(nsImage: image)
          .interpolation(.none)
          .resizable()
          .scaledToFit()
          .frame(width: size, height: size)
          .padding(10)
          .background(Color.white, in: RoundedRectangle(cornerRadius: 12))
          .overlay(
            RoundedRectangle(cornerRadius: 12)
              .stroke(DesignTokens.borderSubtle, lineWidth: 1)
          )
      } else {
        fallbackView
      }
    #else
      fallbackView
    #endif
  }

  private var fallbackView: some View {
    VStack(spacing: 8) {
      Image(systemName: "qrcode")
        .font(.system(size: 48))
        .foregroundColor(DesignTokens.brandPrimary)
      Text(LocaleKeys.common.qrReady.tr())
        .font(.caption)
        .foregroundColor(DesignTokens.inkMuted)
    }
    .frame(width: size, height: size)
    .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 12))
  }

  #if os(macOS) && canImport(CoreImage) && canImport(AppKit)
    private func generateQRImage(from string: String) -> NSImage? {
      let context = CIContext()
      let filter = CIFilter.qrCodeGenerator()
      filter.message = Data(string.utf8)
      filter.correctionLevel = "M"
      guard let outputImage = filter.outputImage else { return nil }
      let scaled = outputImage.transformed(by: CGAffineTransform(scaleX: 8, y: 8))
      guard let cgImage = context.createCGImage(scaled, from: scaled.extent) else { return nil }
      return NSImage(cgImage: cgImage, size: NSSize(width: size, height: size))
    }
  #endif
}

// MARK: - Reusable Styled Badges

struct ProtocolBadgeView: View {
  let proto: ProtocolKind
  var highlighted: Bool = false

  var body: some View {
    Text(proto.displayName)
      .font(.caption2.weight(highlighted ? .semibold : .medium))
      .padding(.horizontal, 7)
      .padding(.vertical, 3)
      .foregroundColor(highlighted ? DesignTokens.brandAccent : DesignTokens.inkMuted)
      .background(
        highlighted ? DesignTokens.brandTint : DesignTokens.surfaceSoft,
        in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusPill)
      )
      .overlay(
        RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusPill)
          .stroke(
            highlighted ? DesignTokens.brandPrimary.opacity(0.35) : Color.clear,
            lineWidth: 1
          )
      )
  }
}

struct StatusPillView: View {
  let text: String
  let color: Color
  var tint: Color? = nil

  var body: some View {
    HStack(spacing: 5) {
      Circle()
        .fill(color)
        .frame(width: 6, height: 6)
      Text(text)
        .font(.caption.weight(.medium))
        .foregroundColor(color)
    }
    .padding(.horizontal, 9)
    .padding(.vertical, 4)
    .background(
      tint ?? color.opacity(0.14),
      in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusPill)
    )
  }
}
