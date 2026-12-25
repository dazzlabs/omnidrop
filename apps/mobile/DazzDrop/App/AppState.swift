import Foundation
import SwiftUI

private struct PersistedMobilePreferences: Codable {
  var themeFamily: ThemeFamily
  var themeMode: ThemeMode
  var appLocale: String?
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
  // MARK: - Feature Controllers

  public let receiveController = ReceiveTransferController()
  public let sendController = SendTransferController()

  // MARK: - Primary Navigation

  @Published public var tab: MobileTab = .receive

  // MARK: - Appearance

  @Published public var themeFamily: ThemeFamily = .bright {
    didSet { persist() }
  }
  @Published public var themeMode: ThemeMode = .system {
    didSet { persist() }
  }
  @Published public var appLocale: String = AppLocale.shared.languageCode {
    didSet {
      let normalized = AppLocale.normalize(appLocale)
      if normalized != appLocale {
        appLocale = normalized
        return
      }
      AppLocale.shared.setLocale(normalized)
      persist()
    }
  }

  // MARK: - Local Identity & Visibility

  @Published public var deviceDisplayName: String = SampleData.defaultDeviceName {
    didSet {
      persist()
      guard !isHydrating, isUsingRuntime, oldValue != deviceDisplayName else { return }
      let nextName = deviceDisplayName
      Task { await syncDisplayNameToRuntime(nextName) }
    }
  }
  @Published public var localFingerprint: String = SampleData.localFingerprint
  @Published public var localDeviceId: String?
  @Published public var receiveDirectory: String = PlatformPaths.resolveDefaultReceiveDirectory()

  /// Persistent background discoverability (`Who can share with you -> Visible to nearby devices`).
  @Published public var discoverable: Bool = false {
    didSet {
      persist()
      guard !isHydrating, isUsingRuntime else { return }
      Task { await syncEffectiveDiscoverability() }
    }
  }
  @Published public var visibilityScope: VisibilityScope = .everyoneTenMinutes {
    didSet { persist() }
  }

  /// Temporary 10-minute countdown anchor active while the user stays on the Receive tab.
  @Published public var temporaryVisibilityExpiresAt: Date = Date().addingTimeInterval(
    ReceiveVisibilityRules.temporaryVisibilityDuration
  )

  // MARK: - Receive & Protocol Settings

  @Published public var autoAcceptPolicy: AutoAcceptPolicy = .alwaysAsk {
    didSet {
      persist()
      guard !isHydrating, isUsingRuntime, oldValue != autoAcceptPolicy else { return }
      let policy = autoAcceptPolicy
      let effectiveDiscoverable = isEffectivelyVisible
      Task {
        var params = SettingsUpdateParams()
        params.autoAcceptPolicy = policy
        params.discoverable = effectiveDiscoverable
        await pushSettingsUpdate(params)
      }
    }
  }
  @Published public var conflictPolicy: ConflictPolicy = .autoRename {
    didSet {
      persist()
      guard !isHydrating, isUsingRuntime, oldValue != conflictPolicy else { return }
      let policy = conflictPolicy
      Task {
        var params = SettingsUpdateParams()
        params.conflictPolicy = policy
        await pushSettingsUpdate(params)
      }
    }
  }
  @Published public var allowEncryptedRelay: Bool = true {
    didSet {
      persist()
      guard !isHydrating, isUsingRuntime, oldValue != allowEncryptedRelay else { return }
      let allowed = allowEncryptedRelay
      Task {
        var params = SettingsUpdateParams()
        params.allowEncryptedRelay = allowed
        await pushSettingsUpdate(params)
      }
    }
  }
  @Published public var allowWebSessions: Bool = true {
    didSet {
      persist()
      guard !isHydrating, isUsingRuntime, oldValue != allowWebSessions else { return }
      let allowed = allowWebSessions
      Task {
        var params = SettingsUpdateParams()
        params.allowWebSessions = allowed
        await pushSettingsUpdate(params)
      }
    }
  }
  @Published public var relayEndpoint: String = SampleData.defaultRelayHost
  @Published public var interopBannerDismissed: Bool = false {
    didSet { persist() }
  }

  // MARK: - Domain Collections

  @Published public var adapters: [MockAdapterState]
  @Published public var nearbyDevices: [MockNearbyDevice]
  @Published public var trustRecords: [MockTrustRecord]
  @Published public var transferHistory: [MockTransferRecord]

  // MARK: - High-Priority Modals & Utility Sessions

  @Published public var activeKeyMismatch: MockKeyMismatchAlert?
  @Published public var activePairingInvitation: PairingInvitationResult?
  @Published public var activePairingChallenge: MockPairingChallenge?
  @Published public var showingPairingSheet: Bool = false
  @Published public var activeWebSession: MockWebSession?
  @Published public var showingWebSessionSheet: Bool = false

  // MARK: - Runtime Lifecycle & Toast Feedback

  @Published public var runtimeReady: Bool = false
  @Published public var isUsingRuntime: Bool = false
  @Published public var lanListenPort: UInt16?
  @Published public var runtimeError: String?
  @Published public var toast: MobileToastMessage?

  private let storageURL: URL?
  private let shouldUseRuntime: Bool
  private let dataDirectoryOverride: String?
  private let receiveDirectoryOverride: String?

  private var runtimeClient: MobileRuntimeClient?
  private var eventLoopTask: Task<Void, Never>?
  private var lastEpoch: String?
  private var lastSeq: UInt64?
  private var latestSettingsDTO: ReceiveSettingsDTO?
  private var latestDeviceDTOs: [String: DeviceDTO] = [:]
  private var outgoingTransferIdByPeer: [String: String] = [:]
  private var peerIdByOutgoingTransferId: [String: String] = [:]
  private var activeIncomingTransferId: String?

  private var isHydrating = false
  private var toastTask: Task<Void, Never>?

  public init(
    storageURL: URL? = AppState.defaultStorageURL(),
    useRuntime: Bool = false,
    dataDirectory: String? = nil,
    receiveDirectory: String? = nil
  ) {
    self.storageURL = storageURL
    self.shouldUseRuntime = useRuntime
    self.dataDirectoryOverride = dataDirectory
    self.receiveDirectoryOverride = receiveDirectory
    if useRuntime {
      self.adapters = []
      self.nearbyDevices = []
      self.trustRecords = []
      self.transferHistory = []
    } else {
      self.adapters = SampleData.initialAdapters()
      self.nearbyDevices = SampleData.initialNearbyDevices()
      self.trustRecords = SampleData.initialTrustRecords()
      self.transferHistory = SampleData.initialTransfers()
    }
    if let receiveDirectory {
      self.receiveDirectory = receiveDirectory
    }
    loadPersistedPreferences()
  }

  public static func live() -> AppState {
    AppState(storageURL: defaultStorageURL(), useRuntime: true)
  }

  deinit {
    toastTask?.cancel()
    eventLoopTask?.cancel()
  }

  public nonisolated static func defaultStorageURL() -> URL? {
    let base =
      FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
      ?? URL(fileURLWithPath: NSTemporaryDirectory())
    let dir = base.appendingPathComponent("io.dazzlabs.dazzdrop", isDirectory: true)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir.appendingPathComponent("mobile_ui_state.json")
  }

  // MARK: - Runtime Bootstrap & Shutdown

  public func bootstrap() async {
    guard shouldUseRuntime, runtimeClient == nil else {
      runtimeReady = true
      return
    }
    let dataDir = dataDirectoryOverride ?? PlatformPaths.resolveDataDirectory()
    let recvDir = receiveDirectoryOverride ?? PlatformPaths.resolveDefaultReceiveDirectory()
    receiveDirectory = recvDir

    do {
      let client = try await MobileRuntimeClient.startMobile(
        dataDir: dataDir,
        defaultReceiveDir: recvDir
      )
      runtimeClient = client
      let info = client.startInfo()
      lanListenPort = info.lanListenPort
      isUsingRuntime = true
      runtimeError = nil

      let sub: EventsSubscribeResult = try await client.call(
        method: "events.subscribe",
        params: EventsSubscribeParams(epoch: lastEpoch, lastSeq: lastSeq)
      )
      lastEpoch = sub.epoch

      // Hydrate synchronously via Control APIs so UI and tests have deterministic state right after bootstrap().
      await hydrateInitialState(using: client)

      // Start live event reader loop for discovery, offers, progress, pairing, and web sessions.
      startEventLoop(client: client)

      // Start background discovery across enabled adapters and sync Receive-tab visibility.
      _ = try? await client.callRaw(method: "discovery.start")
      await syncEffectiveDiscoverability()
    } catch {
      runtimeError = MobileErrorMapper.map(error).message
    }
    runtimeReady = true
  }

