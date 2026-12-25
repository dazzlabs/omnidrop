import Combine
import SwiftUI

/// DazzDrop-only device pairing modal supporting QR/short-code invitations,
/// joining via code/payload, and 6-digit SAS code confirmation.
struct PairingModalView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.dismiss) private var dismiss

  @State private var modeTab: Int = 0
  @State private var codeInput: String = ""
  @State private var copiedCode: Bool = false
  @State private var now: Date = Date()

  private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text(LocaleKeys.pairing.title.tr())
            .font(.title3.weight(.semibold))
            .foregroundColor(DesignTokens.inkPrimary)
          Text(LocaleKeys.pairing.subtitle.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        Spacer()
        Button(LocaleKeys.common.close.tr()) {
          if store.activePairingSession != nil {
            Task { await store.rejectPairing() }
          }
          store.showPairingModal = false
          dismiss()
        }
      }

      if let success = store.pairingSuccessMessage {
        HStack(spacing: 8) {
          Image(systemName: "checkmark.circle.fill")
            .foregroundColor(DesignTokens.statusSuccess)
          Text(success)
            .font(.subheadline)
            .foregroundColor(DesignTokens.inkPrimary)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 10))
      }

      if let error = store.pairingError {
        VStack(alignment: .leading, spacing: 4) {
          Text(error.title)
            .font(.caption.weight(.semibold))
            .foregroundColor(DesignTokens.statusDanger)
          Text(error.message)
            .font(.caption)
            .foregroundColor(DesignTokens.inkPrimary)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DesignTokens.statusDangerTint, in: RoundedRectangle(cornerRadius: 8))
      }

      if let session = store.activePairingSession {
        sasVerificationView(session: session)
      } else {
        Picker("", selection: $modeTab) {
          Text(LocaleKeys.pairing.tab.invite.tr()).tag(0)
          Text(LocaleKeys.pairing.tab.join.tr()).tag(1)
        }
        .pickerStyle(.segmented)
        .labelsHidden()

        if modeTab == 0 {
          inviteView
        } else {
          joinCodeView
        }
      }
    }
    .padding(22)
    .frame(width: DesignTokens.modalWidth)
    .onAppear {
      if store.activePairingInvitation == nil && store.activePairingSession == nil {
        Task { await store.createPairingInvitation() }
      }
    }
    .onReceive(timer) { tick in
      now = tick
    }
  }

  private var inviteView: some View {
    VStack(spacing: 14) {
      if let invite = store.activePairingInvitation {
        let isExpired = UInt64(max(0, now.timeIntervalSince1970 * 1000)) >= invite.expiresAt
        ZStack {
          QRCodeImageView(payload: invite.qrPayload, size: 170)
            .opacity(isExpired ? 0.2 : 1.0)
          if isExpired {
            VStack(spacing: 8) {
              Text(LocaleKeys.pairing.inviteExpired.tr())
                .font(.subheadline.weight(.semibold))
              Button(LocaleKeys.pairing.refreshInvite.tr()) {
                Task { await store.createPairingInvitation() }
              }
              .buttonStyle(.borderedProminent)
              .tint(DesignTokens.brandPrimary)
            }
          }
        }

        VStack(spacing: 6) {
          Text(LocaleKeys.pairing.shortCode.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          HStack(spacing: 10) {
            Text(invite.pairingCode)
              .font(.system(size: 24, weight: .bold, design: .monospaced))
              .tracking(3)
              .foregroundColor(DesignTokens.brandAccent)
            Button(copiedCode ? LocaleKeys.common.copied.tr() : LocaleKeys.common.copy.tr()) {
              DesktopPlatformServices.copyToClipboard(invite.pairingCode)
              copiedCode = true
              DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                copiedCode = false
              }
            }
            .controlSize(.small)
          }
          Text(
            LocaleKeys.pairing.expiresIn.tr(
              DazzDropFormatter.countdown(until: invite.expiresAt, now: now)
            )
          )
          .font(.caption2.monospacedDigit())
          .foregroundColor(DesignTokens.inkMuted)
        }

        HStack {
          Spacer()
          Button(LocaleKeys.pairing.refreshInvite.tr()) {
            Task { await store.createPairingInvitation() }
          }
          .controlSize(.small)
        }
      } else {
        ProgressView(LocaleKeys.pairing.generating.tr())
          .frame(height: 180)
      }
    }
    .frame(maxWidth: .infinity)
  }

  private var joinCodeView: some View {
    VStack(alignment: .leading, spacing: 12) {
      Text(LocaleKeys.pairing.joinPrompt.tr())
        .font(.caption)
        .foregroundColor(DesignTokens.inkMuted)
      TextField(LocaleKeys.pairing.joinPlaceholder.tr(), text: $codeInput)
        .textFieldStyle(.roundedBorder)
        .font(.body.monospaced())
      HStack {
        Spacer()
        Button(LocaleKeys.pairing.start.tr()) {
          Task { await store.joinPairing(codeOrPayload: codeInput) }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .disabled(codeInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }
    .padding(.vertical, 12)
  }

  private func sasVerificationView(session: PairingSessionInfo) -> some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack(spacing: 8) {
        Image(systemName: "checkmark.shield.fill")
          .foregroundColor(DesignTokens.brandPrimary)
        Text(LocaleKeys.pairing.sas.heading.tr(session.resolvedDisplayName))
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
      }

      Text(LocaleKeys.pairing.sas.prompt.tr())
        .font(.caption)
        .foregroundColor(DesignTokens.inkMuted)

      Text(session.sasCode)
        .font(.system(size: 30, weight: .bold, design: .monospaced))
        .tracking(6)
        .foregroundColor(DesignTokens.brandAccent)
        .frame(maxWidth: .infinity, alignment: .center)
        .padding(.vertical, 12)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 10))

      if !session.resolvedFingerprint.isEmpty {
        VStack(alignment: .leading, spacing: 3) {
          Text(LocaleKeys.pairing.sas.fingerprint.tr())
            .font(.caption2)
            .foregroundColor(DesignTokens.inkMuted)
          Text(session.resolvedFingerprint)
            .font(.caption.monospaced())
            .foregroundColor(DesignTokens.inkPrimary)
            .textSelection(.enabled)
        }
        .padding(8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
      }

      HStack(spacing: 10) {
        Button(LocaleKeys.pairing.sas.reject.tr()) {
          Task { await store.rejectPairing() }
        }
        .frame(maxWidth: .infinity)

        Button(LocaleKeys.pairing.sas.confirm.tr()) {
          Task { await store.confirmPairing() }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .frame(maxWidth: .infinity)
      }
    }
  }
}
