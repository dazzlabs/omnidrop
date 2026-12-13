import SwiftUI

struct ActivityHistoryView: View {
  @ObservedObject var store: MobileRuntimeStore

  @State private var expandedTransferId: String?
  @State private var showClearHistoryConfirm = false

  var body: some View {
    NavigationStack {
      List {
        if !store.activeTransfers.isEmpty {
          Section {
            ForEach(store.activeTransfers) { transfer in
              activeTransferRow(transfer)
            }
          } header: {
            Text("进行中的传输（\(store.activeTransfers.count)）")
          } footer: {
            if store.shouldKeepScreenAwake {
              Text("传输期间请保持应用在前台，屏幕将自动保持常亮。")
            }
          }
        }

        Section {
          if store.historyTransfers.isEmpty {
            VStack(spacing: 8) {
              Image(systemName: "clock.arrow.circlepath")
                .font(.title2)
                .foregroundStyle(.secondary)
              Text("暂无传输历史")
                .font(.subheadline)
                .foregroundStyle(.secondary)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 24)
            .listRowBackground(Color.clear)
          } else {
            ForEach(store.historyTransfers) { transfer in
              historyTransferRow(transfer)
            }
          }
        } header: {
          Text("历史记录")
        }
      }
      .navigationTitle("传输与历史")
      .toolbar {
        if !store.historyTransfers.isEmpty {
          ToolbarItem(placement: .primaryAction) {
            Button("清空历史") {
              showClearHistoryConfirm = true
            }
          }
        }
      }
      .refreshable {
        await store.reloadTransfers()
      }
      .alert("清空全部传输历史？", isPresented: $showClearHistoryConfirm) {
        Button("取消", role: .cancel) {}
        Button("清空记录", role: .destructive) {
          Task { await store.clearHistory() }
        }
      } message: {
        Text("仅清空已结束的传输记录，不会删除已保存到本机的文件。")
      }
    }
  }

