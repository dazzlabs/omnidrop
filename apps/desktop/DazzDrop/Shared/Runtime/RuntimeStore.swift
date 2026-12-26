import Combine
import Foundation
import SwiftUI
import dazzdrop_runtime

enum DesktopTab: String, CaseIterable, Identifiable {
  case receive
  case send

  var id: String { rawValue }

  var title: String {
    switch self {
    case .receive: return LocaleKeys.nav.tab.receive.tr()
    case .send: return LocaleKeys.nav.tab.send.tr()
    }
  }

  func symbolName(selected: Bool) -> String {
    switch self {
    case .receive: return selected ? "arrow.down.circle.fill" : "arrow.down.circle"
    case .send: return selected ? "arrow.up.circle.fill" : "arrow.up.circle"
    }
  }
}

enum DesktopRoute: Hashable, Identifiable {
  case visibility
  case recentFiles
  case settings
  case webSessions
  case deviceDetail(String)
  case transferDetail(String)

  var id: String {
    switch self {
    case .visibility: return "visibility"
    case .recentFiles: return "recentFiles"
    case .settings: return "settings"
    case .webSessions: return "webSessions"
    case .deviceDetail(let id): return "device:\(id)"
    case .transferDetail(let id): return "transfer:\(id)"
    }
  }
}

enum RuntimeConnectionPhase: Equatable {
  case starting
  case connected
  case reconnecting
  case failed(UserFriendlyError)
}

struct BannerNotice: Equatable, Identifiable {
  let id = UUID()
  enum Tone: Equatable {
    case info
    case success
    case warning
    case error
  }
  let tone: Tone
  let title: String
  let message: String
  let action: ErrorRecoveryAction
}

struct CapabilityPrecheckResult: Equatable {
  let isAllowed: Bool
  let reason: String?
  let suggestedProtocols: [ProtocolKind]

  static let ok = CapabilityPrecheckResult(isAllowed: true, reason: nil, suggestedProtocols: [])
}

struct PinPromptContext: Identifiable, Equatable {
  let id = UUID()
  enum Mode: Equatable {
    case submitDraft(transferId: String, targetDeviceId: String, proto: ProtocolKind)
    case directSend(targetDeviceId: String, proto: ProtocolKind, items: [DraftItemInput])
    case configureReceivePin(proto: ProtocolKind)
  }
  let mode: Mode
  let peerDisplayName: String?
  let errorHint: String?
}

/// Central `@MainActor ObservableObject` runtime store driving all Desktop surfaces
/// (`main_window`, `tray`, `drop_shelf`, `incoming_prompt`, `modal`, `settings`).
@MainActor
final class RuntimeStore: ObservableObject {
  // MARK: - Navigation & Selection

  @Published var selectedTab: DesktopTab = .receive
  @Published var routeStack: [DesktopRoute] = []
  @Published var selectedDeviceId: String? = nil
  @Published var selectedTransferId: String? = nil
  @Published var settingsFocusSection: String? = nil
  @Published var isRefreshingDiscovery: Bool = false

  // MARK: - Connection & Runtime Metadata

  @Published private(set) var phase: RuntimeConnectionPhase = .starting
  @Published private(set) var startInfo: RuntimeStartInfo? = nil
  @Published private(set) var runtimeInfo: RuntimeInstanceInfo? = nil

  // MARK: - Domain State (Atomically Hydrated from runtime.snapshot)

  @Published private(set) var identity: LocalIdentity? = nil
  @Published private(set) var settings: ReceiveSettings? = nil
  @Published private(set) var adapters: [ProtocolAdapterState] = []
  @Published private(set) var devices: [Device] = []
  @Published private(set) var trustRecords: [TrustRecord] = []
  @Published private(set) var activeTransfers: [Transfer] = []
  @Published private(set) var historyTransfers: [Transfer] = []
  @Published private(set) var historyNextCursor: String? = nil
  @Published private(set) var transferProgress: [String: TransferProgressInfo] = [:]
  @Published private(set) var transferDetails: [String: Transfer] = [:]
  @Published private(set) var activeWebSessions: [WebSession] = []
  @Published private(set) var pendingWebPeers: [String: PendingWebPeer] = [:]

  // MARK: - Interactive Surfaces & Modals

  @Published private(set) var incomingOffers: [IncomingOffer] = []
  @Published var keyMismatchAlert: KeyMismatchInfo? = nil
  @Published var activeDraft: Transfer? = nil
  @Published var isDropShelfExpanded: Bool = false

  @Published var showPairingModal: Bool = false
  @Published var activePairingInvitation: PairingInvitation? = nil
  @Published var activePairingSession: PairingSessionInfo? = nil
  @Published var pairingError: UserFriendlyError? = nil
  @Published var pairingSuccessMessage: String? = nil

  @Published var showManualProbeModal: Bool = false
  @Published var showWebSessionModal: Bool = false
  @Published var focusedWebSessionId: String? = nil
  @Published var pinPromptContext: PinPromptContext? = nil
  @Published var bannerNotice: BannerNotice? = nil

  // MARK: - Quit Guard

  @Published var showQuitConfirmation: Bool = false
  private var isShuttingDownApp = false

  // MARK: - Internal Runtime Handles

  private var client: RuntimeClient? = nil
  private var eventLoopTask: Task<Void, Never>? = nil
  private var lastEpoch: String? = nil
  private var lastSeq: UInt64? = nil
  private let decoder = JSONDecoder()

  // MARK: - Derived Conveniences

  var onlineDevices: [Device] {
    devices.filter { $0.isOnline }
  }

  var offlineTrustedDevices: [Device] {
    devices.filter { !$0.isOnline && $0.supportsDazzDrop && $0.trustLevel == .trusted }
  }

  var selectedDevice: Device? {
    guard let selectedDeviceId else { return nil }
    return devices.first(where: { $0.deviceId == selectedDeviceId })
  }

  var selectedTransfer: Transfer? {
    guard let selectedTransferId else { return nil }
    if let detail = transferDetails[selectedTransferId] { return detail }
    if let active = activeTransfers.first(where: { $0.transferId == selectedTransferId }) {
      return active
    }
    return historyTransfers.first(where: { $0.transferId == selectedTransferId })
  }

  var enabledAdaptersCount: Int {
    adapters.filter { $0.enabled && $0.status != .unsupported }.count
  }

  var hasDegradedEnabledAdapter: Bool {
    adapters.contains { $0.enabled && $0.status == .degraded }
  }

  var inFlightTransfers: [Transfer] {
    activeTransfers.filter { $0.state.isInFlight }
  }

  var activeIncomingTransfer: Transfer? {
    activeTransfers.first {
      $0.direction == .incoming && ($0.state == .transferring || $0.state == .verifying)
    }
  }

