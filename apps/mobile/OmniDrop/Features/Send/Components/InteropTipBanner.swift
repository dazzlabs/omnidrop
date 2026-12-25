import SwiftUI

/// Dismissible cross-platform sharing tip banner modeled on Pixel 10 Quick Share's top card.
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
              MobileIcon(.interopDevices, size: 19, weight: .semibold)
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

/// Guide sheet explaining cross-protocol sharing across Apple, Android, Desktop, and Browser guests.
public struct InteropGuideSheet: View {
  @Environment(\.mobilePalette) private var palette
  @Environment(\.dismiss) private var dismiss

  public init() {}

  public var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 14) {
          guideRow(
            protocolKind: .omnidrop,
            title: "OmniDrop 核心协议",
            detail: "支持文件、完整文件夹、文本与链接；局域网直连优先，跨网自动走零知识加密中继，支持密钥钉扎信任。"
          )
          guideRow(
            protocolKind: .airdrop,
            title: "与 iPhone / iPad / Mac 隔空投送互通",
            detail: "请对方将「隔空投送」设为「所有人（10 分钟）」。支持文件、照片与链接，不支持发送文件夹或纯文本。"
          )
          guideRow(
            protocolKind: .quickShare,
            title: "与 Android 快速分享互通",
            detail: "请对方打开「快速分享」进入接收页或开启附近可见。连接时会显示 4 位短核验码，核对一致后确认接收。"
          )
          guideRow(
            protocolKind: .localsend,
            title: "与 LocalSend 局域网互通",
            detail: "双方连接至同一 Wi-Fi 即可自动发现，支持文件、文件夹与文本，兼容可选接收验证码保护。"
          )
        }
        .padding(16)
      }
      .background(palette.grouped.ignoresSafeArea())
      .navigationTitle("跨平台互通说明")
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
