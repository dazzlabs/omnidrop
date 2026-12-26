import DazzUI
import SwiftUI

/// Renders an active or historical `Transfer` row styled with DazzUI concentric cards,
/// protocol badge, live progress/speed, outbound `verification_code`, and cancel action.
struct TransferRowView: View {
  @ObservedObject var store: RuntimeStore
  @Environment(\.theme) private var theme
  let transfer: Transfer
  let isSelected: Bool
  let onSelect: () -> Void

  private var progress: TransferProgressInfo? {
    store.transferProgress[transfer.transferId]
  }

  private func stateColor(_ vars: ThemeVariables) -> Color {
    switch transfer.state {
    case .completed: return vars.colorStatusSuccess
    case .failed, .rejected: return vars.colorDanger[500]
    case .cancelled, .expired: return vars.colorContentMuted
    case .waitingAcceptance, .offering: return vars.colorStatusWarning
    case .transferring, .verifying, .draft: return vars.colorPrimary[500]
    }
  }

  var body: some View {
    let vars = theme.vars
    let tint = stateColor(vars)

    DesktopConcentricCard(isHighlighted: isSelected) {
      VStack(alignment: .leading, spacing: 8) {
        HStack(alignment: .center, spacing: 12) {
          ZStack {
            Circle()
              .fill(tint.opacity(0.14))
              .frame(width: 38, height: 38)
            Image(
              systemName: transfer.direction == .incoming
                ? "arrow.down.left" : "arrow.up.right"
            )
            .font(.system(size: 14, weight: .semibold))
            .foregroundStyle(tint)
          }

          VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
              Text(
                transfer.peerDisplayName
                  ?? (transfer.state == .draft
                    ? LocaleKeys.common.draftShelf.tr()
                    : LocaleKeys.common.nearbyDevice.tr())
              )
              .font(.subheadline.weight(.semibold))
              .foregroundStyle(vars.colorContent)
              .lineLimit(1)
              if let proto = transfer.`protocol` ?? transfer.targetProtocol {
                DesktopProtocolBadge(proto: proto, highlighted: proto.isNative)
              }
              if let ch = transfer.channel {
                Label(ch.displayName, systemImage: ch.symbolName)
                  .font(.caption2)
                  .foregroundStyle(
                    ch.isRelay ? vars.colorStatusWarning : vars.colorContentMuted
                  )
              }
            }

            HStack(spacing: 8) {
              Text(
                LocaleKeys.transfers.row.summary.tr(
                  transfer.direction.displayName,
                  transfer.itemCount,
                  DazzDropFormatter.bytes(transfer.totalBytes)
                )
              )
              .font(.caption)
              .foregroundStyle(vars.colorContentMuted)

              if let finished = transfer.finishedAt {
                Text(DazzDropFormatter.timestamp(finished))
                  .font(.caption2)
                  .foregroundStyle(vars.colorContentFaint)
              }
            }
          }

          Spacer()

          DesktopStatusPill(
            text: transfer.state.displayName,
            foreground: tint,
            background: tint.opacity(0.14)
          )

          if !transfer.state.isTerminal {
            SwiftUI.Button(LocaleKeys.common.cancel.tr()) {
              Task { await store.cancelTransfer(transferId: transfer.transferId) }
            }
            .controlSize(.small)
          }
        }

        if transfer.state == .transferring || transfer.state == .verifying {
          VStack(alignment: .leading, spacing: 4) {
            ProgressView(value: progressFraction)
              .tint(vars.colorPrimary[500])
            HStack {
              if let progress {
                Text(
                  LocaleKeys.transfers.row.progress.tr(
                    progress.completedItems,
                    progress.totalItems,
                    DazzDropFormatter.bytes(progress.transferredBytes),
                    DazzDropFormatter.bytes(progress.totalBytes)
                  )
                )
                .font(.caption2.monospacedDigit())
                .foregroundStyle(vars.colorContentMuted)
                Spacer()
                Text(DazzDropFormatter.speed(progress.bytesPerSecond))
                  .font(.caption2.monospacedDigit())
                  .foregroundStyle(vars.colorPrimary[600])
              } else {
                Text(
                  transfer.state == .verifying
                    ? LocaleKeys.transfers.row.verifying.tr()
                    : LocaleKeys.transfers.row.transferring.tr()
                )
                .font(.caption2)
                .foregroundStyle(vars.colorContentMuted)
                Spacer()
              }
            }
          }
        }

        if transfer.direction == .outgoing,
          transfer.state == .waitingAcceptance,
          let code = transfer.verificationCode,
          !code.isEmpty
        {
          HStack(spacing: 8) {
            Image(systemName: "checkmark.shield.fill")
              .foregroundStyle(vars.colorStatusWarning)
            Text(LocaleKeys.transfers.row.verifyCode.tr())
              .font(.caption)
              .foregroundStyle(vars.colorContentMuted)
            Spacer()
            Text(code)
              .font(.system(size: 16, weight: .bold, design: .monospaced))
              .tracking(3)
              .foregroundStyle(vars.colorStatusWarning)
          }
          .padding(.horizontal, 12)
          .padding(.vertical, 8)
          .background(
            vars.colorStatusWarning.opacity(0.12),
            in: RoundedRectangle(cornerRadius: 10, style: .continuous)
          )
        }

        if let errorCode = transfer.errorCode,
          transfer.state == .failed || transfer.state == .rejected || transfer.state == .expired
        {
          Text(RuntimeErrorMapper.mapCode(errorCode).message)
            .font(.caption)
            .foregroundStyle(vars.colorDanger[500])
        }
      }
      .padding(14)
    }
    .contentShape(Rectangle())
    .onTapGesture {
      onSelect()
    }
  }

  private var progressFraction: Double {
    if let progress { return progress.fraction }
    guard transfer.totalBytes > 0 else { return 0 }
    return min(1.0, Double(transfer.transferredBytes) / Double(transfer.totalBytes))
  }
}