  var lastCompletedReceive: Transfer? {
    historyTransfers.first { $0.direction == .incoming && $0.state == .completed }
  }

  var inFlightOutgoingCount: Int {
    activeTransfers.filter { $0.direction == .outgoing && $0.state.isInFlight }.count
  }

  func latestOutgoingTransfer(for peerDeviceId: String) -> Transfer? {
    if let active = activeTransfers.first(where: {
      $0.direction == .outgoing && $0.peerDeviceId == peerDeviceId && $0.state.isInFlight
    }) {
      return active
    }
    return nil
  }

  var currentRoute: DesktopRoute? {
    routeStack.last
  }

  var latestTransferRecord: Transfer? {
    activeTransfers.first ?? historyTransfers.first
  }

  var totalTransferCount: Int {
    activeTransfers.count + historyTransfers.count
  }

  var isHostingRuntime: Bool {
    (runtimeInfo?.ownerKind == .desktop) || (startInfo?.ownerKind == "desktop")
  }

  var runtimeModeSummary: String {
    if let info = runtimeInfo {
      let role = info.ownerKind.displayName
      if info.attachedClients > 1 {
        return LocaleKeys.runtime.clientsCount.tr(role, info.attachedClients)
      }
      return role
    }
    if let start = startInfo {
      let kind =
        RuntimeOwnerKind(rawValue: start.ownerKind)?.displayName
        ?? LocaleKeys.runtime.localService.tr()
      return start.mode == "hosted" ? kind : LocaleKeys.runtime.attachedTo.tr(kind)
    }
    return LocaleKeys.runtime.connecting.tr()
  }

  var trayIconName: String {
    if keyMismatchAlert != nil || hasDegradedEnabledAdapter {
      return "exclamationmark.circle.fill"
    }
    if !inFlightTransfers.isEmpty {
      return "arrow.up.arrow.down.circle.fill"
    }
    if settings?.discoverable == false || settings?.autoAcceptPolicy == .neverReceive {
      return "slash.circle"
    }
    return "arrow.up.arrow.down.circle"
  }

  var requiresQuitConfirmation: Bool {
    guard isHostingRuntime else { return false }
    let attached = runtimeInfo?.attachedClients ?? startInfo?.attachedClients ?? 1
    let hasActiveTransfers = activeTransfers.contains { !$0.state.isTerminal }
    let hasActiveWeb = activeWebSessions.contains { !$0.state.isTerminal }
    return attached > 1 || hasActiveTransfers || hasActiveWeb
  }

  // MARK: - Lifecycle

  func start() async {
    guard client == nil else { return }
    await connectRuntime(isTakeover: false)
  }

  func reconnect() async {
    await teardownClient(shutdownHandle: false)
    await connectRuntime(isTakeover: false)
  }

  private func connectRuntime(isTakeover: Bool) async {
    phase = isTakeover ? .reconnecting : .starting
    let defaultDir = DesktopPlatformServices.defaultReceiveDirectory()
    do {
      let newClient = try await RuntimeClient.startDesktop(defaultReceiveDir: defaultDir)
      self.client = newClient
      let info = newClient.startInfo()
      self.startInfo = info
      self.phase = .connected

      // Subscribe before launching event reader so initial runtime.snapshot arrives cleanly.
      let sub = try await newClient.subscribeEvents(epoch: lastEpoch, lastSeq: lastSeq)
      self.lastEpoch = sub.epoch

      try? await newClient.startDiscovery()
      startEventLoop(client: newClient)
      await refreshAuxiliaryState()
    } catch {
      let friendly = RuntimeErrorMapper.map(error)
      phase = .failed(friendly)
      presentNotice(.error, friendly)
    }
  }

  private func startEventLoop(client: RuntimeClient) {
    eventLoopTask?.cancel()
    eventLoopTask = Task { [weak self] in
      while !Task.isCancelled {
        do {
          guard let rawEvent = try await client.nextEvent() else {
            await self?.handleEventStreamEnded()
            return
          }
          await self?.handleRawEvent(rawEvent)
        } catch {
          if Task.isCancelled { return }
          await self?.handleEventStreamError(error)
          return
        }
      }
    }
  }

  private func handleEventStreamEnded() async {
    guard !isShuttingDownApp else { return }
    let wasCliEphemeral = startInfo?.ownerKind == "cli_ephemeral"
    clearTransientPrompts()
    await teardownClient(shutdownHandle: false)

    if wasCliEphemeral {
      phase = .reconnecting
      try? await Task.sleep(nanoseconds: 200_000_000)
      await connectRuntime(isTakeover: true)
    } else {
      phase = .reconnecting
      presentNotice(
        .warning,
        RuntimeErrorMapper.mapCode("RUNTIME_OWNER_SHUTTING_DOWN")
      )
    }
  }

  private func handleEventStreamError(_ error: Error) async {
    guard !isShuttingDownApp else { return }
    let friendly = RuntimeErrorMapper.map(error)
    phase = .failed(friendly)
    presentNotice(.error, friendly)
  }

  private func teardownClient(shutdownHandle: Bool) async {
    eventLoopTask?.cancel()
    eventLoopTask = nil
    if let existing = client {
      self.client = nil
      if shutdownHandle {
        try? await existing.shutdown()
      }
    }
  }

  /// Refreshes runtime info before deciding whether macOS quit needs a confirmation dialog.
  func evaluateQuitConfirmation() async -> Bool {
    if let client, let info = try? await client.runtimeInfo() {
      self.runtimeInfo = info
    }
    return requiresQuitConfirmation
  }

  /// Cleanly detaches (if attached) or drains hosted runtime before terminating the app.
  func performCleanShutdown() async {
    isShuttingDownApp = true
    await teardownClient(shutdownHandle: true)
  }

  // MARK: - Event Processing

