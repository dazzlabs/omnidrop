import Foundation
import XCTest

@testable import DazzDrop

@MainActor
final class MobileRuntimeE2ETests: XCTestCase {
  private var tempRoots: [URL] = []
  private var activeStates: [AppState] = []

  override func tearDown() async throws {
    for state in activeStates {
      await state.shutdown()
    }
    activeStates.removeAll()

    for dir in tempRoots {
      try? FileManager.default.removeItem(at: dir)
    }
    tempRoots.removeAll()
    try await super.tearDown()
  }

  // MARK: - Helpers

  private func makeLiveAppState(label: String) async throws -> (AppState, URL) {
    let fm = FileManager.default
    let root = fm.temporaryDirectory
      .appendingPathComponent("dazzdrop-e2e-\(label)-\(UUID().uuidString)", isDirectory: true)
    let dataDir = root.appendingPathComponent("data", isDirectory: true)
    let recvDir = root.appendingPathComponent("receive", isDirectory: true)
    try fm.createDirectory(at: dataDir, withIntermediateDirectories: true)
    try fm.createDirectory(at: recvDir, withIntermediateDirectories: true)
    tempRoots.append(root)

    let state = AppState(
      storageURL: nil,
      useRuntime: true,
      dataDirectory: dataDir.standardizedFileURL.resolvingSymlinksInPath().path,
      receiveDirectory: recvDir.standardizedFileURL.resolvingSymlinksInPath().path
    )
    activeStates.append(state)
    await state.bootstrap()
    XCTAssertTrue(state.isUsingRuntime, "AppState should boot into live dazzdrop_runtime")
    XCTAssertNil(
      state.runtimeError, "Unexpected runtime bootstrap error: \(state.runtimeError ?? "")")
    XCTAssertNotNil(state.lanListenPort, "Live runtime must bind a LAN listen port")
    return (state, recvDir)
  }

  private func waitUntil(
    timeoutSeconds: TimeInterval = 12,
    description: String,
    condition: @escaping () -> Bool
  ) async throws {
    let deadline = Date().addingTimeInterval(timeoutSeconds)
    while Date() < deadline {
      if condition() {
        return
      }
      try await Task.sleep(nanoseconds: 50_000_000)
    }
    XCTFail("Timed out after \(timeoutSeconds)s waiting for: \(description)")
  }

  // MARK: - 1. Live Discovery Probe + E2E Encrypted File & Text Transfer

  func testTwoLiveMobileAppStatesTransferFileAndTextEndToEnd() async throws {
    let (sender, _) = try await makeLiveAppState(label: "sender")
    let (receiver, receiverDir) = try await makeLiveAppState(label: "receiver")

    sender.deviceDisplayName = "iPhone Sender"
    receiver.deviceDisplayName = "iPhone Receiver"
    // Allow async identity updates to commit before probing.
    try await Task.sleep(nanoseconds: 150_000_000)

    let receiverPort = try XCTUnwrap(receiver.lanListenPort)
    let probed = await sender.probeEndpoint(host: "127.0.0.1", port: receiverPort)
    let peer = try XCTUnwrap(probed, "Sender should discover Receiver via probeEndpoint")
    XCTAssertEqual(peer.id, receiver.localDeviceId)
    XCTAssertTrue(sender.visibleNearbyDevices.contains(where: { $0.id == peer.id }))

    // Stage a real 64 KB binary file + a real text snippet.
    let sourceFile = tempRoots[0].appendingPathComponent("e2e-report.bin")
    let expectedBytes = Data((0..<65_536).map { UInt8($0 & 0xFF) })
    try expectedBytes.write(to: sourceFile)

    sender.addStagedFileURL(sourceFile)
    sender.addTextOrLinkItem(rawText: "Hello from DazzDrop Mobile E2E")
    XCTAssertEqual(sender.stagedItems.count, 2)

    let sent = await sender.sendToPeer(peer, protocolKind: .dazzdrop)
    XCTAssertTrue(sent, "sendToPeer should initiate transfer cleanly")

    // Receiver should get a real incoming offer event.
    try await waitUntil(description: "receiver pending incoming offer") {
      receiver.pendingIncomingOffer != nil
    }
    let offer = try XCTUnwrap(receiver.pendingIncomingOffer)
    XCTAssertEqual(offer.protocolKind, .dazzdrop)
    XCTAssertEqual(offer.items.count, 2)

    // Receiver accepts the offer.
    let accepted = await receiver.acceptIncomingOfferAsync(offer)
    XCTAssertTrue(accepted, "Receiver should accept incoming offer")

    // Both sides should complete and record terminal history.
    try await waitUntil(description: "receiver completed transfer history") {
      receiver.transferHistory.contains(where: { $0.id == offer.id && $0.state == .completed })
    }
    try await waitUntil(description: "sender completed transfer history") {
      sender.transferHistory.contains(where: { $0.state == .completed && $0.direction == .outgoing }
      )
    }

    // Verify the received file exists on disk and matches byte-for-byte.
    let receivedFile = receiverDir.appendingPathComponent("e2e-report.bin")
    XCTAssertTrue(FileManager.default.fileExists(atPath: receivedFile.path))
    let actualBytes = try Data(contentsOf: receivedFile)
    XCTAssertEqual(actualBytes, expectedBytes)

    // Verify received inline text item persisted in history.
    let completedReceive = try XCTUnwrap(
      receiver.transferHistory.first(where: { $0.id == offer.id })
    )
    XCTAssertTrue(
      completedReceive.items.contains(where: {
        $0.kind == .text && $0.inlineText == "Hello from DazzDrop Mobile E2E"
      })
    )
    XCTAssertEqual(receiver.lastCompletedReceive?.id, offer.id)
  }

