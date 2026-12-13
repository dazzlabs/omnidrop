import Foundation
import SwiftUI

public enum MobileTab: Hashable {
  case nearby
  case activity
  case trust
  case settings
}

public struct MobileToastNotice: Equatable, Identifiable {
  public let id = UUID()
  public let title: String
  public let message: String?
  public let isError: Bool
  public let recoveryAction: MobileErrorRecoveryAction
  public let recoveryTitle: String?
  public let technicalCode: String?
}

public struct PendingPinRetryContext: Identifiable, Equatable {
  public let id = UUID()
  public let peerDevice: DeviceDTO
  public let items: [DraftItemInput]
  public let protocolKind: ProtocolKind
  public let errorMessage: String?
}

public struct SendPrecheckResult: Equatable {
  public let isAllowed: Bool
  public let reason: String?
  public let suggestedProtocol: ProtocolKind?
}

@MainActor
public final class MobileRuntimeStore: ObservableObject {
  // MARK: - Navigation & Lifecycle State

  @Published public var selectedTab: MobileTab = .nearby
  @Published public var isStarting: Bool = true
  @Published public var startupError: MobileUserError?
  @Published public var startInfo: MobileStartInfo?
  @Published public var isDiscoveryActive: Bool = false

  // MARK: - Runtime Hydrated State

  @Published public var identity: LocalIdentityDTO?
  @Published public var settings: ReceiveSettingsDTO?
  @Published public var adapters: [ProtocolAdapterStateDTO] = []
  @Published public var channelCapabilities: [ChannelCapabilitiesDTO] = []
  @Published public var devices: [DeviceDTO] = []
  @Published public var activeTransfers: [TransferDTO] = []
  @Published public var historyTransfers: [TransferDTO] = []
  @Published public var transferSpeeds: [String: UInt64] = [:]
  @Published public var trustRecords: [TrustRecordDTO] = []
  @Published public var webSessions: [WebSessionDTO] = []
  @Published public var pendingWebPeers: [String: PendingWebPeerDTO] = [:]

  // MARK: - Staged Send Items

  @Published public var stagedItems: [DraftItemInput] = []

  // MARK: - Global High-Priority Overlays & Alerts

  @Published public var incomingOffers: [IncomingOfferPayload] = []
  @Published public var activeKeyMismatch: KeyMismatchAlertData?
  @Published public var incomingPairingChallenge: PairingChallengeDTO?
  @Published public var pendingPinRetry: PendingPinRetryContext?
  @Published public var activeNotice: MobileToastNotice?
  @Published public var discoveryWarningMessage: String?

  // MARK: - Internal Handles

  private var client: MobileRuntimeClient?
  private var eventLoopTask: Task<Void, Never>?
  private var hasStarted = false
  private var lastEpoch: String?
  private var lastSeq: UInt64 = 0

  public init() {}

  deinit {
    eventLoopTask?.cancel()
  }

  // MARK: - Derived Properties

  public var activeIncomingOffer: IncomingOfferPayload? {
    incomingOffers.first
  }

  public var shouldKeepScreenAwake: Bool {
    let hasActiveTransfer = activeTransfers.contains { $0.state.requiresKeepAwake }
    let hasLiveWebSession = webSessions.contains { $0.state.isLive }
    return hasActiveTransfer || hasLiveWebSession
  }

  public var activeInFlightCount: Int {
    activeTransfers.filter { $0.state.isInFlight }.count
  }

  public var enabledAdaptersCount: Int {
    adapters.filter { $0.enabled && $0.status != .unsupported && $0.status != .disabled }.count
  }

  public var degradedAdapters: [ProtocolAdapterStateDTO] {
    adapters.filter { $0.enabled && $0.status == .degraded }
  }

  public func adapterState(for protocolKind: ProtocolKind) -> ProtocolAdapterStateDTO? {
    adapters.first(where: { $0.protocolKind == protocolKind })
  }

  public func inFlightTransferCount(for protocolKind: ProtocolKind) -> Int {
    activeTransfers.filter { $0.state.isInFlight && $0.protocolKind == protocolKind }.count
  }

  // MARK: - Startup & Shutdown

  public func startIfNeeded() async {
    guard !hasStarted else { return }
    hasStarted = true
    await startRuntime()
  }

  public func retryStartup() async {
    await stopRuntime()
    await startRuntime()
  }

