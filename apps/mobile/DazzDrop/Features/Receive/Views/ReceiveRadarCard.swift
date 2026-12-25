import SwiftUI

/// Centerpiece "分享给您" card on the Receive tab: idle radar, inline incoming offer,
/// live receiving progress, and paused state.
public struct ReceiveRadarCard: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject var receiveController: ReceiveTransferController
  @Environment(\.mobilePalette) private var palette

  public let onOpenVisibility: () -> Void
  public let onOpenRecentFiles: () -> Void

  @State private var spinAngle: Double = 0
  @State private var pulseScale: CGFloat = 1.0
  @State private var verificationConfirmed: Bool = false

  public init(
    receiveController: ReceiveTransferController,
    onOpenVisibility: @escaping () -> Void,
    onOpenRecentFiles: @escaping () -> Void
  ) {
    self.receiveController = receiveController
    self.onOpenVisibility = onOpenVisibility
    self.onOpenRecentFiles = onOpenRecentFiles
  }

  public var body: some View {
    MobileConcentricCard {
      VStack(spacing: 0) {
        if appState.autoAcceptPolicy == .neverReceive {
          pausedContent
        } else if let transfer = receiveController.activeIncomingTransfer {
          activeReceivingContent(transfer)
        } else if let offer = receiveController.pendingIncomingOffer {
          inlineIncomingOfferContent(offer)
        } else {
          readyWaitingContent
        }
      }
      .frame(maxWidth: .infinity)
    }
    .onChange(of: receiveController.pendingIncomingOffer?.id) { _, _ in
      verificationConfirmed = false
    }
  }

  // MARK: - Ready / Waiting State

  private var readyWaitingContent: some View {
    VStack(spacing: 16) {
      ZStack {
        Circle()
          .fill(palette.accentSurface.opacity(0.65))
          .frame(width: 92, height: 92)
          .scaleEffect(pulseScale)

        Circle()
          .fill(palette.fill)
          .frame(width: 68, height: 68)

        Circle()
          .trim(from: 0.08, to: 0.36)
          .stroke(palette.fgSecondary, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
          .frame(width: 42, height: 42)
          .rotationEffect(.degrees(spinAngle))

        Circle()
          .trim(from: 0.58, to: 0.86)
          .stroke(palette.fgSecondary, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
          .frame(width: 42, height: 42)
          .rotationEffect(.degrees(spinAngle))

        MobileIcon(.proximity, size: 18)
          .foregroundColor(palette.fg)
      }
      .padding(.top, 28)
      .onAppear {
        withAnimation(.linear(duration: 4.5).repeatForever(autoreverses: false)) {
          spinAngle = 360
        }
        withAnimation(.easeInOut(duration: 2.0).repeatForever(autoreverses: true)) {
          pulseScale = 1.12
        }
      }

      VStack(spacing: 6) {
        Text(LocaleKeys.receive.ready.title.tr())
          .font(.body.weight(.semibold))
          .foregroundColor(palette.fg)

        Text(activeProtocolsCaption)
          .font(.caption)
          .foregroundColor(palette.fgMuted)
          .multilineTextAlignment(.center)
      }

      if let completed = receiveController.lastCompletedReceive {
        completedStrip(completed)
      }

      Divider()
        .padding(.horizontal, 16)
        .padding(.top, 4)

      Button {
        appState.startMockWebSession(mode: .receiveFromWeb)
      } label: {
        HStack(spacing: 6) {
          MobileIcon(.qrCode, size: 15)
          Text(LocaleKeys.receive.action.webQr.tr())
            .font(.footnote.weight(.semibold))
        }
        .foregroundColor(palette.fg)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 10)
        .background(palette.inset, in: Capsule())
      }
      .buttonStyle(.plain)
      .padding(.horizontal, 16)
      .padding(.bottom, 16)
    }
  }

  private func completedStrip(_ record: MockTransferRecord) -> some View {
    HStack(spacing: 10) {
      MobileIcon(.checkmarkCircleFilled, size: 18)
        .foregroundColor(palette.successFg)

      VStack(alignment: .leading, spacing: 2) {
        Text(LocaleKeys.receive.completed.prefix.tr(record.primaryTitle))
          .font(.footnote.weight(.semibold))
          .foregroundColor(palette.fg)
          .lineLimit(1)
        Text(
          LocaleKeys.receive.completed.from.tr(
            record.peerDisplayName, MobileFormatters.byteCount(record.totalBytes))
        )
        .font(.caption2)
        .foregroundColor(palette.fgMuted)
      }

      Spacer(minLength: 4)

      Button(LocaleKeys.common.view.tr(), action: onOpenRecentFiles)
        .font(.caption.weight(.semibold))
        .foregroundColor(palette.accentText)
        .buttonStyle(.plain)
    }
    .padding(.horizontal, 14)
    .padding(.vertical, 10)
    .background(palette.successSurface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    .padding(.horizontal, 16)
  }

  // MARK: - Inline Incoming Offer State

  private func inlineIncomingOfferContent(_ offer: MockIncomingOffer) -> some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack(spacing: 12) {
        Circle()
          .fill(palette.accentSurface)
          .frame(width: 44, height: 44)
          .overlay {
            MobileIcon(offer.senderFormFactor.symbol, size: 19)
              .foregroundColor(palette.accentText)
          }

        VStack(alignment: .leading, spacing: 3) {
          HStack(spacing: 6) {
            Text(offer.senderName)
              .font(.body.weight(.semibold))
              .foregroundColor(palette.fg)
            MobileProtocolBadge(offer.protocolKind)
          }
          Text(
            LocaleKeys.receive.offer.summary.tr(
              offer.channel.displayName,
              offer.items.count,
              MobileFormatters.byteCount(offer.totalBytes)
            )
          )
          .font(.caption)
          .foregroundColor(palette.fgMuted)
        }

        Spacer(minLength: 4)

        Button {
          appState.presentedIncomingOfferSheet = offer
        } label: {
          Text(LocaleKeys.common.details.tr())
            .font(.caption.weight(.semibold))
            .foregroundColor(palette.accentText)
        }
        .buttonStyle(.plain)
      }

      VStack(alignment: .leading, spacing: 6) {
        ForEach(offer.items.prefix(2)) { item in
          HStack(spacing: 8) {
            MobileIcon(item.symbol, size: 13)
              .foregroundColor(Color.rgbHex(item.tintHex))
              .frame(width: 24, height: 24)
              .background(
                Color.rgbHex(item.tintHex, alpha: 0.14),
                in: RoundedRectangle(cornerRadius: 7, style: .continuous))

            Text(item.name)
              .font(.subheadline)
              .foregroundColor(palette.fg)
              .lineLimit(1)

            Spacer()

            Text(item.sizeDisplay)
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }
        }
      }
      .padding(12)
      .background(
        palette.inset,
        in: RoundedRectangle(cornerRadius: MobileMetrics.nestedCornerRadius, style: .continuous))

      if offer.protocolKind.isThirdParty {
        HStack(spacing: 6) {
          MobileIcon(.infoFilled, size: 13)
            .foregroundColor(palette.fgMuted)
          Text(LocaleKeys.receive.offer.thirdPartyHint.tr())
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }
      }

      if let code = offer.verificationCode {
        VStack(alignment: .leading, spacing: 8) {
          HStack {
            Text(LocaleKeys.receive.offer.shortCode.tr())
              .font(.caption.weight(.semibold))
              .foregroundColor(palette.warnFg)
            Spacer()
            Text(code)
              .font(.title3.weight(.bold).monospacedDigit())
              .tracking(4)
              .foregroundColor(palette.fg)
          }

          Button {
            verificationConfirmed.toggle()
          } label: {
            HStack(spacing: 8) {
              MobileIcon(verificationConfirmed ? .checkmarkCircleFilled : .circle, size: 18)
                .foregroundColor(verificationConfirmed ? palette.accentText : palette.fgMuted)
              Text(LocaleKeys.receive.offer.verifyCheckbox.tr())
                .font(.caption.weight(.medium))
                .foregroundColor(palette.fg)
              Spacer()
            }
          }
          .buttonStyle(.plain)
        }
        .padding(12)
        .background(palette.warnSurface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
      }

      HStack(spacing: 10) {
        Button {
          appState.rejectIncomingOffer(offer)
        } label: {
          Text(LocaleKeys.common.reject.tr())
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fg)
            .frame(maxWidth: .infinity, minHeight: 42)
            .background(palette.fill, in: Capsule())
        }
        .buttonStyle(.plain)

        let canAccept = offer.verificationCode == nil || verificationConfirmed
        Button {
          appState.acceptIncomingOffer(offer, verificationConfirmed: canAccept)
        } label: {
          Text(
            offer.verificationCode == nil
              ? LocaleKeys.common.accept.tr() : LocaleKeys.receive.offer.verifyAndAccept.tr()
          )
          .font(.subheadline.weight(.semibold))
          .foregroundColor(canAccept ? palette.onAccent : palette.fgMuted)
          .frame(maxWidth: .infinity, minHeight: 42)
          .background(canAccept ? palette.accent : palette.fillStrong, in: Capsule())
        }
        .buttonStyle(.plain)
        .disabled(!canAccept)
      }
    }
    .padding(18)
  }

  // MARK: - Active Receiving Progress State

  private func activeReceivingContent(_ transfer: MockTransferRecord) -> some View {
    VStack(spacing: 16) {
      ZStack {
        Circle()
          .stroke(palette.fill, lineWidth: 6)
          .frame(width: 78, height: 78)

        Circle()
          .trim(from: 0, to: max(0.04, transfer.progressFraction))
          .stroke(palette.accent, style: StrokeStyle(lineWidth: 6, lineCap: .round))
          .frame(width: 78, height: 78)
          .rotationEffect(.degrees(-90))
          .animation(.easeOut(duration: 0.2), value: transfer.progressFraction)

        Text("\(Int(transfer.progressFraction * 100))%")
          .font(.subheadline.weight(.bold).monospacedDigit())
          .foregroundColor(palette.fg)
      }
      .padding(.top, 22)

      VStack(spacing: 5) {
        HStack(spacing: 6) {
          Text(
            transfer.state == .verifying
              ? LocaleKeys.receive.progress.verifying.tr()
              : LocaleKeys.receive.progress.receiving.tr(transfer.peerDisplayName)
          )
          .font(.body.weight(.semibold))
          .foregroundColor(palette.fg)
          MobileProtocolBadge(transfer.protocolKind)
        }

        Text(
          "\(transfer.primaryTitle) · \(MobileFormatters.byteCount(transfer.transferredBytes)) / \(MobileFormatters.byteCount(transfer.totalBytes))"
        )
        .font(.caption)
        .foregroundColor(palette.fgMuted)

        if transfer.state == .transferring {
          Text(
            LocaleKeys.receive.progress.foregroundHint.tr(
              MobileFormatters.speed(transfer.speedBytesPerSec))
          )
          .font(.caption2)
          .foregroundColor(palette.fgTertiary)
        }
      }

      Button {
        appState.cancelIncomingTransfer()
      } label: {
        Text(LocaleKeys.receive.progress.cancel.tr())
          .font(.footnote.weight(.semibold))
          .foregroundColor(palette.dangerFg)
          .padding(.horizontal, 22)
          .padding(.vertical, 9)
          .background(palette.dangerSurface, in: Capsule())
      }
      .buttonStyle(.plain)
      .padding(.bottom, 20)
    }
    .padding(.horizontal, 16)
  }

  // MARK: - Paused State

  private var pausedContent: some View {
    VStack(spacing: 14) {
      Circle()
        .fill(palette.fill)
        .frame(width: 64, height: 64)
        .overlay {
          MobileIcon(.eyeOff, size: 24)
            .foregroundColor(palette.fgMuted)
        }
        .padding(.top, 26)

      VStack(spacing: 4) {
        Text(LocaleKeys.visibility.pausedContent.tr())
          .font(.body.weight(.semibold))
          .foregroundColor(palette.fg)
        Text(LocaleKeys.receive.paused.subtitle.tr())
          .font(.caption)
          .foregroundColor(palette.fgMuted)
      }

      Button(action: onOpenVisibility) {
        Text(LocaleKeys.receive.paused.adjust.tr())
          .font(.footnote.weight(.semibold))
          .foregroundColor(palette.onAccent)
          .padding(.horizontal, 20)
          .padding(.vertical, 10)
          .background(palette.accent, in: Capsule())
      }
      .buttonStyle(.plain)
      .padding(.bottom, 24)
    }
    .padding(.horizontal, 16)
  }

  private var activeProtocolsCaption: String {
    let names = appState.adapters
      .filter { $0.enabled && $0.status != .disabled && $0.status != .unsupported }
      .map(\.protocolKind.displayName)
    return LocaleKeys.receive.ready.protocols.tr(names.joined(separator: " · "))
  }
}
