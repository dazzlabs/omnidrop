import SwiftUI

/// Non-dismissible security block alert for DazzDrop pinned key mismatches (`specs/clients/mobile.md` §6.1).
public struct KeyMismatchAlertSheet: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  public let alert: MockKeyMismatchAlert
  @State private var showingResetConfirmation = false

  public init(alert: MockKeyMismatchAlert) {
    self.alert = alert
  }

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 18) {
          MobileConcentricCard(backgroundColor: palette.dangerSurface) {
            VStack(alignment: .leading, spacing: 10) {
              HStack(spacing: 10) {
                MobileIcon(.shieldWarning, size: 24)
                  .foregroundColor(palette.dangerFg)
                Text(LocaleKeys.keyMismatch.heading.tr())
                  .font(.headline.weight(.bold))
                  .foregroundColor(palette.dangerFg)
              }

              Text(LocaleKeys.keyMismatch.body.tr(alert.displayName))
                .font(.footnote)
                .foregroundColor(palette.fg)
                .fixedSize(horizontal: false, vertical: true)
            }
            .padding(16)
          }

          MobileConcentricCard {
            VStack(alignment: .leading, spacing: 14) {
              fingerprintRow(
                label: LocaleKeys.keyMismatch.pinnedLabel.tr(),
                value: alert.pinnedFingerprint,
                accent: palette.fgSecondary
              )
              Divider()
              fingerprintRow(
                label: LocaleKeys.keyMismatch.observedLabel.tr(),
                value: alert.observedFingerprint,
                accent: palette.dangerFg
              )
            }
            .padding(16)
          }

          Button {
            appState.activeKeyMismatch = nil
          } label: {
            Text(LocaleKeys.keyMismatch.keepBlocked.tr())
              .font(.body.weight(.semibold))
              .foregroundColor(palette.onAccent)
              .frame(maxWidth: .infinity, minHeight: 50)
              .background(palette.accent, in: Capsule())
          }
          .buttonStyle(.plain)

          Button(role: .destructive) {
            showingResetConfirmation = true
          } label: {
            Text(LocaleKeys.keyMismatch.rebindAction.tr())
              .font(.footnote.weight(.semibold))
              .foregroundColor(palette.dangerFg)
              .frame(maxWidth: .infinity)
              .padding(.vertical, 10)
          }
          .buttonStyle(.plain)
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(LocaleKeys.keyMismatch.title.tr())
      .toolbarTitleDisplayMode(.inline)
      .mobileInteractiveDismissDisabled(true)
      .confirmationDialog(
        LocaleKeys.keyMismatch.rebindDialog.tr(self.alert.displayName),
        isPresented: $showingResetConfirmation,
        titleVisibility: .visible
      ) {
        Button(LocaleKeys.keyMismatch.rebindConfirm.tr(), role: .destructive) {
          appState.resetKeyPinning(for: alert)
        }
        Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private func fingerprintRow(label: String, value: String, accent: Color) -> some View {
    VStack(alignment: .leading, spacing: 5) {
      Text(label)
        .font(.caption.weight(.semibold))
        .foregroundColor(palette.fgMuted)
      Text(value)
        .font(.subheadline.weight(.semibold).monospaced())
        .foregroundColor(accent)
        .textSelection(.enabled)
    }
  }
}