  private func startRuntime() async {
    isStarting = true
    startupError = nil

    let dataDir = PlatformPaths.resolveDataDirectory()
    let receiveDir = PlatformPaths.resolveDefaultReceiveDirectory()

    do {
      let runtime = try await MobileRuntimeClient.startMobile(
        dataDir: dataDir,
        defaultReceiveDir: receiveDir
      )
      self.client = runtime
      self.startInfo = runtime.startInfo()

      let sub: EventsSubscribeResult = try await runtime.call(
        method: "events.subscribe",
        params: EventsSubscribeParams(epoch: nil, lastSeq: nil)
      )
      self.lastEpoch = sub.epoch
      self.lastSeq = sub.baselineSeq

      startEventLoop(for: runtime)

      // Parallel initial hydration of non-snapshot collections & start discovery.
      async let trustTask: [TrustRecordDTO] = runtime.call(
        method: "trust.list",
        params: TrustListParams(trustLevel: nil)
      )
      async let transfersTask: TransferListResult = runtime.call(
        method: "transfer.list",
        params: TransferListParams(direction: nil, states: nil, limit: 100, cursor: nil)
      )
      async let capsTask: [ChannelCapabilitiesDTO] = runtime.call(
        method: "transport.get_capabilities"
      )

      if let records = try? await trustTask {
        self.trustRecords = records
      }
      if let listResult = try? await transfersTask {
        applyTransferList(listResult.transfers)
      }
      if let caps = try? await capsTask {
        self.channelCapabilities = caps
      }

      await startDiscovery()
      self.isStarting = false
    } catch {
      self.startupError = MobileErrorMapper.map(error)
      self.isStarting = false
    }
  }

  public func stopRuntime() async {
    eventLoopTask?.cancel()
    eventLoopTask = nil
    PlatformScreenAwake.setKeepAwake(false)
    if let client {
      try? await client.shutdown()
    }
    self.client = nil
    self.isDiscoveryActive = false
  }

  // MARK: - Scene Phase Lifecycle (`specs/clients/mobile.md` §5.1–§5.2)

  public func handleScenePhaseChange(_ phase: ScenePhase) async {
    guard client != nil else { return }
    switch phase {
    case .active:
      await startDiscovery()
      await refreshDiscovery()
      await reloadTransfers()
      await reloadTrustRecords()
      syncKeepScreenAwake()
    case .background:
      if !shouldKeepScreenAwake {
        await stopDiscovery()
        PlatformScreenAwake.setKeepAwake(false)
      }
    case .inactive:
      break
    @unknown default:
      break
    }
  }

  private func syncKeepScreenAwake() {
    PlatformScreenAwake.setKeepAwake(shouldKeepScreenAwake)
  }

  // MARK: - Event Stream Loop

  private func startEventLoop(for runtime: MobileRuntimeClient) {
    eventLoopTask?.cancel()
    eventLoopTask = Task { [weak self] in
      while !Task.isCancelled {
        do {
          guard let envelope = try await runtime.nextEvent() else {
            break
          }
          await MainActor.run {
            self?.handleEvent(envelope)
          }
        } catch {
          if Task.isCancelled { break }
          try? await Task.sleep(nanoseconds: 300_000_000)
        }
      }
    }
  }

  private func handleEvent(_ envelope: RuntimeEventEnvelope) {
    lastEpoch = envelope.epoch
    lastSeq = envelope.seq

    switch envelope.payload {
    case .runtimeSnapshot(let snapshot):
      identity = snapshot.identity
      settings = snapshot.settings
      adapters = snapshot.adapters
      devices = snapshot.devices.sorted {
        $0.displayName.localizedStandardCompare($1.displayName) == .orderedAscending
      }
      activeTransfers = snapshot.activeTransfers.filter { !$0.state.isTerminal }
      webSessions = snapshot.activeWebSessions
      syncKeepScreenAwake()

    case .adapterStateChanged(let adapterState):
      if let idx = adapters.firstIndex(where: { $0.protocolKind == adapterState.protocolKind }) {
        adapters[idx] = adapterState
      } else {
        adapters.append(adapterState)
      }

    case .deviceDiscovered(let device), .deviceUpdated(let device):
      if let idx = devices.firstIndex(where: { $0.deviceId == device.deviceId }) {
        devices[idx] = device
      } else {
        devices.append(device)
      }
      devices.sort {
        $0.displayName.localizedStandardCompare($1.displayName) == .orderedAscending
      }

    case .deviceLost(let lost):
      devices.removeAll { $0.deviceId == lost.deviceId }

    case .pairingRequested(let challenge):
      incomingPairingChallenge = challenge

    case .pairingCompleted(let completed):
      if incomingPairingChallenge?.pairingId == completed.pairingId {
        incomingPairingChallenge = nil
      }
      upsertTrustRecord(completed.trustRecord)
      showToast(
        title: "设备配对成功",
        message: "已将 \(completed.trustRecord.displayNameSnapshot) 加入信任列表。"
      )

    case .pairingFailed(let failed):
      if incomingPairingChallenge?.pairingId == failed.pairingId {
        incomingPairingChallenge = nil
      }
      let mapped = MobileErrorMapper.map(code: failed.errorCode)
      if !mapped.isStaleSilent {
        showUserError(mapped)
      }

    case .trustKeyMismatch(let alert):
      activeKeyMismatch = alert

    case .transferOfferReceived(let offer):
      if !offer.autoAccepted && offer.transfer.state == .waitingAcceptance {
        if !incomingOffers.contains(where: { $0.id == offer.id }) {
          incomingOffers.append(offer)
        }
      }
      upsertActiveTransfer(offer.transfer)
      syncKeepScreenAwake()

    case .transferStateChanged(let change):
      if change.state.isTerminal || change.state != .waitingAcceptance {
        incomingOffers.removeAll { $0.transfer.transferId == change.transferId }
      }
      applyTransferStateChange(change)
      syncKeepScreenAwake()

    case .transferProgress(let progress):
      transferSpeeds[progress.transferId] = progress.bytesPerSecond
      if let idx = activeTransfers.firstIndex(where: { $0.transferId == progress.transferId }) {
        activeTransfers[idx].transferredBytes = progress.transferredBytes
        activeTransfers[idx].totalBytes = max(activeTransfers[idx].totalBytes, progress.totalBytes)
      }

    case .transferCompleted(let completed):
      incomingOffers.removeAll { $0.transfer.transferId == completed.transferId }
      transferSpeeds.removeValue(forKey: completed.transferId)
      if let idx = activeTransfers.firstIndex(where: { $0.transferId == completed.transferId }) {
        var transfer = activeTransfers.remove(at: idx)
        transfer.state = .completed
        transfer.items = completed.items
        transfer.transferredBytes = transfer.totalBytes
        upsertHistoryTransfer(transfer)
      } else {
        Task { await self.reloadTransfers() }
      }
      syncKeepScreenAwake()

    case .webSessionUpdated(let update):
      if let idx = webSessions.firstIndex(where: { $0.sessionId == update.webSession.sessionId }) {
        webSessions[idx] = update.webSession
      } else {
        webSessions.insert(update.webSession, at: 0)
      }
      if let pendingPeer = update.pendingPeer {
        pendingWebPeers[update.webSession.sessionId] = pendingPeer
      } else if update.webSession.state != .active {
        pendingWebPeers.removeValue(forKey: update.webSession.sessionId)
      }
      syncKeepScreenAwake()

    case .runtimeWarning(let warning):
      if warning.code == "DISCOVERY_PERMISSION_DENIED" || warning.code == "DISCOVERY_UNAVAILABLE" {
        discoveryWarningMessage = MobileErrorMapper.map(code: warning.code).message
      } else {
        let mapped = MobileErrorMapper.map(code: warning.code, rawMessage: warning.message)
        showUserError(mapped)
      }

    case .runtimeError(let err):
      let mapped = MobileErrorMapper.map(code: err.errorCode, rawMessage: err.message)
      if !mapped.isStaleSilent {
        showUserError(mapped)
      }

    case .unknown:
      break
    }
  }

