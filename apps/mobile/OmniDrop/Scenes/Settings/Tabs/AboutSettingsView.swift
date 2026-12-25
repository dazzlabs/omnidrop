import SwiftUI

/// App info, local-first security highlights, and interactive mock scenario triggers.
public struct AboutSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  public init() {}

  public var body: some View {
    List {
      Section {
        VStack(spacing: 10) {
          MobileSettingsIconBadge(
            icon: .shieldCheck,
            background: palette.accent,
            foreground: palette.onAccent,
            size: 54
          )
          Text("OmniDrop")
            .font(.title3.weight(.bold))
            .foregroundColor(palette.fg)
          Text("版本 \(SampleData.appVersion) (\(SampleData.buildNumber)) · 界面原型（Mock 数据）")
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 14)
        .listRowBackground(palette.cell)
      }

      Section("隐私与安全基线") {
        infoRow(title: "免账号与本地主权", detail: "身份密钥与信任表仅保存在本机系统钥匙串与私有存储。")
        infoRow(title: "直连优先 · 零知识中继", detail: "局域网与近场直连优先，跨网中继仅转发端到端密文，不落盘、不留存。")
        infoRow(title: "第三方互通安全边界", detail: "所有第三方互通协议强制人工确认，绝不自动接收或静默降级。")
      }

      Section {
        Button {
          appState.simulateIncomingOffer(protocolKind: .quickShare)
        } label: {
          Label("触发 Quick Share 入站确认（含短核验码）", systemImage: "dot.radiowaves.left.and.right")
            .foregroundColor(palette.fg)
        }
        .listRowBackground(palette.cell)

        Button {
          appState.simulateKeyMismatchAlert()
        } label: {
          Label("触发密钥变更安全阻断弹窗", systemImage: "exclamationmark.shield.fill")
            .foregroundColor(palette.dangerFg)
        }
        .listRowBackground(palette.cell)

        Button {
          appState.interopBannerDismissed = false
          appState.showToast("已恢复发送页跨平台互通提示条")
        } label: {
          Label("恢复发送页互通提示卡片", systemImage: "arrow.counterclockwise")
            .foregroundColor(palette.fg)
        }
        .listRowBackground(palette.cell)
      } header: {
        Text("交互演示触发器（Mock）")
      } footer: {
        Text("用于快速体验入站确认、短核验码、密钥变更阻断等高优先级交互界面。")
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle("关于与演示")
    .toolbarTitleDisplayMode(.inline)
  }

  private func infoRow(title: String, detail: String) -> some View {
    VStack(alignment: .leading, spacing: 3) {
      Text(title)
        .font(.subheadline.weight(.semibold))
        .foregroundColor(palette.fg)
      Text(detail)
        .font(.caption)
        .foregroundColor(palette.fgMuted)
    }
    .padding(.vertical, 2)
    .listRowBackground(palette.cell)
  }
}
