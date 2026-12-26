import DazzUI
import SwiftUI

enum TransferHistoryFilter: String, CaseIterable, Identifiable {
  case all
  case incoming
  case outgoing
  var id: String { rawValue }

  var displayName: String {
    switch self {
    case .all: return LocaleKeys.transfers.filter.all.tr()
    case .incoming: return LocaleKeys.transfer.dir.incoming.tr()
    case .outgoing: return LocaleKeys.transfer.dir.outgoing.tr()
    }
  }
}

/// Active transfers and terminal transfer history view.
struct TransfersHistoryView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme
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
    let vars = theme.vars

    ScrollView {
      VStack(alignment: .leading, spacing: 18) {
        if !filteredActive.isEmpty {
          VStack(alignment: .leading, spacing: 10) {
            DesktopSectionHeader(LocaleKeys.transfers.activeTitle.tr(filteredActive.count))

            ForEach(filteredActive) { transfer in
              TransferRowView(
                store: store,
                transfer: transfer,
                isSelected: store.selectedTransferId == transfer.transferId,
                onSelect: {
                  store.openTransferDetail(transfer)
                }
              )
            }
          }
        }

        VStack(alignment: .leading, spacing: 10) {
          HStack {
            DesktopSectionHeader(LocaleKeys.transfers.historyTitle.tr(filteredHistory.count))

            Spacer()

            Picker("", selection: $filter) {
              ForEach(TransferHistoryFilter.allCases) { item in
                Text(item.displayName).tag(item)
              }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(width: 170)

            SwiftUI.Button(LocaleKeys.transfers.clearHistory.tr()) {
              showClearHistoryConfirm = true
            }
            .controlSize(.small)
            .disabled(store.historyTransfers.isEmpty)
          }

          if filteredHistory.isEmpty {
            DesktopConcentricCard {
              VStack(spacing: 8) {
                Image(systemName: "clock.arrow.circlepath")
                  .font(.system(size: 28))
                  .foregroundStyle(vars.colorContentFaint)
                Text(LocaleKeys.transfers.emptyTitle.tr())
                  .font(.subheadline.weight(.semibold))
                  .foregroundStyle(vars.colorContent)
                Text(LocaleKeys.transfers.emptyDesc.tr())
                  .font(.caption)
                  .foregroundStyle(vars.colorContentMuted)
              }
              .frame(maxWidth: .infinity)
              .padding(.vertical, 36)
            }
          } else {
            ForEach(filteredHistory) { transfer in
              TransferRowView(
                store: store,
                transfer: transfer,
                isSelected: store.selectedTransferId == transfer.transferId,
                onSelect: {
                  store.openTransferDetail(transfer)
                }
              )
            }

            if store.historyNextCursor != nil {
              HStack {
                Spacer()
                SwiftUI.Button(LocaleKeys.transfers.loadMore.tr()) {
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
      .padding(.horizontal, DesktopLayout.horizontalInset)
      .padding(.top, 6)
      .padding(.bottom, 28)
      .frame(maxWidth: DesktopLayout.maxStageWidth, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .alert(LocaleKeys.transfers.clearAlert.title.tr(), isPresented: $showClearHistoryConfirm) {
      SwiftUI.Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
      SwiftUI.Button(LocaleKeys.transfers.clearAlert.confirm.tr(), role: .destructive) {
        Task { await store.clearHistory() }
      }
    } message: {
      Text(LocaleKeys.transfers.clearAlert.message.tr())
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
