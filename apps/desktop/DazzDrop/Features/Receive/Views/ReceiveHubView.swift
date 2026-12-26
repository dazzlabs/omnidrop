import DazzUI
import SwiftUI

/// Primary Receive tab mirroring Mobile's `ReceiveView`:
/// 1. Device Display Name & Visibility card
/// 2. "Shared With You" centerpiece radar / inline offer / active progress card + Web QR receive
/// 3. "Recent Files" entry card pushing into Transfers & History
struct ReceiveHubView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme

  private var isEffectivelyVisible: Bool {
    guard let settings = store.settings else { return true }
    return settings.autoAcceptPolicy != .neverReceive && settings.discoverable
  }

  private var sharedTrailingStatus: String {
    if store.activeIncomingTransfer != nil {
      return LocaleKeys.transfer.state.transferring.tr()
    }
    if store.settings?.autoAcceptPolicy == .neverReceive {
      return LocaleKeys.receive.status.paused.tr()
    }
    return isEffectivelyVisible
      ? LocaleKeys.receive.radar.waiting.tr()
      : LocaleKeys.receive.status.hidden.tr()
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        // Section 1: Device Display Name & Visibility
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(LocaleKeys.receive.section.deviceName.tr())
          DesktopIdentityCard(store: store, mode: .receive) {
            store.pushRoute(.visibility)
          }
        }

        // Section 2: Shared With You (Radar / Inline Offer / Live Receiving)
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(
            LocaleKeys.receive.section.sharedWithYou.tr(),
            trailing: sharedTrailingStatus
          )
          ReceiveRadarCardView(
            store: store,
            onOpenVisibility: { store.pushRoute(.visibility) },
            onOpenRecentFiles: { store.pushRoute(.recentFiles) }
          )
        }

        // Section 3: Recent Files Entry Card
        VStack(alignment: .leading, spacing: 8) {
          DesktopSectionHeader(LocaleKeys.receive.section.recentFiles.tr())
          recentFilesEntryCard
        }
      }
      .padding(.horizontal, DesktopLayout.horizontalInset)
      .padding(.top, 6)
      .padding(.bottom, 86)
      .frame(maxWidth: DesktopLayout.maxStageWidth, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
  }

  private var recentFilesEntryCard: some View {
    let vars = theme.vars

    return SwiftUI.Button {
      store.pushRoute(.recentFiles)
    } label: {
      DesktopConcentricCard {
        HStack(spacing: 14) {
          ZStack {
            LinearGradient(
              colors: [
                vars.colorStatusSuccess.opacity(0.88),
                vars.colorStatusSuccess.opacity(0.55),
              ],
              startPoint: .topLeading,
              endPoint: .bottomTrailing
            )
            Image(systemName: "folder.fill")
              .font(.system(size: 20, weight: .semibold))
              .foregroundStyle(Color.white)
          }
          .frame(width: 50, height: 50)
          .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))

          VStack(alignment: .leading, spacing: 3) {
            Text(LocaleKeys.receive.recent.cardTitle.tr())
              .font(.body.weight(.semibold))
              .foregroundStyle(vars.colorContent)
              .lineLimit(1)

            Text(recentFilesSubtitle)
              .font(.footnote)
              .foregroundStyle(vars.colorContentMuted)
              .lineLimit(1)
          }

          Spacer(minLength: 6)

          Image(systemName: "chevron.right")
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(vars.colorContentMuted)
            .frame(width: 28, height: 28)
            .background(vars.colorSurfaceInset, in: Circle())
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 14)
        .contentShape(Rectangle())
      }
    }
    .buttonStyle(.plain)
  }

  private var recentFilesSubtitle: String {
    if let latest = store.latestTransferRecord {
      let peerTitle = latest.peerDisplayName ?? LocaleKeys.common.nearbyDevice.tr()
      return LocaleKeys.receive.recent.cardLatest.tr(peerTitle, store.totalTransferCount)
    }
    return LocaleKeys.receive.recent.cardEmpty.tr()
  }
}
