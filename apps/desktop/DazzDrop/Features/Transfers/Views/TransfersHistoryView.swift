import SwiftUI

enum TransferHistoryFilter: String, CaseIterable, Identifiable {
  case all = "全部"
  case incoming = "接收"
  case outgoing = "发送"
  var id: String { rawValue }
}

/// Active transfers and terminal transfer history view (`传输`).
struct TransfersHistoryView: View {
  @ObservedObject var store: RuntimeStore
  let searchText: String

  @State private var filter: TransferHistoryFilter = .all
  @State private var showClearHistoryConfirm: Bool = false

  private var filteredActive: [Transfer] {
    applyFilters(store.activeTransfers)
  }

  private var filteredHistory: [Transfer] {
    applyFilters(store.historyTransfers)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        if !filteredActive.isEmpty {
          VStack(alignment: .leading, spacing: 10) {
            Text("进行中的传输 (\(filteredActive.count))")
              .font(.headline)
              .foregroundColor(DesignTokens.inkPrimary)

            ForEach(filteredActive) { transfer in
              TransferRowView(
                store: store,
                transfer: transfer,
                isSelected: store.selectedTransferId == transfer.transferId,
                onSelect: {
                  store.selectedTransferId = transfer.transferId
                  Task { await store.loadTransferDetail(transferId: transfer.transferId) }
                }
              )
            }
          }
        }

        VStack(alignment: .leading, spacing: 10) {
          HStack {
            Text("历史记录 (\(filteredHistory.count))")
              .font(.headline)
              .foregroundColor(DesignTokens.inkPrimary)

            Spacer()

            Picker("", selection: $filter) {
              ForEach(TransferHistoryFilter.allCases) { item in
                Text(item.rawValue).tag(item)
              }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 170)

            Button("清空记录") {
              showClearHistoryConfirm = true
            }
            .controlSize(.small)
            .disabled(store.historyTransfers.isEmpty)
          }

          if filteredHistory.isEmpty {
            VStack(spacing: 8) {
              Image(systemName: "clock.arrow.circlepath")
                .font(.system(size: 28))
                .foregroundColor(DesignTokens.inkMuted.opacity(0.6))
              Text("暂无传输历史")
                .font(.subheadline.weight(.medium))
                .foregroundColor(DesignTokens.inkMuted)
              Text("通过桌面端或命令行完成的所有传输记录都会汇总显示在这里。")
                .font(.caption)
                .foregroundColor(DesignTokens.inkMuted)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 36)
            .background(
              DesignTokens.surfacePaper,
              in: RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
            )
            .overlay(
              RoundedRectangle(cornerRadius: DesignTokens.cornerRadiusCard)
                .stroke(DesignTokens.borderSubtle, lineWidth: 1)
            )
          } else {
            ForEach(filteredHistory) { transfer in
              TransferRowView(
                store: store,
                transfer: transfer,
                isSelected: store.selectedTransferId == transfer.transferId,
                onSelect: {
                  store.selectedTransferId = transfer.transferId
                  Task { await store.loadTransferDetail(transferId: transfer.transferId) }
                }
              )
            }

            if store.historyNextCursor != nil {
              HStack {
                Spacer()
                Button("加载更多记录") {
                  Task { await store.refreshHistory(reset: false) }
                }
                .controlSize(.small)
                Spacer()
              }
              .padding(.top, 4)
            }
          }
        }
      }
      .padding(20)
      .frame(maxWidth: 870, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .background(DesignTokens.surfaceStage)
    .alert("清空所有历史记录？", isPresented: $showClearHistoryConfirm) {
      Button("取消", role: .cancel) {}
      Button("确认清空", role: .destructive) {
        Task { await store.clearHistory() }
      }
    } message: {
      Text("此操作仅清除历史记录列表，不会删除磁盘上已保存的任何文件。")
    }
  }

  private func applyFilters(_ list: [Transfer]) -> [Transfer] {
    let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines)
    return list.filter { transfer in
      let matchesDir: Bool
      switch filter {
      case .all: matchesDir = true
      case .incoming: matchesDir = transfer.direction == .incoming
      case .outgoing: matchesDir = transfer.direction == .outgoing
      }
      guard matchesDir else { return false }
      guard !query.isEmpty else { return true }
      let peerMatch = transfer.peerDisplayName?.localizedCaseInsensitiveContains(query) ?? false
      let protoMatch =
        transfer.`protocol`?.displayName.localizedCaseInsensitiveContains(query) ?? false
      return peerMatch || protoMatch
    }
  }
}