  private func handleRawEvent(_ rawJson: String) async {
    guard let data = rawJson.data(using: .utf8) else { return }
    guard let header = try? decoder.decode(RawEventEnvelope.self, from: data) else { return }

    lastEpoch = header.epoch
    lastSeq = header.seq

    switch header.event {
    case .runtimeSnapshot:
      if let env = try? decoder.decode(TypedEventEnvelope<RuntimeSnapshot>.self, from: data) {
        applySnapshot(env.payload)
        await refreshAuxiliaryState()
      }

    case .adapterStateChanged:
      if let env = try? decoder.decode(TypedEventEnvelope<ProtocolAdapterState>.self, from: data) {
        upsertAdapter(env.payload)
      }

    case .deviceDiscovered, .deviceUpdated:
      if let env = try? decoder.decode(TypedEventEnvelope<DeviceEnvelopePayload>.self, from: data) {
        upsertDevice(env.payload.device)
      }

    case .deviceLost:
      if let env = try? decoder.decode(TypedEventEnvelope<DeviceLostPayload>.self, from: data) {
        handleDeviceLost(env.payload.deviceId)
      }

    case .pairingRequested:
      if let env = try? decoder.decode(TypedEventEnvelope<PairingSessionInfo>.self, from: data) {
        activePairingSession = env.payload
        pairingError = nil
        pairingSuccessMessage = nil
        showPairingModal = true
      }

    case .pairingCompleted:
      if let env = try? decoder.decode(
        TypedEventEnvelope<PairingCompletedPayload>.self,
        from: data
      ) {
        if let record = env.payload.trustRecord {
          upsertTrustRecord(record)
        }
        activePairingSession = nil
        activePairingInvitation = nil
        pairingError = nil
        pairingSuccessMessage = LocaleKeys.notice.pairingTrusted.tr()
        await refreshDevicesAndTrust()
      }

    case .pairingFailed:
      if let env = try? decoder.decode(TypedEventEnvelope<PairingFailedPayload>.self, from: data) {
        activePairingSession = nil
        pairingError = RuntimeErrorMapper.mapCode(env.payload.errorCode)
      }

    case .trustKeyMismatch:
      if let env = try? decoder.decode(TypedEventEnvelope<KeyMismatchInfo>.self, from: data) {
        keyMismatchAlert = env.payload
      }

    case .transferOfferReceived:
      if let env = try? decoder.decode(TypedEventEnvelope<IncomingOffer>.self, from: data) {
        handleOfferReceived(env.payload)
      }

    case .transferStateChanged:
      if let env = try? decoder.decode(
        TypedEventEnvelope<TransferStateChangedPayload>.self,
        from: data
      ) {
        await handleTransferStateChanged(env.payload)
      }

    case .transferProgress:
      if let env = try? decoder.decode(TypedEventEnvelope<TransferProgressInfo>.self, from: data) {
        handleTransferProgress(env.payload)
      }

    case .transferCompleted:
      if let env = try? decoder.decode(
        TypedEventEnvelope<TransferCompletedPayload>.self,
        from: data
      ) {
        await handleTransferCompleted(env.payload)
      }

    case .webSessionUpdated:
      if let env = try? decoder.decode(
        TypedEventEnvelope<WebSessionUpdatedPayload>.self,
        from: data
      ) {
        handleWebSessionUpdated(env.payload)
      }

    case .runtimeWarning:
      if let env = try? decoder.decode(TypedEventEnvelope<RuntimeNoticePayload>.self, from: data) {
        let mapped = RuntimeErrorMapper.mapCode(env.payload.resolvedCode)
        presentNotice(.warning, mapped)
      }

    case .runtimeError:
      if let env = try? decoder.decode(TypedEventEnvelope<RuntimeNoticePayload>.self, from: data) {
        let code = env.payload.resolvedCode
        if code == "RUNTIME_OWNER_SHUTTING_DOWN" {
          await handleOwnerShuttingDownEvent()
        } else {
          let mapped = RuntimeErrorMapper.mapCode(code)
          presentNotice(.error, mapped)
        }
      }
    }
  }

  private func applySnapshot(_ snapshot: RuntimeSnapshot) {
    identity = snapshot.identity
    settings = snapshot.settings
    adapters = snapshot.adapters
    devices = snapshot.devices
    activeTransfers = snapshot.activeTransfers
    activeWebSessions = snapshot.activeWebSessions
    lastSeq = snapshot.snapshotSeq

    // Clear stale transient state on atomic snapshot replacement.
    transferProgress = [:]
    incomingOffers = []
    pendingWebPeers = [:]
    pinPromptContext = nil
    activePairingSession = nil

    // Restore any pending draft into the Drop Shelf.
    if let draft = snapshot.activeTransfers.first(where: { $0.state == .draft }) {
      Task { await loadDraftDetails(transferId: draft.transferId) }
    } else {
      activeDraft = nil
    }

    // Reconstruct waiting incoming offers from snapshot if any exist.
    let waitingIncoming = snapshot.activeTransfers.filter {
      $0.direction == .incoming && $0.state == .waitingAcceptance
    }
    for tr in waitingIncoming {
      let offer = IncomingOffer(
        transfer: tr,
        protocol: tr.`protocol` ?? .dazzdrop,
        peerDevice: devices.first(where: { $0.deviceId == tr.peerDeviceId }),
        channel: tr.channel ?? .lanDirect,
        autoAccepted: false,
        verificationCode: tr.verificationCode,
        expiresAt: tr.expiresAt
      )
      incomingOffers.append(offer)
    }
  }

  private func handleOwnerShuttingDownEvent() async {
    let wasCliEphemeral = startInfo?.ownerKind == "cli_ephemeral"
    clearTransientPrompts()
    if wasCliEphemeral {
      phase = .reconnecting
      await teardownClient(shutdownHandle: false)
      try? await Task.sleep(nanoseconds: 250_000_000)
      await connectRuntime(isTakeover: true)
    } else {
      presentNotice(.warning, RuntimeErrorMapper.mapCode("RUNTIME_OWNER_SHUTTING_DOWN"))
    }
  }

  private func clearTransientPrompts() {
    incomingOffers = []
    pinPromptContext = nil
    activePairingSession = nil
    activePairingInvitation = nil
    pendingWebPeers = [:]
  }

  private func upsertAdapter(_ updated: ProtocolAdapterState) {
    if let idx = adapters.firstIndex(where: { $0.`protocol` == updated.`protocol` }) {
      adapters[idx] = updated
    } else {
      adapters.append(updated)
    }
  }

  private func upsertDevice(_ updated: Device) {
    if let idx = devices.firstIndex(where: { $0.deviceId == updated.deviceId }) {
      devices[idx] = updated
    } else {
      devices.append(updated)
    }
    devices.sort { lhs, rhs in
      if lhs.isOnline != rhs.isOnline { return lhs.isOnline }
      return lhs.displayName.localizedCaseInsensitiveCompare(rhs.displayName) == .orderedAscending
    }
  }

  private func handleDeviceLost(_ deviceId: String) {
    if let trust = trustRecords.first(where: {
      $0.deviceId == deviceId && $0.trustLevel == .trusted
    }) {
      // Keep offline trusted dazzdrop devices visible in the offline trusted section.
      let offlineDevice = Device(
        deviceId: trust.deviceId,
        displayName: trust.displayNameSnapshot,
        deviceKind: trust.deviceKind,
        endpoints: [],
        preferredProtocol: .dazzdrop,
        supportedProtocols: [.dazzdrop],
        publicKey: trust.pinnedPublicKey,
        keyFingerprint: trust.keyFingerprint,
        trustLevel: trust.trustLevel,
        availableChannels: [],
        isOnline: false,
        keyMismatch: false,
        lastSeenAt: trust.updatedAt
      )
      upsertDevice(offlineDevice)
    } else {
      devices.removeAll { $0.deviceId == deviceId }
    }
  }

