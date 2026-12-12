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
}