  public func shutdown() async {
    eventLoopTask?.cancel()
    eventLoopTask = nil
    if let client = runtimeClient {
      runtimeClient = nil
      isUsingRuntime = false
      lanListenPort = nil
      try? await client.shutdown()
    }
  }

  private func hydrateInitialState(using client: MobileRuntimeClient) async {
    if let identity: LocalIdentityDTO = try? await client.call(method: "identity.get") {
      applyIdentity(identity)
    }
    if let settings: ReceiveSettingsDTO = try? await client.call(method: "settings.get") {
      applySettings(settings)
    }
    if let adapterDTOs: [ProtocolAdapterStateDTO] = try? await client.call(method: "adapter.list") {
      applyAdapters(adapterDTOs)
    }
    await refreshDevicesTrustAndHistory(using: client)
    if let sessions: [WebSessionDTO] = try? await client.call(method: "web_session.list") {
      if let live = sessions.first(where: { $0.state.isLive }) {
        activeWebSession = MobileRuntimeMapper.mapWebSession(live)
      }
    }
  }

  private func startEventLoop(client: MobileRuntimeClient) {
    eventLoopTask?.cancel()
    eventLoopTask = Task { [weak self] in
      while !Task.isCancelled {
        do {
          guard let envelope = try await client.nextEvent() else {
            return
          }
          await self?.handleRuntimeEvent(envelope)
        } catch {
          if Task.isCancelled { return }
          return
        }
      }
    }
  }

  // MARK: - Forwarding Facade (Receive & Send Stores)

  public var stagedItems: [MockShareItem] {
    get { sendController.stagedItems }
    set { sendController.stagedItems = newValue }
  }

  public var outgoingTransfersByPeer: [String: MockTransferRecord] {
    get { sendController.outgoingTransfersByPeer }
    set { sendController.outgoingTransfersByPeer = newValue }
  }

  public var isScanningNearby: Bool {
    sendController.isScanningNearby
  }

  public var pendingPinRetry: MockPinRetryContext? {
    get { sendController.pendingPinRetry }
    set { sendController.pendingPinRetry = newValue }
  }

  public var activeIncomingTransfer: MockTransferRecord? {
    get { receiveController.activeIncomingTransfer }
    set { receiveController.activeIncomingTransfer = newValue }
  }

  public var lastCompletedReceive: MockTransferRecord? {
    get { receiveController.lastCompletedReceive }
    set { receiveController.lastCompletedReceive = newValue }
  }

  public var pendingIncomingOffer: MockIncomingOffer? {
    get { receiveController.pendingIncomingOffer }
    set { receiveController.pendingIncomingOffer = newValue }
  }

  public var presentedIncomingOfferSheet: MockIncomingOffer? {
    get { receiveController.presentedIncomingOfferSheet }
    set { receiveController.presentedIncomingOfferSheet = newValue }
  }

  // MARK: - Derived State

  public var isTemporarilyVisibleOnReceive: Bool {
    ReceiveVisibilityRules.isTemporarilyVisible(
      tab: tab,
      discoverable: discoverable,
      autoAcceptPolicy: autoAcceptPolicy
    )
  }

  public var isEffectivelyVisible: Bool {
    ReceiveVisibilityRules.isEffectivelyVisible(
      tab: tab,
      discoverable: discoverable,
      autoAcceptPolicy: autoAcceptPolicy
    )
  }

  public var receiveCardVisibilityText: String {
    ReceiveVisibilityRules.receiveCardSummary(
      tab: tab,
      discoverable: discoverable,
      scope: visibilityScope,
      autoAcceptPolicy: autoAcceptPolicy
    )
  }

  public var persistentVisibilitySummary: String {
    ReceiveVisibilityRules.persistentSummary(
      discoverable: discoverable,
      scope: visibilityScope,
      autoAcceptPolicy: autoAcceptPolicy
    )
  }

  public var enabledProtocolKinds: Set<ProtocolKind> {
    Set(
      adapters.filter { $0.enabled && $0.status != .disabled && $0.status != .unsupported }.map(
        \.protocolKind))
  }

  public var visibleNearbyDevices: [MockNearbyDevice] {
    let enabled = enabledProtocolKinds
    return nearbyDevices.filter { device in
      device.supportedProtocols.contains(where: { enabled.contains($0) })
    }
  }

  public var stagedTotalBytes: UInt64 {
    sendController.stagedTotalBytes
  }

  public var stagedSummaryText: String {
    sendController.stagedSummaryText
  }

  public var recentReceivedCount: Int {
    transferHistory.filter { $0.direction == .incoming && $0.state == .completed }.count
  }

  public var latestReceivedRecord: MockTransferRecord? {
    transferHistory.first(where: { $0.direction == .incoming && $0.state == .completed })
  }

  public var groupedHistory: [MockHistoryGroup] {
    HistoryGrouping.group(transferHistory)
  }

  public var activeInFlightCount: Int {
    sendController.inFlightCount + (receiveController.hasInFlightTransfer ? 1 : 0)
  }

