import Foundation
import SwiftUI

/// Feature store managing staged send items, nearby scan state, PIN retry, and outgoing transfers.
@MainActor
public final class SendTransferController: ObservableObject {
  @Published public var stagedItems: [MockShareItem] = []
  @Published public var outgoingTransfersByPeer: [String: MockTransferRecord] = [:]
  @Published public var isScanningNearby: Bool = false
  @Published public var pendingPinRetry: MockPinRetryContext?

  private var transferTasks: [String: Task<Void, Never>] = [:]
  private var scanTask: Task<Void, Never>?

  public init() {}

  deinit {
    scanTask?.cancel()
    for task in transferTasks.values {
      task.cancel()
    }
  }

  public var stagedTotalBytes: UInt64 {
    stagedItems.reduce(0) { $0 + $1.sizeBytes }
  }

  public var stagedSummaryText: String {
    if stagedItems.isEmpty {
      return "未选择"
    }
    if stagedItems.count == 1, let first = stagedItems.first {
      return "\(first.name) · \(first.sizeDisplay)"
    }
    return "已选 \(stagedItems.count) 项 · \(MobileFormatters.byteCount(stagedTotalBytes))"
  }

  public var inFlightCount: Int {
    outgoingTransfersByPeer.values.filter { $0.state.isInFlight }.count
  }

  public func triggerNearbyRefresh() {
    scanTask?.cancel()
    isScanningNearby = true
    scanTask = Task { [weak self] in
      try? await Task.sleep(nanoseconds: 900_000_000)
      guard !Task.isCancelled else { return }
      self?.isScanningNearby = false
    }
  }

  public func toggleStagedItem(_ item: MockShareItem) {
    if let index = stagedItems.firstIndex(where: { $0.id == item.id }) {
      stagedItems.remove(at: index)
    } else {
      stagedItems.append(item)
    }
  }

  public func addStagedItem(_ item: MockShareItem) {
    guard !stagedItems.contains(where: { $0.id == item.id }) else { return }
    stagedItems.append(item)
  }

  public func removeStagedItem(id: String) {
    stagedItems.removeAll(where: { $0.id == id })
  }

  public func clearStagedItems() {
    stagedItems.removeAll()
  }

  public func addTextOrLinkItem(
    rawText: String,
    isClipboard: Bool = false,
    onToast: (String, MobileSymbol, Bool) -> Void
  ) {
    let trimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    let lower = trimmed.lowercased()
    let isLink = lower.hasPrefix("https://") || lower.hasPrefix("http://")
    let kind: ItemKind = isLink ? .link : .text
    let title: String
    if isClipboard {
      title = isLink ? "剪贴板链接" : "剪贴板文本快照"
    } else {
      title = isLink ? trimmed : String(trimmed.prefix(24))
    }
    let item = MockShareItem(
      kind: kind,
      name: title,
      subtitle: isLink ? "网页链接" : (isClipboard ? "单次剪贴板快照" : "纯文本"),
      sizeBytes: UInt64(trimmed.utf8.count),
      symbol: isLink ? .link : (isClipboard ? .clipboard : .textSnippet),
      tintHex: isLink ? 0x0284C7 : 0x6366F1,
      inlineText: trimmed,
      isClipboardSnapshot: isClipboard
    )
    stagedItems.append(item)
    onToast(isClipboard ? "已添加剪贴板快照" : (isLink ? "已添加链接" : "已添加纯文本"), .checkmark, false)
  }

