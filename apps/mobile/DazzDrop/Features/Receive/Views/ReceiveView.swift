import SwiftUI

/// Primary Receive tab:
/// Device display name & visibility -> Shared with you live area -> Recent files entry.
public struct ReceiveView: View {
  @EnvironmentObject private var appState: AppState
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.mobilePalette) private var palette
  @State private var navigationPath: [MobileSettingsRoute] = []

  public init() {}

  public var body: some View {
    NavigationStack(path: $navigationPath) {
      ScrollView {
        VStack(alignment: .leading, spacing: 18) {
          // Section 1: Device Display Name
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader(LocaleKeys.receive.section.deviceName.tr())
            DeviceIdentityCard(mode: .receive) {
              navigationPath.append(.visibility)
            }
          }

          // Section 2: Shared With You
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader(
              LocaleKeys.receive.section.sharedWithYou.tr(),
              trailing: appState.isEffectivelyVisible
                ? LocaleKeys.receive.status.waiting.tr() : LocaleKeys.receive.status.paused.tr()
            )
            ReceiveRadarCard(
              receiveController: appState.receiveController,
              onOpenVisibility: {
                navigationPath.append(.visibility)
              },
              onOpenRecentFiles: {
                navigationPath.append(.recentFiles)
              }
            )
          }

          // Section 3: Recent Files
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader(LocaleKeys.receive.section.recentFiles.tr())
            recentFilesEntryCard
          }
        }
        .padding(.horizontal, MobileMetrics.horizontalInset)
        .padding(.top, 8)
        .padding(.bottom, 24)
      }
      .background(palette.grouped.ignoresSafeArea())
      .mobileScrollEdgeSoft()
      .navigationTitle(LocaleKeys.app.name.tr())
      .mobilePrimaryTitle()
      .toolbar {
        toolbarItems
      }
      .mobileSettingsNavigation()
    }
  }

  @ToolbarContentBuilder
  private var toolbarItems: some ToolbarContent {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        ToolbarItem(placement: .primaryAction) {
          Button {
            appState.showingPairingSheet = true
          } label: {
            MobileIcon(.scan, size: 19)
              .foregroundColor(palette.fg)
          }
          .accessibilityLabel(LocaleKeys.receive.action.scanPair.tr())
        }

        ToolbarSpacer(.fixed, placement: .primaryAction)

        ToolbarItem(placement: .primaryAction) {
          MobileSettingsGearButton {
            navigationPath.append(.root)
          }
        }
      } else {
        ToolbarItemGroup(placement: .primaryAction) {
          Button {
            appState.showingPairingSheet = true
          } label: {
            MobileIcon(.scan, size: 19)
              .foregroundColor(palette.fg)
          }
          .accessibilityLabel(LocaleKeys.receive.action.scanPair.tr())

          MobileSettingsGearButton {
            navigationPath.append(.root)
          }
        }
      }
    #else
      ToolbarItemGroup(placement: .primaryAction) {
        Button {
          appState.showingPairingSheet = true
        } label: {
          MobileIcon(.scan, size: 19)
            .foregroundColor(palette.fg)
        }
        .accessibilityLabel(LocaleKeys.receive.action.scanPair.tr())

        MobileSettingsGearButton {
          navigationPath.append(.root)
        }
      }
    #endif
  }

  private var recentFilesEntryCard: some View {
    Button {
      navigationPath.append(.recentFiles)
    } label: {
      MobileConcentricCard {
        HStack(spacing: 14) {
          recentPreviewThumbnail

          VStack(alignment: .leading, spacing: 3) {
            Text(LocaleKeys.receive.recent.title.tr())
              .font(.body.weight(.semibold))
              .foregroundColor(palette.fg)
              .lineLimit(1)

            Text(recentFilesSubtitle)
              .font(.footnote)
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)
          }

          Spacer(minLength: 4)

          MobileIcon(.chevronRight, size: 13)
            .foregroundColor(palette.fgMuted)
            .frame(width: 30, height: 30)
            .background(palette.fill, in: Circle())
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 15)
        .contentShape(Rectangle())
      }
    }
    .buttonStyle(.plain)
    .accessibilityIdentifier("mobile.receive.recentFilesCard")
  }

  private var recentPreviewThumbnail: some View {
    let latest = appState.latestReceivedRecord?.items.first
    let accentHex = latest?.tintHex ?? 0x1B8F5E
    let iconSymbol = latest?.symbol ?? .folder

    return ZStack {
      LinearGradient(
        colors: [
          Color.rgbHex(accentHex, alpha: 0.85),
          Color.rgbHex(accentHex, alpha: 0.52),
        ],
        startPoint: .topLeading,
        endPoint: .bottomTrailing
      )

      MobileIcon(iconSymbol, size: 22)
        .foregroundColor(.white)
    }
    .frame(width: 54, height: 54)
    .clipShape(RoundedRectangle(cornerRadius: 15, style: .continuous))
  }

  private var recentFilesSubtitle: String {
    if let latest = appState.latestReceivedRecord {
      return LocaleKeys.receive.recent.subtitleLatest.tr(
        latest.primaryTitle, appState.transferHistory.count)
    }
    return LocaleKeys.receive.recent.subtitleEmpty.tr()
  }
}
