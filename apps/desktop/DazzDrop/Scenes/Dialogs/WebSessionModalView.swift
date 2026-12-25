import Combine
import SwiftUI

/// DazzDrop-only clientless browser WebSession modal: create, display QR/code,
/// approve/reject pending browser guest, view paired session, and close.
struct WebSessionModalView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.dismiss) private var dismiss

  @State private var selectedMode: WebSessionMode = .bidirectional
  @State private var limitTransfers: Bool = false
  @State private var maxTransfersCount: Int = 5
  @State private var isWorking: Bool = false
  @State private var copiedUrl: Bool = false
  @State private var now: Date = Date()

  private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

  private var currentSession: WebSession? {
    if let focused = store.focusedWebSessionId,
      let match = store.activeWebSessions.first(where: { $0.sessionId == focused })
    {
      return match
    }
    return store.activeWebSessions.first
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack {
        VStack(alignment: .leading, spacing: 2) {
          Text(LocaleKeys.web.title.tr())
            .font(.title3.weight(.semibold))
            .foregroundColor(DesignTokens.inkPrimary)
          Text(LocaleKeys.web.modalSubtitle.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        Spacer()
        Button(LocaleKeys.common.closeWindow.tr()) {
          store.showWebSessionModal = false
          dismiss()
        }
      }

      if let session = currentSession {
        activeSessionBody(session: session)
      } else {
        createSessionBody
      }
    }
    .padding(22)
    .frame(width: 430)
    .onReceive(timer) { tick in
      now = tick
    }
  }

  private var createSessionBody: some View {
    VStack(alignment: .leading, spacing: 14) {
      if store.settings?.allowWebSessions == false {
        VStack(alignment: .leading, spacing: 8) {
          Text(LocaleKeys.web.disabledTitle.tr())
            .font(.subheadline.weight(.semibold))
            .foregroundColor(DesignTokens.statusWarning)
          Text(LocaleKeys.web.disabledDetail.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
          Button(LocaleKeys.web.openSettings.tr()) {
            store.showWebSessionModal = false
            store.navigateToSettings(section: "network")
            dismiss()
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DesignTokens.statusWarningTint, in: RoundedRectangle(cornerRadius: 10))
      } else {
        VStack(alignment: .leading, spacing: 6) {
          Text(LocaleKeys.web.modeLabel.tr())
            .font(.caption.weight(.medium))
            .foregroundColor(DesignTokens.inkMuted)
          Picker("", selection: $selectedMode) {
            ForEach(WebSessionMode.allCases) { mode in
              Text(mode.displayName).tag(mode)
            }
          }
          .pickerStyle(.segmented)
          .labelsHidden()
        }

        Toggle(LocaleKeys.web.limitToggle.tr(), isOn: $limitTransfers)
          .font(.subheadline)
        if limitTransfers {
          Stepper(
            LocaleKeys.web.limitStepper.tr(maxTransfersCount),
            value: $maxTransfersCount,
            in: 1...50
          )
          .font(.caption)
        }

        HStack {
          Spacer()
          Button(isWorking ? LocaleKeys.web.creating.tr() : LocaleKeys.web.createAction.tr()) {
            isWorking = true
            Task {
              await store.createWebSession(
                mode: selectedMode,
                maxTransfers: limitTransfers ? UInt32(maxTransfersCount) : nil
              )
              isWorking = false
            }
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
          .disabled(isWorking)
        }
      }
    }
  }

  private func activeSessionBody(session: WebSession) -> some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack {
        StatusPillView(
          text: session.state.displayName,
          color: session.state == .paired ? DesignTokens.statusSuccess : DesignTokens.brandPrimary
        )
        Label(session.channel.displayName, systemImage: session.channel.symbolName)
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Spacer()
        Text(
          LocaleKeys.web.remaining.tr(
            DazzDropFormatter.countdown(until: session.expiresAt, now: now))
        )
        .font(.caption.monospacedDigit())
        .foregroundColor(DesignTokens.inkMuted)
      }

      if session.state == .active {
        VStack(spacing: 12) {
          QRCodeImageView(payload: session.qrPayload, size: 168)

          VStack(spacing: 4) {
            Text(LocaleKeys.web.accessCode.tr())
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
            Text(session.pairingCode)
              .font(.system(size: 24, weight: .bold, design: .monospaced))
              .tracking(4)
              .foregroundColor(DesignTokens.brandAccent)
          }

          HStack(spacing: 8) {
            Text(session.accessUrl)
              .font(.caption.monospaced())
              .lineLimit(1)
              .truncationMode(.middle)
              .foregroundColor(DesignTokens.inkPrimary)
            Spacer()
            Button(copiedUrl ? LocaleKeys.common.copied.tr() : LocaleKeys.web.copyLink.tr()) {
              DesktopPlatformServices.copyToClipboard(session.accessUrl)
              copiedUrl = true
              DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                copiedUrl = false
              }
            }
            .controlSize(.small)
          }
          .padding(8)
          .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
        }
        .frame(maxWidth: .infinity)

        if let pending = store.pendingWebPeers[session.sessionId] {
          VStack(alignment: .leading, spacing: 8) {
            Text(LocaleKeys.web.guestRequestTitle.tr())
              .font(.subheadline.weight(.semibold))
              .foregroundColor(DesignTokens.inkPrimary)
            Text(
              [pending.pairedGuestLabel, pending.remoteHint].compactMap { $0 }
                .joined(separator: " · ")
            )
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
            HStack(spacing: 10) {
              Button(LocaleKeys.common.reject.tr()) {
                Task {
                  await store.rejectWebPeer(
                    sessionId: session.sessionId,
                    pendingPeerId: pending.pendingPeerId
                  )
                }
              }
              .frame(maxWidth: .infinity)
              Button(LocaleKeys.web.approveGuest.tr()) {
                Task {
                  await store.approveWebPeer(
                    sessionId: session.sessionId,
                    pendingPeerId: pending.pendingPeerId
                  )
                }
              }
              .buttonStyle(.borderedProminent)
              .tint(DesignTokens.brandPrimary)
              .frame(maxWidth: .infinity)
            }
          }
          .padding(12)
          .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 10))
        }
      } else if session.state == .paired {
        VStack(alignment: .leading, spacing: 8) {
          Label(LocaleKeys.web.boundNotice.tr(), systemImage: "lock.fill")
            .font(.subheadline.weight(.medium))
            .foregroundColor(DesignTokens.brandAccent)
          if let label = session.pairedGuestLabel {
            Text(LocaleKeys.web.guestInfo.tr(label))
              .font(.caption)
              .foregroundColor(DesignTokens.inkMuted)
          }
          Text(LocaleKeys.web.uploadConfirmNote.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 10))
      }

      HStack {
        Spacer()
        Button(LocaleKeys.web.endSession.tr(), role: .destructive) {
          Task {
            await store.closeWebSession(sessionId: session.sessionId)
            store.showWebSessionModal = false
            dismiss()
          }
        }
      }
    }
  }
}
