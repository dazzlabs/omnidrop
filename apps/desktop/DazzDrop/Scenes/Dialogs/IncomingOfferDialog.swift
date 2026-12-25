import Combine
import SwiftUI

/// Anchored incoming transfer confirmation card / stack supporting protocol badges,
/// mandatory verification code check, per-transfer folder/conflict override, and
/// strict `dazzdrop`-only trust boundaries.
struct IncomingOfferDialog: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  let offer: IncomingOffer

  @State private var customDirectory: String? = nil
  @State private var customConflictPolicy: ConflictPolicy? = nil
  @State private var verificationConfirmed: Bool = false
  @State private var showHintDetails: Bool = false
  @State private var isSubmitting: Bool = false
  @State private var now: Date = Date()

  private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

  private var effectiveDirectory: String {
    customDirectory ?? store.settings?.receiveDirectory
      ?? DesktopPlatformServices.defaultReceiveDirectory()
  }

  private var effectiveConflict: ConflictPolicy {
    customConflictPolicy ?? store.settings?.conflictPolicy ?? .autoRename
  }

  private var requiresCodeConfirmation: Bool {
    offer.resolvedVerificationCode != nil
  }

  private var canAccept: Bool {
    !isSubmitting && (!requiresCodeConfirmation || verificationConfirmed)
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      headerRow
      protocolBanner
      itemSummaryBox
      if let code = offer.resolvedVerificationCode {
        verificationCodeSection(code: code)
      }
      overrideControls
      actionFooter
    }
    .padding(18)
    .frame(width: 396)
    .background(DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: 14))
    .overlay(
      RoundedRectangle(cornerRadius: 14)
        .stroke(DesignTokens.brandPrimary.opacity(0.3), lineWidth: 1)
    )
    .shadow(color: Color.black.opacity(0.14), radius: 18, y: 8)
    .onReceive(timer) { tick in
      now = tick
    }
  }

  private var headerRow: some View {
    HStack(alignment: .top, spacing: 10) {
      ZStack {
        RoundedRectangle(cornerRadius: 10)
          .fill(DesignTokens.brandTint)
          .frame(width: 38, height: 38)
        Image(systemName: offer.peerDevice?.deviceKind.symbolName ?? "tray.and.arrow.down")
          .font(.system(size: 17, weight: .semibold))
          .foregroundColor(DesignTokens.brandPrimary)
      }

      VStack(alignment: .leading, spacing: 3) {
        HStack(spacing: 6) {
          Text(offer.resolvedPeerName)
            .font(.headline)
            .foregroundColor(DesignTokens.inkPrimary)
            .lineLimit(1)
          if offer.`protocol` == .dazzdrop, let peer = offer.peerDevice,
            peer.deviceKind != .webGuest
          {
            Text(peer.trustLevel.displayName)
              .font(.caption2.weight(.medium))
              .padding(.horizontal, 6)
              .padding(.vertical, 2)
              .foregroundColor(
                peer.trustLevel == .trusted ? DesignTokens.brandAccent : DesignTokens.inkMuted
              )
              .background(
                peer.trustLevel == .trusted ? DesignTokens.brandTint : DesignTokens.surfaceSoft,
                in: RoundedRectangle(cornerRadius: 999)
              )
          }
        }
        HStack(spacing: 6) {
          ProtocolBadgeView(proto: offer.`protocol`, highlighted: offer.`protocol`.isNative)
          Label(offer.channel.displayName, systemImage: offer.channel.symbolName)
            .font(.caption2)
            .foregroundColor(DesignTokens.inkMuted)
        }
      }

      Spacer()

      if let expiresAt = offer.expiresAt ?? offer.transfer.expiresAt {
        Text(DazzDropFormatter.countdown(until: expiresAt, now: now))
          .font(.caption.monospacedDigit().weight(.medium))
          .foregroundColor(DesignTokens.statusWarning)
          .padding(.horizontal, 8)
          .padding(.vertical, 3)
          .background(DesignTokens.statusWarningTint, in: RoundedRectangle(cornerRadius: 999))
      }
    }
  }

  @ViewBuilder
  private var protocolBanner: some View {
    if offer.`protocol`.isThirdParty {
      VStack(alignment: .leading, spacing: 6) {
        HStack(spacing: 6) {
          Image(systemName: "hand.raised.fill")
            .font(.caption)
            .foregroundColor(DesignTokens.statusWarning)
          Text(LocaleKeys.offer.thirdPartyBanner.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkPrimary)
        }
        if let hint = offer.verificationHint, !hint.isEmpty {
          DisclosureGroup(LocaleKeys.offer.verificationHint.tr(), isExpanded: $showHintDetails) {
            Text(hint)
              .font(.caption2.monospaced())
              .foregroundColor(DesignTokens.inkMuted)
              .textSelection(.enabled)
              .padding(.top, 2)
          }
          .font(.caption2)
        }
      }
      .padding(10)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(DesignTokens.statusWarningTint, in: RoundedRectangle(cornerRadius: 8))
    } else if offer.peerDevice?.deviceKind == .webGuest {
      HStack(spacing: 6) {
        Image(systemName: "globe")
          .font(.caption)
          .foregroundColor(DesignTokens.brandPrimary)
        Text(LocaleKeys.offer.webGuestBanner.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkPrimary)
      }
      .padding(10)
      .frame(maxWidth: .infinity, alignment: .leading)
      .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 8))
    }
  }

  private var itemSummaryBox: some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack {
        Text(LocaleKeys.offer.totalItems.tr(offer.transfer.itemCount))
          .font(.subheadline.weight(.medium))
          .foregroundColor(DesignTokens.inkPrimary)
        Spacer()
        Text(DazzDropFormatter.bytes(offer.transfer.totalBytes))
          .font(.caption.monospacedDigit())
          .foregroundColor(DesignTokens.inkMuted)
      }

      if let items = offer.transfer.items, !items.isEmpty {
        ForEach(items.prefix(3)) { item in
          HStack(spacing: 6) {
            Image(systemName: item.kind.symbolName)
              .font(.caption)
              .foregroundColor(DesignTokens.brandPrimary)
            Text(item.name)
              .font(.caption)
              .foregroundColor(DesignTokens.inkPrimary)
              .lineLimit(1)
            Spacer()
            Text(DazzDropFormatter.bytes(item.sizeBytes))
              .font(.caption2.monospacedDigit())
              .foregroundColor(DesignTokens.inkMuted)
          }
        }
        if items.count > 3 {
          Text(LocaleKeys.offer.moreItems.tr(items.count - 3))
            .font(.caption2)
            .foregroundColor(DesignTokens.inkMuted)
        }
      }
    }
    .padding(10)
    .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 10))
  }

  private func verificationCodeSection(code: String) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      Text(LocaleKeys.offer.verifyCodeTitle.tr())
        .font(.caption.weight(.medium))
        .foregroundColor(DesignTokens.inkMuted)
      Text(code)
        .font(.system(size: 26, weight: .bold, design: .monospaced))
        .tracking(5)
        .foregroundColor(DesignTokens.brandAccent)
        .frame(maxWidth: .infinity, alignment: .center)
        .padding(.vertical, 8)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 8))
      Toggle(isOn: $verificationConfirmed) {
        Text(LocaleKeys.offer.verifyCheckbox.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkPrimary)
      }
      .toggleStyle(.checkbox)
    }
  }

  private var overrideControls: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 8) {
        Text(LocaleKeys.offer.saveTo.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Text((effectiveDirectory as NSString).abbreviatingWithTildeInPath)
          .font(.caption)
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(1)
          .truncationMode(.middle)
        Spacer()
        Button(LocaleKeys.common.change.tr()) {
          if let picked = DesktopPlatformServices.pickReceiveDirectory(
            initialPath: effectiveDirectory
          ) {
            customDirectory = picked
          }
        }
        .font(.caption)
        .buttonStyle(.link)
      }

      HStack(spacing: 8) {
        Text(LocaleKeys.offer.conflictLabel.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Spacer()
        Picker(
          "",
          selection: Binding(
            get: { effectiveConflict },
            set: { customConflictPolicy = $0 }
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
  }

  private var actionFooter: some View {
    VStack(alignment: .leading, spacing: 8) {
      HStack(spacing: 10) {
        Button(LocaleKeys.common.reject.tr()) {
          isSubmitting = true
          Task {
            await store.rejectOffer(offer)
            isSubmitting = false
          }
        }
        .disabled(isSubmitting)
        .frame(maxWidth: .infinity)

        Button(LocaleKeys.common.accept.tr()) {
          isSubmitting = true
          Task {
            await store.acceptOffer(
              offer,
              receiveDirectory: customDirectory,
              conflictPolicy: customConflictPolicy,
              verificationCodeConfirmed: verificationConfirmed
            )
            isSubmitting = false
          }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .disabled(!canAccept)
        .frame(maxWidth: .infinity)
      }

      if offer.`protocol`.isThirdParty {
        Button(LocaleKeys.offer.disableProtocol.tr()) {
          store.navigateToSettings(section: "protocols")
        }
        .font(.caption)
        .buttonStyle(.link)
        .foregroundColor(DesignTokens.inkMuted)
      } else if let peer = offer.peerDevice, peer.supportsDazzDrop, peer.deviceKind != .webGuest {
        HStack {
          Button(LocaleKeys.offer.viewTrust.tr()) {
            store.selectedDeviceId = peer.deviceId
            store.selectedTab = .send
          }
          .font(.caption)
          .buttonStyle(.link)
          Spacer()
          Button(LocaleKeys.device.inspector.block.tr()) {
            Task {
              await store.setTrustLevel(device: peer, level: .blocked)
            }
          }
          .font(.caption)
          .buttonStyle(.link)
          .foregroundColor(DesignTokens.statusDanger)
        }
      }
    }
  }
}