  private func applyTransferStateChange(_ change: TransferStateChangedPayload) {
    if change.state.isTerminal {
      transferSpeeds.removeValue(forKey: change.transferId)
      if let idx = activeTransfers.firstIndex(where: { $0.transferId == change.transferId }) {
        var finished = activeTransfers.remove(at: idx)
        finished.state = change.state
        finished.protocolKind = change.protocolKind ?? finished.protocolKind
        finished.channel = change.channel ?? finished.channel
        finished.verificationCode = nil
        finished.errorCode = change.errorCode
        upsertHistoryTransfer(finished)
      } else {
        Task { await self.reloadTransfers() }
      }
      return
    }

    if let idx = activeTransfers.firstIndex(where: { $0.transferId == change.transferId }) {
      activeTransfers[idx].state = change.state
      if let proto = change.protocolKind {
        activeTransfers[idx].protocolKind = proto
      }
      if let channel = change.channel {
        activeTransfers[idx].channel = channel
      }
      activeTransfers[idx].verificationCode =
        change.state == .waitingAcceptance ? change.verificationCode : nil
      activeTransfers[idx].errorCode = change.errorCode
    } else {
      Task { await self.fetchAndMergeTransfer(transferId: change.transferId) }
    }
  }

  private func fetchAndMergeTransfer(transferId: String) async {
    guard let client else { return }
    do {
      let transfer: TransferDTO = try await client.call(
        method: "transfer.get",
        params: TransferIdParams(transferId: transferId)
      )
      if transfer.state.isTerminal {
        activeTransfers.removeAll { $0.transferId == transferId }
        upsertHistoryTransfer(transfer)
      } else {
        upsertActiveTransfer(transfer)
      }
      syncKeepScreenAwake()
    } catch {
      // Best-effort refresh.
    }
  }

  private func applyTransferList(_ all: [TransferDTO]) {
    var active: [TransferDTO] = []
    var history: [TransferDTO] = []
    for tr in all {
      if tr.state.isTerminal {
        history.append(tr)
      } else if tr.state != .draft {
        active.append(tr)
      }
    }
    activeTransfers = active.sorted { $0.createdAt > $1.createdAt }
    historyTransfers = history.sorted {
      ($0.finishedAt ?? $0.createdAt) > ($1.finishedAt ?? $1.createdAt)
    }
    syncKeepScreenAwake()
  }

  private func upsertActiveTransfer(_ transfer: TransferDTO) {
    if let idx = activeTransfers.firstIndex(where: { $0.transferId == transfer.transferId }) {
      activeTransfers[idx] = transfer
    } else {
      activeTransfers.insert(transfer, at: 0)
    }
  }

  private func upsertHistoryTransfer(_ transfer: TransferDTO) {
    if let idx = historyTransfers.firstIndex(where: { $0.transferId == transfer.transferId }) {
      historyTransfers[idx] = transfer
    } else {
      historyTransfers.insert(transfer, at: 0)
    }
  }

