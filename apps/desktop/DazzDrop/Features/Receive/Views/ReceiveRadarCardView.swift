import DazzUI
import SwiftUI

/// Centerpiece "Shared With You" card on Desktop Receive tab mirroring Mobile's `ReceiveRadarCard`:
/// - Idle animated radar + ready protocols + last received strip + "Receive via Web QR" capsule
/// - Inline incoming offer confirmation with protocol badge, verification code, and single-transfer overrides
/// - Live receiving circular progress ring + speed + cancel
/// - Paused state with direct link to visibility settings
struct ReceiveRadarCardView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme

  let onOpenVisibility: () -> Void
  let onOpenRecentFiles: () -> Void

  @State private var spinAngle: Double = 0
  @State private var pulseScale: CGFloat = 1.0
  @State private var verificationConfirmed: Bool = false
  @State private var overrideDirectory: String? = nil
  @State private var overrideConflict: ConflictPolicy? = nil
  @State private var showOfferOptions: Bool = false

  private var activeProtocolsCaption: String {
    let names =
      store.adapters
      .filter { $0.enabled && $0.status != .unsupported }
      .map { $0.protocol.displayName }
    if names.isEmpty {
      return ProtocolKind.dazzdrop.displayName
    }
    return LocaleKeys.receive.radar.readyProtocols.tr(names.joined(separator: " · "))
  }

  var body: some View {
    DesktopConcentricCard {
      VStack(spacing: 0) {
        if store.settings?.autoAcceptPolicy == .neverReceive {
          pausedContent
        } else if let transfer = store.activeIncomingTransfer {
          activeReceivingContent(transfer)
        } else if let offer = store.incomingOffers.first {
          inlineIncomingOfferContent(offer)
        } else {
          readyWaitingContent
        }
      }
      .frame(maxWidth: .infinity)
    }
    .onChange(of: store.incomingOffers.first?.id) { _ in
      verificationConfirmed = false
      overrideDirectory = nil
      overrideConflict = nil
      showOfferOptions = false
    }
  }

  // MARK: - Ready / Waiting Radar State

  private var readyWaitingContent: some View {
    let vars = theme.vars

    return VStack(spacing: 16) {
      ZStack {
        Circle()
          .fill(vars.colorPrimary[500].opacity(0.14))
          .frame(width: 96, height: 96)
          .scaleEffect(pulseScale)

        Circle()
          .fill(vars.colorSurfaceInset)
          .frame(width: 70, height: 70)

        Circle()
          .trim(from: 0.08, to: 0.36)
          .stroke(vars.colorContentSecondary, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
          .frame(width: 44, height: 44)
          .rotationEffect(.degrees(spinAngle))

        Circle()
          .trim(from: 0.58, to: 0.86)
          .stroke(vars.colorContentSecondary, style: StrokeStyle(lineWidth: 2.5, lineCap: .round))
          .frame(width: 44, height: 44)
          .rotationEffect(.degrees(spinAngle))

        Image(systemName: "antenna.radiowaves.left.and.right")
          .font(.system(size: 18, weight: .semibold))
          .foregroundStyle(vars.colorContent)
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
        Text(LocaleKeys.receive.radar.readyTitle.tr())
          .font(.body.weight(.semibold))
          .foregroundStyle(vars.colorContent)

        Text(activeProtocolsCaption)
          .font(.caption)
          .foregroundStyle(vars.colorContentMuted)
          .multilineTextAlignment(.center)
          .padding(.horizontal, 16)
      }

      if let completed = store.lastCompletedReceive {
        completedStrip(completed)
      }

      Rectangle()
        .fill(vars.colorBorderMuted)
        .frame(height: vars.strokeHairline)
        .padding(.horizontal, 16)
        .padding(.top, 4)

      SwiftUI.Button {
        startReceiveWebSession()
      } label: {
        HStack(spacing: 6) {
          Image(systemName: "qrcode")
            .font(.system(size: 14, weight: .semibold))
          Text(LocaleKeys.receive.radar.webQr.tr())
            .font(.footnote.weight(.semibold))
        }
        .foregroundStyle(vars.colorContent)
        .frame(maxWidth: .infinity)
        .padding(.vertical, 10)
        .background(vars.colorSurfaceInset, in: Capsule())
      }
      .buttonStyle(.plain)
      .padding(.horizontal, 16)
      .padding(.bottom, 16)
    }
  }

  private func completedStrip(_ record: Transfer) -> some View {
    let vars = theme.vars
    let peerName = record.peerDisplayName ?? LocaleKeys.common.nearbyDevice.tr()

    return HStack(spacing: 10) {
      Image(systemName: "checkmark.circle.fill")
        .font(.system(size: 17))
        .foregroundStyle(vars.colorStatusSuccess)

      VStack(alignment: .leading, spacing: 2) {
        Text(
          LocaleKeys.receive.radar.completedPrefix.tr(
            LocaleKeys.common.itemsCount.tr(record.itemCount)
          )
        )
        .font(.footnote.weight(.semibold))
        .foregroundStyle(vars.colorContent)
        .lineLimit(1)

        Text(
          LocaleKeys.receive.radar.completedFrom.tr(
            peerName,
            DazzDropFormatter.bytes(record.totalBytes)
          )
        )
        .font(.caption2)
        .foregroundStyle(vars.colorContentMuted)
      }

      Spacer(minLength: 4)

      SwiftUI.Button(LocaleKeys.common.view.tr()) {
        store.openTransferDetail(record)
      }
      .font(.caption.weight(.semibold))
      .foregroundStyle(vars.colorPrimary[600])
      .buttonStyle(.plain)
    }
    .padding(.horizontal, 14)
    .padding(.vertical, 10)
    .background(
      vars.colorStatusSuccess.opacity(0.12),
      in: RoundedRectangle(cornerRadius: DesktopLayout.nestedCornerRadius, style: .continuous)
    )
    .padding(.horizontal, 16)
  }

  // MARK: - Inline Incoming Offer State

  private func inlineIncomingOfferContent(_ offer: IncomingOffer) -> some View {
    let vars = theme.vars
    let needsCodeConfirm = offer.resolvedVerificationCode != nil
    let canAccept = !needsCodeConfirm || verificationConfirmed

    return VStack(alignment: .leading, spacing: 14) {
      HStack(spacing: 12) {
        Circle()
          .fill(vars.colorPrimary[500].opacity(0.14))
          .frame(width: 44, height: 44)
          .overlay {
            Image(systemName: offer.peerDevice?.deviceKind.symbolName ?? "laptopcomputer")
              .font(.system(size: 18, weight: .semibold))
              .foregroundStyle(vars.colorPrimary[600])
          }

        VStack(alignment: .leading, spacing: 3) {
          HStack(spacing: 6) {
            Text(offer.resolvedPeerName)
              .font(.body.weight(.semibold))
              .foregroundStyle(vars.colorContent)
              .lineLimit(1)
            DesktopProtocolBadge(proto: offer.protocol, highlighted: offer.protocol.isNative)
          }

          HStack(spacing: 6) {
            Text(offer.channel.displayName)
            Text("·")
            Text(
              LocaleKeys.receive.offerSummary.tr(
                offer.transfer.itemCount,
                DazzDropFormatter.bytes(offer.transfer.totalBytes)
              )
            )
            if let expiresAt = offer.expiresAt ?? offer.transfer.expiresAt {
              Text("·")
              Text(DazzDropFormatter.countdown(until: expiresAt))
            }
          }
          .font(.caption)
          .foregroundStyle(vars.colorContentMuted)
        }

        Spacer(minLength: 4)

        if store.incomingOffers.count > 1 {
          DesktopStatusPill(
            text: "+\(store.incomingOffers.count - 1)",
            foreground: vars.colorPrimary[600],
            background: vars.colorPrimary[500].opacity(0.14)
          )
        }
      }

      if let items = offer.transfer.items, !items.isEmpty {
        VStack(alignment: .leading, spacing: 6) {
          ForEach(items.prefix(3)) { item in
            HStack(spacing: 8) {
              Image(systemName: item.kind.symbolName)
                .font(.caption)
                .foregroundStyle(vars.colorPrimary[600])
                .frame(width: 24, height: 24)
                .background(
                  vars.colorPrimary[500].opacity(0.12),
                  in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                )

              Text(item.name)
                .font(.subheadline)
                .foregroundStyle(vars.colorContent)
                .lineLimit(1)

              Spacer()

              Text(DazzDropFormatter.bytes(item.sizeBytes))
                .font(.caption.monospacedDigit())
                .foregroundStyle(vars.colorContentMuted)
            }
          }
          if items.count > 3 {
            Text(LocaleKeys.offer.moreItems.tr(items.count - 3))
              .font(.caption2)
              .foregroundStyle(vars.colorContentMuted)
          }
        }
        .padding(12)
        .background(
          vars.colorSurfaceInset,
          in: RoundedRectangle(cornerRadius: DesktopLayout.nestedCornerRadius, style: .continuous)
        )
      }

      if offer.protocol.isThirdParty {
        HStack(spacing: 6) {
          Image(systemName: "info.circle.fill")
            .font(.caption)
            .foregroundStyle(vars.colorContentMuted)
          Text(LocaleKeys.offer.thirdPartyBanner.tr())
            .font(.caption)
            .foregroundStyle(vars.colorContentMuted)
        }
      } else if offer.peerDevice?.deviceKind == .webGuest {
        HStack(spacing: 6) {
          Image(systemName: "globe")
            .font(.caption)
            .foregroundStyle(vars.colorStatusWarning)
          Text(LocaleKeys.offer.webGuestBanner.tr())
            .font(.caption)
            .foregroundStyle(vars.colorContentMuted)
        }
      }

      if let code = offer.resolvedVerificationCode {
        VStack(alignment: .leading, spacing: 8) {
          HStack {
            Text(LocaleKeys.offer.verifyCodeTitle.tr())
              .font(.caption.weight(.semibold))
              .foregroundStyle(vars.colorStatusWarning)
            Spacer()
            Text(code)
              .font(.title3.weight(.bold).monospacedDigit())
              .tracking(4)
              .foregroundStyle(vars.colorContent)
          }

          SwiftUI.Button {
            verificationConfirmed.toggle()
          } label: {
            HStack(spacing: 8) {
              Image(systemName: verificationConfirmed ? "checkmark.circle.fill" : "circle")
                .font(.system(size: 16))
                .foregroundStyle(
                  verificationConfirmed ? vars.colorPrimary[500] : vars.colorContentMuted
                )
              Text(LocaleKeys.offer.verifyCheckbox.tr())
                .font(.caption.weight(.medium))
                .foregroundStyle(vars.colorContent)
              Spacer()
            }
          }
          .buttonStyle(.plain)
        }
        .padding(12)
        .background(
          vars.colorStatusWarning.opacity(0.12),
          in: RoundedRectangle(cornerRadius: DesktopLayout.nestedCornerRadius, style: .continuous)
        )
      }

      DisclosureGroup(
        isExpanded: $showOfferOptions,
        content: {
          VStack(alignment: .leading, spacing: 8) {
            HStack {
              Text(LocaleKeys.offer.saveTo.tr())
                .font(.caption)
                .foregroundStyle(vars.colorContentMuted)
              Text(
                ((overrideDirectory
                  ?? store.settings?.receiveDirectory
                  ?? DesktopPlatformServices.defaultReceiveDirectory()) as NSString)
                  .abbreviatingWithTildeInPath
              )
              .font(.caption.weight(.medium))
              .foregroundStyle(vars.colorContent)
              .lineLimit(1)
              .truncationMode(.middle)
              Spacer()
              SwiftUI.Button(LocaleKeys.common.change.tr()) {
                if let picked = DesktopPlatformServices.pickReceiveDirectory(
                  initialPath: overrideDirectory ?? store.settings?.receiveDirectory
                ) {
                  overrideDirectory = picked
                }
              }
              .controlSize(.small)
            }

            HStack {
              Text(LocaleKeys.offer.conflictLabel.tr())
                .font(.caption)
                .foregroundStyle(vars.colorContentMuted)
              Spacer()
              Picker(
                "",
                selection: Binding(
                  get: { overrideConflict ?? store.settings?.conflictPolicy ?? .autoRename },
                  set: { overrideConflict = $0 }
                )
              ) {
                ForEach(ConflictPolicy.allCases) { policy in
                  Text(policy.displayName).tag(policy)
                }
              }
              .labelsHidden()
              .frame(width: 150)
            }
          }
          .padding(.top, 6)
        },
        label: {
          Text(LocaleKeys.offer.saveTo.tr())
            .font(.caption.weight(.medium))
            .foregroundStyle(vars.colorContentMuted)
        }
      )

      HStack(spacing: 10) {
        SwiftUI.Button {
          Task { await store.rejectOffer(offer) }
        } label: {
          Text(LocaleKeys.common.reject.tr())
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(vars.colorContent)
            .frame(maxWidth: .infinity, minHeight: 40)
            .background(vars.colorSurfaceInset, in: Capsule())
        }
        .buttonStyle(.plain)

        SwiftUI.Button {
          Task {
            await store.acceptOffer(
              offer,
              receiveDirectory: overrideDirectory,
              conflictPolicy: overrideConflict,
              verificationCodeConfirmed: canAccept
            )
          }
        } label: {
          Text(LocaleKeys.common.accept.tr())
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(canAccept ? vars.colorOnAccent : vars.colorContentMuted)
            .frame(maxWidth: .infinity, minHeight: 40)
            .background(
              canAccept ? vars.colorPrimary[500] : vars.colorSurfaceInset,
              in: Capsule()
            )
        }
        .buttonStyle(.plain)
        .disabled(!canAccept)
      }
    }
    .padding(18)
  }

  // MARK: - Active Receiving Progress State

  private func activeReceivingContent(_ transfer: Transfer) -> some View {
    let vars = theme.vars
    let progress = store.transferProgress[transfer.transferId]
    let fraction: Double = {
      if let progress { return progress.fraction }
      guard transfer.totalBytes > 0 else { return 0.1 }
      return min(1.0, Double(transfer.transferredBytes) / Double(transfer.totalBytes))
    }()

    return VStack(spacing: 16) {
      ZStack {
        Circle()
          .stroke(vars.colorSurfaceInset, lineWidth: 6)
          .frame(width: 84, height: 84)

        Circle()
          .trim(from: 0, to: max(0.06, fraction))
          .stroke(vars.colorPrimary[500], style: StrokeStyle(lineWidth: 6, lineCap: .round))
          .frame(width: 84, height: 84)
          .rotationEffect(.degrees(-90))
          .animation(.easeOut(duration: 0.2), value: fraction)

        Text("\(Int(fraction * 100))%")
          .font(.headline.weight(.bold).monospacedDigit())
          .foregroundStyle(vars.colorContent)
      }
      .padding(.top, 24)

      VStack(spacing: 6) {
        HStack(spacing: 6) {
          Text(transfer.peerDisplayName ?? LocaleKeys.common.nearbyDevice.tr())
            .font(.body.weight(.semibold))
            .foregroundStyle(vars.colorContent)
          if let proto = transfer.protocol {
            DesktopProtocolBadge(proto: proto, highlighted: proto.isNative)
          }
        }

        if let progress {
          Text(
            "\(LocaleKeys.transfers.row.progress.tr(progress.completedItems, progress.totalItems, DazzDropFormatter.bytes(progress.transferredBytes), DazzDropFormatter.bytes(progress.totalBytes))) · \(DazzDropFormatter.speed(progress.bytesPerSecond))"
          )
          .font(.caption.monospacedDigit())
          .foregroundStyle(vars.colorContentMuted)
        } else {
          Text(
            transfer.state == .verifying
              ? LocaleKeys.transfers.row.verifying.tr()
              : LocaleKeys.transfers.row.transferring.tr()
          )
          .font(.caption)
          .foregroundStyle(vars.colorContentMuted)
        }
      }

      SwiftUI.Button {
        Task { await store.cancelTransfer(transferId: transfer.transferId) }
      } label: {
        Text(LocaleKeys.common.cancel.tr())
          .font(.subheadline.weight(.semibold))
          .foregroundStyle(vars.colorContent)
          .padding(.horizontal, 28)
          .padding(.vertical, 9)
          .background(vars.colorSurfaceInset, in: Capsule())
      }
      .buttonStyle(.plain)
      .padding(.bottom, 20)
    }
  }

  // MARK: - Paused State

  private var pausedContent: some View {
    let vars = theme.vars

    return VStack(spacing: 14) {
      Circle()
        .fill(vars.colorSurfaceInset)
        .frame(width: 68, height: 68)
        .overlay {
          Image(systemName: "eye.slash.fill")
            .font(.system(size: 24, weight: .semibold))
            .foregroundStyle(vars.colorContentMuted)
        }
        .padding(.top, 28)

      VStack(spacing: 6) {
        Text(LocaleKeys.receive.radar.pausedTitle.tr())
          .font(.body.weight(.semibold))
          .foregroundStyle(vars.colorContent)
        Text(LocaleKeys.receive.radar.pausedDesc.tr())
          .font(.caption)
          .foregroundStyle(vars.colorContentMuted)
          .multilineTextAlignment(.center)
          .padding(.horizontal, 24)
      }

      SwiftUI.Button(action: onOpenVisibility) {
        Text(LocaleKeys.receive.radar.adjustVisibility.tr())
          .font(.subheadline.weight(.semibold))
          .foregroundStyle(vars.colorOnAccent)
          .padding(.horizontal, 22)
          .padding(.vertical, 9)
          .background(vars.colorPrimary[500], in: Capsule())
      }
      .buttonStyle(.plain)
      .padding(.bottom, 24)
    }
  }

  private func startReceiveWebSession() {
    Task {
      await store.createWebSession(mode: .receiveFromWeb)
    }
  }
}