  public func startTransfer(
    to peer: MockNearbyDevice,
    protocolKind: ProtocolKind? = nil,
    verificationPin: String? = nil,
    adapters: [MockAdapterState],
    allowEncryptedRelay: Bool,
    onKeyMismatch: (MockKeyMismatchAlert) -> Void,
    onHistoryAppend: @escaping (MockTransferRecord) -> Void,
    onKeepAwakeSync: @escaping () -> Void,
    onToast: @escaping (String, MobileSymbol, Bool) -> Void
  ) {
    let chosenProtocol = protocolKind ?? peer.preferredProtocol
    let itemsToSend = stagedItems

    let precheck = SendPrecheckRules.evaluate(
      items: itemsToSend,
      to: peer,
      via: chosenProtocol,
      adapters: adapters,
      allowEncryptedRelay: allowEncryptedRelay
    )
    guard precheck.isAllowed else {
      onToast(precheck.reason ?? "无法发起发送", .warningFilled, true)
      return
    }

    // Security invariant: pinned DazzDrop key mismatch blocks immediately without fallback.
    if chosenProtocol == .dazzdrop && peer.keyMismatch {
      onKeyMismatch(
        MockKeyMismatchAlert(
          peerId: peer.id,
          displayName: peer.displayName,
          pinnedFingerprint: peer.keyFingerprint ?? "3D91 · 8A04 · F12C · 66B0",
          observedFingerprint: "FF82 · 19D4 · 60AE · 331B"
        )
      )
      return
    }

    if chosenProtocol == .dazzdrop && peer.trustLevel == .blocked {
      onToast("\(peer.displayName) 已被屏蔽，请在信任设备中解除屏蔽。", .shieldWarning, true)
      return
    }

    // PIN verification check for LocalSend peers with receive PIN enabled.
    if chosenProtocol == .localsend && peer.requiresPin {
      let expected = peer.expectedPin ?? "2026"
      if let pin = verificationPin {
        if pin.trimmingCharacters(in: .whitespacesAndNewlines) != expected {
          pendingPinRetry = MockPinRetryContext(
            peer: peer,
            items: itemsToSend,
            protocolKind: chosenProtocol,
            errorMessage: "验证码不正确，请向对方确认后重试。"
          )
          return
        }
      } else {
        pendingPinRetry = MockPinRetryContext(
          peer: peer,
          items: itemsToSend,
          protocolKind: chosenProtocol,
          errorMessage: nil
        )
        return
      }
    }

    pendingPinRetry = nil

    let totalBytes = max(1, itemsToSend.reduce(0) { $0 + $1.sizeBytes })
    let channel: ChannelKind =
      (chosenProtocol == .airdrop || chosenProtocol == .quickShare)
      ? .proximityDirect : peer.primaryChannel
    let shortCode = chosenProtocol == .quickShare ? "4829" : nil

    let record = MockTransferRecord(
      direction: .outgoing,
      state: .offering,
      protocolKind: chosenProtocol,
      channel: channel,
      peerId: peer.id,
      peerDisplayName: peer.displayName,
      peerFormFactor: peer.formFactor,
      items: itemsToSend,
      totalBytes: totalBytes,
      transferredBytes: 0,
      speedBytesPerSec: 0,
      verificationCode: shortCode,
      dayGroup: "今天",
      timeLabel: Self.currentTimeString()
    )

    outgoingTransfersByPeer[peer.id] = record
    PlatformScreenAwake.setKeepAwake(true)

    transferTasks[peer.id]?.cancel()
    transferTasks[peer.id] = Task { [weak self] in
      guard let self else { return }

      try? await Task.sleep(nanoseconds: 450_000_000)
      guard !Task.isCancelled else { return }
      self.updateOutgoing(peerId: peer.id) { tx in
        tx.state = .waitingAcceptance
      }

      try? await Task.sleep(
        nanoseconds: chosenProtocol == .quickShare ? 1_400_000_000 : 900_000_000)
      guard !Task.isCancelled else { return }
      self.updateOutgoing(peerId: peer.id) { tx in
        tx.state = .transferring
        tx.verificationCode = nil
        tx.speedBytesPerSec = 42_600_000
      }

      let steps = 10
      for step in 1...steps {
        try? await Task.sleep(nanoseconds: 220_000_000)
        guard !Task.isCancelled else { return }
        let ratio = Double(step) / Double(steps)
        let bytes = UInt64(Double(totalBytes) * ratio)
        let speed = UInt64(34_000_000 + (step % 4) * 5_200_000)
        self.updateOutgoing(peerId: peer.id) { tx in
          tx.transferredBytes = bytes
          tx.speedBytesPerSec = speed
        }
      }

      self.updateOutgoing(peerId: peer.id) { tx in
        tx.state = .verifying
        tx.transferredBytes = totalBytes
      }

      try? await Task.sleep(nanoseconds: 350_000_000)
      guard !Task.isCancelled else { return }

      var finishedRecord = record
      finishedRecord.state = .completed
      finishedRecord.transferredBytes = totalBytes
      finishedRecord.speedBytesPerSec = 0
      finishedRecord.verificationCode = nil

      self.outgoingTransfersByPeer[peer.id] = finishedRecord
      onHistoryAppend(finishedRecord)
      onKeepAwakeSync()
      onToast("已发送至 \(peer.displayName)", .checkmark, false)

      try? await Task.sleep(nanoseconds: 2_600_000_000)
      guard !Task.isCancelled else { return }
      if self.outgoingTransfersByPeer[peer.id]?.id == finishedRecord.id {
        self.outgoingTransfersByPeer.removeValue(forKey: peer.id)
      }
    }
  }

  public func cancelTransfer(
    peerId: String,
    onHistoryAppend: (MockTransferRecord) -> Void,
    onKeepAwakeSync: () -> Void,
    onToast: (String, MobileSymbol, Bool) -> Void
  ) {
    transferTasks[peerId]?.cancel()
    transferTasks.removeValue(forKey: peerId)
    if var existing = outgoingTransfersByPeer.removeValue(forKey: peerId) {
      existing.state = .cancelled
      existing.verificationCode = nil
      onHistoryAppend(existing)
      onToast("已取消发送至 \(existing.peerDisplayName)", .dismiss, false)
    }
    onKeepAwakeSync()
  }

  public func cancelInFlight(
    using protocolKind: ProtocolKind,
    onHistoryAppend: (MockTransferRecord) -> Void,
    onKeepAwakeSync: () -> Void,
    onToast: (String, MobileSymbol, Bool) -> Void
  ) {
    for (peerId, tx) in outgoingTransfersByPeer
    where tx.protocolKind == protocolKind && tx.state.isInFlight {
      cancelTransfer(
        peerId: peerId,
        onHistoryAppend: onHistoryAppend,
        onKeepAwakeSync: onKeepAwakeSync,
        onToast: onToast
      )
    }
  }

  public func reset() {
    scanTask?.cancel()
    scanTask = nil
    for task in transferTasks.values {
      task.cancel()
    }
    transferTasks.removeAll()
    stagedItems.removeAll()
    outgoingTransfersByPeer.removeAll()
    isScanningNearby = false
    pendingPinRetry = nil
  }

  private func updateOutgoing(peerId: String, mutate: (inout MockTransferRecord) -> Void) {
    guard var current = outgoingTransfersByPeer[peerId] else { return }
    mutate(&current)
    outgoingTransfersByPeer[peerId] = current
  }

  private static func currentTimeString() -> String {
    let formatter = DateFormatter()
    formatter.dateFormat = "HH:mm"
    return formatter.string(from: Date())
  }
}
