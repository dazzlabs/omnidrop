import SwiftUI

/// Primary Receive tab modeled on Pixel 10 Quick Share:
/// Device display name & visibility -> Shared with you live area -> Recent files entry.
public struct ReceiveView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette
  @State private var navigationPath: [MobileSettingsRoute] = []

  public init() {}

  public var body: some View {
    NavigationStack(path: $navigationPath) {
      ScrollView {
        VStack(alignment: .leading, spacing: 18) {
          // Section 1: 设备的显示名称
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader("设备的显示名称")
            DeviceIdentityCard(mode: .receive) {
              navigationPath.append(.visibility)
            }
          }

          // Section 2: 分享给您
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader(
              "分享给您",
              trailing: appState.isEffectivelyVisible ? "等待附近连接" : "已暂停"
            )
            ReceiveRadarCard(
              onOpenVisibility: {
                navigationPath.append(.visibility)
              },
              onOpenRecentFiles: {
                navigationPath.append(.recentFiles)
              }
            )
          }

          // Section 3: 近期的文件
          VStack(alignment: .leading, spacing: 8) {
            MobileSectionHeader("近期的文件")
            recentFilesEntryCard
          }
        }
        .padding(.horizontal, MobileMetrics.horizontalInset)
        .padding(.top, 8)
        .padding(.bottom, 24)
      }
      .background(palette.grouped.ignoresSafeArea())
      .mobileScrollEdgeSoft()
      .navigationTitle("OmniDrop")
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
          .accessibilityLabel("扫码配对")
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
          .accessibilityLabel("扫码配对")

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
        .accessibilityLabel("扫码配对")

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
            Text("OmniDrop 下载的文件")
              .font(.body.weight(.semibold))
              .foregroundColor(palette.fg)
              .lineLimit(1)

            Text(recentFilesSubtitle)
              .font(.footnote)
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)
          }

          Spacer(minLength: 4)

          MobileIcon(.chevronRight, size: 13, weight: .semibold)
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
    let iconName = latest?.symbolName ?? "folder.fill"

    return ZStack {
      LinearGradient(
        colors: [
          Color.rgbHex(accentHex, alpha: 0.85),
          Color.rgbHex(accentHex, alpha: 0.52),
        ],
        startPoint: .topLeading,
        endPoint: .bottomTrailing
      )

      Image(systemName: iconName)
        .font(.system(size: 22, weight: .semibold))
        .foregroundColor(.white)
    }
    .frame(width: 54, height: 54)
    .clipShape(RoundedRectangle(cornerRadius: 15, style: .continuous))
  }

  private var recentFilesSubtitle: String {
    if let latest = appState.latestReceivedRecord {
      return "最近：\(latest.primaryTitle) · 共 \(appState.transferHistory.count) 条记录"
    }
    return "查找近期下载和发送的文件"
  }
}
