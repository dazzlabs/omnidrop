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
            Text("与附近设备跨平台即时分享")
              .font(.body.weight(.semibold))
              .foregroundColor(palette.fg)

            Text("兼容 OmniDrop、隔空投送、快速分享与 LocalSend；请确认对方已开启附近可见性。")
              .font(.footnote)
              .foregroundColor(palette.fgSecondary)
              .fixedSize(horizontal: false, vertical: true)
          }
        }

        HStack(spacing: 18) {
          Spacer()

          Button("关闭", action: onDismiss)
            .font(.subheadline.weight(.medium))
            .foregroundColor(palette.fgSecondary)
            .buttonStyle(.plain)

          Button("了解详情", action: onLearnMore)
            .font(.subheadline.weight(.semibold))
            .foregroundColor(palette.accentText)
            .buttonStyle(.plain)
        }
      }
      .padding(16)
    }
  }
}
