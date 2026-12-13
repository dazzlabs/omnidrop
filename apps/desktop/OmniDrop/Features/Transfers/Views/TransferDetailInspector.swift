import SwiftUI

/// Right-hand 260px inspector displaying item breakdown and safe actions
/// (reveal in Finder, copy text, user-clicked open link, retry outgoing, delete record).
struct TransferDetailInspector: View {
  @ObservedObject var store: RuntimeStore
  let transfer: Transfer

  @State private var missingFileMessage: String? = nil
  @State private var copiedItemId: String? = nil
  @State private var showDeleteConfirm: Bool = false

  private var canRetry: Bool {
    transfer.direction == .outgoing
      && (transfer.state == .failed || transfer.state == .expired || transfer.state == .cancelled)
  }

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: 14) {
        headerSection
        metadataSection
        Divider()
        itemsSection
        Divider()
        actionsSection
      }
      .padding(14)
    }
    .frame(width: DesignTokens.inspectorWidth)
    .background(DesignTokens.surfacePaper)
    .onAppear {
      if transfer.items == nil {
        Task { await store.loadTransferDetail(transferId: transfer.transferId) }
      }
    }
    .onChange(of: transfer.transferId) { newId in
      missingFileMessage = nil
      Task { await store.loadTransferDetail(transferId: newId) }
    }
    .alert("删除此条传输记录？", isPresented: $showDeleteConfirm) {
      Button("取消", role: .cancel) {}
      Button("删除记录", role: .destructive) {
        Task { await store.deleteHistoryTransfer(transferId: transfer.transferId) }
      }
    } message: {
      Text("仅清除本条历史记录，不会删除磁盘上已保存的文件。")
    }
  }

  private var headerSection: some View {
    HStack(alignment: .top) {
      VStack(alignment: .leading, spacing: 3) {
        Text(transfer.peerDisplayName ?? "传输详情")
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Text("\(transfer.direction.displayName) · \(transfer.state.displayName)")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
      Spacer()
      Button {
        store.selectedTransferId = nil
      } label: {
        Image(systemName: "xmark")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
      .buttonStyle(.plain)
    }
  }

  private var metadataSection: some View {
    VStack(alignment: .leading, spacing: 6) {
      if let proto = transfer.`protocol` ?? transfer.targetProtocol {
        detailRow("协议", proto.displayName)
      }
      if let channel = transfer.channel {
        detailRow("通道", channel.displayName)
      }
      detailRow("总大小", OmniDropFormatter.bytes(transfer.totalBytes))
      detailRow("创建时间", OmniDropFormatter.timestamp(transfer.createdAt))
      if let dir = transfer.receiveDirectoryApplied {
        detailRow("保存目录", (dir as NSString).abbreviatingWithTildeInPath)
      }
      if let errorCode = transfer.errorCode {
        Text(RuntimeErrorMapper.mapCode(errorCode).message)
          .font(.caption)
          .foregroundColor(DesignTokens.statusDanger)
          .padding(8)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(DesignTokens.statusDangerTint, in: RoundedRectangle(cornerRadius: 8))
      }
    }
  }

  private var itemsSection: some View {
    VStack(alignment: .leading, spacing: 8) {
      Text("条目明细 (\(transfer.items?.count ?? Int(transfer.itemCount)))")
        .font(.caption.weight(.semibold))
        .foregroundColor(DesignTokens.inkMuted)

      if let missingFileMessage {
        Text(missingFileMessage)
          .font(.caption)
          .foregroundColor(DesignTokens.statusWarning)
      }

      if let items = transfer.items, !items.isEmpty {
        ForEach(items) { item in
          itemCard(item)
        }
      } else {
        Text("正在加载条目信息...")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
    }
  }

  private func itemCard(_ item: TransferItem) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      HStack(spacing: 6) {
        Image(systemName: item.kind.symbolName)
          .font(.caption)
          .foregroundColor(DesignTokens.brandPrimary)
        Text(item.name)
          .font(.caption.weight(.medium))
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(2)
        Spacer()
      }

      HStack(spacing: 6) {
        Text(OmniDropFormatter.bytes(item.sizeBytes))
          .font(.caption2.monospacedDigit())
          .foregroundColor(DesignTokens.inkMuted)
        if item.isClipboardSnapshot {
          Text("剪贴板快照")
            .font(.caption2)
            .padding(.horizontal, 5)
            .padding(.vertical, 1)
            .background(DesignTokens.brandTint, in: RoundedRectangle(cornerRadius: 4))
        }
        if let resolution = item.conflictResolution?.displayName {
          Text(resolution)
            .font(.caption2)
            .foregroundColor(DesignTokens.statusWarning)
        }
      }

      if let inlineText = item.inlineText, !inlineText.isEmpty {
        Text(inlineText)
          .font(.caption)
          .foregroundColor(DesignTokens.inkPrimary)
          .lineLimit(4)
          .padding(6)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: 6))
      }

      HStack(spacing: 8) {
        if item.kind == .file || item.kind == .directory {
          let targetPath = transfer.direction == .incoming ? item.finalPath : item.sourcePath
          if let path = targetPath, !path.isEmpty, item.conflictResolution != .skipped {
            Button("在访达中显示") {
              let found = DesktopPlatformServices.revealInFileManager(path: path)
              missingFileMessage = found ? nil : "文件已不在原位置。"
            }
            .font(.caption2)
            .controlSize(.small)
          }
        }

        if let text = item.inlineText, !text.isEmpty {
          Button(copiedItemId == item.itemId ? "已复制" : "复制内容") {
            DesktopPlatformServices.copyToClipboard(text)
            copiedItemId = item.itemId
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
              if copiedItemId == item.itemId { copiedItemId = nil }
            }
          }
          .font(.caption2)
          .controlSize(.small)

          if item.kind == .link {
            Button("在浏览器打开") {
              DesktopPlatformServices.openURL(text)
            }
            .font(.caption2)
            .controlSize(.small)
          }
        }
      }
    }
    .padding(8)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(DesignTokens.surfaceSoft, in: RoundedRectangle(cornerRadius: 8))
  }

  private var actionsSection: some View {
    VStack(alignment: .leading, spacing: 8) {
      if !transfer.state.isTerminal {
        Button("取消本次传输", role: .destructive) {
          Task { await store.cancelTransfer(transferId: transfer.transferId) }
        }
        .frame(maxWidth: .infinity)
      }

      if canRetry {
        Button("重新发送") {
          Task { await store.retryOutgoingTransfer(transfer) }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .frame(maxWidth: .infinity)

        Menu("改用其他协议重发") {
          ForEach(ProtocolKind.allCases) { proto in
            if store.adapterState(for: proto)?.canSendNow == true {
              Button(proto.displayName) {
                Task {
                  await store.retryOutgoingTransfer(transfer, overrideProtocol: proto)
                }
              }
            }
          }
        }
        .controlSize(.small)
      }

      if transfer.state.isTerminal {
        Button("删除历史记录", role: .destructive) {
          showDeleteConfirm = true
        }
        .font(.caption)
        .buttonStyle(.link)
        .foregroundColor(DesignTokens.statusDanger)
      }
    }
  }

  private func detailRow(_ label: String, _ value: String) -> some View {
    HStack(alignment: .top) {
      Text(label)
        .font(.caption)
        .foregroundColor(DesignTokens.inkMuted)
      Spacer()
      Text(value)
        .font(.caption)
        .foregroundColor(DesignTokens.inkPrimary)
        .multilineTextAlignment(.trailing)
    }
  }
}