  private func upsertTrustRecord(_ record: TrustRecord) {
    if let idx = trustRecords.firstIndex(where: { $0.deviceId == record.deviceId }) {
      trustRecords[idx] = record
    } else {
      trustRecords.append(record)
    }
  }

  private func handleOfferReceived(_ offer: IncomingOffer) {
    if offer.autoAccepted {
      bannerNotice = BannerNotice(
        tone: .info,
        title: LocaleKeys.notice.autoAccept.title.tr(),
        message: LocaleKeys.notice.autoAccept.message.tr(offer.resolvedPeerName),
        action: .none
      )
    } else if !incomingOffers.contains(where: { $0.id == offer.id }) {
      incomingOffers.append(offer)
    }
    if let idx = activeTransfers.firstIndex(where: { $0.transferId == offer.transfer.transferId }) {
      activeTransfers[idx] = offer.transfer
    } else {
      activeTransfers.insert(offer.transfer, at: 0)
    }
    transferDetails[offer.transfer.transferId] = offer.transfer
  }

  private func handleTransferStateChanged(_ payload: TransferStateChangedPayload) async {
    if payload.state != .waitingAcceptance {
      incomingOffers.removeAll { $0.transfer.transferId == payload.transferId }
    }
    if payload.state.isTerminal {
      transferProgress.removeValue(forKey: payload.transferId)
      if activeDraft?.transferId == payload.transferId {
        activeDraft = nil
      }
    }

    if let full = try? await client?.getTransfer(transferId: payload.transferId) {
      transferDetails[full.transferId] = full
      if full.state == .draft {
        activeDraft = full
      }
      if full.state.isTerminal {
        activeTransfers.removeAll { $0.transferId == full.transferId }
        if let idx = historyTransfers.firstIndex(where: { $0.transferId == full.transferId }) {
          historyTransfers[idx] = full
        } else {
          historyTransfers.insert(full, at: 0)
        }
      } else {
        if let idx = activeTransfers.firstIndex(where: { $0.transferId == full.transferId }) {
          activeTransfers[idx] = full
        } else {
          activeTransfers.insert(full, at: 0)
        }
      }
    } else if let idx = activeTransfers.firstIndex(where: { $0.transferId == payload.transferId }) {
      activeTransfers[idx].state = payload.state
      if let code = payload.verificationCode {
        activeTransfers[idx].verificationCode = code
      }
      if let err = payload.errorCode {
        activeTransfers[idx].errorCode = err
      }
      if payload.state.isTerminal {
        let finished = activeTransfers.remove(at: idx)
        historyTransfers.insert(finished, at: 0)
      }
    }
  }

  private func handleTransferProgress(_ progress: TransferProgressInfo) {
    // Ignore stale progress frames once a transfer has already reached a terminal state.
    if historyTransfers.contains(where: { $0.transferId == progress.transferId }) {
      return
    }
    transferProgress[progress.transferId] = progress
    if let idx = activeTransfers.firstIndex(where: { $0.transferId == progress.transferId }) {
      activeTransfers[idx].transferredBytes = progress.transferredBytes
    }
  }

  private func handleTransferCompleted(_ payload: TransferCompletedPayload) async {
    transferProgress.removeValue(forKey: payload.transferId)
    incomingOffers.removeAll { $0.transfer.transferId == payload.transferId }
    if let full = try? await client?.getTransfer(transferId: payload.transferId) {
      transferDetails[full.transferId] = full
      activeTransfers.removeAll { $0.transferId == full.transferId }
      if let idx = historyTransfers.firstIndex(where: { $0.transferId == full.transferId }) {
        historyTransfers[idx] = full
      } else {
        historyTransfers.insert(full, at: 0)
      }
      let peer = full.peerDisplayName ?? LocaleKeys.common.peerDevice.tr()
      let dirLabel =
        full.direction == .incoming
        ? LocaleKeys.notice.transferDone.incoming.tr(peer)
        : LocaleKeys.notice.transferDone.outgoing.tr(peer)
      bannerNotice = BannerNotice(
        tone: .success,
        title: LocaleKeys.notice.transferDone.title.tr(),
        message: dirLabel,
        action: .none
      )
    }
  }

  private func handleWebSessionUpdated(_ payload: WebSessionUpdatedPayload) {
    if let session = payload.session {
      if let peer = payload.pendingPeer {
        pendingWebPeers[session.sessionId] = peer
      } else if session.state != .active {
        pendingWebPeers.removeValue(forKey: session.sessionId)
      }

      if session.state.isTerminal {
        activeWebSessions.removeAll { $0.sessionId == session.sessionId }
        pendingWebPeers.removeValue(forKey: session.sessionId)
        if let presetId = session.presetTransferId {
          Task { await loadDraftDetails(transferId: presetId) }
        }
      } else if let idx = activeWebSessions.firstIndex(where: { $0.sessionId == session.sessionId })
      {
        activeWebSessions[idx] = session
      } else {
        activeWebSessions.insert(session, at: 0)
      }
    }
  }

  // MARK: - Auxiliary Hydration

  func refreshAuxiliaryState() async {
    guard let client else { return }
    if let info = try? await client.runtimeInfo() {
      self.runtimeInfo = info
    }
    await refreshDevicesAndTrust()
    await refreshHistory(reset: true)
    if let sessions = try? await client.listWebSessions() {
      self.activeWebSessions = sessions.filter { !$0.state.isTerminal }
    }
  }

  func refreshDevicesAndTrust() async {
    guard let client else { return }
    if let fetchedDevices = try? await client.listDevices(includeOfflineTrusted: true) {
      self.devices = fetchedDevices
    }
    if let records = try? await client.listTrustRecords() {
      self.trustRecords = records
    }
  }

  func refreshHistory(reset: Bool = true) async {
    guard let client else { return }
    let terminalStates: [TransferState] = [.completed, .rejected, .cancelled, .failed, .expired]
    let cursor = reset ? nil : historyNextCursor
    if let page = try? await client.listTransfers(states: terminalStates, limit: 50, cursor: cursor)
    {
      if reset {
        historyTransfers = page.transfers
      } else {
        let existingIds = Set(historyTransfers.map(\.transferId))
        historyTransfers.append(
          contentsOf: page.transfers.filter { !existingIds.contains($0.transferId) })
      }
      historyNextCursor = page.nextCursor
    }
  }

