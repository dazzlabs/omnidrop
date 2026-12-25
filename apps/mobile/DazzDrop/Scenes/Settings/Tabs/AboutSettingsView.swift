import SwiftUI

/// App information and privacy/security highlights, with hidden 10-tap Developer Tools entry.
public struct AboutSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  @StateObject private var versionCopyFeedback = TransientFeedback<Bool>()
  @State private var versionTapCount = 0
  @State private var lastVersionTap: Date?
  @State private var showingDevTools = false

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
          Text("DazzDrop")
            .font(.title3.weight(.bold))
            .foregroundColor(palette.fg)
          Text("本地优先、多协议跨设备安全互传")
            .font(.caption)
            .foregroundColor(palette.fgMuted)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 14)
        .listRowBackground(Color.clear)
      }

      Section {
        Button(action: handleVersionTap) {
          HStack(spacing: 12) {
            MobileSettingsIconBadge(icon: .infoFilled, background: palette.fgTertiary)
            Text("版本")
              .foregroundColor(palette.fg)
            Spacer()
            Text(
              versionCopyFeedback.active == true
                ? "已复制" : "\(SampleData.appVersion) (\(SampleData.buildNumber))"
            )
            .foregroundColor(palette.fgMuted)
          }
        }
        .listRowBackground(palette.cell)
      }

      Section("隐私与安全基线") {
        infoRow(title: "免账号与本地主权", detail: "身份密钥与信任表仅保存在本机系统钥匙串与私有存储。")
        infoRow(title: "直连优先 · 零知识中继", detail: "局域网与近场直连优先，跨网中继仅转发端到端密文，不落盘、不留存。")
        infoRow(title: "第三方互通安全边界", detail: "所有第三方互通协议强制人工确认，绝不自动接收或静默降级。")
      }

      Section {
        EmptyView()
      } footer: {
        Text("DazzDrop \(SampleData.appVersion) (\(SampleData.buildNumber))")
          .font(.caption)
          .foregroundColor(palette.fgMuted)
          .frame(maxWidth: .infinity, alignment: .center)
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle("关于")
    .toolbarTitleDisplayMode(.inline)
    .sheet(isPresented: $showingDevTools) {
      DeveloperToolsSheetView()
        .environment(\.mobilePalette, palette)
    }
    .onDisappear {
      versionCopyFeedback.clear()
    }
  }

  private func infoRow(title: String, detail: String) -> some View {
    VStack(alignment: .leading, spacing: 3) {
      Text(title)
        .font(.subheadline.weight(.semibold))
        .foregroundColor(palette.fg)
      Text(detail)
        .font(.caption)
        .foregroundColor(palette.fgMuted)
        .fixedSize(horizontal: false, vertical: true)
    }
    .padding(.vertical, 4)
    .listRowBackground(palette.cell)
  }

  private func handleVersionTap() {
    let now = Date()
    if let last = lastVersionTap, now.timeIntervalSince(last) <= 2.0 {
      versionTapCount += 1
    } else {
      versionTapCount = 1
    }
    lastVersionTap = now

    if versionTapCount >= 10 {
      versionTapCount = 0
      lastVersionTap = nil
      showingDevTools = true
      return
    }

    PlatformClipboard.copy(SampleData.appVersion)
    versionCopyFeedback.trigger(true)
  }
}
