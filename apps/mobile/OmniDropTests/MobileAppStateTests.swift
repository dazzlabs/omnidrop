import XCTest

@testable import OmniDrop

@MainActor
final class MobileAppStateTests: XCTestCase {
  func testVisibilityLifecycleMatchesQuickShareReceiveBoost() {
    let state = AppState(storageURL: nil)
    XCTAssertEqual(state.tab, .receive)
    XCTAssertFalse(state.discoverable)
    XCTAssertTrue(state.isTemporarilyVisibleOnReceive)
    XCTAssertEqual(state.receiveCardVisibilityText, "暂时对所有人可见")
    XCTAssertEqual(state.persistentVisibilitySummary, "任何人都不可以")

    // Leaving Receive tab drops temporary everyone-visibility and notifies user.
    state.selectTab(.send)
    XCTAssertEqual(state.tab, .send)
    XCTAssertFalse(state.isTemporarilyVisibleOnReceive)
    XCTAssertNotNil(state.toast)

    // Turning on persistent visibility keeps device visible on all tabs.
    state.discoverable = true
    state.visibilityScope = .trustedOnly
    XCTAssertEqual(state.persistentVisibilitySummary, "仅信任设备可见")
    XCTAssertEqual(state.receiveCardVisibilityText, "仅信任设备可见")
  }

  func testFolderPrecheckBlocksAirDropAndSuggestsOmniDrop() {
    let state = AppState(storageURL: nil)
    let folder = SampleData.pickerCatalog().first(where: { $0.kind == .directory })!
    let mac = state.nearbyDevices.first(where: { $0.id == "peer-macbook-pro" })!

    let airDropCheck = state.precheckSend(items: [folder], to: mac, via: .airdrop)
    XCTAssertFalse(airDropCheck.isAllowed)
    XCTAssertEqual(airDropCheck.suggestedProtocol, .omnidrop)

    let omniCheck = state.precheckSend(items: [folder], to: mac, via: .omnidrop)
    XCTAssertTrue(omniCheck.isAllowed)
  }

  func testCoreOmniDropAdapterCannotBeDisabled() {
    let state = AppState(storageURL: nil)
    state.setAdapterEnabled(.omnidrop, enabled: false)
    XCTAssertEqual(state.adapter(for: .omnidrop)?.enabled, true)

    state.setAdapterEnabled(.airdrop, enabled: false)
    XCTAssertEqual(state.adapter(for: .airdrop)?.enabled, false)
    XCTAssertFalse(state.visibleNearbyDevices.contains(where: { $0.id == "peer-ipad-air" }))
  }

  func testThirdPartyProtocolsNeverAutoAcceptUnderTrustedOnly() {
    let state = AppState(storageURL: nil)
    state.autoAcceptPolicy = .trustedOnly

    // Quick Share must still require manual confirmation.
    state.simulateIncomingOffer(protocolKind: .quickShare)
    XCTAssertNotNil(state.pendingIncomingOffer)
    XCTAssertEqual(state.pendingIncomingOffer?.verificationCode, "4829")
    XCTAssertNil(state.activeIncomingTransfer)

    // Clear and test trusted OmniDrop peer: auto-accepts immediately.
    state.pendingIncomingOffer = nil
    state.simulateIncomingOffer(protocolKind: .omnidrop)
    XCTAssertNil(state.pendingIncomingOffer)
    XCTAssertNotNil(state.activeIncomingTransfer)
    state.cancelIncomingTransfer()
  }

  func testLocalSendPinPromptAndRetryFlow() {
    let state = AppState(storageURL: nil)
    let file = SampleData.pickerCatalog().first!
    let winPeer = state.nearbyDevices.first(where: { $0.id == "peer-win-workstation" })!
    state.addStagedItem(file)

    // Missing PIN triggers prompt.
    state.startMockSend(to: winPeer, protocolKind: .localsend)
    XCTAssertNotNil(state.pendingPinRetry)
    XCTAssertNil(state.pendingPinRetry?.errorMessage)

    // Wrong PIN surfaces inline error.
    state.startMockSend(to: winPeer, protocolKind: .localsend, verificationPin: "0000")
    XCTAssertNotNil(state.pendingPinRetry?.errorMessage)

    // Correct PIN starts transfer and clears prompt.
    state.startMockSend(to: winPeer, protocolKind: .localsend, verificationPin: "2026")
    XCTAssertNil(state.pendingPinRetry)
    XCTAssertNotNil(state.outgoingTransfersByPeer[winPeer.id])
    state.cancelOutgoingTransfer(peerId: winPeer.id)
  }

