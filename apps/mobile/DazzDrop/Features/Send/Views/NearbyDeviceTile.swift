import SwiftUI

/// Circular nearby device tile for the 3-column Send grid,
/// with live transfer progress ring, trust/warning indicator, and protocol pill.
public struct NearbyDeviceTile: View {
  @Environment(\.mobilePalette) private var palette

  public let device: MockNearbyDevice
  public let activeTransfer: MockTransferRecord?
  public let isContentReady: Bool
  public let onTap: () -> Void

  public init(
    device: MockNearbyDevice,
    activeTransfer: MockTransferRecord?,
    isContentReady: Bool,
    onTap: @escaping () -> Void
  ) {
    self.device = device
    self.activeTransfer = activeTransfer
    self.isContentReady = isContentReady
    self.onTap = onTap
  }

  private var isTransferring: Bool {
    activeTransfer?.state.isInFlight == true
  }

  private var isCompleted: Bool {
    activeTransfer?.state == .completed
  }

  public var body: some View {
    Button(action: onTap) {
      VStack(spacing: 8) {
        avatarCircle

        VStack(spacing: 4) {
          Text(device.displayName)
            .font(.footnote.weight(.medium))
            .foregroundColor(palette.fg)
            .multilineTextAlignment(.center)
            .lineLimit(2)
            .frame(minHeight: 32, alignment: .top)

          statusChip
        }
      }
      .frame(maxWidth: .infinity)
      .padding(.vertical, 8)
      .padding(.horizontal, 4)
      .opacity(isContentReady || activeTransfer != nil ? 1.0 : 0.48)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .accessibilityElement(children: .combine)
    .accessibilityLabel("\(device.displayName)，\(device.preferredProtocol.displayName)")
  }

  private var avatarCircle: some View {
    ZStack {
      // Base circular container
      Circle()
        .fill(
          isCompleted
            ? palette.successSurface : (isTransferring ? palette.accentSurface : palette.fill)
        )
        .frame(width: 64, height: 64)

      // Live progress ring
      if let tx = activeTransfer, tx.state.isInFlight {
        Circle()
          .stroke(palette.fillStrong, lineWidth: 3.5)
          .frame(width: 68, height: 68)

        Circle()
          .trim(from: 0, to: max(0.08, tx.progressFraction))
          .stroke(palette.accent, style: StrokeStyle(lineWidth: 3.5, lineCap: .round))
          .frame(width: 68, height: 68)
          .rotationEffect(.degrees(-90))
          .animation(.easeOut(duration: 0.2), value: tx.progressFraction)
      } else if isCompleted {
        Circle()
          .stroke(palette.successFg, lineWidth: 3)
          .frame(width: 68, height: 68)
      }

      if isCompleted {
        MobileIcon(.checkmark, size: 22)
          .foregroundColor(palette.successFg)
      } else {
        MobileIcon(device.formFactor.symbol, size: 24)
          .foregroundColor(isTransferring ? palette.accentText : palette.fg)
      }

      // Corner indicator badge
      cornerBadge
    }
    .frame(width: 72, height: 72)
  }

  @ViewBuilder
  private var cornerBadge: some View {
    if device.keyMismatch {
      badgeDot(icon: .warningFilled, bg: palette.dangerFg, fg: .white)
    } else if device.supportsDazzDrop && device.trustLevel == .trusted {
      badgeDot(icon: .shieldCheck, bg: palette.successFg, fg: .white)
    } else if device.requiresPin {
      badgeDot(icon: .lock, bg: palette.warn, fg: .white)
    }
  }

  private func badgeDot(icon: MobileSymbol, bg: Color, fg: Color) -> some View {
    Circle()
      .fill(bg)
      .frame(width: 22, height: 22)
      .overlay {
        MobileIcon(icon, size: 11)
          .foregroundColor(fg)
      }
      .overlay {
        Circle()
          .stroke(palette.cell, lineWidth: 2)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
      .offset(x: -1, y: -1)
  }

  @ViewBuilder
  private var statusChip: some View {
    if let tx = activeTransfer {
      switch tx.state {
      case .offering:
        MobileStatusPill(
          LocaleKeys.send.tile.connecting.tr(), foreground: palette.accentText,
          background: palette.accentSurface)
      case .waitingAcceptance:
        if let code = tx.verificationCode {
          MobileStatusPill(
            LocaleKeys.send.tile.codePill.tr(code), foreground: palette.warnFg,
            background: palette.warnSurface)
        } else {
          MobileStatusPill(
            LocaleKeys.send.tile.waiting.tr(), foreground: palette.warnFg,
            background: palette.warnSurface)
        }
      case .transferring:
        MobileStatusPill(
          "\(Int(tx.progressFraction * 100))%",
          foreground: palette.onAccent,
          background: palette.accent
        )
      case .verifying:
        MobileStatusPill(
          LocaleKeys.send.tile.verifying.tr(), foreground: palette.accentText,
          background: palette.accentSurface)
      case .completed:
        MobileStatusPill(
          LocaleKeys.send.tile.sent.tr(), foreground: palette.successFg,
          background: palette.successSurface)
      default:
        protocolTag
      }
    } else {
      protocolTag
    }
  }

  private var protocolTag: some View {
    let brand = ProtocolBrand.brand(for: device.preferredProtocol, palette: palette)
    let suffix =
      device.supportedProtocols.count > 1 ? " +\(device.supportedProtocols.count - 1)" : ""
    return MobileStatusPill(
      "\(brand.shortLabel)\(suffix)",
      foreground: isContentReady ? brand.foreground : palette.fgMuted,
      background: isContentReady ? brand.background : palette.fill
    )
  }
}
