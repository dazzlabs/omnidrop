import SwiftUI

/// Clientless Web Guest session host sheet (QR code + 6-digit code + guest approval, locked to DazzDrop).
public struct WebSessionSheet: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public init() {}

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(spacing: 16) {
          if let session = appState.activeWebSession {
            activeSessionView(session)
          } else {
            emptyStartView
          }
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(LocaleKeys.webSession.title.tr())
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton {
            appState.showingWebSessionSheet = false
            dismiss()
          }
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private func activeSessionView(_ session: MockWebSession) -> some View {
    VStack(spacing: 16) {
      MobileConcentricCard {
        VStack(spacing: 16) {
          HStack {
            MobileProtocolBadge(.dazzdrop)
            MobileStatusPill(
              session.channel.displayName,
              icon: .wifi,
              foreground: palette.fgSecondary,
              background: palette.fill
            )
            Spacer()
            MobileStatusPill(
              session.state.displayName,
              foreground: session.state == .paired ? palette.successFg : palette.accentText,
              background: session.state == .paired ? palette.successSurface : palette.accentSurface
            )
          }

          if let qr = PlatformQRCode.makeImage(from: session.qrPayload) {
            qr
              .interpolation(.none)
              .resizable()
              .scaledToFit()
              .frame(width: 184, height: 184)
              .padding(12)
              .background(Color.white, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
          } else {
            RoundedRectangle(cornerRadius: 16, style: .continuous)
              .fill(palette.fill)
              .frame(width: 184, height: 184)
              .overlay {
                MobileIcon(.qrCode, size: 54)
                  .foregroundColor(palette.fg)
              }
          }

          VStack(spacing: 4) {
            Text(session.pairingCode)
              .font(.title2.weight(.bold).monospacedDigit())
              .tracking(3)
              .foregroundColor(palette.fg)

            Text(session.accessUrl)
              .font(.caption.monospaced())
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)

            Text(
              session.mode == .receiveFromWeb
                ? LocaleKeys.webSession.hintReceive.tr()
                : LocaleKeys.webSession.hintSend.tr(max(1, session.presetItemCount))
            )
            .font(.caption)
            .foregroundColor(palette.fgSecondary)
            .multilineTextAlignment(.center)
            .padding(.top, 2)
          }

          HStack(spacing: 10) {
            Button {
              PlatformClipboard.copy(session.accessUrl)
              appState.showToast(LocaleKeys.toast.webLinkCopied.tr(), icon: .copy)
            } label: {
              HStack(spacing: 6) {
                MobileIcon(.copy, size: 14)
                Text(LocaleKeys.webSession.copyLink.tr())
                  .font(.footnote.weight(.semibold))
              }
              .frame(maxWidth: .infinity)
            }
            .mobileGlassButtonStyle(prominent: false)

            Button {
              PlatformSystemActions.shareText(session.accessUrl)
            } label: {
              HStack(spacing: 6) {
                MobileIcon(.share, size: 14)
                Text(LocaleKeys.webSession.shareLink.tr())
                  .font(.footnote.weight(.semibold))
              }
              .frame(maxWidth: .infinity)
            }
            .mobileGlassButtonStyle(prominent: false)
          }
        }
        .padding(18)
      }

      if let pendingGuest = session.pendingGuestLabel {
        MobileConcentricCard(backgroundColor: palette.warnSurface) {
          VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
              MobileIcon(.globe, size: 18)
                .foregroundColor(palette.warnFg)
              Text(LocaleKeys.webSession.guestPending.title.tr())
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
            }

            Text(LocaleKeys.webSession.guestPending.detail.tr(pendingGuest))
              .font(.caption)
              .foregroundColor(palette.fgSecondary)

            HStack(spacing: 10) {
              Button {
                appState.rejectWebGuest()
              } label: {
                Text(LocaleKeys.common.reject.tr())
                  .font(.footnote.weight(.semibold))
                  .foregroundColor(palette.fg)
                  .frame(maxWidth: .infinity, minHeight: 38)
                  .background(palette.cell, in: Capsule())
              }
              .buttonStyle(.plain)

              Button {
                appState.approveWebGuest()
              } label: {
                Text(LocaleKeys.webSession.guestPending.approve.tr())
                  .font(.footnote.weight(.semibold))
                  .foregroundColor(palette.onAccent)
                  .frame(maxWidth: .infinity, minHeight: 38)
                  .background(palette.accent, in: Capsule())
              }
              .buttonStyle(.plain)
            }
          }
          .padding(16)
        }
      } else if let connected = session.connectedGuestLabel {
        MobileConcentricCard(backgroundColor: palette.successSurface) {
          HStack(spacing: 10) {
            MobileIcon(.checkmarkCircleFilled, size: 20)
              .foregroundColor(palette.successFg)
            VStack(alignment: .leading, spacing: 2) {
              Text(LocaleKeys.webSession.guestConnected.title.tr(connected))
                .font(.subheadline.weight(.semibold))
                .foregroundColor(palette.fg)
              Text(LocaleKeys.webSession.guestConnected.detail.tr())
                .font(.caption)
                .foregroundColor(palette.fgMuted)
            }
            Spacer()
          }
          .padding(16)
        }
      }

      Button(role: .destructive) {
        appState.closeWebSession()
        dismiss()
      } label: {
        Text(LocaleKeys.webSession.close.tr())
          .font(.body.weight(.semibold))
          .foregroundColor(palette.dangerFg)
          .frame(maxWidth: .infinity, minHeight: 46)
          .background(palette.dangerSurface, in: Capsule())
      }
      .buttonStyle(.plain)
    }
  }

  private var emptyStartView: some View {
    MobileConcentricCard {
      VStack(spacing: 14) {
        MobileIcon(.globe, size: 32)
          .foregroundColor(palette.accentText)
        Text(LocaleKeys.webSession.title.tr())
          .font(.headline)
          .foregroundColor(palette.fg)
        Text(LocaleKeys.webSession.empty.desc.tr())
          .font(.footnote)
          .foregroundColor(palette.fgMuted)
          .multilineTextAlignment(.center)

        Button {
          appState.startMockWebSession(mode: .bidirectional)
        } label: {
          Text(LocaleKeys.webSession.empty.start.tr())
            .font(.body.weight(.semibold))
            .foregroundColor(palette.onAccent)
            .frame(maxWidth: .infinity, minHeight: 46)
            .background(palette.accent, in: Capsule())
        }
        .buttonStyle(.plain)
      }
      .padding(20)
    }
  }
}
