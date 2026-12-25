import Combine
import SwiftUI

/// Clientless browser WebSession management view (`网页`, strictly `dazzdrop`-only).
struct WebSessionView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @State private var sessionToClose: WebSession? = nil
  @State private var now: Date = Date()

  private let timer = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        headerBanner

        if store.activeWebSessions.isEmpty {
          emptyStateCard
        } else {
          VStack(spacing: 12) {
            ForEach(store.activeWebSessions) { session in
              sessionCard(session)
            }
          }
        }
      }
      .padding(20)
      .frame(maxWidth: 870, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .background(DesignTokens.surfaceStage)
    .onReceive(timer) { tick in
      now = tick
    }
    .alert(
      LocaleKeys.web.endAlert.title.tr(),
      isPresented: Binding(
        get: { sessionToClose != nil },
        set: { if !$0 { sessionToClose = nil } }
      )
    ) {
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) { sessionToClose = nil }
      Button(LocaleKeys.web.endSession.tr(), role: .destructive) {
        if let target = sessionToClose {
          Task { await store.closeWebSession(sessionId: target.sessionId) }
        }
        sessionToClose = nil
      }
    } message: {
      Text(LocaleKeys.web.endAlert.message.tr())
    }
  }

  private var headerBanner: some View {
    HStack(spacing: 14) {
      ZStack {
        RoundedRectangle(cornerRadius: 12)
          .fill(DesignTokens.brandTint)
          .frame(width: 44, height: 44)
        Image(systemName: "globe")
          .font(.system(size: 20, weight: .semibold))
          .foregroundColor(DesignTokens.brandPrimary)
      }
      VStack(alignment: .leading, spacing: 3) {
        Text(LocaleKeys.web.title.tr())
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Text(LocaleKeys.web.subtitle.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
      Spacer()
      Button(LocaleKeys.web.createButton.tr()) {
        store.focusedWebSessionId = nil
        store.showWebSessionModal = true
      }
      .buttonStyle(.borderedProminent)
      .tint(DesignTokens.brandPrimary)
      .disabled(store.settings?.allowWebSessions == false)
    }
    .padding(16)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }

  private var emptyStateCard: some View {
    VStack(spacing: 12) {
      Image(systemName: "qrcode.viewfinder")
        .font(.system(size: 34))
        .foregroundColor(DesignTokens.brandPrimary.opacity(0.7))
      Text(LocaleKeys.web.emptyTitle.tr())
        .font(.subheadline.weight(.semibold))
        .foregroundColor(DesignTokens.inkPrimary)
      if store.settings?.allowWebSessions == false {
        Text(LocaleKeys.web.disabledNotice.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.statusWarning)
        Button(LocaleKeys.web.openSettings.tr()) {
          store.navigateToSettings(section: "network")
        }
        .controlSize(.small)
      } else {
        Text(LocaleKeys.web.emptyDesc.tr())
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
        Button(LocaleKeys.web.createNow.tr()) {
          store.focusedWebSessionId = nil
          store.showWebSessionModal = true
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
      }
    }
    .frame(maxWidth: .infinity)
    .padding(.vertical, 42)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }

  private func sessionCard(_ session: WebSession) -> some View {
    let pending = store.pendingWebPeers[session.sessionId]

    return VStack(alignment: .leading, spacing: 10) {
      HStack {
        StatusPillView(
          text: session.state.displayName,
          color: session.state == .paired ? DesignTokens.statusSuccess : DesignTokens.brandPrimary
        )
        Text(session.mode.displayName)
          .font(.caption.weight(.medium))
          .foregroundColor(DesignTokens.inkPrimary)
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
        HStack {
          Text(LocaleKeys.web.shortCode.tr(session.pairingCode))
            .font(.subheadline.monospaced().weight(.semibold))
            .foregroundColor(DesignTokens.brandAccent)
          Spacer()
          Button(LocaleKeys.web.copyLink.tr()) {
            DesktopPlatformServices.copyToClipboard(session.accessUrl)
          }
          .controlSize(.small)
          Button(LocaleKeys.web.viewQr.tr()) {
            store.focusedWebSessionId = session.sessionId
            store.showWebSessionModal = true
          }
          .buttonStyle(.borderedProminent)
          .tint(DesignTokens.brandPrimary)
          .controlSize(.small)
        }
      } else if let label = session.pairedGuestLabel {
        Text(LocaleKeys.web.connectedGuest.tr(label))
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }

      if let pending {
        HStack {
          Text(LocaleKeys.web.pendingGuest.tr(pending.pairedGuestLabel))
            .font(.caption.weight(.semibold))
            .foregroundColor(DesignTokens.brandAccent)
          Spacer()
          Button(LocaleKeys.common.reject.tr()) {
            Task {
              await store.rejectWebPeer(
                sessionId: session.sessionId,
                pendingPeerId: pending.pendingPeerId
              )
            }
          }
          .controlSize(.small)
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
          .controlSize(.small)
        }
        .padding(10)
        .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 8))
      }

      HStack {
        Spacer()
        Button(LocaleKeys.web.endSession.tr(), role: .destructive) {
          sessionToClose = session
        }
        .controlSize(.small)
      }
    }
    .padding(14)
    .background(
      DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
    )
    .overlay(
      RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
        .stroke(DesignTokens.borderSubtle, lineWidth: 1)
    )
  }
}
