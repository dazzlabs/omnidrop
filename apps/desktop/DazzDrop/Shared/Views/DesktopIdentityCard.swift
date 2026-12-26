import DazzUI
import SwiftUI

/// Reusable local device identity card matching Mobile's `DeviceIdentityCard`
/// across both Receive (visibility mode) and Send (rename + QR mode).
struct DesktopIdentityCard: View {
  enum Mode {
    case receive
    case send
  }

  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme

  let mode: Mode
  let onTap: () -> Void
  var onTrailingAction: (() -> Void)? = nil

  private var displayName: String {
    store.identity?.displayName ?? LocaleKeys.app.localDevice.tr()
  }

  private var monogram: String {
    let trimmed = displayName.trimmingCharacters(in: .whitespacesAndNewlines)
    guard let first = trimmed.first else { return "D" }
    return String(first).uppercased()
  }

  private var receiveVisibilitySummary: String {
    guard let settings = store.settings else {
      return LocaleKeys.receive.initializing.tr()
    }
    if settings.autoAcceptPolicy == .neverReceive {
      return LocaleKeys.receive.visibility.paused.tr()
    }
    if !settings.discoverable {
      return LocaleKeys.receive.visibility.hidden.tr()
    }
    if settings.autoAcceptPolicy == .trustedOnly {
      return LocaleKeys.receive.visibility.trustedOnly.tr()
    }
    return LocaleKeys.receive.visibility.everyone.tr()
  }

  var body: some View {
    let vars = theme.vars

    DesktopConcentricCard {
      HStack(spacing: 14) {
        SwiftUI.Button(action: onTap) {
          HStack(spacing: 14) {
            leadingBadge

            VStack(alignment: .leading, spacing: 3) {
              Text(displayName)
                .font(.body.weight(.semibold))
                .foregroundStyle(vars.colorContent)
                .lineLimit(1)

              Text(
                mode == .receive
                  ? receiveVisibilitySummary
                  : LocaleKeys.send.identity.subtitle.tr()
              )
              .font(.footnote)
              .foregroundStyle(vars.colorContentMuted)
              .lineLimit(1)
            }

            Spacer(minLength: 4)
          }
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)

        trailingAccessory
      }
      .padding(.horizontal, 16)
      .padding(.vertical, 14)
    }
  }

  @ViewBuilder
  private var leadingBadge: some View {
    let vars = theme.vars
    switch mode {
    case .receive:
      let isPaused = store.settings?.autoAcceptPolicy == .neverReceive
      let isHidden = store.settings?.discoverable == false
      let isTrustedOnly = store.settings?.autoAcceptPolicy == .trustedOnly
      let badgeSymbol =
        isPaused || isHidden
        ? "eye.slash.fill"
        : (isTrustedOnly ? "checkmark.shield.fill" : "person.2.fill")
      let badgeBg =
        isPaused || isHidden
        ? vars.colorContentMuted
        : vars.colorPrimary[500]
      let badgeFg =
        isPaused || isHidden
        ? vars.colorSurfaceRaised
        : vars.colorOnAccent

      ZStack(alignment: .bottomTrailing) {
        Circle()
          .fill(vars.colorSurfaceInset)
          .frame(width: 46, height: 46)
          .overlay {
            Image(systemName: "laptopcomputer")
              .font(.system(size: 19, weight: .semibold))
              .foregroundStyle(vars.colorContent)
          }

        Circle()
          .fill(badgeBg)
          .frame(width: 22, height: 22)
          .overlay {
            Image(systemName: badgeSymbol)
              .font(.system(size: 10, weight: .bold))
              .foregroundStyle(badgeFg)
          }
          .overlay {
            Circle()
              .stroke(vars.colorSurfaceRaised, lineWidth: 2)
          }
          .offset(x: 4, y: 3)
      }
      .padding(.trailing, 2)

    case .send:
      Circle()
        .fill(vars.colorPrimary[500])
        .frame(width: 44, height: 44)
        .overlay {
          Text(monogram)
            .font(.subheadline.weight(.bold))
            .foregroundStyle(vars.colorOnAccent)
        }
    }
  }

  @ViewBuilder
  private var trailingAccessory: some View {
    let vars = theme.vars
    switch mode {
    case .receive:
      SwiftUI.Button(action: onTap) {
        Image(systemName: "chevron.right")
          .font(.system(size: 12, weight: .semibold))
          .foregroundStyle(vars.colorContentMuted)
          .frame(width: 28, height: 28)
          .background(vars.colorSurfaceInset, in: Circle())
      }
      .buttonStyle(.plain)
      .help(LocaleKeys.receive.visibility.title.tr())

    case .send:
      if let onTrailingAction {
        DesktopCircleIconButton(
          symbol: "qrcode",
          helpText: LocaleKeys.toolbar.pairDevice.tr(),
          size: 34,
          iconSize: 15,
          action: onTrailingAction
        )
      }
    }
  }
}