  func loadTransferDetail(transferId: String) async {
    guard let client else { return }
    if let detail = try? await client.getTransfer(transferId: transferId) {
      transferDetails[transferId] = detail
    }
  }

  private func loadDraftDetails(transferId: String) async {
    guard let client else { return }
    if let detail = try? await client.getTransfer(transferId: transferId), detail.state == .draft {
      activeDraft = detail
    }
  }

  // MARK: - Capability Precheck

  func adapterState(for proto: ProtocolKind) -> ProtocolAdapterState? {
    adapters.first(where: { $0.`protocol` == proto })
  }

  func sendableProtocols(for device: Device) -> [ProtocolKind] {
    device.supportedProtocols.filter { proto in
      guard let adapter = adapterState(for: proto) else { return proto == .dazzdrop }
      return adapter.canSendNow
    }
  }

  func precheckCapability(
    itemKinds: [ItemKind],
    maxItemBytes: UInt64 = 0,
    proto: ProtocolKind,
    device: Device? = nil
  ) -> CapabilityPrecheckResult {
    guard !itemKinds.isEmpty else { return .ok }
    guard let adapter = adapterState(for: proto) else { return .ok }

    let alternatives: [ProtocolKind] = {
      let candidates = device?.supportedProtocols ?? ProtocolKind.allCases
      return candidates.filter { candidate in
        candidate != proto
          && (adapterState(for: candidate)?.canSendNow ?? false)
          && itemKinds.allSatisfy {
            adapterState(for: candidate)?.capabilities.supports(kind: $0) ?? false
          }
      }
    }()

    if !adapter.enabled || adapter.status == .disabled {
      return CapabilityPrecheckResult(
        isAllowed: false,
        reason: LocaleKeys.precheck.disabled.tr(proto.displayName),
        suggestedProtocols: alternatives
      )
    }
    if adapter.status == .unsupported {
      return CapabilityPrecheckResult(
        isAllowed: false,
        reason: LocaleKeys.precheck.unsupported.tr(proto.displayName),
        suggestedProtocols: alternatives
      )
    }
    if !adapter.directionSupport.canSend {
      return CapabilityPrecheckResult(
        isAllowed: false,
        reason: LocaleKeys.precheck.noSend.tr(proto.displayName),
        suggestedProtocols: alternatives
      )
    }

    for kind in itemKinds {
      if !adapter.capabilities.supports(kind: kind) {
        let hint =
          alternatives.isEmpty
          ? LocaleKeys.precheck.removeUnsupported.tr(kind.displayName)
          : LocaleKeys.precheck.tryAlternatives.tr(
            alternatives.map(\.displayName).joined(separator: " / "))
        return CapabilityPrecheckResult(
          isAllowed: false,
          reason: LocaleKeys.precheck.kindUnsupported.tr(proto.displayName, kind.displayName, hint),
          suggestedProtocols: alternatives
        )
      }
    }

    if let limit = adapter.capabilities.maxSingleItemBytes, maxItemBytes > limit {
      return CapabilityPrecheckResult(
        isAllowed: false,
        reason: LocaleKeys.precheck.sizeLimit.tr(proto.displayName, DazzDropFormatter.bytes(limit)),
        suggestedProtocols: alternatives
      )
    }

    return .ok
  }

  // MARK: - Identity, Settings & Adapters

  func updateDisplayName(_ newName: String) async {
    guard let client else { return }
    do {
      identity = try await client.updateDisplayName(newName)
      bannerNotice = BannerNotice(
        tone: .success,
        title: LocaleKeys.notice.renamed.title.tr(),
        message: LocaleKeys.notice.renamed.message.tr(),
        action: .none
      )
    } catch {
      handleControlError(error)
    }
  }

  func updateSettings(_ patch: SettingsUpdatePatch) async -> Bool {
    guard let client else { return false }
    do {
      settings = try await client.updateSettings(patch)
      if let refreshed = try? await client.listAdapters() {
        adapters = refreshed
      }
      return true
    } catch {
      handleControlError(error)
      return false
    }
  }

  func toggleDiscoverable(_ discoverable: Bool) async {
    var patch = SettingsUpdatePatch()
    patch.discoverable = discoverable
    _ = await updateSettings(patch)
  }

  func setAdapterEnabled(_ proto: ProtocolKind, enabled: Bool) async {
    guard let client else { return }
    do {
      let updated = try await client.setAdapterEnabled(proto, enabled: enabled)
      upsertAdapter(updated)
      if var current = settings,
        let idx = current.protocolConfigs.firstIndex(where: { $0.`protocol` == proto })
      {
        current.protocolConfigs[idx].enabled = updated.enabled
        settings = current
      }
    } catch {
      handleControlError(error)
    }
  }

  func configureProtocolPin(proto: ProtocolKind, requirePin: Bool, newPin: String?) async -> Bool {
    var patch = SettingsUpdatePatch()
    patch.protocolConfigs = [
      ProtocolConfigPatch(protocol: proto, enabled: nil, requirePin: requirePin, pin: newPin)
    ]
    return await updateSettings(patch)
  }

  func hasInFlightTransfers(for proto: ProtocolKind) -> Bool {
    inFlightTransfers.contains { $0.`protocol` == proto }
  }

  // MARK: - Discovery & Manual Probe

  func refreshDiscovery() async {
    guard let client else { return }
    isRefreshingDiscovery = true
    defer { isRefreshingDiscovery = false }
    do {
      try await client.refreshDiscovery()
      await refreshDevicesAndTrust()
    } catch {
      handleControlError(error)
    }
  }

  func probeEndpoint(host: String, port: UInt16) async -> Device? {
    guard let client else { return nil }
    do {
      let device = try await client.probeEndpoint(host: host, port: port)
      upsertDevice(device)
      selectedDeviceId = device.deviceId
      bannerNotice = BannerNotice(
        tone: .success,
        title: LocaleKeys.notice.discovered.title.tr(),
        message: LocaleKeys.notice.discovered.message.tr(device.displayName),
        action: .none
      )
      return device
    } catch {
      handleControlError(error)
      return nil
    }
  }

  // MARK: - Draft & Drop Shelf Actions

  func stageItemsInDraft(_ items: [DraftItemInput], targetProtocol: ProtocolKind? = nil) async {
    guard let client, !items.isEmpty else { return }
    do {
      if let existing = activeDraft, existing.state == .draft {
        activeDraft = try await client.updateDraft(
          transferId: existing.transferId,
          addItems: items,
          targetProtocol: targetProtocol.map { .set($0) } ?? .unchanged
        )
      } else {
        activeDraft = try await client.createDraft(items: items, targetProtocol: targetProtocol)
      }
      isDropShelfExpanded = true
    } catch {
      handleControlError(error)
    }
  }

