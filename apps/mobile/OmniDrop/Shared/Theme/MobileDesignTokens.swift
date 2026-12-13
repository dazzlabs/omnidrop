import Foundation
import SwiftUI

#if os(iOS) && canImport(UIKit)
  import UIKit
#endif

/// Variant D Emerald Teal design tokens for the OmniDrop mobile client.
public enum MobileTheme {
  /// Primary Emerald Teal accent (`#009C89`).
  public static let primary = Color(red: 0.0 / 255.0, green: 156.0 / 255.0, blue: 137.0 / 255.0)
  /// Pressed / deep Emerald Teal (`#007C6D`).
  public static let primaryDeep = Color(red: 0.0 / 255.0, green: 124.0 / 255.0, blue: 109.0 / 255.0)
  /// Soft Emerald Teal tint surface (`#E2F7F3`).
  public static let tint = Color(red: 226.0 / 255.0, green: 247.0 / 255.0, blue: 243.0 / 255.0)
  /// High-contrast ink on light surfaces (`#142E34`).
  public static let ink = Color(red: 20.0 / 255.0, green: 46.0 / 255.0, blue: 52.0 / 255.0)
  /// Muted secondary ink (`#6B707B`).
  public static let muted = Color(red: 107.0 / 255.0, green: 112.0 / 255.0, blue: 123.0 / 255.0)
  /// Soft neutral card background (`#F1F3F6`) for light contexts; pairs with semantic materials.
  public static let softSurface = Color(
    red: 241.0 / 255.0, green: 243.0 / 255.0, blue: 246.0 / 255.0)

  /// Danger tint for key mismatch and destructive alerts (`#FFEEE9`).
  public static let dangerTint = Color(
    red: 255.0 / 255.0, green: 238.0 / 255.0, blue: 233.0 / 255.0)
  /// Danger foreground (`#9D2F22`).
  public static let danger = Color(red: 157.0 / 255.0, green: 47.0 / 255.0, blue: 34.0 / 255.0)
  /// Warning tint & foreground.
  public static let warningTint = Color(
    red: 255.0 / 255.0, green: 246.0 / 255.0, blue: 229.0 / 255.0)
  public static let warning = Color(red: 168.0 / 255.0, green: 104.0 / 255.0, blue: 12.0 / 255.0)

  /// Adaptive card background that works cleanly in both Light and Dark Mode.
  public static var cardBackground: Color {
    #if os(iOS) && canImport(UIKit)
      return Color(uiColor: .secondarySystemGroupedBackground)
    #else
      return softSurface
    #endif
  }

  /// Adaptive grouped page background.
  public static var pageBackground: Color {
    #if os(iOS) && canImport(UIKit)
      return Color(uiColor: .systemGroupedBackground)
    #else
      return Color.white
    #endif
  }

  public static let cornerRadiusCard: CGFloat = 16
  public static let cornerRadiusPill: CGFloat = 999
  public static let cornerRadiusControl: CGFloat = 12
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
      return "计算中..."
    }
    return "\(byteCount(bytesPerSecond))/s"
  }

  public static func shortTimestamp(_ ms: UInt64) -> String {
    let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000.0)
    let formatter = DateFormatter()
    formatter.dateStyle = .short
    formatter.timeStyle = .short
    formatter.locale = Locale(identifier: "zh_Hans_CN")
    return formatter.string(from: date)
  }

  public static func remainingSeconds(until expiresAtMs: UInt64, now: Date = Date()) -> Int {
    let nowMs = UInt64(max(0, now.timeIntervalSince1970 * 1000.0))
    if expiresAtMs <= nowMs {
      return 0
    }
    return Int((expiresAtMs - nowMs) / 1000)
  }

  public static func countdownString(until expiresAtMs: UInt64, now: Date = Date()) -> String {
    let secs = remainingSeconds(until: expiresAtMs, now: now)
    if secs <= 0 {
      return "已过期"
    }
    let minutes = secs / 60
    let rem = secs % 60
    if minutes > 0 {
      return String(format: "%d:%02d", minutes, rem)
    }
    return "\(secs) 秒"
  }
}

/// Compact pill badge used for protocols, channels, and trust states.
struct MobileBadge: View {
  let text: String
  var systemImage: String? = nil
  var foreground: Color = MobileTheme.primaryDeep
  var background: Color = MobileTheme.tint

  var body: some View {
    HStack(spacing: 4) {
      if let systemImage {
        Image(systemName: systemImage)
          .font(.caption2.weight(.semibold))
      }
      Text(text)
        .font(.caption2.weight(.semibold))
        .lineLimit(1)
    }
    .foregroundStyle(foreground)
    .padding(.horizontal, 8)
    .padding(.vertical, 4)
    .background(background, in: Capsule())
  }
}
