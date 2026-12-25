import SwiftUI

/// Dismissible cross-platform sharing tip banner on the Send tab.
public struct InteropTipBanner: View {
  @Environment(\.mobilePalette) private var palette
  public let onDismiss: () -> Void
  public let onLearnMore: () -> Void

  public init(onDismiss: @escaping () -> Void, onLearnMore: @escaping () -> Void) {
    self.onDismiss = onDismiss
    self.onLearnMore = onLearnMore
  }

  public var body: some View {
    MobileConcentricCard(backgroundColor: palette.fill) {
      VStack(alignment: .leading, spacing: 12) {
        HStack(alignment: .top, spacing: 14) {
          Circle()
            .fill(palette.fg)
            .frame(width: 44, height: 44)
            .overlay {
              MobileIcon(.interopDevices, size: 19)
                .foregroundColor(palette.cell)
            }

          VStack(alignment: .leading, spacing: 4) {
            Text(LocaleKeys.send.interop.title.tr())
              .font(.body.weight(.semibold))
              .foregroundColor(palette.fg)

            Text(LocaleKeys.send.interop.body.tr())
              .font(.footnote)
              .foregroundColor(palette.fgSecondary)
              .fixedSize(horizontal: false, vertical: true)
          }
        }

        HStack(spacing: 18) {
          Spacer()

          Button(LocaleKeys.common.close.tr(), action: onDismiss)
            .font(.subheadline.weight(.medium))
            .foregroundColor(palette.fgSecondary)
            .buttonStyle(.plain)

          Button(LocaleKeys.common.learnMore.tr(), action: onLearnMore)
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.accentText)
            .buttonStyle(.plain)
        }
      }
      .padding(16)
    }
  }
}