  public var deviceMonogram: String {
    let trimmed = deviceDisplayName.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return "D" }
    return String(trimmed.prefix(2))
  }

  public func adapter(for kind: ProtocolKind) -> MockAdapterState? {
    adapters.first(where: { $0.protocolKind == kind })
  }

  // MARK: - Tab Switching & Visibility Lifecycle

  public func selectTab(_ next: MobileTab) {
    guard next != tab else { return }
    let previous = tab
    tab = next

    if next == .receive {
      temporaryVisibilityExpiresAt = Date().addingTimeInterval(
        ReceiveVisibilityRules.temporaryVisibilityDuration
      )
    } else if previous == .receive && next == .send {
      if !discoverable && autoAcceptPolicy != .neverReceive {
        showToast(LocaleKeys.toast.visibilityHidden.tr(), icon: .eyeOff)
      }
      triggerNearbyRefresh()
    }

    if isUsingRuntime {
      Task { await syncEffectiveDiscoverability() }
    }
  }

  public func triggerNearbyRefresh() {
    sendController.triggerNearbyRefresh()
    guard let client = runtimeClient else { return }
    Task {
      _ = try? await client.callRaw(method: "discovery.refresh")
      await refreshDevices(using: client)
    }
  }

  /// Directly probes a DazzDrop LAN endpoint (`host:port`) when discovery broadcasts are unavailable.
  @discardableResult
  public func probeEndpoint(host: String, port: UInt16) async -> MockNearbyDevice? {
    guard let client = runtimeClient else { return nil }
    do {
      let dto: DeviceDTO = try await client.call(
        method: "discovery.probe_endpoint",
        params: ProbeEndpointParams(host: host, port: port, endpoint: nil, expectedDeviceId: nil)
      )
      upsertDeviceDTO(dto)
      return nearbyDevices.first(where: { $0.id == dto.deviceId })
    } catch {
      handleRuntimeError(error)
      return nil
    }
  }

  // MARK: - Staging Content & Outgoing Transfers

  public func toggleStagedItem(_ item: MockShareItem) {
    sendController.toggleStagedItem(item)
  }

  public func addStagedItem(_ item: MockShareItem) {
    sendController.addStagedItem(item)
  }

  public func addStagedFileURL(_ url: URL) {
    if let item = MobileRuntimeMapper.shareItem(fromFileURL: url) {
      sendController.addStagedItem(item)
    }
  }

  public func removeStagedItem(id: String) {
    sendController.removeStagedItem(id: id)
  }

  public func clearStagedItems() {
    sendController.clearStagedItems()
  }

  public func addTextOrLinkItem(rawText: String, isClipboard: Bool = false) {
    sendController.addTextOrLinkItem(rawText: rawText, isClipboard: isClipboard) {
      [weak self] text, icon, isError in
      self?.showToast(text, icon: icon, isError: isError)
    }
  }

  public func precheckSend(
    items: [MockShareItem],
    to peer: MockNearbyDevice,
    via protocolKind: ProtocolKind
  ) -> SendPrecheckOutcome {
    SendPrecheckRules.evaluate(
      items: items,
      to: peer,
      via: protocolKind,
      adapters: adapters,
      allowEncryptedRelay: allowEncryptedRelay
    )
  }

  public func startMockSend(
    to peer: MockNearbyDevice,
    protocolKind: ProtocolKind? = nil,
    verificationPin: String? = nil
  ) {
    if runtimeClient != nil {
      Task {
        _ = await sendToPeer(peer, protocolKind: protocolKind, verificationPin: verificationPin)
      }
      return
    }

    sendController.startTransfer(
      to: peer,
      protocolKind: protocolKind,
      verificationPin: verificationPin,
      adapters: adapters,
      allowEncryptedRelay: allowEncryptedRelay,
      onKeyMismatch: { [weak self] alert in
        self?.activeKeyMismatch = alert
      },
      onHistoryAppend: { [weak self] record in
        self?.transferHistory.insert(record, at: 0)
      },
      onKeepAwakeSync: { [weak self] in
        self?.syncKeepAwake()
      },
      onToast: { [weak self] text, icon, isError in
        self?.showToast(text, icon: icon, isError: isError)
      }
    )
  }

  @discardableResult
  public func sendToPeer(
    _ peer: MockNearbyDevice,
    protocolKind: ProtocolKind? = nil,
    verificationPin: String? = nil
  ) async -> Bool {
    guard let client = runtimeClient else {
      startMockSend(to: peer, protocolKind: protocolKind, verificationPin: verificationPin)
      return true
    }

    let chosenProtocol = protocolKind ?? peer.preferredProtocol
    let itemsToSend = sendController.stagedItems
    let precheck = precheckSend(items: itemsToSend, to: peer, via: chosenProtocol)
    guard precheck.isAllowed else {
      showToast(
        precheck.reason ?? LocaleKeys.toast.sendFailed.tr(), icon: .warningFilled, isError: true)
      return false
    }

    let draftInputs = itemsToSend.compactMap(MobileRuntimeMapper.mapShareItemToDraftInput)
    guard !draftInputs.isEmpty else {
      showToast(LocaleKeys.toast.pickFilesFirst.tr(), icon: .paperclip, isError: true)
      return false
    }

    let params = TransferCreateAndSendParams(
      target: TransferTargetInput(peerDeviceId: peer.id, webSessionId: nil),
      items: draftInputs,
      protocolKind: chosenProtocol,
      preferredChannel: nil,
      verificationPin: verificationPin,
      detachOnDisconnect: false
    )

    do {
      let transfer: TransferDTO = try await client.call(
        method: "transfer.create_and_send",
        params: params
      )
      sendController.pendingPinRetry = nil
      outgoingTransferIdByPeer[peer.id] = transfer.transferId
      peerIdByOutgoingTransferId[transfer.transferId] = peer.id
      let mapped = MobileRuntimeMapper.mapTransfer(transfer, peerDevice: latestDeviceDTOs[peer.id])
      sendController.outgoingTransfersByPeer[peer.id] = mapped
      syncKeepAwake()
      return true
    } catch let err as MobileRuntimeError {
      if err.code == "ADAPTER_PIN_REQUIRED" || err.code == "ADAPTER_PIN_INVALID" {
        sendController.pendingPinRetry = MockPinRetryContext(
          peer: peer,
          items: itemsToSend,
          protocolKind: chosenProtocol,
          errorMessage: err.code == "ADAPTER_PIN_INVALID" ? LocaleKeys.toast.pinInvalid.tr() : nil
        )
        return false
      }
      if err.code == "TRUST_KEY_MISMATCH", let mismatch = err.decodeKeyMismatchDetails() {
        activeKeyMismatch = MobileRuntimeMapper.mapKeyMismatch(mismatch)
        return false
      }
      handleRuntimeError(err)
      return false
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func cancelOutgoingTransfer(peerId: String) {
    if let client = runtimeClient, let transferId = outgoingTransferIdByPeer[peerId] {
      Task {
        _ =
          try? await client.call(
            method: "transfer.cancel",
            params: TransferIdParams(transferId: transferId)
          ) as TransferDTO
      }
      return
    }

    sendController.cancelTransfer(
      peerId: peerId,
      onHistoryAppend: { [weak self] record in
        self?.transferHistory.insert(record, at: 0)
      },
      onKeepAwakeSync: { [weak self] in
        self?.syncKeepAwake()
      },
      onToast: { [weak self] text, icon, isError in
        self?.showToast(text, icon: icon, isError: isError)
      }
    )
  }

  // MARK: - Incoming Offer & Receive Flow

  public func simulateIncomingOffer(protocolKind: ProtocolKind) {
    receiveController.triggerSampleOffer(
      protocolKind: protocolKind,
      activeTab: tab,
      autoAcceptPolicy: autoAcceptPolicy,
      defaultConflictPolicy: conflictPolicy,
      onHistoryAppend: { [weak self] record in
        self?.transferHistory.insert(record, at: 0)
      },
      onKeepAwakeSync: { [weak self] in
        self?.syncKeepAwake()
      },
      onToast: { [weak self] text, icon, isError in
        self?.showToast(text, icon: icon, isError: isError)
      }
    )
  }

  public func acceptIncomingOffer(
    _ offer: MockIncomingOffer,
    conflictOverride: ConflictPolicy? = nil,
    verificationConfirmed: Bool = true
  ) {
    if runtimeClient != nil {
      Task {
        _ = await acceptIncomingOfferAsync(
          offer,
          conflictOverride: conflictOverride,
          verificationConfirmed: verificationConfirmed
        )
      }
      return
    }

    receiveController.acceptOffer(
      offer,
      conflictOverride: conflictOverride,
      defaultConflictPolicy: conflictPolicy,
      verificationConfirmed: verificationConfirmed,
      onHistoryAppend: { [weak self] record in
        self?.transferHistory.insert(record, at: 0)
      },
      onKeepAwakeSync: { [weak self] in
        self?.syncKeepAwake()
      },
      onToast: { [weak self] text, icon, isError in
        self?.showToast(text, icon: icon, isError: isError)
      }
    )
  }

  @discardableResult
  public func acceptIncomingOfferAsync(
    _ offer: MockIncomingOffer,
    conflictOverride: ConflictPolicy? = nil,
    verificationConfirmed: Bool = true
  ) async -> Bool {
    if offer.verificationCode != nil && !verificationConfirmed {
      showToast(LocaleKeys.toast.verifyCodeRequired.tr(), icon: .warningFilled, isError: true)
      return false
    }
    guard let client = runtimeClient else {
      acceptIncomingOffer(
        offer,
        conflictOverride: conflictOverride,
        verificationConfirmed: verificationConfirmed
      )
      return true
    }

    do {
      let accepted: TransferDTO = try await client.call(
        method: "transfer.accept",
        params: TransferAcceptParams(
          transferId: offer.id,
          receiveDirectory: nil,
          conflictPolicy: conflictOverride,
          verificationCodeConfirmed: offer.verificationCode != nil ? verificationConfirmed : nil
        )
      )
      receiveController.pendingIncomingOffer = nil
      receiveController.presentedIncomingOfferSheet = nil
      activeIncomingTransferId = accepted.transferId
      if !accepted.state.isTerminal {
        receiveController.activeIncomingTransfer = MobileRuntimeMapper.mapTransfer(accepted)
      }
      syncKeepAwake()
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func rejectIncomingOffer(_ offer: MockIncomingOffer) {
    if runtimeClient != nil {
      Task { await rejectIncomingOfferAsync(offer) }
      return
    }

    receiveController.rejectOffer(
      offer,
      onHistoryAppend: { [weak self] record in
        self?.transferHistory.insert(record, at: 0)
      },
      onToast: { [weak self] text, icon, isError in
        self?.showToast(text, icon: icon, isError: isError)
      }
    )
  }

  public func rejectIncomingOfferAsync(_ offer: MockIncomingOffer) async {
    guard let client = runtimeClient else {
      rejectIncomingOffer(offer)
      return
    }
    do {
      let rejected: TransferDTO = try await client.call(
        method: "transfer.reject",
        params: TransferRejectParams(transferId: offer.id, reason: nil)
      )
      receiveController.pendingIncomingOffer = nil
      receiveController.presentedIncomingOfferSheet = nil
      upsertHistoryRecord(MobileRuntimeMapper.mapTransfer(rejected))
      showToast(LocaleKeys.toast.rejectedFrom.tr(offer.senderName), icon: .dismiss)
    } catch {
      handleRuntimeError(error)
    }
  }

  public func cancelIncomingTransfer() {
    if let client = runtimeClient, let transferId = activeIncomingTransferId {
      Task {
        _ =
          try? await client.call(
            method: "transfer.cancel",
            params: TransferIdParams(transferId: transferId)
          ) as TransferDTO
      }
      return
    }

    receiveController.cancelActiveTransfer(
      onHistoryAppend: { [weak self] record in
        self?.transferHistory.insert(record, at: 0)
      },
      onKeepAwakeSync: { [weak self] in
        self?.syncKeepAwake()
      },
      onToast: { [weak self] text, icon, isError in
        self?.showToast(text, icon: icon, isError: isError)
      }
    )
  }

  // MARK: - Protocol Adapter Management

  public func setAdapterEnabled(_ kind: ProtocolKind, enabled: Bool) {
    // Spec invariant: Core DazzDrop protocol cannot be disabled.
    guard kind != .dazzdrop else { return }

    if let client = runtimeClient {
      Task {
        do {
          let updated: ProtocolAdapterStateDTO = try await client.call(
            method: "adapter.set_enabled",
            params: AdapterSetEnabledParams(protocolKind: kind, enabled: enabled)
          )
          upsertAdapterDTO(updated)
          showToast(
            updated.enabled
              ? LocaleKeys.toast.protocolEnabled.tr(kind.displayName)
              : LocaleKeys.toast.protocolDisabled.tr(kind.displayName)
          )
        } catch {
          handleRuntimeError(error)
        }
      }
      return
    }

    guard let idx = adapters.firstIndex(where: { $0.protocolKind == kind }) else { return }
    adapters[idx].enabled = enabled
    adapters[idx].status = enabled ? .available : .disabled
    adapters[idx].statusReasonCode = enabled ? nil : "ADAPTER_DISABLED_BY_USER"

    if !enabled {
      sendController.cancelInFlight(
        using: kind,
        onHistoryAppend: { [weak self] record in
          self?.transferHistory.insert(record, at: 0)
        },
        onKeepAwakeSync: { [weak self] in
          self?.syncKeepAwake()
        },
        onToast: { [weak self] text, icon, isError in
          self?.showToast(text, icon: icon, isError: isError)
        }
      )
      if receiveController.activeIncomingTransfer?.protocolKind == kind {
        cancelIncomingTransfer()
      }
      showToast(LocaleKeys.toast.protocolDisabled.tr(kind.displayName))
    } else {
      showToast(LocaleKeys.toast.protocolEnabled.tr(kind.displayName))
    }
  }

  public func updateLocalSendPin(requirePin: Bool, newPin: String?) {
    if runtimeClient != nil {
      let trimmedPin = newPin?.trimmingCharacters(in: .whitespacesAndNewlines)
      let pinValue = (trimmedPin?.isEmpty == false) ? trimmedPin : nil
      Task {
        var params = SettingsUpdateParams()
        params.protocolConfigs = [
          ProtocolConfigUpdateInput(
            protocolKind: .localsend,
            enabled: nil,
            requirePin: requirePin,
            pin: pinValue
          )
        ]
        if await pushSettingsUpdate(params) {
          showToast(
            requirePin ? LocaleKeys.toast.pinEnabled.tr() : LocaleKeys.toast.pinDisabled.tr()
          )
        }
      }
      return
    }

    guard let idx = adapters.firstIndex(where: { $0.protocolKind == .localsend }) else { return }
    if let pin = newPin?.trimmingCharacters(in: .whitespacesAndNewlines), !pin.isEmpty {
      adapters[idx].pinConfigured = true
    }
    adapters[idx].requirePin = requirePin
    showToast(
      requirePin ? LocaleKeys.toast.pinEnabled.tr() : LocaleKeys.toast.pinDisabled.tr())
  }

  // MARK: - Trust & Pairing Management (DazzDrop Only)

  public func setTrustLevel(peerId: String, level: TrustLevel) {
    if let client = runtimeClient {
      let peer = nearbyDevices.first(where: { $0.id == peerId })
      let dto = latestDeviceDTOs[peerId]
      Task {
        do {
          let record: TrustRecordDTO = try await client.call(
            method: "trust.set_level",
            params: TrustSetLevelParams(
              deviceId: peerId,
              trustLevel: level,
              resetKeyPinning: nil,
              expectedPublicKey: nil,
              displayNameSnapshot: peer?.displayName ?? dto?.displayName,
              deviceKind: dto?.deviceKind ?? peer?.formFactor.deviceKind
            )
          )
          upsertTrustRecordDTO(record)
          await refreshDevices(using: client)
          showToast(LocaleKeys.toast.trustUpdated.tr(level.displayName), icon: .shieldCheck)
        } catch {
          handleRuntimeError(error)
        }
      }
      return
    }

    if let idx = trustRecords.firstIndex(where: { $0.id == peerId }) {
      trustRecords[idx].trustLevel = level
    } else if let peer = nearbyDevices.first(where: { $0.id == peerId && $0.supportsDazzDrop }) {
      trustRecords.insert(
        MockTrustRecord(
          id: peer.id,
          displayName: peer.displayName,
          formFactor: peer.formFactor,
          keyFingerprint: peer.keyFingerprint ?? "88B1 · 44C0 · 21DE · 901A",
          trustLevel: level,
          pairedVia: LocaleKeys.trusted.pairedVia.manual.tr(),
          lastVerifiedLabel: LocaleKeys.common.justNow.tr()
        ),
        at: 0
      )
    }

    if let pIdx = nearbyDevices.firstIndex(where: { $0.id == peerId }) {
      nearbyDevices[pIdx].trustLevel = level
    }

    if level == .blocked {
      if sendController.outgoingTransfersByPeer[peerId]?.protocolKind == .dazzdrop {
        cancelOutgoingTransfer(peerId: peerId)
      }
      receiveController.clearOffersForBlockedPeer(peerId: peerId)
    }

    showToast(LocaleKeys.toast.trustUpdated.tr(level.displayName), icon: .shieldCheck)
  }

  public func removeTrustRecord(id: String) {
    if let client = runtimeClient {
      Task {
        do {
          _ =
            try await client.call(
              method: "trust.remove",
              params: TrustRemoveParams(deviceId: id)
            ) as TrustRemoveResult
          trustRecords.removeAll(where: { $0.id == id })
          await refreshDevices(using: client)
          showToast(LocaleKeys.toast.trustRemoved.tr())
        } catch {
          handleRuntimeError(error)
        }
      }
      return
    }

    trustRecords.removeAll(where: { $0.id == id })
    if let pIdx = nearbyDevices.firstIndex(where: { $0.id == id }) {
      nearbyDevices[pIdx].trustLevel = .untrusted
    }
    showToast(LocaleKeys.toast.trustRemoved.tr())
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
    if let client = runtimeClient, let observedKey = alert.observedPublicKey, !observedKey.isEmpty {
      Task {
        do {
          let record: TrustRecordDTO = try await client.call(
            method: "trust.set_level",
            params: TrustSetLevelParams(
              deviceId: alert.peerId,
              trustLevel: .trusted,
              resetKeyPinning: true,
              expectedPublicKey: observedKey,
              displayNameSnapshot: alert.displayName,
              deviceKind: nil
            )
          )
          upsertTrustRecordDTO(record)
          activeKeyMismatch = nil
          await refreshDevices(using: client)
          showToast(LocaleKeys.toast.keyRebound.tr(alert.displayName), icon: .shieldCheck)
        } catch {
          handleRuntimeError(error)
        }
      }
      return
    }

    if let idx = trustRecords.firstIndex(where: { $0.id == alert.peerId }) {
      let existing = trustRecords[idx]
      trustRecords[idx] = MockTrustRecord(
        id: existing.id,
        displayName: existing.displayName,
        formFactor: existing.formFactor,
        keyFingerprint: alert.observedFingerprint,
        trustLevel: .trusted,
        pairedVia: LocaleKeys.trusted.pairedVia.rebound.tr(),
        lastVerifiedLabel: LocaleKeys.common.justNow.tr()
      )
    }
    if let pIdx = nearbyDevices.firstIndex(where: { $0.id == alert.peerId }) {
      nearbyDevices[pIdx].keyMismatch = false
    }
    activeKeyMismatch = nil
    showToast(LocaleKeys.toast.keyRebound.tr(alert.displayName), icon: .shieldCheck)
  }

  public func createPairingInvitation() async {
    guard let client = runtimeClient else { return }
    do {
      let invitation: PairingInvitationResult = try await client.call(
        method: "pairing.create_invitation",
        params: PairingCreateInvitationParams(allowRelay: allowEncryptedRelay, ttlSeconds: 300)
      )
      activePairingInvitation = invitation
    } catch {
      handleRuntimeError(error)
    }
  }

  public func startMockPairing(codeOrPayload: String) {
    if runtimeClient != nil {
      Task { _ = await joinPairingAsync(codeOrPayload: codeOrPayload) }
      return
    }

    let trimmed = codeOrPayload.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      showToast(LocaleKeys.toast.pairingEnterCode.tr(), icon: .warningFilled, isError: true)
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

  @discardableResult
  public func joinPairingAsync(codeOrPayload: String) async -> Bool {
    let trimmed = codeOrPayload.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      showToast(LocaleKeys.toast.pairingEnterCode.tr(), icon: .warningFilled, isError: true)
      return false
    }
    guard let client = runtimeClient else {
      startMockPairing(codeOrPayload: trimmed)
      return true
    }

    let isQr = trimmed.contains("://") || trimmed.hasPrefix("{") || trimmed.count > 16
    do {
      let challenge: PairingChallengeDTO = try await client.call(
        method: "pairing.join",
        params: PairingJoinParams(
          qrPayload: isQr ? trimmed : nil,
          pairingCode: isQr ? nil : trimmed,
          peerDeviceId: nil
        )
      )
      activePairingChallenge = MobileRuntimeMapper.mapPairingChallenge(
        challenge,
        localFingerprint: localFingerprint
      )
      showingPairingSheet = true
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func confirmPairing(_ challenge: MockPairingChallenge) {
    if runtimeClient != nil {
      Task { _ = await confirmPairingAsync(challenge) }
      return
    }

    let newRecord = MockTrustRecord(
      id: "paired-\(challenge.id.prefix(6))",
      displayName: challenge.peerName,
      formFactor: challenge.formFactor,
      keyFingerprint: challenge.peerFingerprint,
      trustLevel: .trusted,
      pairedVia: LocaleKeys.trusted.pairedVia.qr.tr(),
      lastVerifiedLabel: LocaleKeys.common.justNow.tr()
    )
    trustRecords.removeAll(where: { $0.displayName == challenge.peerName })
    trustRecords.insert(newRecord, at: 0)
    if let idx = nearbyDevices.firstIndex(where: { $0.displayName == challenge.peerName }) {
      nearbyDevices[idx].trustLevel = .trusted
    }
    activePairingChallenge = nil
    showingPairingSheet = false
    showToast(LocaleKeys.toast.pairedWith.tr(challenge.peerName), icon: .shieldCheck)
  }

  @discardableResult
  public func confirmPairingAsync(_ challenge: MockPairingChallenge) async -> Bool {
    guard let client = runtimeClient else {
      confirmPairing(challenge)
      return true
    }
    do {
      let fp = challenge.peerFingerprint.isEmpty ? nil : challenge.peerFingerprint
      let encoded = try JSONEncoder().encode(
        PairingConfirmParams(pairingId: challenge.id, expectedKeyFingerprint: fp)
      )
      _ = try await client.callRaw(
        method: "pairing.confirm",
        paramsJson: String(data: encoded, encoding: .utf8) ?? "{}"
      )
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  public func rejectPairing() {
    if let client = runtimeClient, let challenge = activePairingChallenge {
      activePairingChallenge = nil
      Task {
        _ =
          try? await client.call(
            method: "pairing.reject",
            params: PairingRejectParams(pairingId: challenge.id, reason: nil)
          ) as PairingRejectResult
      }
      showToast(LocaleKeys.toast.pairingCancelled.tr(), icon: .dismiss)
      return
    }

    activePairingChallenge = nil
    showToast(LocaleKeys.toast.pairingCancelled.tr(), icon: .dismiss)
  }

  // MARK: - Clientless Web Guest Session (DazzDrop Only)

  public func startMockWebSession(mode: WebSessionMode) {
    if runtimeClient != nil {
      Task { _ = await createWebSessionAsync(mode: mode) }
      return
    }

    guard allowWebSessions else {
      showToast(LocaleKeys.toast.webDisabled.tr(), icon: .warningFilled, isError: true)
      return
    }
    let code = String(format: "%03d-%03d", Int.random(in: 100...999), Int.random(in: 100...999))
    let session = MockWebSession(
      mode: mode,
      state: .active,
      channel: .webLocal,
      accessUrl: "https://dazzdrop.dazzlabs.io/s/\(code)",
      pairingCode: code,
      qrPayload: "https://dazzdrop.dazzlabs.io/s/\(code)#k=session-e2e-key",
      presetItemCount: mode == .receiveFromWeb ? 0 : sendController.stagedItems.count
    )
    activeWebSession = session
    showingWebSessionSheet = true
    PlatformScreenAwake.setKeepAwake(true)
  }

  @discardableResult
  public func createWebSessionAsync(mode: WebSessionMode) async -> MockWebSession? {
    guard allowWebSessions else {
      showToast(LocaleKeys.toast.webDisabled.tr(), icon: .warningFilled, isError: true)
      return nil
    }
    guard let client = runtimeClient else {
      startMockWebSession(mode: mode)
      return activeWebSession
    }

    let presetItems: [DraftItemInput]?
    if mode == .sendToWeb {
      let mapped = sendController.stagedItems.compactMap(
        MobileRuntimeMapper.mapShareItemToDraftInput)
      presetItems = mapped.isEmpty ? nil : mapped
    } else {
      presetItems = nil
    }

    do {
      let dto: WebSessionDTO = try await client.call(
        method: "web_session.create",
        params: WebSessionCreateParams(
          mode: mode,
          presetTransferId: nil,
          items: presetItems,
          preferredChannel: nil,
          maxTransfers: nil,
          ttlSeconds: 600
        )
      )
      let session = MobileRuntimeMapper.mapWebSession(
        dto,
        presetItemCount: presetItems?.count ?? 0
      )
      activeWebSession = session
      showingWebSessionSheet = true
      syncKeepAwake()
      return session
    } catch {
      handleRuntimeError(error)
      return nil
    }
  }

  public func simulateWebGuestJoinRequest() {
    guard var session = activeWebSession, session.state == .active else { return }
    session.pendingGuestLabel = "Safari (macOS)"
    activeWebSession = session
  }

  public func approveWebGuest() {
    if runtimeClient != nil, activeWebSession?.pendingPeerId != nil {
      Task { await approveWebGuestAsync() }
      return
    }

    guard var session = activeWebSession else { return }
    let guestName = session.pendingGuestLabel ?? LocaleKeys.webSession.guestDefault.tr()
    session.pendingGuestLabel = nil
    session.connectedGuestLabel = guestName
    session.state = .paired
    activeWebSession = session
    showToast(LocaleKeys.toast.webGuestApproved.tr(guestName), icon: .globe)
  }

  public func approveWebGuestAsync() async {
    guard let client = runtimeClient,
      let session = activeWebSession,
      let pendingPeerId = session.pendingPeerId
    else { return }
    do {
      let updated: WebSessionDTO = try await client.call(
        method: "web_session.approve_peer",
        params: WebSessionPeerDecisionParams(
          sessionId: session.id,
          pendingPeerId: pendingPeerId
        )
      )
      let mapped = MobileRuntimeMapper.mapWebSession(
        updated,
        presetItemCount: session.presetItemCount
      )
      activeWebSession = mapped
      let guestName = mapped.connectedGuestLabel ?? LocaleKeys.webSession.guestDefault.tr()
      showToast(LocaleKeys.toast.webGuestApproved.tr(guestName), icon: .globe)
    } catch {
      handleRuntimeError(error)
    }
  }

  public func rejectWebGuest() {
    if runtimeClient != nil, activeWebSession?.pendingPeerId != nil {
      Task { await rejectWebGuestAsync() }
      return
    }

    guard var session = activeWebSession else { return }
    session.pendingGuestLabel = nil
    activeWebSession = session
    showToast(LocaleKeys.toast.webGuestRejected.tr(), icon: .dismiss)
  }

  public func rejectWebGuestAsync() async {
    guard let client = runtimeClient,
      let session = activeWebSession,
      let pendingPeerId = session.pendingPeerId
    else { return }
    do {
      _ = try await client.callRaw(
        method: "web_session.reject_peer",
        paramsJson: String(
          data: try JSONEncoder().encode(
            WebSessionPeerDecisionParams(sessionId: session.id, pendingPeerId: pendingPeerId)
          ),
          encoding: .utf8
        ) ?? "{}"
      )
      if var current = activeWebSession {
        current.pendingPeerId = nil
        current.pendingGuestLabel = nil
        activeWebSession = current
      }
      showToast(LocaleKeys.toast.webGuestRejected.tr(), icon: .dismiss)
    } catch {
      handleRuntimeError(error)
    }
  }

  public func closeWebSession() {
    if runtimeClient != nil, activeWebSession != nil {
      Task { await closeWebSessionAsync() }
      return
    }

    activeWebSession = nil
    showingWebSessionSheet = false
    syncKeepAwake()
    showToast(LocaleKeys.toast.webClosed.tr())
  }

  public func closeWebSessionAsync() async {
    guard let client = runtimeClient, let session = activeWebSession else {
      activeWebSession = nil
      showingWebSessionSheet = false
      syncKeepAwake()
      return
    }
    do {
      _ = try await client.callRaw(
        method: "web_session.close",
        paramsJson: String(
          data: try JSONEncoder().encode(WebSessionCloseParams(sessionId: session.id)),
          encoding: .utf8
        ) ?? "{}"
      )
    } catch {
      handleRuntimeError(error)
    }
    activeWebSession = nil
    showingWebSessionSheet = false
    syncKeepAwake()
    showToast(LocaleKeys.toast.webClosed.tr())
  }

  // MARK: - History Actions

  public func removeHistoryRecord(id: String) {
    transferHistory.removeAll(where: { $0.id == id })
    guard let client = runtimeClient else { return }
    Task {
      _ =
        try? await client.call(
          method: "transfer.delete_history",
          params: TransferIdParams(transferId: id)
        ) as TransferDeleteHistoryResult
    }
  }

  public func clearHistory() {
    transferHistory.removeAll()
    showToast(LocaleKeys.toast.historyCleared.tr())
    guard let client = runtimeClient else { return }
    Task {
      _ =
        try? await client.call(
          method: "transfer.clear_history",
          params: TransferClearHistoryParams(beforeTimestamp: nil)
        ) as TransferClearHistoryResult
    }
  }

  public func resendHistoryRecord(_ record: MockTransferRecord) {
    sendController.stagedItems = record.items
    tab = .send
    showToast(LocaleKeys.toast.resendStaged.tr(record.items.count), icon: .tabSend)
  }

  // MARK: - Developer Reset

  public func resetSampleState() {
    receiveController.reset()
    sendController.reset()
    activeKeyMismatch = nil
    activePairingChallenge = nil
    showingPairingSheet = false
    activeWebSession = nil
    showingWebSessionSheet = false
    interopBannerDismissed = false
    discoverable = false
    visibilityScope = .everyoneTenMinutes
    autoAcceptPolicy = .alwaysAsk
    if isUsingRuntime, let client = runtimeClient {
      Task { await hydrateInitialState(using: client) }
    } else {
      adapters = SampleData.initialAdapters()
      nearbyDevices = SampleData.initialNearbyDevices()
      trustRecords = SampleData.initialTrustRecords()
      transferHistory = SampleData.initialTransfers()
    }
    syncKeepAwake()
  }

  // MARK: - Runtime Event Handling & Hydration

  private func handleRuntimeEvent(_ envelope: RuntimeEventEnvelope) async {
    lastEpoch = envelope.epoch
    lastSeq = envelope.seq

    switch envelope.payload {
    case .runtimeSnapshot(let snapshot):
      applySnapshot(snapshot)
      if let client = runtimeClient {
        await refreshDevicesTrustAndHistory(using: client)
      }

    case .adapterStateChanged(let dto):
      upsertAdapterDTO(dto)

    case .deviceDiscovered(let dto), .deviceUpdated(let dto):
      upsertDeviceDTO(dto)

    case .deviceLost(let lost):
      latestDeviceDTOs.removeValue(forKey: lost.deviceId)
      nearbyDevices.removeAll(where: { $0.id == lost.deviceId })

    case .pairingRequested(let challenge):
      activePairingChallenge = MobileRuntimeMapper.mapPairingChallenge(
        challenge,
        localFingerprint: localFingerprint
      )
      showingPairingSheet = true

    case .pairingCompleted(let completed):
      if let record = completed.trustRecord {
        upsertTrustRecordDTO(record)
      }
      activePairingChallenge = nil
      activePairingInvitation = nil
      showingPairingSheet = false
      if let client = runtimeClient {
        await refreshDevicesTrustAndHistory(using: client)
      }
      let peerName =
        completed.trustRecord?.displayNameSnapshot
        ?? nearbyDevices.first(where: { $0.id == completed.deviceId })?.displayName
        ?? LocaleKeys.common.pairedDevice.tr()
      showToast(LocaleKeys.toast.pairedWith.tr(peerName), icon: .shieldCheck)

    case .pairingFailed(let failed):
      activePairingChallenge = nil
      showToast(
        MobileErrorMapper.map(code: failed.errorCode).message, icon: .warningFilled, isError: true)

    case .trustKeyMismatch(let mismatch):
      activeKeyMismatch = MobileRuntimeMapper.mapKeyMismatch(mismatch)

    case .transferOfferReceived(let payload):
      handleIncomingOfferEvent(payload)

    case .transferStateChanged(let changed):
      await handleTransferStateChangedEvent(changed)

    case .transferProgress(let progress):
      handleTransferProgressEvent(progress)

    case .transferCompleted(let completed):
      await handleTransferCompletedEvent(completed)

    case .webSessionUpdated(let updated):
      handleWebSessionUpdatedEvent(updated)

    case .runtimeWarning(let warning):
      showToast(
        MobileErrorMapper.map(code: warning.code).message, icon: .warningFilled, isError: false)

    case .runtimeError(let err):
      showToast(
        MobileErrorMapper.map(code: err.errorCode).message, icon: .warningFilled, isError: true)

    case .unknown:
      break
    }
  }

  private func applySnapshot(_ snapshot: RuntimeSnapshotPayload) {
    applyIdentity(snapshot.identity)
    applySettings(snapshot.settings)
    applyAdapters(snapshot.adapters)

    latestDeviceDTOs.removeAll()
    for dto in snapshot.devices {
      latestDeviceDTOs[dto.deviceId] = dto
    }
    nearbyDevices = snapshot.devices.filter(\.isOnline).map(MobileRuntimeMapper.mapDevice)

    // Reconcile active transfers & waiting incoming offers.
    outgoingTransferIdByPeer.removeAll()
    peerIdByOutgoingTransferId.removeAll()
    sendController.outgoingTransfersByPeer.removeAll()
    receiveController.activeIncomingTransfer = nil
    receiveController.pendingIncomingOffer = nil
    receiveController.presentedIncomingOfferSheet = nil
    activeIncomingTransferId = nil

    for dto in snapshot.activeTransfers {
      if dto.direction == .outgoing && dto.state.isInFlight {
        let peerId = dto.peerDeviceId ?? dto.webSessionId ?? dto.transferId
        outgoingTransferIdByPeer[peerId] = dto.transferId
        peerIdByOutgoingTransferId[dto.transferId] = peerId
        sendController.outgoingTransfersByPeer[peerId] = MobileRuntimeMapper.mapTransfer(
          dto,
          peerDevice: latestDeviceDTOs[peerId]
        )
      } else if dto.direction == .incoming && dto.state == .waitingAcceptance {
        let peer = dto.peerDeviceId.flatMap { latestDeviceDTOs[$0] }
        let offer = MobileRuntimeMapper.mapIncomingOffer(
          IncomingOfferPayload(
            transfer: dto,
            protocolKind: dto.protocolKind ?? .dazzdrop,
            peerDevice: peer,
            channel: dto.channel ?? .lanDirect,
            autoAccepted: false,
            verificationCode: dto.verificationCode,
            expiresAt: dto.expiresAt
          )
        )
        receiveController.pendingIncomingOffer = offer
      } else if dto.direction == .incoming && dto.state.isInFlight {
        activeIncomingTransferId = dto.transferId
        receiveController.activeIncomingTransfer = MobileRuntimeMapper.mapTransfer(dto)
      }
    }

    if let liveSession = snapshot.activeWebSessions.first(where: { $0.state.isLive }) {
      activeWebSession = MobileRuntimeMapper.mapWebSession(liveSession)
    } else {
      activeWebSession = nil
    }
    syncKeepAwake()
  }

  private func applyIdentity(_ dto: LocalIdentityDTO) {
    isHydrating = true
    defer { isHydrating = false }
    localDeviceId = dto.deviceId
    if !dto.displayName.isEmpty {
      deviceDisplayName = dto.displayName
    }
    localFingerprint = dto.keyFingerprint
  }

  private func applySettings(_ dto: ReceiveSettingsDTO) {
    latestSettingsDTO = dto
    isHydrating = true
    defer { isHydrating = false }
    autoAcceptPolicy = dto.autoAcceptPolicy
    conflictPolicy = dto.conflictPolicy
    allowEncryptedRelay = dto.allowEncryptedRelay
    allowWebSessions = dto.allowWebSessions
    receiveDirectory = dto.receiveDirectory
    if let endpoint = dto.relayEndpoint, !endpoint.isEmpty {
      relayEndpoint = endpoint
    }
    // Re-sync PIN flags onto adapters if already loaded.
    for idx in adapters.indices {
      if let cfg = dto.config(for: adapters[idx].protocolKind) {
        adapters[idx].requirePin = cfg.requirePin
        adapters[idx].pinConfigured = cfg.pinConfigured
      }
    }
  }

  private func applyAdapters(_ dtos: [ProtocolAdapterStateDTO]) {
    adapters = dtos.map { dto in
      MobileRuntimeMapper.mapAdapter(dto, config: latestSettingsDTO?.config(for: dto.protocolKind))
    }
  }

  private func upsertAdapterDTO(_ dto: ProtocolAdapterStateDTO) {
    let mapped = MobileRuntimeMapper.mapAdapter(
      dto,
      config: latestSettingsDTO?.config(for: dto.protocolKind)
    )
    if let idx = adapters.firstIndex(where: { $0.protocolKind == dto.protocolKind }) {
      adapters[idx] = mapped
    } else {
      adapters.append(mapped)
    }
  }

  private func upsertDeviceDTO(_ dto: DeviceDTO) {
    latestDeviceDTOs[dto.deviceId] = dto
    guard dto.isOnline else {
      nearbyDevices.removeAll(where: { $0.id == dto.deviceId })
      return
    }
    let mapped = MobileRuntimeMapper.mapDevice(dto)
    if let idx = nearbyDevices.firstIndex(where: { $0.id == dto.deviceId }) {
      nearbyDevices[idx] = mapped
    } else {
      nearbyDevices.append(mapped)
    }
  }

  private func upsertTrustRecordDTO(_ dto: TrustRecordDTO) {
    let mapped = MobileRuntimeMapper.mapTrustRecord(dto)
    if let idx = trustRecords.firstIndex(where: { $0.id == dto.deviceId }) {
      trustRecords[idx] = mapped
    } else {
      trustRecords.insert(mapped, at: 0)
    }
  }

  private func upsertHistoryRecord(_ record: MockTransferRecord) {
    if let idx = transferHistory.firstIndex(where: { $0.id == record.id }) {
      transferHistory[idx] = record
    } else {
      transferHistory.insert(record, at: 0)
    }
  }

  private func handleIncomingOfferEvent(_ payload: IncomingOfferPayload) {
    let offer = MobileRuntimeMapper.mapIncomingOffer(payload)
    if payload.autoAccepted {
      activeIncomingTransferId = payload.transfer.transferId
      receiveController.activeIncomingTransfer = MobileRuntimeMapper.mapTransfer(
        payload.transfer,
        peerDevice: payload.peerDevice
      )
      receiveController.lastCompletedReceive = nil
      showToast(LocaleKeys.toast.trustedAutoAccept.tr(offer.senderName), icon: .shieldCheck)
    } else {
      receiveController.pendingIncomingOffer = offer
      receiveController.lastCompletedReceive = nil
      if tab != .receive {
        receiveController.presentedIncomingOfferSheet = offer
      }
    }
    syncKeepAwake()
  }

  private func handleTransferProgressEvent(_ progress: TransferProgressPayload) {
    if let peerId = peerIdByOutgoingTransferId[progress.transferId],
      var tx = sendController.outgoingTransfersByPeer[peerId]
    {
      tx.state = .transferring
      tx.transferredBytes = progress.transferredBytes
      tx.speedBytesPerSec = progress.bytesPerSecond
      tx.verificationCode = nil
      sendController.outgoingTransfersByPeer[peerId] = tx
    } else if activeIncomingTransferId == progress.transferId,
      var tx = receiveController.activeIncomingTransfer
    {
      tx.state = .transferring
      tx.transferredBytes = progress.transferredBytes
      tx.speedBytesPerSec = progress.bytesPerSecond
      receiveController.activeIncomingTransfer = tx
    }
  }

  private func handleTransferStateChangedEvent(_ changed: TransferStateChangedPayload) async {
    if changed.state != .waitingAcceptance {
      if receiveController.pendingIncomingOffer?.id == changed.transferId {
        receiveController.pendingIncomingOffer = nil
      }
      if receiveController.presentedIncomingOfferSheet?.id == changed.transferId {
        receiveController.presentedIncomingOfferSheet = nil
      }
    }

    if let peerId = peerIdByOutgoingTransferId[changed.transferId] {
      if changed.state.isTerminal {
        if let full = await fetchTransfer(id: changed.transferId) {
          let mapped = MobileRuntimeMapper.mapTransfer(full, peerDevice: latestDeviceDTOs[peerId])
          upsertHistoryRecord(mapped)
          if changed.state == .completed {
            sendController.outgoingTransfersByPeer[peerId] = mapped
            scheduleOutgoingCompletionClear(peerId: peerId, transferId: changed.transferId)
          } else {
            sendController.outgoingTransfersByPeer.removeValue(forKey: peerId)
            outgoingTransferIdByPeer.removeValue(forKey: peerId)
            peerIdByOutgoingTransferId.removeValue(forKey: changed.transferId)
            if changed.state == .cancelled {
              showToast(LocaleKeys.toast.sendCancelled.tr(mapped.peerDisplayName), icon: .dismiss)
            } else if let err = changed.errorCode {
              showToast(
                MobileErrorMapper.map(code: err).message, icon: .warningFilled, isError: true)
            }
          }
        } else {
          sendController.outgoingTransfersByPeer.removeValue(forKey: peerId)
          outgoingTransferIdByPeer.removeValue(forKey: peerId)
          peerIdByOutgoingTransferId.removeValue(forKey: changed.transferId)
        }
      } else if var tx = sendController.outgoingTransfersByPeer[peerId] {
        tx.state = changed.state
        if let code = changed.verificationCode, !code.isEmpty {
          tx.verificationCode = code
        }
        sendController.outgoingTransfersByPeer[peerId] = tx
      }
    } else if activeIncomingTransferId == changed.transferId
      || changed.direction == .incoming
    {
      if changed.state.isTerminal {
        activeIncomingTransferId = nil
        receiveController.activeIncomingTransfer = nil
        if let full = await fetchTransfer(id: changed.transferId) {
          let mapped = MobileRuntimeMapper.mapTransfer(full)
          upsertHistoryRecord(mapped)
          if changed.state == .completed {
            receiveController.lastCompletedReceive = mapped
          } else if changed.state == .cancelled {
            showToast(LocaleKeys.toast.receiveCancelled.tr(), icon: .dismiss)
          } else if let err = changed.errorCode {
            showToast(MobileErrorMapper.map(code: err).message, icon: .warningFilled, isError: true)
          }
        }
      } else if var tx = receiveController.activeIncomingTransfer {
        tx.state = changed.state
        receiveController.activeIncomingTransfer = tx
      } else if changed.state == .transferring || changed.state == .verifying {
        activeIncomingTransferId = changed.transferId
        if let full = await fetchTransfer(id: changed.transferId) {
          receiveController.activeIncomingTransfer = MobileRuntimeMapper.mapTransfer(full)
        }
      }
    }

    syncKeepAwake()
  }

  private func handleTransferCompletedEvent(_ completed: TransferCompletedPayload) async {
    guard let full = await fetchTransfer(id: completed.transferId) else { return }
    let peerDevice = full.peerDeviceId.flatMap { latestDeviceDTOs[$0] }
    let mapped = MobileRuntimeMapper.mapTransfer(full, peerDevice: peerDevice)
    upsertHistoryRecord(mapped)

    if full.direction == .outgoing, let peerId = peerIdByOutgoingTransferId[completed.transferId] {
      sendController.outgoingTransfersByPeer[peerId] = mapped
      showToast(LocaleKeys.toast.sentTo.tr(mapped.peerDisplayName), icon: .checkmark)
      scheduleOutgoingCompletionClear(peerId: peerId, transferId: completed.transferId)
    } else if full.direction == .incoming {
      if activeIncomingTransferId == completed.transferId {
        activeIncomingTransferId = nil
        receiveController.activeIncomingTransfer = nil
      }
      receiveController.lastCompletedReceive = mapped
      showToast(LocaleKeys.toast.receivedFrom.tr(mapped.peerDisplayName), icon: .checkmark)
    }
    syncKeepAwake()
  }

  private func scheduleOutgoingCompletionClear(peerId: String, transferId: String) {
    Task { [weak self] in
      try? await Task.sleep(nanoseconds: 2_600_000_000)
      guard !Task.isCancelled, let self else { return }
      if self.sendController.outgoingTransfersByPeer[peerId]?.id == transferId {
        self.sendController.outgoingTransfersByPeer.removeValue(forKey: peerId)
        self.outgoingTransferIdByPeer.removeValue(forKey: peerId)
        self.peerIdByOutgoingTransferId.removeValue(forKey: transferId)
      }
    }
  }

  private func handleWebSessionUpdatedEvent(_ updated: WebSessionUpdatedPayload) {
    let dto = updated.webSession
    if !dto.state.isLive {
      if activeWebSession?.id == dto.sessionId {
        activeWebSession = nil
      }
    } else {
      let existingCount = activeWebSession?.presetItemCount ?? 0
      activeWebSession = MobileRuntimeMapper.mapWebSession(
        dto,
        pendingPeer: updated.pendingPeer,
        presetItemCount: existingCount
      )
    }
    syncKeepAwake()
  }

  private func fetchTransfer(id: String) async -> TransferDTO? {
    guard let client = runtimeClient else { return nil }
    return try? await client.call(
      method: "transfer.get",
      params: TransferIdParams(transferId: id)
    )
  }

  private func refreshDevices(using client: MobileRuntimeClient) async {
    if let devices: [DeviceDTO] = try? await client.call(
      method: "discovery.list_devices",
      params: DiscoveryListDevicesParams(includeOfflineTrusted: true)
    ) {
      latestDeviceDTOs.removeAll()
      for dto in devices {
        latestDeviceDTOs[dto.deviceId] = dto
      }
      nearbyDevices = devices.filter(\.isOnline).map(MobileRuntimeMapper.mapDevice)
    }
  }

  private func refreshDevicesTrustAndHistory(using client: MobileRuntimeClient) async {
    await refreshDevices(using: client)
    if let records: [TrustRecordDTO] = try? await client.call(
      method: "trust.list",
      params: TrustListParams(trustLevel: nil)
    ) {
      trustRecords = records.map(MobileRuntimeMapper.mapTrustRecord)
    }
    let terminalStates: [TransferState] = [.completed, .rejected, .cancelled, .failed, .expired]
    if let page: TransferListResult = try? await client.call(
      method: "transfer.list",
      params: TransferListParams(direction: nil, states: terminalStates, limit: 50, cursor: nil)
    ) {
      transferHistory = page.transfers.map { MobileRuntimeMapper.mapTransfer($0) }
    }
  }

  private func syncDisplayNameToRuntime(_ name: String) async {
    guard let client = runtimeClient else { return }
    let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else { return }
    do {
      let updated: LocalIdentityDTO = try await client.call(
        method: "identity.update_display_name",
        params: UpdateDisplayNameParams(displayName: trimmed)
      )
      applyIdentity(updated)
    } catch {
      handleRuntimeError(error)
    }
  }

  private func syncEffectiveDiscoverability() async {
    var params = SettingsUpdateParams()
    params.discoverable = isEffectivelyVisible
    _ = await pushSettingsUpdate(params)
  }

  @discardableResult
  private func pushSettingsUpdate(_ params: SettingsUpdateParams) async -> Bool {
    guard let client = runtimeClient else { return false }
    do {
      let updated: ReceiveSettingsDTO = try await client.call(
        method: "settings.update",
        params: params
      )
      applySettings(updated)
      if let adapterDTOs: [ProtocolAdapterStateDTO] = try? await client.call(method: "adapter.list")
      {
        applyAdapters(adapterDTOs)
      }
      return true
    } catch {
      handleRuntimeError(error)
      return false
    }
  }

  private func handleRuntimeError(_ error: Error) {
    let mapped = MobileErrorMapper.map(error)
    if mapped.isStaleSilent { return }
    showToast(mapped.message, icon: .warningFilled, isError: true)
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
    let shouldStayAwake = activeInFlightCount > 0 || activeWebSession != nil
    PlatformScreenAwake.setKeepAwake(shouldStayAwake)
  }

  private func persist() {
    guard !isHydrating, let storageURL else { return }
    let payload = PersistedMobilePreferences(
      themeFamily: themeFamily,
      themeMode: themeMode,
      appLocale: appLocale,
      deviceDisplayName: deviceDisplayName,
      discoverable: discoverable,
      visibilityScope: visibilityScope,
      autoAcceptPolicy: autoAcceptPolicy,
      conflictPolicy: conflictPolicy,
      allowEncryptedRelay: allowEncryptedRelay,
      allowWebSessions: allowWebSessions,
      interopBannerDismissed: interopBannerDismissed
    )
    if let data = try? JSONEncoder().encode(payload) {
      try? data.write(to: storageURL, options: .atomic)
    }
  }

  private func loadPersistedPreferences() {
    guard let storageURL, let data = try? Data(contentsOf: storageURL),
      let saved = try? JSONDecoder().decode(PersistedMobilePreferences.self, from: data)
    else { return }
    isHydrating = true
    defer { isHydrating = false }
    themeFamily = saved.themeFamily
    themeMode = saved.themeMode
    if let savedLocale = saved.appLocale {
      let normalized = AppLocale.normalize(savedLocale)
      appLocale = normalized
      AppLocale.shared.setLocale(normalized)
    }
    deviceDisplayName = saved.deviceDisplayName
    discoverable = saved.discoverable
    visibilityScope = saved.visibilityScope
    autoAcceptPolicy = saved.autoAcceptPolicy
    conflictPolicy = saved.conflictPolicy
    allowEncryptedRelay = saved.allowEncryptedRelay
    allowWebSessions = saved.allowWebSessions
    interopBannerDismissed = saved.interopBannerDismissed
  }
}
