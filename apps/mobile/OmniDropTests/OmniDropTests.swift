import XCTest

@testable import OmniDrop

final class OmniDropTests: XCTestCase {
  func testRuntimeSmoke() {
    let version = MobileRuntimeClient.runtimeVersion()
    XCTAssertFalse(version.isEmpty)
    XCTAssertNotEqual(version, "unavailable")

    XCTAssertEqual(MobileRuntimeClient.ping(), "pong")

    let greeting = MobileRuntimeClient.greet(name: "OmniDrop")
    XCTAssertTrue(greeting.contains("OmniDrop"))
  }

  func testStartMobileControlPlaneAndSnapshot() async throws {
    let fileManager = FileManager.default
    let rootDir = fileManager.temporaryDirectory
      .appendingPathComponent("omnidrop-mobile-test-\(UUID().uuidString)", isDirectory: true)
    let dataDir = rootDir.appendingPathComponent("data", isDirectory: true)
    let receiveDir = rootDir.appendingPathComponent("receive", isDirectory: true)

    try fileManager.createDirectory(at: dataDir, withIntermediateDirectories: true)
    try fileManager.createDirectory(at: receiveDir, withIntermediateDirectories: true)
    defer {
      try? fileManager.removeItem(at: rootDir)
    }

    let canonicalDataDir = dataDir.standardizedFileURL.resolvingSymlinksInPath().path
    let canonicalReceiveDir = receiveDir.standardizedFileURL.resolvingSymlinksInPath().path

    let runtime = try await MobileRuntimeClient.startMobile(
      dataDir: canonicalDataDir,
      defaultReceiveDir: canonicalReceiveDir
    )

    let info = runtime.startInfo()
    XCTAssertEqual(info.mode, "hosted")
    XCTAssertTrue(info.ipcEndpoint.isEmpty)
    XCTAssertNotNil(info.lanListenPort)

    // 1. Verify identity.get reports mobile device_kind & non-empty fingerprint.
    let identity: LocalIdentityDTO = try await runtime.call(method: "identity.get")
    XCTAssertEqual(identity.deviceKind, .mobile)
    XCTAssertFalse(identity.keyFingerprint.isEmpty)
    XCTAssertFalse(identity.deviceId.isEmpty)

    // 2. Verify adapter.list returns all 4 canonical adapters with omnidrop enabled.
    let adapters: [ProtocolAdapterStateDTO] = try await runtime.call(method: "adapter.list")
    XCTAssertEqual(adapters.count, 4)
    let omnidropAdapter = adapters.first(where: { $0.protocolKind == .omnidrop })
    XCTAssertEqual(omnidropAdapter?.enabled, true)

    // 3. Verify events.subscribe + nextEvent() delivers runtime.snapshot.
    let sub: EventsSubscribeResult = try await runtime.call(
      method: "events.subscribe",
      params: EventsSubscribeParams(epoch: nil, lastSeq: nil)
    )
    XCTAssertFalse(sub.subscriptionId.isEmpty)

    let firstEvent = try await runtime.nextEvent()
    XCTAssertNotNil(firstEvent)
    XCTAssertEqual(firstEvent?.kind, "runtime.snapshot")
    if case .runtimeSnapshot(let snapshot) = firstEvent?.payload {
      XCTAssertEqual(snapshot.identity.deviceId, identity.deviceId)
      XCTAssertEqual(snapshot.adapters.count, 4)
    } else {
      XCTFail("Expected runtime.snapshot payload, got \(String(describing: firstEvent?.payload))")
    }

    // 4. Verify settings.update(discoverable: false) persists via settings.get.
    var updateParams = SettingsUpdateParams()
    updateParams.discoverable = false
    let updatedSettings: ReceiveSettingsDTO = try await runtime.call(
      method: "settings.update",
      params: updateParams
    )
    XCTAssertFalse(updatedSettings.discoverable)

    let fetchedSettings: ReceiveSettingsDTO = try await runtime.call(method: "settings.get")
    XCTAssertFalse(fetchedSettings.discoverable)

    // 5. Verify clean, idempotent shutdown and event stream termination (draining any
    // pre-shutdown buffered events such as `device.discovered` from the test host).
    try await runtime.shutdown()
    try await runtime.shutdown()

    var sawStreamEnd = false
    for _ in 0..<32 {
      if try await runtime.nextEvent() == nil {
        sawStreamEnd = true
        break
      }
    }
    XCTAssertTrue(sawStreamEnd, "Event stream should terminate with nil after shutdown")
  }
}
