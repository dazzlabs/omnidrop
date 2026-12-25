import SwiftUI

/// Auto-clearing transient feedback state for lightweight toasts and button confirmations.
@MainActor
public final class TransientFeedback<Value: Equatable>: ObservableObject {
  @Published public private(set) var active: Value?
  private var resetTask: Task<Void, Never>?

  public init() {}

  deinit {
    resetTask?.cancel()
  }

  public func trigger(_ value: Value, durationNanoseconds: UInt64 = 2_200_000_000) {
    active = value
    resetTask?.cancel()
    resetTask = Task { [weak self] in
      try? await Task.sleep(nanoseconds: durationNanoseconds)
      guard !Task.isCancelled else { return }
      if self?.active == value {
        self?.active = nil
      }
    }
  }

  public func clear() {
    resetTask?.cancel()
    resetTask = nil
    active = nil
  }
}

/// Solid content-layer card with continuous concentric corners (`26pt` default).
public struct MobileConcentricCard<Content: View>: View {
  @Environment(\.mobilePalette) private var palette
  private let cornerRadius: CGFloat
  private let backgroundColor: Color?
  private let content: Content

  public init(
    cornerRadius: CGFloat = MobileMetrics.cardCornerRadius,
    backgroundColor: Color? = nil,
    @ViewBuilder content: () -> Content
  ) {
    self.cornerRadius = cornerRadius
    self.backgroundColor = backgroundColor
    self.content = content()
  }

  public var body: some View {
    content
      .background(backgroundColor ?? palette.cell)
      .mobileConcentricClip(minimumRadius: cornerRadius)
      .shadow(color: palette.cardShadow, radius: 4, x: 0, y: 1)
  }
}

/// Section header matching the clean Quick Share / iOS grouped rhythm.
public struct MobileSectionHeader: View {
  @Environment(\.mobilePalette) private var palette
  public let title: String
  public var trailing: String? = nil

  public init(_ title: String, trailing: String? = nil) {
    self.title = title
    self.trailing = trailing
  }

  public var body: some View {
    HStack {
      Text(title)
        .font(.subheadline.weight(.semibold))
        .foregroundColor(palette.fgSecondary)
      Spacer()
      if let trailing, !trailing.isEmpty {
        Text(trailing)
          .font(.caption.weight(.medium))
          .foregroundColor(palette.fgMuted)
      }
    }
    .padding(.horizontal, 6)
  }
}

/// Native iOS 26/27 circular glass close button with text fallback on older iOS & CrossSwift.
public struct MobileSheetCloseButton: View {
  private let fallbackLabel: String
  private let action: () -> Void

  public init(_ fallbackLabel: String = "关闭", action: @escaping () -> Void) {
    self.fallbackLabel = fallbackLabel
    self.action = action
  }

  public var body: some View {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        Button(role: .close, action: action)
      } else {
        Button(fallbackLabel, action: action)
      }
    #else
      Button(fallbackLabel, action: action)
    #endif
  }
}

/// Native iOS 26/27 prominent glass confirm button with text fallback on older iOS & CrossSwift.
public struct MobileSheetConfirmButton: View {
  private let label: String
  private let action: () -> Void

  public init(_ label: String = "完成", action: @escaping () -> Void) {
    self.label = label
    self.action = action
  }

  public var body: some View {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        Button(role: .confirm, action: action)
      } else {
        Button(label, action: action)
      }
    #else
      Button(label, action: action)
    #endif
  }
}

/// Tactile circular icon button.
public struct MobileCircleIconButton: View {
  @Environment(\.mobilePalette) private var palette
  public let icon: MobileSymbol
  public let label: String
  public var isActive: Bool = false
  public var activeColor: Color? = nil
  public var activeBackground: Color? = nil
  public var size: CGFloat = 34
  public var iconSize: CGFloat = 15
  public let action: () -> Void

  public init(
    icon: MobileSymbol,
    label: String,
    isActive: Bool = false,
    activeColor: Color? = nil,
    activeBackground: Color? = nil,
    size: CGFloat = 34,
    iconSize: CGFloat = 15,
    action: @escaping () -> Void
  ) {
    self.icon = icon
    self.label = label
    self.isActive = isActive
    self.activeColor = activeColor
    self.activeBackground = activeBackground
    self.size = size
    self.iconSize = iconSize
    self.action = action
  }

  public var body: some View {
    Button(action: action) {
      MobileIcon(icon, size: iconSize)
        .foregroundColor(
          isActive ? (activeColor ?? palette.accentText) : palette.fgSecondary
        )
        .frame(width: size, height: size)
        .background(isActive ? (activeBackground ?? palette.accentSurface) : palette.fill)
        .clipShape(Circle())
        .contentShape(Circle())
    }
    .buttonStyle(.plain)
    .accessibilityLabel(label)
  }
}

