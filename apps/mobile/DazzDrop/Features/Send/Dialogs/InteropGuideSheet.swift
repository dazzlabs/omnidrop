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
            title: "DazzDrop 核心协议",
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