  private func upsertTrustRecord(_ record: TrustRecordDTO) {
    if let idx = trustRecords.firstIndex(where: { $0.deviceId == record.deviceId }) {
      trustRecords[idx] = record
    } else {
      trustRecords.insert(record, at: 0)
    }
  }

  // MARK: - Toast & Error Reporting

  public func showToast(title: String, message: String? = nil) {
    activeNotice = MobileToastNotice(
      title: title,
      message: message,
      isError: false,
      recoveryAction: .none,
      recoveryTitle: nil,
      technicalCode: nil
    )
  }

  public func showUserError(_ userError: MobileUserError) {
    if userError.isStaleSilent {
      showToast(title: userError.message)
      return
    }
    activeNotice = MobileToastNotice(
      title: userError.title,
      message: userError.message,
      isError: true,
      recoveryAction: userError.recoveryAction,
      recoveryTitle: userError.recoveryButtonTitle,
      technicalCode: userError.technicalCode
    )
  }

  public func handleRuntimeError(_ error: Error) {
    if let runtimeErr = error as? MobileRuntimeError,
      let mismatch = runtimeErr.decodeKeyMismatchDetails()
    {
      activeKeyMismatch = mismatch
      return
    }
    showUserError(MobileErrorMapper.map(error))
  }

  public func performRecoveryAction(_ action: MobileErrorRecoveryAction) {
    activeNotice = nil
    switch action {
    case .none:
      break
    case .openSystemSettings:
      PlatformSystemActions.openSystemSettings()
    case .openAppSettings:
      selectedTab = .settings
    case .openTrustTab:
      selectedTab = .trust
    case .retry:
      Task { await self.refreshDiscovery() }
    }
  }

  // MARK: - Discovery & Identity Actions

  public func startDiscovery() async {
    guard let client else { return }
    do {
      let res: DiscoveryStatusResult = try await client.call(method: "discovery.start")
      isDiscoveryActive = res.active
      discoveryWarningMessage = nil
      await reloadDevices()
    } catch {
      if let runtimeErr = error as? MobileRuntimeError,
        runtimeErr.code == "DISCOVERY_PERMISSION_DENIED"
      {
        discoveryWarningMessage = MobileErrorMapper.map(error).message
      } else {
        handleRuntimeError(error)
      }
    }
  }

  public func stopDiscovery() async {
    guard let client else { return }
    if let res: DiscoveryStatusResult = try? await client.call(method: "discovery.stop") {
      isDiscoveryActive = res.active
    }
  }

  public func refreshDiscovery() async {
    guard let client else { return }
    do {
      let _: DiscoveryRefreshResult = try await client.call(method: "discovery.refresh")
      await reloadDevices()
      discoveryWarningMessage = nil
    } catch {
      handleRuntimeError(error)
    }
  }

  public func reloadDevices() async {
    guard let client else { return }
    if let list: [DeviceDTO] = try? await client.call(
      method: "discovery.list_devices",
      params: DiscoveryListDevicesParams(includeOfflineTrusted: false)
    ) {
      devices = list.sorted {
        $0.displayName.localizedStandardCompare($1.displayName) == .orderedAscending
      }
    }
  }

