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
  @Published public var temporaryVisibilityExpiresAt: Date = Date().addingTimeInterval(
    ReceiveVisibilityRules.temporaryVisibilityDuration
  )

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

  // MARK: - Domain Collections

  @Published public var adapters: [MockAdapterState] = SampleData.initialAdapters()
  @Published public var nearbyDevices: [MockNearbyDevice] = SampleData.initialNearbyDevices()
  @Published public var trustRecords: [MockTrustRecord] = SampleData.initialTrustRecords()
  @Published public var transferHistory: [MockTransferRecord] = SampleData.initialTransfers()

  // MARK: - High-Priority Modals & Utility Sessions

  @Published public var activeKeyMismatch: MockKeyMismatchAlert?
  @Published public var activePairingChallenge: MockPairingChallenge?
  @Published public var showingPairingSheet: Bool = false
  @Published public var activeWebSession: MockWebSession?
  @Published public var showingWebSessionSheet: Bool = false

  // MARK: - Runtime Lifecycle & Toast Feedback

  @Published public var runtimeReady: Bool = false
  @Published public var isUsingRuntime: Bool = false
  @Published public var runtimeError: String?
  @Published public var toast: MobileToastMessage?

  private let storageURL: URL?
  private let shouldUseRuntime: Bool
  private var runtimeClient: MobileRuntimeClient?
  private var isHydrating = false
  private var toastTask: Task<Void, Never>?

  public init(
    storageURL: URL? = AppState.defaultStorageURL(),
    useRuntime: Bool = false
  ) {
    self.storageURL = storageURL
    self.shouldUseRuntime = useRuntime
    loadPersistedPreferences()
  }

  public static func live() -> AppState {
    AppState(storageURL: defaultStorageURL(), useRuntime: false)
  }

  deinit {
    toastTask?.cancel()
  }

  public nonisolated static func defaultStorageURL() -> URL? {
    let base =
      FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
      ?? URL(fileURLWithPath: NSTemporaryDirectory())
    let dir = base.appendingPathComponent("io.dazzlabs.dazzdrop", isDirectory: true)
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir.appendingPathComponent("mobile_ui_state.json")
  }

  // MARK: - Runtime Bootstrap

  public func bootstrap() async {
    guard shouldUseRuntime, runtimeClient == nil else {
      runtimeReady = true
      return
    }
    do {
      let client = try await MobileRuntimeClient.startMobile(
        dataDir: PlatformPaths.resolveDataDirectory(),
        defaultReceiveDir: PlatformPaths.resolveDefaultReceiveDirectory()
      )
      runtimeClient = client
      isUsingRuntime = true
      runtimeError = nil
    } catch {
      runtimeError = MobileErrorMapper.map(error).message
    }
    runtimeReady = true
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
      sendController.triggerNearbyRefresh()
    }
  }

  public func triggerNearbyRefresh() {
    sendController.triggerNearbyRefresh()
  }

  // MARK: - Staging Content & Outgoing Transfers

  public func toggleStagedItem(_ item: MockShareItem) {
    sendController.toggleStagedItem(item)
  }

  public func addStagedItem(_ item: MockShareItem) {
    sendController.addStagedItem(item)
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

  public func cancelOutgoingTransfer(peerId: String) {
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

  public func rejectIncomingOffer(_ offer: MockIncomingOffer) {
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

  public func cancelIncomingTransfer() {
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

  public func startMockPairing(codeOrPayload: String) {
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

  public func confirmPairing(_ challenge: MockPairingChallenge) {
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

  public func rejectPairing() {
    activePairingChallenge = nil
    showToast(LocaleKeys.toast.pairingCancelled.tr(), icon: .dismiss)
  }

  // MARK: - Clientless Web Guest Session (DazzDrop Only)

  public func startMockWebSession(mode: WebSessionMode) {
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

  public func simulateWebGuestJoinRequest() {
    guard var session = activeWebSession, session.state == .active else { return }
    session.pendingGuestLabel = "Safari 浏览器（macOS）"
    activeWebSession = session
  }

  public func approveWebGuest() {
    guard var session = activeWebSession else { return }
    let guestName = session.pendingGuestLabel ?? LocaleKeys.webSession.guestDefault.tr()
    session.pendingGuestLabel = nil
    session.connectedGuestLabel = guestName
    session.state = .paired
    activeWebSession = session
    showToast(LocaleKeys.toast.webGuestApproved.tr(guestName), icon: .globe)
  }

  public func rejectWebGuest() {
    guard var session = activeWebSession else { return }
    session.pendingGuestLabel = nil
    activeWebSession = session
    showToast(LocaleKeys.toast.webGuestRejected.tr(), icon: .dismiss)
  }

  public func closeWebSession() {
    activeWebSession = nil
    showingWebSessionSheet = false
    syncKeepAwake()
    showToast(LocaleKeys.toast.webClosed.tr())
  }

  // MARK: - History Actions

  public func removeHistoryRecord(id: String) {
    transferHistory.removeAll(where: { $0.id == id })
  }

  public func clearHistory() {
    transferHistory.removeAll()
    showToast(LocaleKeys.toast.historyCleared.tr())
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
    adapters = SampleData.initialAdapters()
    nearbyDevices = SampleData.initialNearbyDevices()
    trustRecords = SampleData.initialTrustRecords()
    transferHistory = SampleData.initialTransfers()
    interopBannerDismissed = false
    discoverable = false
    visibilityScope = .everyoneTenMinutes
    autoAcceptPolicy = .alwaysAsk
    syncKeepAwake()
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