  func testKeyMismatchBlocksAndExplicitResetClears() {
    let state = AppState(storageURL: nil)
    state.simulateKeyMismatchAlert()
    guard let alert = state.activeKeyMismatch else {
      XCTFail("Expected key mismatch alert")
      return
    }
    state.resetKeyPinning(for: alert)
    XCTAssertNil(state.activeKeyMismatch)
    let updated = state.trustRecords.first(where: { $0.id == alert.peerId })
    XCTAssertEqual(updated?.keyFingerprint, alert.observedFingerprint)
  }

  func testWebGuestSessionApprovalLifecycle() {
    let state = AppState(storageURL: nil)
    state.startMockWebSession(mode: .receiveFromWeb)
    XCTAssertEqual(state.activeWebSession?.state, .active)

    state.simulateWebGuestJoinRequest()
    XCTAssertNotNil(state.activeWebSession?.pendingGuestLabel)

    state.approveWebGuest()
    XCTAssertEqual(state.activeWebSession?.state, .paired)
    XCTAssertNil(state.activeWebSession?.pendingGuestLabel)
    XCTAssertNotNil(state.activeWebSession?.connectedGuestLabel)

    state.closeWebSession()
    XCTAssertNil(state.activeWebSession)
  }

  func testPreferencesPersistenceRoundTrip() throws {
    let tempDir = FileManager.default.temporaryDirectory
      .appendingPathComponent("omnidrop-ui-state-\(UUID().uuidString)", isDirectory: true)
    try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: tempDir) }

    let fileURL = tempDir.appendingPathComponent("mobile_ui_state.json")
    let writer = AppState(storageURL: fileURL)
    writer.themeFamily = .frost
    writer.themeMode = .dark
    writer.deviceDisplayName = "测试机"
    writer.discoverable = true
    writer.visibilityScope = .everyoneAlways
    writer.interopBannerDismissed = true

    let reader = AppState(storageURL: fileURL)
    XCTAssertEqual(reader.themeFamily, .frost)
    XCTAssertEqual(reader.themeMode, .dark)
    XCTAssertEqual(reader.deviceDisplayName, "测试机")
    XCTAssertTrue(reader.discoverable)
    XCTAssertEqual(reader.visibilityScope, .everyoneAlways)
    XCTAssertTrue(reader.interopBannerDismissed)
  }

  func testHistoryGroupingAndFiltering() {
    let transfers = SampleData.initialTransfers()
    let groups = HistoryGrouping.group(transfers)
    XCTAssertEqual(groups.map(\.day), ["今天", "昨天"])

    let incomingOnly = HistoryGrouping.filter(groups: groups, direction: .incoming, query: "")
    XCTAssertTrue(incomingOnly.flatMap(\.items).allSatisfy { $0.direction == .incoming })

    let queryMatch = HistoryGrouping.filter(groups: groups, direction: .all, query: "白板")
    XCTAssertEqual(queryMatch.flatMap(\.items).count, 1)
  }

  func testResetSampleStateRestoresDefaults() {
    let state = AppState(storageURL: nil)
    state.discoverable = true
    state.interopBannerDismissed = true
    state.addStagedItem(SampleData.pickerCatalog().first!)
    state.simulateKeyMismatchAlert()

    state.resetSampleState()
    XCTAssertFalse(state.discoverable)
    XCTAssertFalse(state.interopBannerDismissed)
    XCTAssertTrue(state.stagedItems.isEmpty)
    XCTAssertNil(state.activeKeyMismatch)
  }
}