  private func activeTransferRow(_ transfer: TransferDTO) -> some View {
    VStack(alignment: .leading, spacing: 10) {
      HStack(alignment: .top) {
        Image(
          systemName: transfer.direction == .outgoing
            ? "arrow.up.circle.fill" : "arrow.down.circle.fill"
        )
        .font(.title3)
        .foregroundStyle(MobileTheme.primary)

        VStack(alignment: .leading, spacing: 4) {
          Text(transfer.peerDisplayName ?? "附近设备")
            .font(.headline)

          HStack(spacing: 6) {
            if let proto = transfer.protocolKind {
              MobileBadge(text: proto.displayName)
            }
            if let channel = transfer.channel {
              MobileBadge(
                text: channel.displayName,
                systemImage: channel.systemImage,
                foreground: MobileTheme.muted,
                background: MobileTheme.softSurface
              )
            }
            Text(transfer.state.displayName)
              .font(.caption)
              .foregroundStyle(.secondary)
          }
        }

        Spacer()

        Button("取消") {
          Task { await store.cancelTransfer(transferId: transfer.transferId) }
        }
        .buttonStyle(.bordered)
        .controlSize(.small)
      }

      if transfer.state == .waitingAcceptance,
        let code = transfer.verificationCode,
        !code.isEmpty
      {
        VStack(alignment: .leading, spacing: 6) {
          Text("出站短核验码（请与接收设备核对）")
            .font(.caption)
            .foregroundStyle(.secondary)
          Text(code)
            .font(.system(size: 24, weight: .bold, design: .monospaced))
            .tracking(5)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 8)
            .background(MobileTheme.tint, in: RoundedRectangle(cornerRadius: 10))
            .foregroundStyle(MobileTheme.ink)
        }
      }

      VStack(alignment: .leading, spacing: 4) {
        ProgressView(value: transfer.progressFraction)
          .tint(MobileTheme.primary)

        HStack {
          Text(
            "\(MobileFormatters.byteCount(transfer.transferredBytes)) / \(MobileFormatters.byteCount(transfer.totalBytes))"
          )
          .font(.caption.monospacedDigit())
          .foregroundStyle(.secondary)

          Spacer()

          if let speed = store.transferSpeeds[transfer.transferId], speed > 0 {
            Text(MobileFormatters.speed(speed))
              .font(.caption.monospacedDigit())
              .foregroundStyle(MobileTheme.primaryDeep)
          }
        }
      }
    }
    .padding(.vertical, 6)
  }

  private func historyTransferRow(_ transfer: TransferDTO) -> some View {
    let isExpanded = expandedTransferId == transfer.transferId

    return VStack(alignment: .leading, spacing: 10) {
      Button {
        if isExpanded {
          expandedTransferId = nil
        } else {
          expandedTransferId = transfer.transferId
          if transfer.items == nil {
            Task { _ = await store.loadTransferDetails(transferId: transfer.transferId) }
          }
        }
      } label: {
        HStack(alignment: .top, spacing: 10) {
          Image(
            systemName: transfer.direction == .outgoing
              ? "arrow.up.right.circle" : "arrow.down.left.circle"
          )
          .font(.title3)
          .foregroundStyle(stateColor(transfer.state))

          VStack(alignment: .leading, spacing: 4) {
            HStack {
              Text(transfer.peerDisplayName ?? "未知设备")
                .font(.headline)
                .foregroundStyle(.primary)
              Spacer()
              Text(transfer.state.displayName)
                .font(.caption.weight(.semibold))
                .foregroundStyle(stateColor(transfer.state))
            }

            HStack(spacing: 6) {
              if let proto = transfer.protocolKind {
                MobileBadge(text: proto.displayName)
              }
              Text("\(transfer.itemCount) 项 · \(MobileFormatters.byteCount(transfer.totalBytes))")
                .font(.caption)
                .foregroundStyle(.secondary)
            }

            Text(MobileFormatters.shortTimestamp(transfer.finishedAt ?? transfer.createdAt))
              .font(.caption2)
              .foregroundStyle(.secondary)

            if transfer.state == .failed || transfer.state == .rejected,
              let errCode = transfer.errorCode
            {
              Text(MobileErrorMapper.map(code: errCode).message)
                .font(.caption)
                .foregroundStyle(MobileTheme.danger)
            }
          }
        }
      }
      .buttonStyle(.plain)

      if isExpanded {
        Divider()
        expandedItemsSection(for: transfer)
      }
    }
    .padding(.vertical, 4)
    .swipeActions(edge: .trailing, allowsFullSwipe: true) {
      Button(role: .destructive) {
        Task { await store.deleteHistoryTransfer(transferId: transfer.transferId) }
      } label: {
        Label("删除", systemImage: "trash")
      }
    }
  }

  @ViewBuilder
  private func expandedItemsSection(for transfer: TransferDTO) -> some View {
    if let items = transfer.items, !items.isEmpty {
      VStack(alignment: .leading, spacing: 10) {
        ForEach(items) { item in
          itemDetailRow(item)
        }

        HStack(spacing: 12) {
          if transfer.direction == .outgoing && transfer.state != .completed {
            Button {
              Task { await store.retryOutgoingTransfer(transfer) }
            } label: {
              Label("重新发送", systemImage: "arrow.clockwise")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(MobileTheme.primary)
            .controlSize(.small)
          }

          Spacer()

          Button(role: .destructive) {
            Task { await store.deleteHistoryTransfer(transferId: transfer.transferId) }
          } label: {
            Label("删除记录", systemImage: "trash")
              .font(.caption)
          }
          .buttonStyle(.bordered)
          .controlSize(.small)
        }
      }
    } else {
      HStack(spacing: 8) {
        ProgressView()
          .controlSize(.small)
        Text("正在加载条目详情...")
          .font(.caption)
          .foregroundStyle(.secondary)
      }
    }
  }

  private func itemDetailRow(_ item: TransferItemDTO) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 8) {
        Image(systemName: item.kind.systemImage)
          .foregroundStyle(MobileTheme.primary)
        Text(item.name)
          .font(.subheadline.weight(.medium))
          .lineLimit(1)
        Spacer()
        Text(MobileFormatters.byteCount(item.sizeBytes))
          .font(.caption)
          .foregroundStyle(.secondary)
      }

      if let resolution = item.conflictResolution, resolution != .none {
        MobileBadge(
          text: resolution.displayName,
          foreground: resolution == .skipped ? MobileTheme.warning : MobileTheme.primaryDeep,
          background: resolution == .skipped ? MobileTheme.warningTint : MobileTheme.tint
        )
      }

      switch item.kind {
      case .text:
        if let text = item.inlineText {
          Text(text)
            .font(.caption)
            .foregroundStyle(.secondary)
            .lineLimit(4)
            .padding(8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(MobileTheme.pageBackground, in: RoundedRectangle(cornerRadius: 8))

          HStack(spacing: 10) {
            Button {
              PlatformClipboard.copy(text)
              store.showToast(title: "已复制文本")
            } label: {
              Label("复制", systemImage: "doc.on.doc")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.bordered)
            .controlSize(.mini)

            Button {
              PlatformSystemActions.shareText(text)
            } label: {
              Label("分享", systemImage: "square.and.arrow.up")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.bordered)
            .controlSize(.mini)
          }
        }

      case .link:
        if let link = item.inlineText {
          Text(link)
            .font(.caption.monospaced())
            .foregroundStyle(MobileTheme.primaryDeep)
            .lineLimit(3)

          HStack(spacing: 10) {
            Button {
              PlatformClipboard.copy(link)
              store.showToast(title: "已复制链接")
            } label: {
              Label("复制链接", systemImage: "doc.on.doc")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.bordered)
            .controlSize(.mini)

            Button {
              PlatformSystemActions.openURL(link)
            } label: {
              Label("在浏览器中打开", systemImage: "safari")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(MobileTheme.primary)
            .controlSize(.mini)
          }
        }

      case .file, .directory:
        if let path = item.finalPath, !path.isEmpty {
          HStack(spacing: 10) {
            Button {
              PlatformSystemActions.shareFile(atPath: path)
            } label: {
              Label("打开 / 分享", systemImage: "square.and.arrow.up")
                .font(.caption.weight(.semibold))
            }
            .buttonStyle(.bordered)
            .controlSize(.mini)
          }
        }
      }
    }
    .padding(10)
    .background(
      MobileTheme.pageBackground.opacity(0.6),
      in: RoundedRectangle(cornerRadius: 10)
    )
  }

  private func stateColor(_ state: TransferState) -> Color {
    switch state {
    case .completed:
      return MobileTheme.primary
    case .failed, .rejected:
      return MobileTheme.danger
    case .cancelled, .expired:
      return MobileTheme.muted
    default:
      return MobileTheme.primaryDeep
    }
  }
}
