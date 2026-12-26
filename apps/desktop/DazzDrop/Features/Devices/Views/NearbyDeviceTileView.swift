import DazzUI
import SwiftUI

/// Circular nearby device tile mirroring Mobile's `NearbyDeviceTile` for the Send grid,
/// enhanced with Desktop drag-and-drop directly onto the avatar circle.
struct NearbyDeviceTileView: View {
  @ObservedObject var store: RuntimeStore
  @Environment(\.theme) private var theme

  let device: Device
  let activeTransfer: Transfer?
  let isContentReady: Bool
  let onTap: () -> Void
  let onInspect: () -> Void
  let onDropItems: ([DraftItemInput]) -> Void

  @State private var isDropTargeted: Bool = false

  private var isTransferring: Bool {
    activeTransfer?.state.isInFlight == true
  }

  private var isCompleted: Bool {
    activeTransfer?.state == .completed
  }

  private var progressFraction: Double {
    guard let tx = activeTransfer else { return 0 }
    if let info = store.transferProgress[tx.transferId] {
      return info.fraction
    }
    guard tx.totalBytes > 0 else { return 0.1 }
    return min(1.0, Double(tx.transferredBytes) / Double(tx.totalBytes))
  }

  var body: some View {
    let vars = theme.vars

    SwiftUI.Button(action: onTap) {
      VStack(spacing: 8) {
        avatarCircle(vars)

        VStack(spacing: 4) {
          Text(device.displayName)
            .font(.footnote.weight(.medium))
            .foregroundStyle(vars.colorContent)
            .multilineTextAlignment(.center)
            .lineLimit(2)
            .frame(minHeight: 32, alignment: .top)

          statusChip(vars)
        }
      }
      .frame(maxWidth: .infinity)
      .padding(.vertical, 8)
      .padding(.horizontal, 4)
      .background(
        isDropTargeted ? vars.colorPrimary[500].opacity(0.10) : Color.clear,
        in: RoundedRectangle(cornerRadius: 16, style: .continuous)
      )
      .opacity(isContentReady || activeTransfer != nil || isDropTargeted ? 1.0 : 0.78)
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
    .contextMenu {
      SwiftUI.Button(LocaleKeys.common.view.tr()) {
        onInspect()
      }
      if device.supportsDazzDrop && device.trustLevel != .trusted && !device.keyMismatch {
        SwiftUI.Button(LocaleKeys.device.inspector.pairTrust.tr()) {
          Task { await store.joinPairing(peerDevice: device) }
        }
      }
    }
    .modifier(
      DeviceDropModifier(isTargeted: $isDropTargeted, disabled: device.keyMismatch) { items in
        onDropItems(items)
      }
    )
  }

  private func avatarCircle(_ vars: ThemeVariables) -> some View {
    ZStack {
      Circle()
        .fill(
          isDropTargeted
            ? vars.colorPrimary[500].opacity(0.22)
            : (isCompleted
              ? vars.colorStatusSuccess.opacity(0.16)
              : (isTransferring ? vars.colorPrimary[500].opacity(0.16) : vars.colorSurfaceInset))
        )
        .frame(width: 64, height: 64)

      if isDropTargeted {
        Circle()
          .stroke(vars.colorPrimary[500], style: StrokeStyle(lineWidth: 2.5, dash: [5, 3]))
          .frame(width: 70, height: 70)
      } else if let tx = activeTransfer, tx.state.isInFlight {
        Circle()
          .stroke(vars.colorBorder, lineWidth: 3.5)
          .frame(width: 68, height: 68)

        Circle()
          .trim(from: 0, to: max(0.08, progressFraction))
          .stroke(vars.colorPrimary[500], style: StrokeStyle(lineWidth: 3.5, lineCap: .round))
          .frame(width: 68, height: 68)
          .rotationEffect(.degrees(-90))
          .animation(.easeOut(duration: 0.2), value: progressFraction)
      } else if isCompleted {
        Circle()
          .stroke(vars.colorStatusSuccess, lineWidth: 3)
          .frame(width: 68, height: 68)
      }

      if isCompleted {
        Image(systemName: "checkmark")
          .font(.system(size: 20, weight: .bold))
          .foregroundStyle(vars.colorStatusSuccess)
      } else {
        Image(systemName: device.deviceKind.symbolName)
          .font(.system(size: 22, weight: .semibold))
          .foregroundStyle(
            isTransferring || isDropTargeted ? vars.colorPrimary[600] : vars.colorContent
          )
      }

      cornerBadge(vars)
    }
    .frame(width: 72, height: 72)
  }

  @ViewBuilder
  private func cornerBadge(_ vars: ThemeVariables) -> some View {
    if device.keyMismatch {
      badgeDot(
        symbol: "exclamationmark.triangle.fill", bg: vars.colorDanger[500], fg: .white, vars: vars)
    } else if device.supportsDazzDrop && device.trustLevel == .trusted {
      badgeDot(symbol: "checkmark.shield.fill", bg: vars.colorStatusSuccess, fg: .white, vars: vars)
    } else if device.supportsDazzDrop && device.trustLevel == .blocked {
      badgeDot(symbol: "nosign", bg: vars.colorDanger[500], fg: .white, vars: vars)
    }
  }

  private func badgeDot(
    symbol: String,
    bg: Color,
    fg: Color,
    vars: ThemeVariables
  ) -> some View {
    Circle()
      .fill(bg)
      .frame(width: 22, height: 22)
      .overlay {
        Image(systemName: symbol)
          .font(.system(size: 10, weight: .bold))
          .foregroundStyle(fg)
      }
      .overlay {
        Circle()
          .stroke(vars.colorSurfaceRaised, lineWidth: 2)
      }
      .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
      .offset(x: -1, y: -1)
  }

  @ViewBuilder
  private func statusChip(_ vars: ThemeVariables) -> some View {
    if let tx = activeTransfer {
      switch tx.state {
      case .offering:
        DesktopStatusPill(
          text: LocaleKeys.transfer.state.offering.tr(),
          foreground: vars.colorPrimary[600],
          background: vars.colorPrimary[500].opacity(0.14)
        )
      case .waitingAcceptance:
        if let code = tx.verificationCode, !code.isEmpty {
          DesktopStatusPill(
            text: code,
            foreground: vars.colorStatusWarning,
            background: vars.colorStatusWarning.opacity(0.14)
          )
        } else {
          DesktopStatusPill(
            text: LocaleKeys.transfer.state.waiting.tr(),
            foreground: vars.colorStatusWarning,
            background: vars.colorStatusWarning.opacity(0.14)
          )
        }
      case .transferring:
        DesktopStatusPill(
          text: "\(Int(progressFraction * 100))%",
          foreground: vars.colorOnAccent,
          background: vars.colorPrimary[500]
        )
      case .verifying:
        DesktopStatusPill(
          text: LocaleKeys.transfer.state.verifying.tr(),
          foreground: vars.colorPrimary[600],
          background: vars.colorPrimary[500].opacity(0.14)
        )
      case .completed:
        DesktopStatusPill(
          text: LocaleKeys.send.tile.sent.tr(),
          foreground: vars.colorStatusSuccess,
          background: vars.colorStatusSuccess.opacity(0.14)
        )
      default:
        DesktopProtocolBadge(proto: device.preferredProtocol)
      }
    } else if device.keyMismatch {
      DesktopStatusPill(
        text: LocaleKeys.device.keyChangedHelp.tr(),
        foreground: vars.colorDanger[500],
        background: vars.colorDanger[500].opacity(0.14)
      )
    } else {
      DesktopProtocolBadge(
        proto: device.preferredProtocol,
        highlighted: device.preferredProtocol == .dazzdrop
      )
    }
  }
}
