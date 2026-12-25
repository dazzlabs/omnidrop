import SwiftUI

/// Hard-blocking security modal for `trust.key_mismatch` / `TRUST_KEY_MISMATCH`.
/// Non-dismissible by backdrop click; safe primary default keeps peer blocked;
/// explicit secondary reset requires checkbox acknowledgment.
struct KeyMismatchAlertView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  let mismatch: KeyMismatchInfo

  @State private var acknowledgeResetRisk: Bool = false
  @State private var isResetting: Bool = false

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(alignment: .top, spacing: 12) {
        ZStack {
          Circle()
            .fill(DesignTokens.statusDanger.opacity(0.16))
            .frame(width: 42, height: 42)
          Image(systemName: "exclamationmark.shield.fill")
            .font(.system(size: 20, weight: .bold))
            .foregroundColor(DesignTokens.statusDanger)
        }
        VStack(alignment: .leading, spacing: 4) {
          Text(LocaleKeys.mismatch.title.tr())
            .font(.headline)
            .foregroundColor(DesignTokens.statusDanger)
          Text(
            LocaleKeys.mismatch.target.tr(mismatch.displayName ?? mismatch.deviceId)
              + (mismatch.channel.map { " · \($0.displayName)" } ?? "")
          )
          .font(.caption)
          .foregroundColor(DesignTokens.inkPrimary)
        }
      }

      Text(LocaleKeys.mismatch.body.tr())
        .font(.caption)
        .foregroundColor(DesignTokens.inkPrimary)

      HStack(alignment: .top, spacing: 10) {
        fingerprintCard(
          title: LocaleKeys.mismatch.pinnedFp.tr(),
          fingerprint: mismatch.pinnedFingerprint,
          isObserved: false
        )
        fingerprintCard(
          title: LocaleKeys.mismatch.observedFp.tr(),
          fingerprint: mismatch.observedFingerprint,
          isObserved: true
        )
      }

      Divider()

      VStack(alignment: .leading, spacing: 10) {
        Button {
          store.keyMismatchAlert = nil
        } label: {
          Text(LocaleKeys.mismatch.keepBlocked.tr())
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.statusDanger)
        .controlSize(.large)

        Toggle(isOn: $acknowledgeResetRisk) {
          Text(LocaleKeys.mismatch.ackCheckbox.tr())
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        .toggleStyle(.checkbox)

        Button {
          isResetting = true
          Task {
            await store.resetKeyPinningAndTrust(mismatch)
            isResetting = false
          }
        } label: {
          Text(
            isResetting
              ? LocaleKeys.mismatch.resetting.tr()
              : LocaleKeys.mismatch.resetButton.tr()
          )
          .frame(maxWidth: .infinity)
        }
        .disabled(!acknowledgeResetRisk || isResetting)
      }
    }
    .padding(22)
    .frame(width: 470)
    .background(DesignTokens.statusDangerTint, in: RoundedRectangle(cornerRadius: 14))
    .overlay(
      RoundedRectangle(cornerRadius: 14)
        .stroke(DesignTokens.statusDanger.opacity(0.45), lineWidth: 1.5)
    )
    .interactiveDismissDisabled(true)
  }

  private func fingerprintCard(title: String, fingerprint: String, isObserved: Bool) -> some View {
    VStack(alignment: .leading, spacing: 4) {
      Text(title)
        .font(.caption2.weight(.semibold))
        .foregroundColor(isObserved ? DesignTokens.statusDanger : DesignTokens.inkMuted)
      Text(fingerprint.isEmpty ? LocaleKeys.mismatch.noRecord.tr() : fingerprint)
        .font(.caption.monospaced())
        .foregroundColor(DesignTokens.inkPrimary)
        .textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
    }
    .padding(10)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: 8))
    .overlay(
      RoundedRectangle(cornerRadius: 8)
        .stroke(
          isObserved ? DesignTokens.statusDanger.opacity(0.4) : DesignTokens.borderSubtle,
          lineWidth: 1
        )
    )
  }
}
