import SwiftUI

/// Reusable "设备的显示名称" card used in both Receive (visibility variant) and Send (identity variant).
public struct DeviceIdentityCard: View {
  public enum Mode {
    case receive
    case send
  }

  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  public let mode: Mode
  public let onTap: () -> Void
  public var onTrailingAction: (() -> Void)? = nil

  public init(
    mode: Mode,
    onTap: @escaping () -> Void,
    onTrailingAction: (() -> Void)? = nil
  ) {
    self.mode = mode
    self.onTap = onTap
    self.onTrailingAction = onTrailingAction
  }

  public var body: some View {
    MobileConcentricCard {
      HStack(spacing: 14) {
        Button(action: onTap) {
          HStack(spacing: 14) {
            leadingBadge

            VStack(alignment: .leading, spacing: 3) {
              Text(appState.deviceDisplayName)
                .font(.body.weight(.semibold))
                .foregroundColor(palette.fg)
                .lineLimit(1)

              Text(subtitleText)
                .font(.footnote)
                .foregroundColor(palette.fgMuted)
                .lineLimit(1)
            }

            Spacer(minLength: 4)
          }
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)

        trailingAccessory
      }
      .padding(.horizontal, 16)
      .padding(.vertical, 14)
    }
  }

  @ViewBuilder
  private var leadingBadge: some View {
    switch mode {
    case .receive:
      ZStack(alignment: .bottomTrailing) {
        Circle()
          .fill(palette.fill)
          .frame(width: 46, height: 46)
          .overlay {
            MobileIcon(.phone, size: 20, weight: .semibold)
              .foregroundColor(palette.fg)
          }

        Circle()
          .fill(visibilityBadgeBackground)
          .frame(width: 22, height: 22)
          .overlay {
            MobileIcon(visibilityBadgeSymbol, size: 11, weight: .bold)
              .foregroundColor(visibilityBadgeForeground)
          }
          .overlay {
            Circle()
              .stroke(palette.cell, lineWidth: 2)
          }
          .offset(x: 4, y: 3)
      }
      .padding(.trailing, 2)

    case .send:
      Circle()
        .fill(palette.accent)
        .frame(width: 44, height: 44)
        .overlay {
          Text(appState.deviceMonogram)
            .font(.subheadline.weight(.bold))
            .foregroundColor(palette.onAccent)
        }
    }
  }

  @ViewBuilder
  private var trailingAccessory: some View {
    switch mode {
    case .receive:
      Button(action: onTap) {
        MobileIcon(.chevronRight, size: 13, weight: .semibold)
          .foregroundColor(palette.fgMuted)
          .frame(width: 28, height: 28)
          .background(palette.fill, in: Circle())
      }
      .buttonStyle(.plain)
      .accessibilityLabel("调整可见性")

    case .send:
      if let onTrailingAction {
        MobileCircleIconButton(
          icon: .qrCode,
          label: "本机配对码",
          size: 34,
          iconSize: 16,
          action: onTrailingAction
        )
      }
    }
  }

  private var subtitleText: String {
    switch mode {
    case .receive:
      return appState.receiveCardVisibilityText
    case .send:
      let shortFp = String(appState.localFingerprint.prefix(11))
      return "指纹 \(shortFp) · 本地端到端加密"
    }
  }

  private var visibilityBadgeSymbol: MobileSymbol {
    if appState.autoAcceptPolicy == .neverReceive {
      return .eyeOff
    }
    if appState.discoverable && appState.visibilityScope == .trustedOnly {
      return .shieldCheck
    }
    return .people
  }

  private var visibilityBadgeBackground: Color {
    if appState.autoAcceptPolicy == .neverReceive {
      return palette.fgMuted
    }
    return palette.accent
  }

  private var visibilityBadgeForeground: Color {
    if appState.autoAcceptPolicy == .neverReceive {
      return palette.cell
    }
    return palette.onAccent
  }
}