  func removeDraftItem(itemId: String) async {
    guard let client, let draft = activeDraft else { return }
    do {
      let updated = try await client.updateDraft(
        transferId: draft.transferId,
        removeItemIds: [itemId]
      )
      if updated.itemCount == 0 {
        _ = try? await client.cancelTransfer(transferId: draft.transferId)
        activeDraft = nil
      } else {
        activeDraft = updated
      }
    } catch {
      handleControlError(error)
    }
  }

  func setDraftTargetProtocol(_ proto: ProtocolKind?) async {
    guard let client, let draft = activeDraft else { return }
    do {
      activeDraft = try await client.updateDraft(
        transferId: draft.transferId,
        targetProtocol: proto.map { .set($0) } ?? .clear
      )
    } catch {
      handleControlError(error)
    }
  }

  func clearDraft() async {
    guard let client, let draft = activeDraft else {
      activeDraft = nil
      return
    }
    do {
      _ = try await client.cancelTransfer(transferId: draft.transferId)
      activeDraft = nil
    } catch {
      handleControlError(error)
    }
  }

  func submitActiveDraft(
    toDevice device: Device,
    proto: ProtocolKind? = nil,
    verificationPin: String? = nil
  ) async -> Bool {
    guard let client, let draft = activeDraft else { return false }
    let chosenProto = proto ?? draft.targetProtocol ?? device.preferredProtocol
    let items = draft.items ?? []
    let check = precheckCapability(
      itemKinds: items.map(\.kind),
      maxItemBytes: items.map(\.sizeBytes).max() ?? 0,
      proto: chosenProto,
      device: device
    )
    if !check.isAllowed {
      bannerNotice = BannerNotice(
        tone: .warning,
        title: LocaleKeys.notice.unsupportedContent.title.tr(),
        message: check.reason ?? LocaleKeys.notice.unsupportedContent.fallback.tr(),
        action: .none
      )
      return false
    }

    do {
      let submitted = try await client.submitDraft(
        transferId: draft.transferId,
        target: TransferTargetParam(peerDeviceId: device.deviceId, webSessionId: nil),
        proto: chosenProto,
        verificationPin: verificationPin
      )
      activeDraft = nil
      transferDetails[submitted.transferId] = submitted
      pinPromptContext = nil
      return true
    } catch {
      if handlePinErrorIfNeeded(
        error,
        mode: .submitDraft(
          transferId: draft.transferId,
          targetDeviceId: device.deviceId,
          proto: chosenProto
        ),
        peerName: device.displayName
      ) {
        return false
      }
      handleControlError(error)
      return false
    }
  }

  func submitActiveDraft(toWebSession session: WebSession) async -> Bool {
    guard let client, let draft = activeDraft else { return false }
    do {
      if let tp = draft.targetProtocol, tp != .dazzdrop {
        activeDraft = try await client.updateDraft(
          transferId: draft.transferId,
          targetProtocol: .set(.dazzdrop)
        )
      }
      let submitted = try await client.submitDraft(
        transferId: draft.transferId,
        target: TransferTargetParam(peerDeviceId: nil, webSessionId: session.sessionId),
        proto: .dazzdrop
      )
      activeDraft = nil
      transferDetails[submitted.transferId] = submitted
      return true
    } catch {
      handleControlError(error)
      return false
    }
  }

  func shareActiveDraftToWeb() async {
    guard let client, let draft = activeDraft else { return }
    do {
      if let tp = draft.targetProtocol, tp != .dazzdrop {
        activeDraft = try await client.updateDraft(
          transferId: draft.transferId,
          targetProtocol: .set(.dazzdrop)
        )
      }
      let session = try await client.createWebSession(
        mode: .sendToWeb,
        presetTransferId: draft.transferId
      )
      activeWebSessions.insert(session, at: 0)
      focusedWebSessionId = session.sessionId
      showWebSessionModal = true
    } catch {
      handleControlError(error)
    }
  }

  // MARK: - Direct Send & Clipboard

  func sendItems(
    _ items: [DraftItemInput],
    toDevice device: Device,
    proto: ProtocolKind? = nil,
    verificationPin: String? = nil
  ) async -> Bool {
    guard let client, !items.isEmpty else { return false }
    let chosenProto = proto ?? device.preferredProtocol
    let check = precheckCapability(
      itemKinds: items.map(\.kind),
      maxItemBytes: items.compactMap(\.sizeBytes).max() ?? 0,
      proto: chosenProto,
      device: device
    )
    if !check.isAllowed {
      bannerNotice = BannerNotice(
        tone: .warning,
        title: LocaleKeys.notice.unsupportedContent.title.tr(),
        message: check.reason ?? LocaleKeys.notice.unsupportedContent.fallback.tr(),
        action: .none
      )
      return false
    }

    do {
      let submitted = try await client.createAndSend(
        target: TransferTargetParam(peerDeviceId: device.deviceId, webSessionId: nil),
        items: items,
        proto: chosenProto,
        verificationPin: verificationPin
      )
      transferDetails[submitted.transferId] = submitted
      pinPromptContext = nil
      return true
    } catch {
      if handlePinErrorIfNeeded(
        error,
        mode: .directSend(targetDeviceId: device.deviceId, proto: chosenProto, items: items),
        peerName: device.displayName
      ) {
        return false
      }
      handleControlError(error)
      return false
    }
  }

  /// Explicit one-shot clipboard send: reads system clipboard once only on user click.
  func triggerClipboardSnapshotSend(targetDevice: Device? = nil) async {
    switch DesktopPlatformServices.readClipboardSnapshotOnce() {
    case .empty:
      bannerNotice = BannerNotice(
        tone: .info,
        title: LocaleKeys.notice.clipboardEmpty.title.tr(),
        message: LocaleKeys.notice.clipboardEmpty.send.tr(),
        action: .none
      )
    case .items(let items):
      if let device = targetDevice,
        sendableProtocols(for: device).count <= 1,
        precheckCapability(
          itemKinds: items.map(\.kind),
          proto: device.preferredProtocol,
          device: device
        ).isAllowed
      {
        _ = await sendItems(items, toDevice: device, proto: device.preferredProtocol)
      } else {
        await stageItemsInDraft(items)
      }
    }
  }

  // MARK: - Incoming Offer Actions