/// Rounded icon badge (`30x30`, continuous corner) for Settings rows.
public struct MobileSettingsIconBadge: View {
  public let icon: MobileSymbol
  public let background: Color
  public var foreground: Color = .white
  public var size: CGFloat = 30

  public init(
    icon: MobileSymbol,
    background: Color,
    foreground: Color = .white,
    size: CGFloat = 30
  ) {
    self.icon = icon
    self.background = background
    self.foreground = foreground
    self.size = size
  }

  public var body: some View {
    ZStack {
      RoundedRectangle(cornerRadius: size * 0.3, style: .continuous)
        .fill(background)
        .frame(width: size, height: size)
      MobileIcon(icon, size: size * 0.50, weight: .semibold)
        .foregroundColor(foreground)
    }
  }
}

/// Compact status pill tag.
public struct MobileStatusPill: View {
  public let text: String
  public var icon: MobileSymbol? = nil
  public let foreground: Color
  public let background: Color

  public init(
    _ text: String,
    icon: MobileSymbol? = nil,
    foreground: Color,
    background: Color
  ) {
    self.text = text
    self.icon = icon
    self.foreground = foreground
    self.background = background
  }

  public var body: some View {
    HStack(spacing: 4) {
      if let icon {
        MobileIcon(icon, size: 11, weight: .semibold)
      }
      Text(text)
        .font(.caption2.weight(.semibold))
        .lineLimit(1)
    }
    .foregroundColor(foreground)
    .padding(.horizontal, 8)
    .padding(.vertical, 3.5)
    .background(background)
    .clipShape(Capsule())
  }
}

/// Protocol badge pill styled with semantic per-protocol colors.
public struct MobileProtocolBadge: View {
  @Environment(\.mobilePalette) private var palette
  public let protocolKind: ProtocolKind
  public var isPrimary: Bool = true

  public init(_ protocolKind: ProtocolKind, isPrimary: Bool = true) {
    self.protocolKind = protocolKind
    self.isPrimary = isPrimary
  }

  public var body: some View {
    let brand = ProtocolBrand.brand(for: protocolKind, palette: palette)
    MobileStatusPill(
      brand.shortLabel,
      foreground: isPrimary ? brand.foreground : palette.fgMuted,
      background: isPrimary ? brand.background : palette.fill
    )
  }
}

/// Mini-window theme swatch for Appearance Settings.
public struct ThemePaletteChip: View {
  public let family: ThemeFamily
  public let colorScheme: ColorScheme

  public init(family: ThemeFamily, colorScheme: ColorScheme) {
    self.family = family
    self.colorScheme = colorScheme
  }

  public var body: some View {
    let preview = family.palette(for: colorScheme)
    HStack(spacing: 0) {
      VStack(alignment: .leading, spacing: 0) {
        RoundedRectangle(cornerRadius: 1)
          .fill(preview.fg.opacity(0.45))
          .frame(width: 12, height: 2)
        Spacer(minLength: 2)
        Circle()
          .fill(preview.highlight)
          .frame(width: 6, height: 6)
      }
      .padding(3)
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
      .background(preview.window)
      .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
    }
    .padding(3)
    .frame(width: 38, height: 24)
    .background(preview.inset)
    .clipShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
    .overlay(
      RoundedRectangle(cornerRadius: 7, style: .continuous)
        .stroke(preview.hairlineStrong, lineWidth: 0.75)
    )
  }
}

/// Floating pill toast banner matching Quick Share's subtle status notification.
public struct MobileToastBanner: View {
  @Environment(\.mobilePalette) private var palette
  public let message: String
  public var icon: MobileSymbol = .checkmark
  public var isError: Bool = false

  public init(_ message: String, icon: MobileSymbol = .checkmark, isError: Bool = false) {
    self.message = message
    self.icon = icon
    self.isError = isError
  }

  public var body: some View {
    HStack(spacing: 8) {
      MobileIcon(isError ? .warningFilled : icon, size: 15, weight: .semibold)
        .foregroundColor(isError ? palette.dangerFg : palette.accentText)
      Text(message)
        .font(.footnote.weight(.medium))
        .foregroundColor(palette.fg)
        .multilineTextAlignment(.leading)
        .lineLimit(2)
    }
    .padding(.horizontal, 16)
    .padding(.vertical, 10)
    .mobileGlassCapsule(
      interactive: false,
      fallbackFill: palette.cell,
      fallbackStroke: isError ? palette.dangerFg.opacity(0.4) : palette.hairlineStrong
    )
    .shadow(color: Color.black.opacity(palette.isDark ? 0.36 : 0.12), radius: 14, x: 0, y: 6)
  }
}