  // MARK: - 2. Live Pairing SAS Confirmation + Trusted Auto-Accept

  func testTrustedPairingAndAutoAcceptEndToEnd() async throws {
    let (alice, _) = try await makeLiveAppState(label: "alice")
    let (bob, bobDir) = try await makeLiveAppState(label: "bob")

    let bobPort = try XCTUnwrap(bob.lanListenPort)
    let probedBob = await alice.probeEndpoint(host: "127.0.0.1", port: bobPort)
    let bobPeer = try XCTUnwrap(probedBob)

    // Bob creates a real pairing invitation; Alice joins with QR payload.
    await bob.createPairingInvitation()
    let invitation = try XCTUnwrap(bob.activePairingInvitation)
    XCTAssertFalse(invitation.pairingCode.isEmpty)
    XCTAssertFalse(invitation.qrPayload.isEmpty)

    let joined = await alice.joinPairingAsync(codeOrPayload: invitation.qrPayload)
    XCTAssertTrue(joined, "Alice should join Bob's pairing invitation")

    try await waitUntil(description: "both devices present matching SAS challenge") {
      alice.activePairingChallenge != nil && bob.activePairingChallenge != nil
    }
    let aliceChallenge = try XCTUnwrap(alice.activePairingChallenge)
    let bobChallenge = try XCTUnwrap(bob.activePairingChallenge)
    XCTAssertEqual(aliceChallenge.sasCode, bobChallenge.sasCode)

    // Both confirm the SAS code.
    let aliceConfirmed = await alice.confirmPairingAsync(aliceChallenge)
    let bobConfirmed = await bob.confirmPairingAsync(bobChallenge)
    XCTAssertTrue(aliceConfirmed)
    XCTAssertTrue(bobConfirmed)

    try await waitUntil(description: "mutual trusted records established") {
      alice.trustRecords.contains(where: {
        $0.id == bob.localDeviceId && $0.trustLevel == .trusted
      })
        && bob.trustRecords.contains(where: {
          $0.id == alice.localDeviceId && $0.trustLevel == .trusted
        })
    }

    // Bob switches to trustedOnly auto-accept; Alice sends a file and Bob auto-accepts it.
    bob.autoAcceptPolicy = .trustedOnly
    try await Task.sleep(nanoseconds: 150_000_000)

    let autoFile = tempRoots[0].appendingPathComponent("auto-trusted.txt")
    let payload = Data("Trusted auto-accept payload".utf8)
    try payload.write(to: autoFile)
    alice.addStagedFileURL(autoFile)

    let sent = await alice.sendToPeer(bobPeer, protocolKind: .dazzdrop)
    XCTAssertTrue(
      sent,
      "sendToPeer failed; toast=\(alice.toast?.text ?? "nil"), staged=\(alice.stagedItems.count), adapters=\(alice.adapters.map { "\($0.protocolKind):\($0.enabled):\($0.status)" })"
    )

    try await waitUntil(description: "bob auto-accepts and completes transfer") {
      bob.transferHistory.contains(where: { $0.direction == .incoming && $0.state == .completed })
    }
    XCTAssertNil(
      bob.pendingIncomingOffer, "Trusted peer should auto-accept without manual offer prompt")

    let saved = bobDir.appendingPathComponent("auto-trusted.txt")
    XCTAssertEqual(try Data(contentsOf: saved), payload)
  }