  func acceptOffer(
    _ offer: IncomingOffer,
    receiveDirectory: String? = nil,
    conflictPolicy: ConflictPolicy? = nil,
    verificationCodeConfirmed: Bool = false
  ) async {
    guard let client else { return }
    do {
      let accepted = try await client.acceptTransfer(
        transferId: offer.transfer.transferId,
        receiveDirectory: receiveDirectory,
        conflictPolicy: conflictPolicy,
        verificationCodeConfirmed: offer.resolvedVerificationCode != nil
          ? verificationCodeConfirmed : nil
      )
      incomingOffers.removeAll { $0.id == offer.id }
      transferDetails[accepted.transferId] = accepted
    } catch {
      let mapped = RuntimeErrorMapper.map(error)
      if mapped.isSilentStale {
        // Single-winner concurrency with CLI: silently dismiss stale prompt without alarm.
        incomingOffers.removeAll { $0.id == offer.id }
        await refreshAuxiliaryState()
        return
      }
      handleControlError(error)
    }
  }

  func rejectOffer(_ offer: IncomingOffer) async {
    guard let client else { return }
    do {
      _ = try await client.rejectTransfer(transferId: offer.transfer.transferId)
      incomingOffers.removeAll { $0.id == offer.id }
    } catch {
      let mapped = RuntimeErrorMapper.map(error)
      if mapped.isSilentStale {
        incomingOffers.removeAll { $0.id == offer.id }
        await refreshAuxiliaryState()
        return
      }
      handleControlError(error)
    }
  }

  // MARK: - Transfer Management

  func cancelTransfer(transferId: String) async {
    guard let client else { return }
    do {
      _ = try await client.cancelTransfer(transferId: transferId)
    } catch {
      let mapped = RuntimeErrorMapper.map(error)
      if !mapped.isSilentStale {
        handleControlError(error)
      }
    }
  }

  func deleteHistoryTransfer(transferId: String) async {
    guard let client else { return }
    do {
      try await client.deleteTransferHistory(transferId: transferId)
      historyTransfers.removeAll { $0.transferId == transferId }
      transferDetails.removeValue(forKey: transferId)
      if selectedTransferId == transferId {
        selectedTransferId = nil
      }
    } catch {
      handleControlError(error)
    }
  }

  func clearHistory() async {
    guard let client else { return }
    do {
      try await client.clearTransferHistory()
      historyTransfers = []
      historyNextCursor = nil
      selectedTransferId = nil
      bannerNotice = BannerNotice(
        tone: .info,
        title: LocaleKeys.notice.historyCleared.title.tr(),
        message: LocaleKeys.notice.historyCleared.message.tr(),
        action: .none
      )
    } catch {
      handleControlError(error)
    }
  }

  func retryOutgoingTransfer(_ transfer: Transfer, overrideProtocol: ProtocolKind? = nil) async {
    guard transfer.direction == .outgoing else { return }
    let detail: Transfer
    if let cached = transferDetails[transfer.transferId], cached.items != nil {
      detail = cached
    } else if let fetched = try? await client?.getTransfer(transferId: transfer.transferId) {
      detail = fetched
    } else {
      detail = transfer
    }

    let draftInputs: [DraftItemInput] = (detail.items ?? []).compactMap { item in
      switch item.kind {
      case .file:
        guard let path = item.sourcePath else { return nil }
        return DraftItemInput.file(path: path, isClipboard: item.isClipboardSnapshot)
      case .directory:
        guard let path = item.sourcePath else { return nil }
        return DraftItemInput.directory(path: path, isClipboard: item.isClipboardSnapshot)
      case .text:
        guard let text = item.inlineText else { return nil }
        return DraftItemInput.text(text, name: item.name, isClipboard: item.isClipboardSnapshot)
      case .link:
        guard let text = item.inlineText else { return nil }
        return DraftItemInput.link(text, isClipboard: item.isClipboardSnapshot)
      }
    }

    guard !draftInputs.isEmpty else {
      bannerNotice = BannerNotice(
        tone: .warning,
        title: LocaleKeys.notice.retryFailed.title.tr(),
        message: LocaleKeys.notice.retryFailed.message.tr(),
        action: .none
      )
      return
    }

    if let peerId = transfer.peerDeviceId,
      let peer = devices.first(where: { $0.deviceId == peerId && $0.isOnline })
    {
      let chosenProto = overrideProtocol ?? transfer.`protocol` ?? peer.preferredProtocol
      _ = await sendItems(draftInputs, toDevice: peer, proto: chosenProto)
    } else {
      await stageItemsInDraft(draftInputs, targetProtocol: overrideProtocol)
      bannerNotice = BannerNotice(
        tone: .info,
        title: LocaleKeys.notice.loadedShelf.title.tr(),
        message: LocaleKeys.notice.loadedShelf.message.tr(),
        action: .none
      )
    }
  }

  // MARK: - Pairing & Trust (Strictly dazzdrop-only)

  func createPairingInvitation() async {
    guard let client else { return }
    pairingError = nil
    pairingSuccessMessage = nil
    do {
      activePairingInvitation = try await client.createPairingInvitation()
      showPairingModal = true
    } catch {
      pairingError = RuntimeErrorMapper.map(error)
    }
  }

  func joinPairing(codeOrPayload: String) async {
    guard let client else { return }
    pairingError = nil
    pairingSuccessMessage = nil
    let trimmed = codeOrPayload.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    do {
      let isQr = trimmed.contains("://") || trimmed.hasPrefix("{") || trimmed.count > 16
      activePairingSession = try await client.joinPairing(
        qrPayload: isQr ? trimmed : nil,
        pairingCode: isQr ? nil : trimmed
      )
      showPairingModal = true
    } catch {
      pairingError = RuntimeErrorMapper.map(error)
    }
  }

  func joinPairing(peerDevice: Device) async {
    guard let client, peerDevice.supportsDazzDrop else { return }
    pairingError = nil
    pairingSuccessMessage = nil
    do {
      activePairingSession = try await client.joinPairing(peerDeviceId: peerDevice.deviceId)
      showPairingModal = true
    } catch {
      handleControlError(error)
    }
  }

  func confirmPairing() async {
    guard let client, let session = activePairingSession else { return }
    do {
      let fp = session.resolvedFingerprint.isEmpty ? nil : session.resolvedFingerprint
      try await client.confirmPairing(pairingId: session.pairingId, expectedKeyFingerprint: fp)
      pairingSuccessMessage = LocaleKeys.notice.pairingWaitingPeer.tr()
    } catch {
      pairingError = RuntimeErrorMapper.map(error)
    }
  }

  func rejectPairing() async {
    guard let client, let session = activePairingSession else {
      activePairingSession = nil
      return
    }
    try? await client.rejectPairing(pairingId: session.pairingId)
    activePairingSession = nil
  }

