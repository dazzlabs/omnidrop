import SwiftUI

/// Guide sheet explaining cross-protocol sharing across Apple, Android, desktop, and browser guests.
public struct InteropGuideSheet: View {
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public init() {}

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 14) {
          guideRow(
            protocolKind: .dazzdrop,
            title: LocaleKeys.send.interopGuide.dazzdrop.title.tr(),
            detail: LocaleKeys.send.interopGuide.dazzdrop.detail.tr()
          )
          guideRow(
            protocolKind: .airdrop,
            title: LocaleKeys.send.interopGuide.airdrop.title.tr(),
            detail: LocaleKeys.send.interopGuide.airdrop.detail.tr()
          )
          guideRow(
            protocolKind: .quickShare,
            title: LocaleKeys.send.interopGuide.quickShare.title.tr(),
            detail: LocaleKeys.send.interopGuide.quickShare.detail.tr()
          )
          guideRow(
            protocolKind: .localsend,
            title: LocaleKeys.send.interopGuide.localsend.title.tr(),
            detail: LocaleKeys.send.interopGuide.localsend.detail.tr()
          )
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle(LocaleKeys.send.interopGuide.title.tr())
      .toolbarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          MobileSheetCloseButton { dismiss() }
        }
      }
    }
    .mobileSheetDetents(isLarge: false)
  }

  private func guideRow(protocolKind: ProtocolKind, title: String, detail: String) -> some View {
    MobileConcentricCard {
      VStack(alignment: .leading, spacing: 8) {
        HStack {
          Text(title)
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.fg)
          Spacer()
          MobileProtocolBadge(protocolKind)
        }
        Text(detail)
          .font(.footnote)
          .foregroundColor(palette.fgSecondary)
          .fixedSize(horizontal: false, vertical: true)
      }
      .padding(16)
    }
  }
}