  public func probeEndpoint(hostPort: String) async -> DeviceDTO? {
    guard let client else { return nil }
    let trimmed = hostPort.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      showUserError(MobileErrorMapper.map(code: "INVALID_ARGUMENT"))
      return nil
    }
    do {
      let device: DeviceDTO = try await client.call(
        method: "discovery.probe_endpoint",
        params: ProbeEndpointParams(host: nil, port: nil, endpoint: trimmed, expectedDeviceId: nil)
      )
      if let idx = devices.firstIndex(where: { $0.deviceId == device.deviceId }) {
        devices[idx] = device
      } else {
        devices.append(device)
      }
      showToast(title: "已发现设备", message: device.displayName)
      return device
    } catch {
      handleRuntimeError(error)
      return nil
    }
  }

  public func updateDisplayName(_ newName: String) async -> Bool {
    guard let client else { return false }
    let trimmed = newName.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      showUserError(MobileErrorMapper.map(code: "INVALID_ARGUMENT"))
      return false
    }
    do {
      let updated: LocalIdentityDTO = try await client.call(
        method: "identity.update_display_name",
        params: UpdateDisplayNameParams(displayName: trimmed)
      )
      identity = updated
      showToast(title: "设备名称已更新")
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  // MARK: - Settings & Protocol Adapters

  public func updateSettings(_ params: SettingsUpdateParams) async -> Bool {
    guard let client else { return false }
    do {
      let updated: ReceiveSettingsDTO = try await client.call(
        method: "settings.update",
        params: params
      )
      settings = updated
      await reloadAdapters()
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func setAdapterEnabled(protocolKind: ProtocolKind, enabled: Bool) async -> Bool {
    guard let client else { return false }
    // Guard core invariant: never attempt to disable `omnidrop`.
    if protocolKind == .omnidrop && !enabled {
      return false
    }
    do {
      let updated: ProtocolAdapterStateDTO = try await client.call(
        method: "adapter.set_enabled",
        params: AdapterSetEnabledParams(protocolKind: protocolKind, enabled: enabled)
      )
      if let idx = adapters.firstIndex(where: { $0.protocolKind == updated.protocolKind }) {
        adapters[idx] = updated
      } else {
        adapters.append(updated)
      }
      if let freshSettings: ReceiveSettingsDTO = try? await client.call(method: "settings.get") {
        settings = freshSettings
      }
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func reloadAdapters() async {
    guard let client else { return }
    if let list: [ProtocolAdapterStateDTO] = try? await client.call(method: "adapter.list") {
      adapters = list
    }
  }

  // MARK: - Precheck & Transfer Sending

  public func precheckSend(
    items: [DraftItemInput],
    to device: DeviceDTO,
    protocol protocolKind: ProtocolKind
  ) -> SendPrecheckResult {
    guard !items.isEmpty else {
      return SendPrecheckResult(
        isAllowed: false, reason: "请先选择要发送的文件、文本或链接", suggestedProtocol: nil)
    }

    if device.keyMismatch && protocolKind == .omnidrop {
      return SendPrecheckResult(
        isAllowed: false,
        reason: "该设备身份密钥冲突，已自动阻止连接",
        suggestedProtocol: nil
      )
    }

    if !device.supportedProtocols.contains(protocolKind) {
      return SendPrecheckResult(
        isAllowed: false,
        reason: "对方设备不支持 \(protocolKind.displayName)",
        suggestedProtocol: device.preferredProtocol
      )
    }

    guard let adapter = adapterState(for: protocolKind) else {
      return SendPrecheckResult(isAllowed: true, reason: nil, suggestedProtocol: nil)
    }

    if adapter.status == .unsupported {
      return SendPrecheckResult(
        isAllowed: false,
        reason: "当前设备系统不支持 \(protocolKind.displayName)",
        suggestedProtocol: findCompatibleProtocol(for: items, on: device, excluding: protocolKind)
      )
    }

    if !adapter.enabled || adapter.status == .disabled {
      return SendPrecheckResult(
        isAllowed: false,
        reason: "\(protocolKind.displayName) 已在设置中关闭",
        suggestedProtocol: findCompatibleProtocol(for: items, on: device, excluding: protocolKind)
      )
    }

    if !adapter.directionSupport.canSend {
      return SendPrecheckResult(
        isAllowed: false,
        reason: "\(protocolKind.displayName) 当前\(adapter.directionSupport.displayName)",
        suggestedProtocol: findCompatibleProtocol(for: items, on: device, excluding: protocolKind)
      )
    }

    let caps = adapter.capabilities
    for item in items {
      if !caps.supports(itemKind: item.kind) {
        let alt = findCompatibleProtocol(for: items, on: device, excluding: protocolKind)
        return SendPrecheckResult(
          isAllowed: false,
          reason: "\(protocolKind.displayName) 不支持发送\(item.kind.displayName)",
          suggestedProtocol: alt
        )
      }
      if let limit = caps.maxSingleItemBytes, let sz = item.sizeBytes, sz > limit {
        let alt = findCompatibleProtocol(for: items, on: device, excluding: protocolKind)
        return SendPrecheckResult(
          isAllowed: false,
          reason: "文件大小超出 \(protocolKind.displayName) 单文件限制（\(MobileFormatters.byteCount(limit))）",
          suggestedProtocol: alt
        )
      }
    }

    return SendPrecheckResult(isAllowed: true, reason: nil, suggestedProtocol: nil)
  }

  private func findCompatibleProtocol(
    for items: [DraftItemInput],
    on device: DeviceDTO,
    excluding excluded: ProtocolKind
  ) -> ProtocolKind? {
    for candidate in device.orderedProtocols where candidate != excluded {
      guard let adapter = adapterState(for: candidate),
        adapter.enabled,
        adapter.status != .unsupported,
        adapter.status != .disabled,
        adapter.directionSupport.canSend
      else {
        continue
      }
      let allSupported = items.allSatisfy { item in
        guard adapter.capabilities.supports(itemKind: item.kind) else { return false }
        if let maxBytes = adapter.capabilities.maxSingleItemBytes, let sz = item.sizeBytes {
          return sz <= maxBytes
        }
        return true
      }
      if allSupported {
        return candidate
      }
    }
    return nil
  }

  public func sendItems(
    _ items: [DraftItemInput],
    to device: DeviceDTO,
    protocol protocolKind: ProtocolKind,
    verificationPin: String? = nil,
    clearStagedOnSuccess: Bool = true
  ) async -> Bool {
    guard let client else { return false }
    let precheck = precheckSend(items: items, to: device, protocol: protocolKind)
    guard precheck.isAllowed else {
      showToast(title: "无法发送", message: precheck.reason)
      return false
    }

    do {
      let transfer: TransferDTO = try await client.call(
        method: "transfer.create_and_send",
        params: TransferCreateAndSendParams(
          target: TransferTargetInput(peerDeviceId: device.deviceId, webSessionId: nil),
          items: items,
          protocolKind: protocolKind,
          preferredChannel: nil,
          verificationPin: verificationPin,
          detachOnDisconnect: false
        )
      )
      pendingPinRetry = nil
      upsertActiveTransfer(transfer)
      if clearStagedOnSuccess {
        stagedItems.removeAll()
      }
      syncKeepScreenAwake()
      showToast(title: "已向 \(device.displayName) 发起传输")
      return true
    } catch {
      if let runtimeErr = error as? MobileRuntimeError {
        if runtimeErr.code == "ADAPTER_PIN_REQUIRED" {
          pendingPinRetry = PendingPinRetryContext(
            peerDevice: device,
            items: items,
            protocolKind: protocolKind,
            errorMessage: nil
          )
          return false
        }
        if runtimeErr.code == "ADAPTER_PIN_INVALID" {
          pendingPinRetry = PendingPinRetryContext(
            peerDevice: device,
            items: items,
            protocolKind: protocolKind,
            errorMessage: "验证码不正确，请向对方确认后重试"
          )
          return false
        }
      }
      handleRuntimeError(error)
      return false
    }
  }

  // MARK: - Staged Items Helpers

  public func stageTextOrLink(_ rawText: String, isClipboardSnapshot: Bool) {
    let trimmed = rawText.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      showToast(title: "内容为空", message: isClipboardSnapshot ? "系统剪贴板当前没有文本内容。" : "请输入要发送的文本或链接。")
      return
    }
    let isLink: Bool = {
      guard let url = URL(string: trimmed),
        let scheme = url.scheme?.lowercased(),
        scheme == "http" || scheme == "https",
        url.host != nil
      else {
        return false
      }
      return true
    }()

    let item = DraftItemInput(
      kind: isLink ? .link : .text,
      name: isLink ? trimmed : (isClipboardSnapshot ? "剪贴板文本" : "纯文本片段"),
      inlineText: trimmed,
      mimeType: isLink ? "text/uri-list" : "text/plain",
      sizeBytes: UInt64(trimmed.utf8.count),
      isClipboardSnapshot: isClipboardSnapshot
    )
    stagedItems.append(item)
  }

  public func stageImportedFiles(_ urls: [URL]) {
    var added = 0
    for url in urls {
      do {
        let stagedURL = try PlatformPaths.stageImportedFile(from: url)
        let resourceValues = try? stagedURL.resourceValues(forKeys: [.fileSizeKey, .isDirectoryKey])
        let isDir = resourceValues?.isDirectory ?? false
        let size = UInt64(max(0, resourceValues?.fileSize ?? 0))
        let item = DraftItemInput(
          kind: isDir ? .directory : .file,
          name: stagedURL.lastPathComponent,
          sourcePath: stagedURL.path,
          relativePath: stagedURL.lastPathComponent,
          sizeBytes: size,
          isClipboardSnapshot: false
        )
        stagedItems.append(item)
        added += 1
      } catch {
        showToast(title: "无法读取所选文件", message: url.lastPathComponent)
      }
    }
    if added > 0 {
      showToast(title: "已添加 \(added) 项待发内容")
    }
  }

  public func removeStagedItem(id: String) {
    stagedItems.removeAll { $0.id == id }
  }

  // MARK: - Incoming Offer & Transfer Lifecycle Actions

  public func acceptIncomingOffer(
    _ offer: IncomingOfferPayload,
    conflictPolicy: ConflictPolicy?,
    verificationCodeConfirmed: Bool
  ) async {
    guard let client else { return }
    let needsCode = offer.effectiveVerificationCode != nil
    if needsCode && !verificationCodeConfirmed {
      showToast(title: "请先核对验证码", message: "确认与发送方屏幕一致后再点击接收。")
      return
    }
    do {
      let accepted: TransferDTO = try await client.call(
        method: "transfer.accept",
        params: TransferAcceptParams(
          transferId: offer.transfer.transferId,
          receiveDirectory: nil,
          conflictPolicy: conflictPolicy,
          verificationCodeConfirmed: needsCode ? true : nil
        )
      )
      incomingOffers.removeAll { $0.transfer.transferId == offer.transfer.transferId }
      upsertActiveTransfer(accepted)
      syncKeepScreenAwake()
    } catch {
      let mapped = MobileErrorMapper.map(error)
      if mapped.isStaleSilent {
        incomingOffers.removeAll { $0.transfer.transferId == offer.transfer.transferId }
      }
      handleRuntimeError(error)
    }
  }

  public func rejectIncomingOffer(_ offer: IncomingOfferPayload) async {
    guard let client else { return }
    do {
      let _: TransferDTO = try await client.call(
        method: "transfer.reject",
        params: TransferRejectParams(transferId: offer.transfer.transferId, reason: nil)
      )
      incomingOffers.removeAll { $0.transfer.transferId == offer.transfer.transferId }
    } catch {
      let mapped = MobileErrorMapper.map(error)
      if mapped.isStaleSilent {
        incomingOffers.removeAll { $0.transfer.transferId == offer.transfer.transferId }
      }
      handleRuntimeError(error)
    }
  }

  public func cancelTransfer(transferId: String) async {
    guard let client else { return }
    do {
      let cancelled: TransferDTO = try await client.call(
        method: "transfer.cancel",
        params: TransferIdParams(transferId: transferId)
      )
      activeTransfers.removeAll { $0.transferId == transferId }
      incomingOffers.removeAll { $0.transfer.transferId == transferId }
      upsertHistoryTransfer(cancelled)
      syncKeepScreenAwake()
    } catch {
      handleRuntimeError(error)
    }
  }

  public func loadTransferDetails(transferId: String) async -> TransferDTO? {
    guard let client else { return nil }
    do {
      let detail: TransferDTO = try await client.call(
        method: "transfer.get",
        params: TransferIdParams(transferId: transferId)
      )
      if let idx = historyTransfers.firstIndex(where: { $0.transferId == transferId }) {
        historyTransfers[idx] = detail
      } else if let idx = activeTransfers.firstIndex(where: { $0.transferId == transferId }) {
        activeTransfers[idx] = detail
      }
      return detail
    } catch {
      handleRuntimeError(error)
      return nil
    }
  }

  public func reloadTransfers() async {
    guard let client else { return }
    if let res: TransferListResult = try? await client.call(
      method: "transfer.list",
      params: TransferListParams(direction: nil, states: nil, limit: 100, cursor: nil)
    ) {
      applyTransferList(res.transfers)
    }
  }

  public func retryOutgoingTransfer(_ transfer: TransferDTO) async {
    guard let peerId = transfer.peerDeviceId,
      let device = devices.first(where: { $0.deviceId == peerId })
    else {
      showToast(title: "设备当前不在线", message: "请确认对方设备在线后重新发送。")
      return
    }
    guard let detail = await loadTransferDetails(transferId: transfer.transferId),
      let items = detail.items,
      !items.isEmpty
    else {
      showToast(title: "无法读取原传输条目")
      return
    }

    let retryInputs: [DraftItemInput] = items.compactMap { item in
      switch item.kind {
      case .file, .directory:
        guard let src = item.sourcePath, FileManager.default.fileExists(atPath: src) else {
          return nil
        }
        return DraftItemInput(
          kind: item.kind,
          name: item.name,
          sourcePath: src,
          relativePath: item.relativePath,
          mimeType: item.mimeType,
          sizeBytes: item.sizeBytes,
          isClipboardSnapshot: item.isClipboardSnapshot
        )
      case .text, .link:
        guard let text = item.inlineText else { return nil }
        return DraftItemInput(
          kind: item.kind,
          name: item.name,
          inlineText: text,
          mimeType: item.mimeType,
          sizeBytes: item.sizeBytes,
          isClipboardSnapshot: item.isClipboardSnapshot
        )
      }
    }

    guard !retryInputs.isEmpty else {
      showUserError(MobileErrorMapper.map(code: "STORAGE_ITEM_NOT_FOUND"))
      return
    }

    let proto = transfer.protocolKind ?? device.preferredProtocol
    _ = await sendItems(retryInputs, to: device, protocol: proto, clearStagedOnSuccess: false)
  }

  public func deleteHistoryTransfer(transferId: String) async {
    guard let client else { return }
    do {
      let _: TransferDeleteHistoryResult = try await client.call(
        method: "transfer.delete_history",
        params: TransferIdParams(transferId: transferId)
      )
      historyTransfers.removeAll { $0.transferId == transferId }
    } catch {
      handleRuntimeError(error)
    }
  }

  public func clearHistory() async {
    guard let client else { return }
    do {
      let res: TransferClearHistoryResult = try await client.call(
        method: "transfer.clear_history",
        params: TransferClearHistoryParams(beforeTimestamp: nil)
      )
      historyTransfers.removeAll()
      showToast(title: "已清空传输历史", message: "共清理 \(res.deletedCount) 条记录（已保存的文件不受影响）。")
    } catch {
      handleRuntimeError(error)
    }
  }

  // MARK: - Pairing & Trust (`omnidrop` ONLY)

  public func createPairingInvitation(ttlSeconds: UInt32 = 300) async -> PairingInvitationResult? {
    guard let client else { return nil }
    do {
      return try await client.call(
        method: "pairing.create_invitation",
        params: PairingCreateInvitationParams(
          allowRelay: settings?.allowEncryptedRelay,
          ttlSeconds: ttlSeconds
        )
      )
    } catch {
      handleRuntimeError(error)
      return nil
    }
  }

  public func joinPairing(
    qrPayload: String? = nil,
    pairingCode: String? = nil,
    peerDeviceId: String? = nil
  ) async -> PairingChallengeDTO? {
    guard let client else { return nil }
    do {
      return try await client.call(
        method: "pairing.join",
        params: PairingJoinParams(
          qrPayload: qrPayload,
          pairingCode: pairingCode,
          peerDeviceId: peerDeviceId
        )
      )
    } catch {
      handleRuntimeError(error)
      return nil
    }
  }

  public func confirmPairing(pairingId: String, expectedFingerprint: String?) async -> Bool {
    guard let client else { return false }
    do {
      let record: TrustRecordDTO = try await client.call(
        method: "pairing.confirm",
        params: PairingConfirmParams(
          pairingId: pairingId,
          expectedKeyFingerprint: expectedFingerprint
        )
      )
      if incomingPairingChallenge?.pairingId == pairingId {
        incomingPairingChallenge = nil
      }
      upsertTrustRecord(record)
      await reloadDevices()
      showToast(title: "已完成配对", message: "\(record.displayNameSnapshot) 已加入信任设备。")
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func rejectPairing(pairingId: String) async {
    guard let client else { return }
    let _: PairingRejectResult? = try? await client.call(
      method: "pairing.reject",
      params: PairingRejectParams(pairingId: pairingId, reason: nil)
    )
    if incomingPairingChallenge?.pairingId == pairingId {
      incomingPairingChallenge = nil
    }
  }

  public func reloadTrustRecords() async {
    guard let client else { return }
    if let records: [TrustRecordDTO] = try? await client.call(
      method: "trust.list",
      params: TrustListParams(trustLevel: nil)
    ) {
      trustRecords = records
    }
  }

  public func setTrustLevel(
    deviceId: String,
    level: TrustLevel,
    displayName: String? = nil,
    deviceKind: DeviceKind? = nil,
    resetKeyPinning: Bool = false,
    expectedPublicKey: String? = nil
  ) async -> Bool {
    guard let client else { return false }
    do {
      let updated: TrustRecordDTO = try await client.call(
        method: "trust.set_level",
        params: TrustSetLevelParams(
          deviceId: deviceId,
          trustLevel: level,
          resetKeyPinning: resetKeyPinning ? true : nil,
          expectedPublicKey: expectedPublicKey,
          displayNameSnapshot: displayName,
          deviceKind: deviceKind
        )
      )
      upsertTrustRecord(updated)
      if level == .blocked {
        incomingOffers.removeAll {
          $0.peerDevice.deviceId == deviceId && $0.protocolKind == .omnidrop
        }
      }
      if resetKeyPinning && activeKeyMismatch?.deviceId == deviceId {
        activeKeyMismatch = nil
      }
      await reloadDevices()
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func removeTrustRecord(deviceId: String) async {
    guard let client else { return }
    do {
      let _: TrustRemoveResult = try await client.call(
        method: "trust.remove",
        params: TrustRemoveParams(deviceId: deviceId)
      )
      trustRecords.removeAll { $0.deviceId == deviceId }
      await reloadDevices()
      showToast(title: "已移除设备信任记录")
    } catch {
      handleRuntimeError(error)
    }
  }

  // MARK: - Web Sessions (`omnidrop` ONLY)

  public func createWebSession(
    mode: WebSessionMode,
    preferredChannel: ChannelKind? = nil,
    presetItems: [DraftItemInput]? = nil
  ) async -> WebSessionDTO? {
    guard let client else { return nil }
    do {
      let session: WebSessionDTO = try await client.call(
        method: "web_session.create",
        params: WebSessionCreateParams(
          mode: mode,
          presetTransferId: nil,
          items: presetItems,
          preferredChannel: preferredChannel,
          maxTransfers: nil,
          ttlSeconds: 600
        )
      )
      webSessions.insert(session, at: 0)
      syncKeepScreenAwake()
      return session
    } catch {
      handleRuntimeError(error)
      return nil
    }
  }

  public func approveWebPeer(sessionId: String, pendingPeerId: String) async {
    guard let client else { return }
    do {
      let updated: WebSessionDTO = try await client.call(
        method: "web_session.approve_peer",
        params: WebSessionPeerDecisionParams(sessionId: sessionId, pendingPeerId: pendingPeerId)
      )
      if let idx = webSessions.firstIndex(where: { $0.sessionId == sessionId }) {
        webSessions[idx] = updated
      }
      pendingWebPeers.removeValue(forKey: sessionId)
      syncKeepScreenAwake()
    } catch {
      handleRuntimeError(error)
    }
  }

  public func rejectWebPeer(sessionId: String, pendingPeerId: String) async {
    guard let client else { return }
    do {
      let updated: WebSessionDTO = try await client.call(
        method: "web_session.reject_peer",
        params: WebSessionPeerDecisionParams(sessionId: sessionId, pendingPeerId: pendingPeerId)
      )
      if let idx = webSessions.firstIndex(where: { $0.sessionId == sessionId }) {
        webSessions[idx] = updated
      }
      pendingWebPeers.removeValue(forKey: sessionId)
    } catch {
      handleRuntimeError(error)
    }
  }

  public func closeWebSession(sessionId: String) async {
    guard let client else { return }
    do {
      let closed: WebSessionDTO = try await client.call(
        method: "web_session.close",
        params: WebSessionCloseParams(sessionId: sessionId)
      )
      if let idx = webSessions.firstIndex(where: { $0.sessionId == sessionId }) {
        webSessions[idx] = closed
      }
      pendingWebPeers.removeValue(forKey: sessionId)
      syncKeepScreenAwake()
    } catch {
      handleRuntimeError(error)
    }
  }
}
