import DazzUI
import SwiftUI

/// Right-hand 260px inspector displaying item breakdown and safe actions
/// (reveal in Finder, copy text, user-clicked open link, retry outgoing, delete record).
struct TransferDetailInspector: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  @Environment(\.theme) private var theme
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
      DesktopConcentricCard {
        VStack(alignment: .leading, spacing: 14) {
          headerSection
          metadataSection
          Divider()
          itemsSection
          Divider()
          actionsSection
        }
        .padding(18)
      }
      .padding(.horizontal, DesktopLayout.horizontalInset)
      .padding(.top, 6)
      .padding(.bottom, 28)
      .frame(maxWidth: DesktopLayout.maxStageWidth, alignment: .leading)
      .frame(maxWidth: .infinity, alignment: .center)
    }
    .onAppear {
      if transfer.items == nil {
        Task { await store.loadTransferDetail(transferId: transfer.transferId) }
      }
    }
    .onChange(of: transfer.transferId) { newId in
      missingFileMessage = nil
      Task { await store.loadTransferDetail(transferId: newId) }
    }
    .alert(LocaleKeys.transfers.deleteAlert.title.tr(), isPresented: $showDeleteConfirm) {
      Button(LocaleKeys.common.cancel.tr(), role: .cancel) {}
      SwiftUI.Button(LocaleKeys.transfers.deleteAlert.confirm.tr(), role: .destructive) {
        Task {
          await store.deleteHistoryTransfer(transferId: transfer.transferId)
          store.popRoute()
        }
      }
    } message: {
      Text(LocaleKeys.transfers.deleteAlert.message.tr())
    }
  }

  private var headerSection: some View {
    HStack(alignment: .top) {
      VStack(alignment: .leading, spacing: 3) {
        Text(transfer.peerDisplayName ?? LocaleKeys.transfers.inspector.title.tr())
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
        Text("\(transfer.direction.displayName) · \(transfer.state.displayName)")
          .font(.caption)
          .foregroundColor(DesignTokens.inkMuted)
      }
      Spacer()
      SwiftUI.Button {
        store.popRoute()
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
        detailRow(LocaleKeys.transfers.inspector.protocol.tr(), proto.displayName)
      }
      if let channel = transfer.channel {
        detailRow(LocaleKeys.transfers.inspector.channel.tr(), channel.displayName)
      }
      detailRow(
        LocaleKeys.transfers.inspector.totalSize.tr(), DazzDropFormatter.bytes(transfer.totalBytes))
      detailRow(
        LocaleKeys.transfers.inspector.createdAt.tr(),
        DazzDropFormatter.timestamp(transfer.createdAt))
      if let dir = transfer.receiveDirectoryApplied {
        detailRow(
          LocaleKeys.transfers.inspector.saveDir.tr(), (dir as NSString).abbreviatingWithTildeInPath
        )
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
      Text(
        LocaleKeys.transfers.inspector.items.tr(transfer.items?.count ?? Int(transfer.itemCount))
      )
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
        Text(LocaleKeys.transfers.inspector.loadingItems.tr())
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
        Text(DazzDropFormatter.bytes(item.sizeBytes))
          .font(.caption2.monospacedDigit())
          .foregroundColor(DesignTokens.inkMuted)
        if item.isClipboardSnapshot {
          Text(LocaleKeys.transfers.inspector.clipboardSnapshot.tr())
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
            Button(LocaleKeys.transfers.inspector.reveal.tr()) {
              let found = DesktopPlatformServices.revealInFileManager(path: path)
              missingFileMessage = found ? nil : LocaleKeys.transfers.inspector.missingFile.tr()
            }
            .font(.caption2)
            .controlSize(.small)
          }
        }

        if let text = item.inlineText, !text.isEmpty {
          Button(
            copiedItemId == item.itemId
              ? LocaleKeys.common.copied.tr()
              : LocaleKeys.transfers.inspector.copyContent.tr()
          ) {
            DesktopPlatformServices.copyToClipboard(text)
            copiedItemId = item.itemId
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
              if copiedItemId == item.itemId { copiedItemId = nil }
            }
          }
          .font(.caption2)
          .controlSize(.small)

          if item.kind == .link {
            Button(LocaleKeys.transfers.inspector.openBrowser.tr()) {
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
        Button(LocaleKeys.transfers.inspector.cancelTransfer.tr(), role: .destructive) {
          Task { await store.cancelTransfer(transferId: transfer.transferId) }
        }
        .frame(maxWidth: .infinity)
      }

      if canRetry {
        Button(LocaleKeys.transfers.inspector.resend.tr()) {
          Task { await store.retryOutgoingTransfer(transfer) }
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .frame(maxWidth: .infinity)

        Menu(LocaleKeys.transfers.inspector.resendOther.tr()) {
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
        Button(LocaleKeys.transfers.inspector.deleteHistory.tr(), role: .destructive) {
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
