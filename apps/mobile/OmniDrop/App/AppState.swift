import Foundation
import SwiftUI

private struct PersistedMobilePreferences: Codable {
  var themeFamily: ThemeFamily
  var themeMode: ThemeMode
  var deviceDisplayName: String
  var discoverable: Bool
  var visibilityScope: VisibilityScope
  var autoAcceptPolicy: AutoAcceptPolicy
  var conflictPolicy: ConflictPolicy
  var allowEncryptedRelay: Bool
  var allowWebSessions: Bool
  var interopBannerDismissed: Bool
}

@MainActor
public final class AppState: ObservableObject {
  // MARK: - Primary Navigation

  @Published public var tab: MobileTab = .receive

  // MARK: - Appearance

  @Published public var themeFamily: ThemeFamily = .bright {
    didSet { persist() }
  }
  @Published public var themeMode: ThemeMode = .system {
    didSet { persist() }
  }

  // MARK: - Local Identity & Visibility (Pixel 10 Quick Share Logic)

  @Published public var deviceDisplayName: String = SampleData.defaultDeviceName {
    didSet { persist() }
  }
  public let localFingerprint: String = SampleData.localFingerprint

  /// Persistent background discoverability (`谁能与您分享内容 -> 对附近的设备可见`).
  @Published public var discoverable: Bool = false {
    didSet { persist() }
  }
  @Published public var visibilityScope: VisibilityScope = .everyoneTenMinutes {
    didSet { persist() }
  }

  /// Temporary 10-minute countdown anchor active while the user stays on the Receive tab.
  @Published public var temporaryVisibilityExpiresAt: Date = Date().addingTimeInterval(600)

  // MARK: - Receive & Protocol Settings

  @Published public var autoAcceptPolicy: AutoAcceptPolicy = .alwaysAsk {
    didSet { persist() }
  }
  @Published public var conflictPolicy: ConflictPolicy = .autoRename {
    didSet { persist() }
  }
  @Published public var allowEncryptedRelay: Bool = true {
    didSet { persist() }
  }
  @Published public var allowWebSessions: Bool = true {
    didSet { persist() }
  }
  @Published public var relayEndpoint: String = SampleData.defaultRelayHost
  @Published public var interopBannerDismissed: Bool = false {
    didSet { persist() }
  }

  // MARK: - Domain Collections (Mock)

  @Published public var adapters: [MockAdapterState] = SampleData.initialAdapters()
  @Published public var nearbyDevices: [MockNearbyDevice] = SampleData.initialNearbyDevices()
  @Published public var trustRecords: [MockTrustRecord] = SampleData.initialTrustRecords()
  @Published public var transferHistory: [MockTransferRecord] = SampleData.initialTransfers()
  @Published public var isScanningNearby: Bool = false

  // MARK: - Send Flow State

  @Published public var stagedItems: [MockShareItem] = []
  @Published public var outgoingTransfersByPeer: [String: MockTransferRecord] = [:]

  // MARK: - Receive Flow State

  @Published public var activeIncomingTransfer: MockTransferRecord?
  @Published public var lastCompletedReceive: MockTransferRecord?

  // MARK: - High-Priority Modals & Utility Sheets

  @Published public var activeKeyMismatch: MockKeyMismatchAlert?
  @Published public var pendingIncomingOffer: MockIncomingOffer?
  @Published public var presentedIncomingOfferSheet: MockIncomingOffer?
  @Published public var pendingPinRetry: MockPinRetryContext?
  @Published public var activePairingChallenge: MockPairingChallenge?
  @Published public var showingPairingSheet: Bool = false
  @Published public var activeWebSession: MockWebSession?
  @Published public var showingWebSessionSheet: Bool = false

  // MARK: - Toast Feedback

  @Published public var toast: MobileToastMessage?

  private let storageURL: URL?
  private var isHydrating = false
  private var toastTask: Task<Void, Never>?
  private var transferTasks: [String: Task<Void, Never>] = [:]
  private var receiveTask: Task<Void, Never>?
  private var scanTask: Task<Void, Never>?

  public init(storageURL: URL? = AppState.defaultStorageURL()) {
    self.storageURL = storageURL
    loadPersistedPreferences()
  }