  func setTrustLevel(device: Device, level: TrustLevel) async {
    guard let client, device.supportsDazzDrop, device.deviceKind != .webGuest else { return }
    do {
      let updated = try await client.setTrustLevel(
        deviceId: device.deviceId,
        trustLevel: level,
        displayNameSnapshot: device.displayName,
        deviceKind: device.deviceKind
      )
      upsertTrustRecord(updated)
      await refreshDevicesAndTrust()
    } catch {
      handleControlError(error)
    }
  }

  func removeTrust(deviceId: String) async {
    guard let client else { return }
    do {
      try await client.removeTrustRecord(deviceId: deviceId)
      trustRecords.removeAll { $0.deviceId == deviceId }
      await refreshDevicesAndTrust()
    } catch {
      handleControlError(error)
    }
  }

  func resetKeyPinningAndTrust(_ mismatch: KeyMismatchInfo) async {
    guard let client, let observedPublicKey = mismatch.observedPublicKey,
      !observedPublicKey.isEmpty
    else {
      bannerNotice = BannerNotice(
        tone: .warning,
        title: LocaleKeys.notice.rebindMissingKey.title.tr(),
        message: LocaleKeys.notice.rebindMissingKey.message.tr(),
        action: .none
      )
      keyMismatchAlert = nil
      return
    }
    do {
      let updated = try await client.setTrustLevel(
        deviceId: mismatch.deviceId,
        trustLevel: .trusted,
        resetKeyPinning: true,
        expectedPublicKey: observedPublicKey
      )
      upsertTrustRecord(updated)
      keyMismatchAlert = nil
      await refreshDevicesAndTrust()
      bannerNotice = BannerNotice(
        tone: .success,
        title: LocaleKeys.notice.rebound.title.tr(),
        message: LocaleKeys.notice.rebound.message.tr(mismatch.displayName ?? mismatch.deviceId),
        action: .none
      )
    } catch {
      handleControlError(error)
    }
  }

  // MARK: - Web Sessions (Strictly dazzdrop-only)

  func createWebSession(mode: WebSessionMode, maxTransfers: UInt32? = nil) async {
    guard let client else { return }
    do {
      let session = try await client.createWebSession(mode: mode, maxTransfers: maxTransfers)
      activeWebSessions.insert(session, at: 0)
      focusedWebSessionId = session.sessionId
      showWebSessionModal = true
    } catch {
      handleControlError(error)
    }
  }

  func approveWebPeer(sessionId: String, pendingPeerId: String) async {
    guard let client else { return }
    do {
      let updated = try await client.approveWebPeer(
        sessionId: sessionId,
        pendingPeerId: pendingPeerId
      )
      pendingWebPeers.removeValue(forKey: sessionId)
      if let idx = activeWebSessions.firstIndex(where: { $0.sessionId == updated.sessionId }) {
        activeWebSessions[idx] = updated
      }
    } catch {
      handleControlError(error)
    }
  }

  func rejectWebPeer(sessionId: String, pendingPeerId: String) async {
    guard let client else { return }
    do {
      try await client.rejectWebPeer(sessionId: sessionId, pendingPeerId: pendingPeerId)
      pendingWebPeers.removeValue(forKey: sessionId)
    } catch {
      handleControlError(error)
    }
  }

  func closeWebSession(sessionId: String) async {
    guard let client else { return }
    do {
      try await client.closeWebSession(sessionId: sessionId)
      activeWebSessions.removeAll { $0.sessionId == sessionId }
      pendingWebPeers.removeValue(forKey: sessionId)
    } catch {
      handleControlError(error)
    }
  }

  // MARK: - Navigation Helpers & Error Handling

  func selectTab(_ tab: DesktopTab) {
    selectedTab = tab
    routeStack.removeAll()
  }

  func pushRoute(_ route: DesktopRoute) {
    if routeStack.last == route { return }
    routeStack.append(route)
  }

  func popRoute() {
    guard !routeStack.isEmpty else { return }
    let removed = routeStack.removeLast()
    if case .deviceDetail = removed {
      selectedDeviceId = nil
    } else if case .transferDetail = removed {
      selectedTransferId = nil
    }
  }

  func popToRoot() {
    routeStack.removeAll()
    selectedDeviceId = nil
    selectedTransferId = nil
  }

  func openDeviceDetail(_ device: Device) {
    selectedDeviceId = device.deviceId
    pushRoute(.deviceDetail(device.deviceId))
  }

  func openTransferDetail(_ transfer: Transfer) {
    selectedTransferId = transfer.transferId
    pushRoute(.transferDetail(transfer.transferId))
    Task { await loadTransferDetail(transferId: transfer.transferId) }
  }

  func navigateToSettings(section: String? = nil) {
    settingsFocusSection = section
    pushRoute(.settings)
  }

  func performRecoveryAction(_ action: ErrorRecoveryAction) {
    bannerNotice = nil
    switch action {
    case .none, .retry:
      break
    case .openSettingsProtocols:
      navigateToSettings(section: "protocols")
    case .openSettingsNetwork:
      navigateToSettings(section: "network")
    case .openSettingsReceive:
      navigateToSettings(section: "receive")
    case .openSystemSettings:
      DesktopPlatformServices.openSystemSettings()
    case .reconnectRuntime:
      Task { await reconnect() }
    }
  }

  private func handlePinErrorIfNeeded(
    _ error: Error,
    mode: PinPromptContext.Mode,
    peerName: String
  ) -> Bool {
    guard let ffiError = error as? RuntimeFfiError,
      case .Control(let code, _, _, _) = ffiError,
      code == "ADAPTER_PIN_REQUIRED" || code == "ADAPTER_PIN_INVALID"
    else {
      return false
    }
    let hint =
      code == "ADAPTER_PIN_INVALID"
      ? LocaleKeys.pin.invalidHint.tr()
      : nil
    pinPromptContext = PinPromptContext(mode: mode, peerDisplayName: peerName, errorHint: hint)
    return true
  }

  private func handleControlError(_ error: Error) {
    if let ffiError = error as? RuntimeFfiError,
      case .Control(let code, _, _, let detailsJson) = ffiError,
      code == "TRUST_KEY_MISMATCH",
      let detailsData = detailsJson?.data(using: .utf8),
      let mismatch = try? decoder.decode(KeyMismatchInfo.self, from: detailsData)
    {
      keyMismatchAlert = mismatch
      return
    }
    let mapped = RuntimeErrorMapper.map(error)
    if mapped.isSilentStale { return }
    presentNotice(.error, mapped)
  }

  private func presentNotice(_ tone: BannerNotice.Tone, _ friendly: UserFriendlyError) {
    let body =
      [friendly.message, friendly.recoveryHint].compactMap { $0 }.joined(separator: " ")
    bannerNotice = BannerNotice(
      tone: tone,
      title: friendly.title,
      message: body,
      action: friendly.action
    )
  }
}
