import SwiftUI

/// Transfer routing, conflict policy, encrypted relay, web guest sessions, and storage settings.
public struct TransferStorageSettingsView: View {
  @EnvironmentObject private var appState: AppState
  @Environment(\.mobilePalette) private var palette

  @State private var confirmClearHistory = false

  public init() {}

  public var body: some View {
    List {
      Section {
        Picker("同名文件冲突处理", selection: $appState.conflictPolicy) {
          ForEach(ConflictPolicy.allCases) { policy in
            Text(policy.displayName).tag(policy)
          }
        }
        .listRowBackground(palette.cell)

        HStack {
          Text("默认接收目录")
            .foregroundColor(palette.fg)
          Spacer()
          Text("文件 / DazzDrop")
            .font(.subheadline)
            .foregroundColor(palette.fgMuted)
        }
        .listRowBackground(palette.cell)
      } header: {
        Text("接收落盘")
      } footer: {
        Text("所有协议接收的文件均先在同卷隐藏暂存区校验完整性，通过后再原子移动至目标目录。")
      }

      Section {
        Toggle(isOn: $appState.allowEncryptedRelay) {
          VStack(alignment: .leading, spacing: 2) {
            Text("允许跨网加密中继")
              .foregroundColor(palette.fg)
            Text("同局域网不可达时，仅 DazzDrop 协议回落至零知识实时中继")
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }
        }
        .tint(palette.accent)
        .listRowBackground(palette.cell)

        if appState.allowEncryptedRelay {
          HStack {
            Text("中继节点")
              .foregroundColor(palette.fg)
            Spacer()
            Text(appState.relayEndpoint)
              .font(.caption.monospaced())
              .foregroundColor(palette.fgMuted)
              .lineLimit(1)
          }
          .listRowBackground(palette.cell)
        }

        Toggle(isOn: $appState.allowWebSessions) {
          VStack(alignment: .leading, spacing: 2) {
            Text("允许免安装网页访客会话")
              .foregroundColor(palette.fg)
            Text("允许通过临时二维码或 6 位短码与浏览器临时互传")
              .font(.caption)
              .foregroundColor(palette.fgMuted)
          }
        }
        .tint(palette.accent)
        .listRowBackground(palette.cell)
      } header: {
        Text("通道与网页访客")
      }

      Section("历史记录") {
        Button(role: .destructive) {
          confirmClearHistory = true
        } label: {
          HStack {
            Text("清空传输历史记录")
            Spacer()
            Text("\(appState.transferHistory.count) 条")
              .font(.subheadline)
              .foregroundColor(palette.fgMuted)
          }
        }
        .disabled(appState.transferHistory.isEmpty)
        .listRowBackground(palette.cell)
      }
    }
    .listStyle(.insetGrouped)
    .mobileGroupedListCanvas(palette.grouped)
    .mobileScrollEdgeSoft()
    .navigationTitle("传输与存储")
    .toolbarTitleDisplayMode(.inline)
    .confirmationDialog("仅清空记录列表，不会删除已保存到本机的文件。", isPresented: $confirmClearHistory) {
      Button("清空记录", role: .destructive) {
        appState.clearHistory()
      }
      Button("取消", role: .cancel) {}
    }
  }
}
