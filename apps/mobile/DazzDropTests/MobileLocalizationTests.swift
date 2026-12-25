import XCTest

@testable import DazzDrop

@MainActor
final class MobileLocalizationTests: XCTestCase {
  private var previousLocale: String = "en"

  override func setUp() {
    super.setUp()
    previousLocale = AppLocale.shared.languageCode
  }

  override func tearDown() {
    AppLocale.shared.setLocale(previousLocale)
    super.tearDown()
  }

  func testNormalizeMapsRegionalIdentifiersToSevenSupportedLocales() {
    XCTAssertEqual(AppLocale.normalize("zh-CN"), "zh-Hans")
    XCTAssertEqual(AppLocale.normalize("zh_Hans_CN"), "zh-Hans")
    XCTAssertEqual(AppLocale.normalize("zh-TW"), "zh-Hant")
    XCTAssertEqual(AppLocale.normalize("zh_HK"), "zh-Hant")
    XCTAssertEqual(AppLocale.normalize("zh-Hant-MO"), "zh-Hant")
    XCTAssertEqual(AppLocale.normalize("en_US"), "en")
    XCTAssertEqual(AppLocale.normalize("ja-JP"), "ja")
    XCTAssertEqual(AppLocale.normalize("ko_KR"), "ko")
    XCTAssertEqual(AppLocale.normalize("es-ES"), "es")
    XCTAssertEqual(AppLocale.normalize("fr_CA"), "fr")
    XCTAssertEqual(AppLocale.normalize("de-DE"), "en")
  }

  func testChineseProductNameIsQuanXiangTouSongAcrossChineseLocales() {
    XCTAssertEqual(AppLocale.shared.localizedString("app.name", forLanguage: "zh-Hans"), "全向投送")
    XCTAssertEqual(AppLocale.shared.localizedString("app.name", forLanguage: "zh-Hant"), "全向投送")
    XCTAssertEqual(
      AppLocale.shared.localizedString("protocol.dazzdrop.name", forLanguage: "zh-Hans"),
      "全向投送"
    )
    XCTAssertEqual(
      AppLocale.shared.localizedString("protocol.dazzdrop.name", forLanguage: "zh-Hant"),
      "全向投送"
    )

    for code in ["en", "ja", "ko", "es", "fr"] {
      XCTAssertEqual(
        AppLocale.shared.localizedString("app.name", forLanguage: code),
        "DazzDrop",
        "Expected DazzDrop for \(code)"
      )
      XCTAssertEqual(
        AppLocale.shared.localizedString("protocol.dazzdrop.name", forLanguage: code),
        "DazzDrop",
        "Expected DazzDrop protocol name for \(code)"
      )
    }
  }

  func testAllSupportedLocalesLoadCoreStringsAndSwitchLive() {
    let expectedReceiveTab: [String: String] = [
      "en": "Receive",
      "zh-Hans": "接收",
      "zh-Hant": "接收",
      "ja": "受信",
      "ko": "받기",
      "es": "Recibir",
      "fr": "Recevoir",
    ]

    for (code, expected) in expectedReceiveTab {
      AppLocale.shared.setLocale(code)
      XCTAssertEqual(AppLocale.shared.languageCode, code)
      XCTAssertEqual(LocaleKeys.tab.receive.tr(), expected, "Mismatch for \(code)")
    }
  }

  func testPlaceholderSubstitutionLeftToRight() {
    AppLocale.shared.setLocale("en")
    XCTAssertEqual(LocaleKeys.send.nearby.foundCount.tr(3), "3 found")
    XCTAssertEqual(LocaleKeys.send.files.selectedSummary.tr(2, "12 MB"), "2 selected · 12 MB")

    AppLocale.shared.setLocale("zh-Hans")
    XCTAssertEqual(LocaleKeys.send.nearby.foundCount.tr(3), "已发现 3 台")
    XCTAssertEqual(LocaleKeys.send.files.selectedSummary.tr(2, "12 MB"), "已选 2 项 · 12 MB")
  }
}