  public static func mock() -> AppState {
    AppState(storageURL: defaultStorageURL())
  }

  deinit {
    toastTask?.cancel()
    scanTask?.cancel()
    receiveTask?.cancel()
    for task in transferTasks.values {
      task.cancel()
    }
  }

  public nonisolated static func defaultStorageURL() -> URL? {
    let base =
      FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
      ?? URL(fileURLWithPath: NSTemporaryDirectory())
    let dir = base.appendingPathComponent("io.dazzlabs.omnidrop", isDirectory: true)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir.appendingPathComponent("mobile_ui_state.json")
  }

  // MARK: - Derived State

  /// On the Receive tab, Quick Share boosts visibility temporarily so nearby devices can send immediately.
  public var isTemporarilyVisibleOnReceive: Bool {
    tab == .receive && autoAcceptPolicy != .neverReceive && !discoverable
  }

  public var isEffectivelyVisible: Bool {
    guard autoAcceptPolicy != .neverReceive else { return false }
    return discoverable || tab == .receive
  }

  public var receiveCardVisibilityText: String {
    if autoAcceptPolicy == .neverReceive {
      return "已暂停接收内容"
    }
    if discoverable {
      return visibilityScope.shortSummary
    }
    if tab == .receive {
      return "暂时对所有人可见"
    }
    return "任何人都不可以"
  }

  public var persistentVisibilitySummary: String {
    if autoAcceptPolicy == .neverReceive {
      return "已暂停接收"
    }
    guard discoverable else {
      return "任何人都不可以"
    }
    return visibilityScope.shortSummary
  }

  public var enabledProtocolKinds: Set<ProtocolKind> {
    Set(
      adapters.filter { $0.enabled && $0.status != .disabled && $0.status != .unsupported }.map(
        \.protocolKind))
  }

  /// Nearby devices filtered by currently enabled protocol adapters.
  public var visibleNearbyDevices: [MockNearbyDevice] {
    let enabled = enabledProtocolKinds
    return nearbyDevices.filter { device in
      device.supportedProtocols.contains(where: { enabled.contains($0) })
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

  public var recentReceivedCount: Int {
    transferHistory.filter { $0.direction == .incoming && $0.state == .completed }.count
  }

  public var latestReceivedRecord: MockTransferRecord? {
    transferHistory.first(where: { $0.direction == .incoming && $0.state == .completed })
  }

  public var groupedHistory: [MockHistoryGroup] {
    let order = ["今天", "昨天", "更早"]
    var buckets: [String: [MockTransferRecord]] = [:]
    for item in transferHistory {
      buckets[item.dayGroup, default: []].append(item)
    }
    var result: [MockHistoryGroup] = []
    for day in order {
      if let items = buckets[day], !items.isEmpty {
        result.append(MockHistoryGroup(day: day, items: items))
      }
    }
    for (day, items) in buckets where !order.contains(day) && !items.isEmpty {
      result.append(MockHistoryGroup(day: day, items: items))
    }
    return result
  }

  public var activeInFlightCount: Int {
    let outgoing = outgoingTransfersByPeer.values.filter { $0.state.isInFlight }.count
    let incoming = (activeIncomingTransfer?.state.isInFlight == true) ? 1 : 0
    return outgoing + incoming
  }

  public var deviceMonogram: String {
    let trimmed = deviceDisplayName.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return "O" }
    return String(trimmed.prefix(2))
  }

  public func adapter(for kind: ProtocolKind) -> MockAdapterState? {
    adapters.first(where: { $0.protocolKind == kind })
  }

  // MARK: - Tab Switching (Pixel 10 Visibility Lifecycle)

  public func selectTab(_ next: MobileTab) {
    guard next != tab else { return }
    let previous = tab
    tab = next

    if next == .receive {
      temporaryVisibilityExpiresAt = Date().addingTimeInterval(600)
    } else if previous == .receive && next == .send {
      if !discoverable && autoAcceptPolicy != .neverReceive {
        showToast("所有人都看不到您的设备。其他设备无法与您共享内容。", icon: .eyeOff)
      }
      triggerNearbyRefresh()
    }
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

  // MARK: - Staging Content for Send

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

  public func addTextOrLinkItem(rawText: String, isClipboard: Bool = false) {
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
      symbolName: isLink ? "link" : (isClipboard ? "doc.on.clipboard" : "text.alignleft"),
      tintHex: isLink ? 0x0284C7 : 0x6366F1,
      inlineText: trimmed,
      isClipboardSnapshot: isClipboard
    )
    stagedItems.append(item)
    showToast(isClipboard ? "已添加剪贴板快照" : (isLink ? "已添加链接" : "已添加纯文本"))
  }

  // MARK: - Protocol Capability Precheck (`specs/clients/mobile.md` §3.2)

  public func precheckSend(
    items: [MockShareItem],
    to peer: MockNearbyDevice,
    via protocolKind: ProtocolKind
  ) -> SendPrecheckOutcome {
    guard !items.isEmpty else {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: "请先选择要分享的文件或文本。",
        suggestedProtocol: nil
      )
    }

    guard let adapterState = adapter(for: protocolKind) else {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: "当前协议不可用。",
        suggestedProtocol: nil
      )
    }