  // MARK: - 3. Live Adapters, PIN Config & Local Web Session HTTP Endpoint

  func testLiveAdaptersPinConfigAndWebSessionLifecycle() async throws {
    let (host, _) = try await makeLiveAppState(label: "webhost")

    XCTAssertEqual(host.adapters.count, 4)
    XCTAssertEqual(host.adapter(for: .dazzdrop)?.enabled, true)

    // Core DazzDrop adapter cannot be disabled.
    host.setAdapterEnabled(.dazzdrop, enabled: false)
    try await Task.sleep(nanoseconds: 100_000_000)
    XCTAssertEqual(host.adapter(for: .dazzdrop)?.enabled, true)

    // Configure LocalSend receive PIN without exposing plaintext.
    host.updateLocalSendPin(requirePin: true, newPin: "4321")
    try await waitUntil(description: "localsend PIN configured in runtime") {
      host.adapter(for: .localsend)?.requirePin == true
        && host.adapter(for: .localsend)?.pinConfigured == true
    }

    // Create a live local WebSession and verify its HTTP guest endpoint is reachable.
    let createdSession = await host.createWebSessionAsync(mode: .receiveFromWeb)
    let session = try XCTUnwrap(createdSession)
    XCTAssertEqual(session.state, .active)
    XCTAssertFalse(session.pairingCode.isEmpty)
    XCTAssertTrue(session.accessUrl.hasPrefix("http://"))

    let url = try XCTUnwrap(URL(string: session.accessUrl))
    let (bodyData, response) = try await URLSession.shared.data(from: url)
    let http = try XCTUnwrap(response as? HTTPURLResponse)
    XCTAssertEqual(http.statusCode, 200)
    XCTAssertFalse(bodyData.isEmpty)

    await host.closeWebSessionAsync()
    XCTAssertNil(host.activeWebSession)
  }

  // MARK: - 4. Reject Offer & History Deletion Persistence

  func testRejectIncomingOfferAndDeleteHistoryEndToEnd() async throws {
    let (sender, _) = try await makeLiveAppState(label: "reject-sender")
    let (receiver, receiverDir) = try await makeLiveAppState(label: "reject-receiver")

    let receiverPort = try XCTUnwrap(receiver.lanListenPort)
    let probedPeer = await sender.probeEndpoint(host: "127.0.0.1", port: receiverPort)
    let peer = try XCTUnwrap(probedPeer)

    let fileURL = tempRoots[0].appendingPathComponent("should-not-save.txt")
    try Data("secret".utf8).write(to: fileURL)
    sender.addStagedFileURL(fileURL)

    let sent = await sender.sendToPeer(peer, protocolKind: .dazzdrop)
    XCTAssertTrue(sent)

    try await waitUntil(description: "receiver receives offer to reject") {
      receiver.pendingIncomingOffer != nil
    }
    let offer = try XCTUnwrap(receiver.pendingIncomingOffer)

    await receiver.rejectIncomingOfferAsync(offer)

    try await waitUntil(description: "receiver records rejected transfer") {
      receiver.transferHistory.contains(where: { $0.id == offer.id && $0.state == .rejected })
    }
    XCTAssertFalse(
      FileManager.default.fileExists(
        atPath: receiverDir.appendingPathComponent("should-not-save.txt").path
      )
    )

    receiver.removeHistoryRecord(id: offer.id)
    XCTAssertFalse(receiver.transferHistory.contains(where: { $0.id == offer.id }))
  }
}
