import SwiftUI

/// Renders an active or historical `Transfer` row with protocol badge, channel tag,
/// live progress / speed, outbound `verification_code`, and cancel action.
struct TransferRowView: View {
  @ObservedObject var store: RuntimeStore
  let transfer: Transfer
  let isSelected: Bool
  let onSelect: () -> Void

  private var progress: TransferProgressInfo? {
    store.transferProgress[transfer.transferId]
  }

  private var stateColor: Color {
    switch transfer.state {
    case .completed: return DesignTokens.statusSuccess
    case .failed, .rejected: return DesignTokens.statusDanger
    case .cancelled, .expired: return DesignTokens.inkMuted
    case .waitingAcceptance, .offering: return DesignTokens.statusWarning
    case .transferring, .verifying, .draft: return DesignTokens.brandPrimary
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(alignment: .center, spacing: 10) {
        ZStack {
          RoundedRectangle(cornerRadius: 8)
            .fill(stateColor.opacity(0.14))
            .frame(width: 34, height: 34)
          Image(
            systemName: transfer.direction == .incoming
              ? "arrow.down.left" : "arrow.up.right"
          )
          .font(.system(size: 14, weight: .semibold))
          .foregroundColor(stateColor)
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
            .foregroundColor(DesignTokens.inkPrimary)
            .lineLimit(1)
            if let proto = transfer.`protocol` ?? transfer.targetProtocol {
              ProtocolBadgeView(proto: proto, highlighted: proto.isNative)
            }
            if let ch = transfer.channel {
              Label(ch.displayName, systemImage: ch.symbolName)
                .font(.caption2)
                .foregroundColor(ch.isRelay ? DesignTokens.statusWarning : DesignTokens.inkMuted)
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
            .foregroundColor(DesignTokens.inkMuted)

            if let finished = transfer.finishedAt {
              Text(DazzDropFormatter.timestamp(finished))
                .font(.caption2)
                .foregroundColor(DesignTokens.inkMuted)
            }
          }
        }

        Spacer()

        StatusPillView(text: transfer.state.displayName, color: stateColor)

        if !transfer.state.isTerminal {
          Button(LocaleKeys.common.cancel.tr()) {
            Task { await store.cancelTransfer(transferId: transfer.transferId) }
          }
          .controlSize(.small)
        }
      }

      if transfer.state == .transferring || transfer.state == .verifying {
        VStack(alignment: .leading, spacing: 4) {
          ProgressView(value: progressFraction)
            .tint(DesignTokens.brandPrimary)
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
              .foregroundColor(DesignTokens.inkMuted)
              Spacer()
              Text(DazzDropFormatter.speed(progress.bytesPerSecond))
                .font(.caption2.monospacedDigit())
                .foregroundColor(DesignTokens.brandAccent)
            } else {
              Text(
                transfer.state == .verifying
                  ? LocaleKeys.transfers.row.verifying.tr()
                  : LocaleKeys.transfers.row.transferring.tr()
              )
              .font(.caption2)
              .foregroundColor(DesignTokens.inkMuted)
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
          Image(systemName: "checkmark.shield")
            .foregroundColor(DesignTokens.brandPrimary)
          Text(LocaleKeys.transfers.row.verifyCode.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          Text(code)
            .font(.system(size: 16, weight: .bold, design: .monospaced))
            .tracking(3)
            .foregroundColor(DesignTokens.brandAccent)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 8))
      }

      if let errorCode = transfer.errorCode,
        transfer.state == .failed || transfer.state == .rejected || transfer.state == .expired
      {
        Text(RuntimeErrorMapper.mapCode(errorCode).message)
          .font(.caption)
          .foregroundColor(DesignTokens.statusDanger)
      }
    }
    .padding(12)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(
          isSelected ? DesignTokens.brandPrimary : DesignTokens.borderSubtle,
          lineWidth: isSelected ? 1.5 : 1)
    )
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