    if !adapterState.enabled || adapterState.status == .disabled {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: "\(protocolKind.displayName) 已在设置中关闭。",
        suggestedProtocol: compatibleAlternativeProtocol(
          for: items, on: peer, excluding: protocolKind)
      )
    }

    if adapterState.status == .unsupported || !adapterState.directionSupport.canSend {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: "\(protocolKind.displayName) 当前不支持发送。",
        suggestedProtocol: compatibleAlternativeProtocol(
          for: items, on: peer, excluding: protocolKind)
      )
    }

    if protocolKind == .omnidrop, peer.primaryChannel == .encryptedRelay, !allowEncryptedRelay {
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: "该设备需要通过加密中继连通，但设置中已关闭加密中继。",
        suggestedProtocol: nil
      )
    }

    for item in items where !adapterState.supports(itemKind: item.kind) {
      let suggested = compatibleAlternativeProtocol(for: items, on: peer, excluding: protocolKind)
      return SendPrecheckOutcome(
        isAllowed: false,
        reason: "\(protocolKind.displayName) 不支持发送\(item.kind.displayName)，请改选兼容协议或调整内容。",
        suggestedProtocol: suggested
      )
    }

    return .allowed
  }

  private func compatibleAlternativeProtocol(
    for items: [MockShareItem],
    on peer: MockNearbyDevice,
    excluding excluded: ProtocolKind
  ) -> ProtocolKind? {
    for proto in peer.orderedProtocols where proto != excluded {
      guard let state = adapter(for: proto),
        state.enabled,
        state.status != .disabled,
        state.status != .unsupported,
        state.directionSupport.canSend
      else { continue }
      if items.allSatisfy({ state.supports(itemKind: $0.kind) }) {
        return proto
      }
    }
    return nil
  }

  // MARK: - Mock Outgoing Transfer Flow

  public func startMockSend(
    to peer: MockNearbyDevice,
    protocolKind: ProtocolKind? = nil,
    verificationPin: String? = nil
  ) {
    let chosenProtocol = protocolKind ?? peer.preferredProtocol
    let itemsToSend = stagedItems

    let precheck = precheckSend(items: itemsToSend, to: peer, via: chosenProtocol)
    guard precheck.isAllowed else {
      showToast(precheck.reason ?? "无法发起发送", icon: .warningFilled, isError: true)
      return
    }

    // Security invariant: pinned OmniDrop key mismatch blocks immediately without fallback.
    if chosenProtocol == .omnidrop && peer.keyMismatch {
      activeKeyMismatch = MockKeyMismatchAlert(
        peerId: peer.id,
        displayName: peer.displayName,
        pinnedFingerprint: peer.keyFingerprint ?? "3D91 · 8A04 · F12C · 66B0",
        observedFingerprint: "FF82 · 19D4 · 60AE · 331B"
      )
      return
    }

    if chosenProtocol == .omnidrop && peer.trustLevel == .blocked {
      showToast("\(peer.displayName) 已被屏蔽，请在信任设备中解除屏蔽。", icon: .shieldWarning, isError: true)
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
            errorMessage: "验证码不正确，请向对方确认后重试（演示码：\(expected)）。"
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
    let channel: ChannelKind = {
      if chosenProtocol == .airdrop || chosenProtocol == .quickShare {
        return .proximityDirect
      }
      return peer.primaryChannel
    }()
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
      timeLabel: currentTimeString()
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
      self.transferHistory.insert(finishedRecord, at: 0)
      self.syncKeepAwake()
      self.showToast("已发送至 \(peer.displayName)")

      try? await Task.sleep(nanoseconds: 2_600_000_000)
      guard !Task.isCancelled else { return }
      if self.outgoingTransfersByPeer[peer.id]?.id == finishedRecord.id {
        self.outgoingTransfersByPeer.removeValue(forKey: peer.id)
      }
    }
  }

  public func cancelOutgoingTransfer(peerId: String) {
    transferTasks[peerId]?.cancel()
    transferTasks.removeValue(forKey: peerId)
    if var existing = outgoingTransfersByPeer.removeValue(forKey: peerId) {
      existing.state = .cancelled
      existing.verificationCode = nil
      transferHistory.insert(existing, at: 0)
      showToast("已取消发送至 \(existing.peerDisplayName)", icon: .dismiss)
    }
    syncKeepAwake()
  }

  private func updateOutgoing(peerId: String, mutate: (inout MockTransferRecord) -> Void) {
    guard var current = outgoingTransfersByPeer[peerId] else { return }
    mutate(&current)
    outgoingTransfersByPeer[peerId] = current
  }

  // MARK: - Mock Incoming Offer & Receive Flow

  public func simulateIncomingOffer(protocolKind: ProtocolKind) {
    if autoAcceptPolicy == .neverReceive {
      showToast("当前已暂停接收，已自动忽略模拟入站请求。", icon: .eyeOff)
      return
    }

    let offer = SampleData.sampleIncomingOffer(kind: protocolKind)

    // Spec invariant: ONLY trusted OmniDrop peers may auto-accept under `trustedOnly`.
    // Third-party protocols ALWAYS require manual confirmation.
    if autoAcceptPolicy == .trustedOnly,
      offer.protocolKind == .omnidrop,
      offer.trustLevel == .trusted
    {
      showToast("已信任设备 \(offer.senderName) 自动开始接收", icon: .shieldCheck)
      acceptIncomingOffer(offer, conflictOverride: nil, verificationConfirmed: true)
      return
    }

    pendingIncomingOffer = offer
    lastCompletedReceive = nil
    if tab != .receive {
      presentedIncomingOfferSheet = offer
    }
  }

  public func acceptIncomingOffer(
    _ offer: MockIncomingOffer,
    conflictOverride: ConflictPolicy? = nil,
    verificationConfirmed: Bool = true
  ) {
    if offer.verificationCode != nil && !verificationConfirmed {
      showToast("请先核对双方设备上的短核验码一致。", icon: .warningFilled, isError: true)
      return
    }

    pendingIncomingOffer = nil
    presentedIncomingOfferSheet = nil

    let resolution: ConflictResolution =
      (conflictOverride ?? conflictPolicy) == .autoRename ? .none : .overwritten
    let record = MockTransferRecord(
      direction: .incoming,
      state: .transferring,
      protocolKind: offer.protocolKind,
      channel: offer.channel,
      peerId: offer.peerId,
      peerDisplayName: offer.senderName,
      peerFormFactor: offer.senderFormFactor,
      items: offer.items,
      totalBytes: offer.totalBytes,
      transferredBytes: 0,
      speedBytesPerSec: 38_400_000,
      dayGroup: "今天",
      timeLabel: currentTimeString(),
      conflictResolution: resolution
    )

    activeIncomingTransfer = record
    lastCompletedReceive = nil
    PlatformScreenAwake.setKeepAwake(true)

    receiveTask?.cancel()
    receiveTask = Task { [weak self] in
      guard let self else { return }
      let steps = 10
      for step in 1...steps {
        try? await Task.sleep(nanoseconds: 230_000_000)
        guard !Task.isCancelled else { return }
        let ratio = Double(step) / Double(steps)
        let bytes = UInt64(Double(offer.totalBytes) * ratio)
        let speed = UInt64(36_000_000 + (step % 3) * 4_800_000)
        self.activeIncomingTransfer?.transferredBytes = bytes
        self.activeIncomingTransfer?.speedBytesPerSec = speed
      }

      self.activeIncomingTransfer?.state = .verifying
      try? await Task.sleep(nanoseconds: 350_000_000)
      guard !Task.isCancelled else { return }

      var completed = record
      completed.state = .completed
      completed.transferredBytes = offer.totalBytes
      completed.speedBytesPerSec = 0

      self.activeIncomingTransfer = nil
      self.lastCompletedReceive = completed
      self.transferHistory.insert(completed, at: 0)
      self.syncKeepAwake()
      self.showToast("已接收来自 \(offer.senderName) 的内容")
    }
  }

  public func rejectIncomingOffer(_ offer: MockIncomingOffer) {
    pendingIncomingOffer = nil
    presentedIncomingOfferSheet = nil
    let rejected = MockTransferRecord(
      direction: .incoming,
      state: .rejected,
      protocolKind: offer.protocolKind,
      channel: offer.channel,
      peerId: offer.peerId,
      peerDisplayName: offer.senderName,
      peerFormFactor: offer.senderFormFactor,
      items: offer.items,
      totalBytes: offer.totalBytes,
      transferredBytes: 0,
      dayGroup: "今天",
      timeLabel: currentTimeString()
    )
    transferHistory.insert(rejected, at: 0)
    showToast("已拒绝来自 \(offer.senderName) 的分享", icon: .dismiss)
  }

  public func cancelIncomingTransfer() {
    receiveTask?.cancel()
    receiveTask = nil
    if var current = activeIncomingTransfer {
      activeIncomingTransfer = nil
      current.state = .cancelled
      transferHistory.insert(current, at: 0)
      showToast("已取消接收", icon: .dismiss)
    }
    syncKeepAwake()
  }

  // MARK: - Protocol Adapter Management

  public func setAdapterEnabled(_ kind: ProtocolKind, enabled: Bool) {
    // Spec invariant: Core OmniDrop protocol cannot be disabled.
    guard kind != .omnidrop else { return }
    guard let idx = adapters.firstIndex(where: { $0.protocolKind == kind }) else { return }
    adapters[idx].enabled = enabled
    adapters[idx].status = enabled ? .available : .disabled
    adapters[idx].statusReasonCode = enabled ? nil : "ADAPTER_DISABLED_BY_USER"

    if !enabled {
      // Cancel in-flight transfers using the disabled protocol.
      for (peerId, tx) in outgoingTransfersByPeer
      where tx.protocolKind == kind && tx.state.isInFlight {
        cancelOutgoingTransfer(peerId: peerId)
      }
      if activeIncomingTransfer?.protocolKind == kind {
        cancelIncomingTransfer()
      }
      showToast("已关闭 \(kind.displayName) 互通协议")
    } else {
      showToast("已启用 \(kind.displayName) 互通协议")
    }
  }

  public func updateLocalSendPin(requirePin: Bool, newPin: String?) {
    guard let idx = adapters.firstIndex(where: { $0.protocolKind == .localsend }) else { return }
    if let pin = newPin?.trimmingCharacters(in: .whitespacesAndNewlines), !pin.isEmpty {
      adapters[idx].pinConfigured = true
    }
    adapters[idx].requirePin = requirePin
    showToast(requirePin ? "已开启 LocalSend 接收验证码" : "已关闭 LocalSend 接收验证码")
  }

  // MARK: - Trust & Pairing Management (OmniDrop Only)

  public func setTrustLevel(peerId: String, level: TrustLevel) {
    if let idx = trustRecords.firstIndex(where: { $0.id == peerId }) {
      trustRecords[idx].trustLevel = level
    } else if let peer = nearbyDevices.first(where: { $0.id == peerId && $0.supportsOmniDrop }) {
      trustRecords.insert(
        MockTrustRecord(
          id: peer.id,
          displayName: peer.displayName,
          formFactor: peer.formFactor,
          keyFingerprint: peer.keyFingerprint ?? "88B1 · 44C0 · 21DE · 901A",
          trustLevel: level,
          pairedVia: "局域网手动标记",
          lastVerifiedLabel: "刚刚"
        ),
        at: 0
      )
    }

    if let pIdx = nearbyDevices.firstIndex(where: { $0.id == peerId }) {
      nearbyDevices[pIdx].trustLevel = level
    }

    if level == .blocked {
      if outgoingTransfersByPeer[peerId]?.protocolKind == .omnidrop {
        cancelOutgoingTransfer(peerId: peerId)
      }
      if pendingIncomingOffer?.peerId == peerId && pendingIncomingOffer?.protocolKind == .omnidrop {
        pendingIncomingOffer = nil
        presentedIncomingOfferSheet = nil
      }
    }

    showToast("已更新设备状态为「\(level.displayName)」", icon: .shieldCheck)
  }

  public func removeTrustRecord(id: String) {
    trustRecords.removeAll(where: { $0.id == id })
    if let pIdx = nearbyDevices.firstIndex(where: { $0.id == id }) {
      nearbyDevices[pIdx].trustLevel = .untrusted
    }
    showToast("已移除信任记录")
  }

  public func simulateKeyMismatchAlert() {
    activeKeyMismatch = MockKeyMismatchAlert(
      peerId: "peer-macbook-pro",
      displayName: "MacBook Pro",
      pinnedFingerprint: "3D91 · 8A04 · F12C · 66B0",
      observedFingerprint: "FF82 · 19D4 · 60AE · 331B"
    )
  }

  public func resetKeyPinning(for alert: MockKeyMismatchAlert) {
    if let idx = trustRecords.firstIndex(where: { $0.id == alert.peerId }) {
      let existing = trustRecords[idx]
      trustRecords[idx] = MockTrustRecord(
        id: existing.id,
        displayName: existing.displayName,
        formFactor: existing.formFactor,
        keyFingerprint: alert.observedFingerprint,
        trustLevel: .trusted,
        pairedVia: "人工核验重绑",
        lastVerifiedLabel: "刚刚"
      )
    }
    if let pIdx = nearbyDevices.firstIndex(where: { $0.id == alert.peerId }) {
      nearbyDevices[pIdx].keyMismatch = false
    }
    activeKeyMismatch = nil
    showToast("已重新钉扎 \(alert.displayName) 的新身份密钥", icon: .shieldCheck)
  }

  public func startMockPairing(codeOrPayload: String) {
    let trimmed = codeOrPayload.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      showToast("请输入配对码或扫描二维码", icon: .warningFilled, isError: true)
      return
    }
    activePairingChallenge = MockPairingChallenge(
      peerName: "Studio Mac mini",
      formFactor: .desktop,
      sasCode: "714 289",
      peerFingerprint: "C218 · 77D0 · 4E9F · 102A",
      localFingerprint: localFingerprint
    )
  }

  public func confirmPairing(_ challenge: MockPairingChallenge) {
    let newRecord = MockTrustRecord(
      id: "paired-\(challenge.id.prefix(6))",
      displayName: challenge.peerName,
      formFactor: challenge.formFactor,
      keyFingerprint: challenge.peerFingerprint,
      trustLevel: .trusted,
      pairedVia: "二维码核验配对",
      lastVerifiedLabel: "刚刚"
    )
    trustRecords.removeAll(where: { $0.displayName == challenge.peerName })
    trustRecords.insert(newRecord, at: 0)
    if let idx = nearbyDevices.firstIndex(where: { $0.displayName == challenge.peerName }) {
      nearbyDevices[idx].trustLevel = .trusted
    }
    activePairingChallenge = nil
    showingPairingSheet = false
    showToast("已完成与 \(challenge.peerName) 的安全配对", icon: .shieldCheck)
  }

  public func rejectPairing() {
    activePairingChallenge = nil
    showToast("已取消配对", icon: .dismiss)
  }

  // MARK: - Clientless Web Guest Session (OmniDrop Only)

  public func startMockWebSession(mode: WebSessionMode) {
    guard allowWebSessions else {
      showToast("设置中已停用免安装网页会话，请先开启。", icon: .warningFilled, isError: true)
      return
    }
    let code = String(format: "%03d-%03d", Int.random(in: 100...999), Int.random(in: 100...999))
    let channel: ChannelKind = allowEncryptedRelay ? .webLocal : .webLocal
    let session = MockWebSession(
      mode: mode,
      state: .active,
      channel: channel,
      accessUrl: "https://omnidrop.dazzlabs.io/s/\(code)",
      pairingCode: code,
      qrPayload: "https://omnidrop.dazzlabs.io/s/\(code)#k=mock-e2e-key",
      presetItemCount: mode == .receiveFromWeb ? 0 : stagedItems.count
    )
    activeWebSession = session
    showingWebSessionSheet = true
    PlatformScreenAwake.setKeepAwake(true)
  }

  public func simulateWebGuestJoinRequest() {
    guard var session = activeWebSession, session.state == .active else { return }
    session.pendingGuestLabel = "Safari 浏览器（macOS）"
    activeWebSession = session
  }

  public func approveWebGuest() {
    guard var session = activeWebSession else { return }
    let guestName = session.pendingGuestLabel ?? "浏览器访客"
    session.pendingGuestLabel = nil
    session.connectedGuestLabel = guestName
    session.state = .paired
    activeWebSession = session
    showToast("已批准临时访客 \(guestName) 接入", icon: .globe)
  }

  public func rejectWebGuest() {
    guard var session = activeWebSession else { return }
    session.pendingGuestLabel = nil
    activeWebSession = session
    showToast("已拒绝该浏览器访客连接", icon: .dismiss)
  }

  public func closeWebSession() {
    activeWebSession = nil
    showingWebSessionSheet = false
    syncKeepAwake()
    showToast("已结束网页分享会话")
  }

  // MARK: - History Actions

  public func removeHistoryRecord(id: String) {
    transferHistory.removeAll(where: { $0.id == id })
  }

  public func clearHistory() {
    transferHistory.removeAll()
    showToast("已清空传输记录")
  }

  public func resendHistoryRecord(_ record: MockTransferRecord) {
    stagedItems = record.items
    tab = .send
    showToast("已回填 \(record.items.count) 项内容，请选择附近设备发送", icon: .tabSend)
  }

  // MARK: - Helpers

  public func showToast(_ text: String, icon: MobileSymbol = .checkmark, isError: Bool = false) {
    let message = MobileToastMessage(text: text, icon: icon, isError: isError)
    toast = message
    toastTask?.cancel()
    toastTask = Task { [weak self] in
      try? await Task.sleep(nanoseconds: 2_600_000_000)
      guard !Task.isCancelled else { return }
      if self?.toast?.id == message.id {
        self?.toast = nil
      }
    }
  }

  private func syncKeepAwake() {
    let shouldStayAwake = activeInFlightCount > 0 || (activeWebSession?.state.isLive == true)
    PlatformScreenAwake.setKeepAwake(shouldStayAwake)
  }

  private func currentTimeString() -> String {
    let formatter = DateFormatter()
    formatter.dateFormat = "HH:mm"
    return formatter.string(from: Date())
  }

  // MARK: - Local JSON Persistence

  private func loadPersistedPreferences() {
    guard let storageURL, let data = try? Data(contentsOf: storageURL) else { return }
    guard let decoded = try? JSONDecoder().decode(PersistedMobilePreferences.self, from: data)
    else { return }
    isHydrating = true
    defer { isHydrating = false }
    themeFamily = decoded.themeFamily
    themeMode = decoded.themeMode
    deviceDisplayName = decoded.deviceDisplayName
    discoverable = decoded.discoverable
    visibilityScope = decoded.visibilityScope
    autoAcceptPolicy = decoded.autoAcceptPolicy
    conflictPolicy = decoded.conflictPolicy
    allowEncryptedRelay = decoded.allowEncryptedRelay
    allowWebSessions = decoded.allowWebSessions
    interopBannerDismissed = decoded.interopBannerDismissed
  }

  private func persist() {
    guard !isHydrating, let storageURL else { return }
    let snapshot = PersistedMobilePreferences(
      themeFamily: themeFamily,
      themeMode: themeMode,
      deviceDisplayName: deviceDisplayName,
      discoverable: discoverable,
      visibilityScope: visibilityScope,
      autoAcceptPolicy: autoAcceptPolicy,
      conflictPolicy: conflictPolicy,
      allowEncryptedRelay: allowEncryptedRelay,
      allowWebSessions: allowWebSessions,
      interopBannerDismissed: interopBannerDismissed
    )
    guard let data = try? JSONEncoder().encode(snapshot) else { return }
    try? data.write(to: storageURL, options: .atomic)
  }
}
