import Foundation
import SwiftUI

public struct AppDisplayLanguage: Identifiable, Hashable, Sendable {
  public let code: String
  public let nativeName: String

  public var id: String { code }

  public init(code: String, nativeName: String) {
    self.code = code
    self.nativeName = nativeName
  }
}

public final class AppLocale: ObservableObject, @unchecked Sendable {
  public static let shared = AppLocale()

  public static let userDefaultsKey = "dazzdrop.mobile.appearance.language"

  public static let supportedLanguages: [AppDisplayLanguage] = [
    AppDisplayLanguage(code: "zh-Hans", nativeName: "简体中文"),
    AppDisplayLanguage(code: "zh-Hant", nativeName: "繁體中文"),
    AppDisplayLanguage(code: "en", nativeName: "English"),
    AppDisplayLanguage(code: "ja", nativeName: "日本語"),
    AppDisplayLanguage(code: "ko", nativeName: "한국어"),
    AppDisplayLanguage(code: "es", nativeName: "Español"),
    AppDisplayLanguage(code: "fr", nativeName: "Français"),
  ]

  @Published public private(set) var languageCode: String

  private let cacheLock = NSLock()
  private var activeLanguageCode: String
  private var bundleCache: [String: Bundle] = [:]
  private var stringTableCache: [String: [String: String]] = [:]

  public init(userDefaults: UserDefaults = .standard) {
    #if os(iOS) || os(macOS)
      let savedLocale = userDefaults.string(forKey: Self.userDefaultsKey)
    #else
      _ = userDefaults
      let savedLocale: String? = nil
    #endif
    let initial = Self.normalize(
      savedLocale
        ?? ProcessInfo.processInfo.environment["CROSS_SWIFTUI_LANGUAGE"]
        ?? ProcessInfo.processInfo.environment["CROSSSWIFT_PREFERRED_LANGUAGE"]
        ?? Locale.preferredLanguages.first
        ?? Locale.current.identifier
    )
    self.languageCode = initial
    self.activeLanguageCode = initial
  }

  public func setLocale(_ languageCode: String, userDefaults: UserDefaults = .standard) {
    let normalized = Self.normalize(languageCode)
    #if os(iOS) || os(macOS)
      if userDefaults.string(forKey: Self.userDefaultsKey) != normalized {
        userDefaults.set(normalized, forKey: Self.userDefaultsKey)
        userDefaults.set([normalized], forKey: "AppleLanguages")
      }
    #else
      _ = userDefaults
    #endif

    cacheLock.lock()
    let changed = activeLanguageCode != normalized
    activeLanguageCode = normalized
    cacheLock.unlock()

    guard changed else { return }
    if Thread.isMainThread {
      self.languageCode = normalized
    } else {
      DispatchQueue.main.async { [weak self] in
        self?.languageCode = normalized
      }
    }
  }

  public func displayName(for code: String) -> String {
    let normalized = Self.normalize(code)
    return Self.supportedLanguages.first(where: { $0.code == normalized })?.nativeName
      ?? normalized
  }

  public func localizedString(_ key: String) -> String {
    cacheLock.lock()
    let code = activeLanguageCode
    cacheLock.unlock()
    return localizedString(key, forLanguage: code)
  }

  public func localizedString(_ key: String, forLanguage languageCode: String) -> String {
    let code = Self.normalize(languageCode)
    if let hit = lookup(key: key, inLanguage: code) {
      return hit
    }
    if code != "en", let fallback = lookup(key: key, inLanguage: "en") {
      return fallback
    }
    return key
  }

  private func lookup(key: String, inLanguage code: String) -> String? {
    cacheLock.lock()
    if let table = stringTableCache[code] {
      let hit = table[key]
      cacheLock.unlock()
      return hit
    }
    cacheLock.unlock()

    let loaded = loadStringsTable(forLanguage: code)
    cacheLock.lock()
    if let loaded {
      stringTableCache[code] = loaded
    }
    cacheLock.unlock()

    if let hit = loaded?[key] {
      return hit
    }

    cacheLock.lock()
    let bundle = bundleCache[code]
    cacheLock.unlock()
    if let bundle {
      let sentinel = "__DAZZDROP_MISSING__"
      let value = bundle.localizedString(forKey: key, value: sentinel, table: "Localizable")
      if value != sentinel {
        return value
      }
    }
    return nil
  }

  private func loadStringsTable(forLanguage code: String) -> [String: String]? {
    if let resDir = ProcessInfo.processInfo.environment["CROSS_SWIFTUI_RESOURCES_DIR"],
      !resDir.isEmpty
    {
      let directURL = URL(fileURLWithPath: resDir, isDirectory: true)
        .appendingPathComponent("\(code).lproj/Localizable.strings")
      if let data = try? Data(contentsOf: directURL) {
        if let plist = try? PropertyListDecoder().decode([String: String].self, from: data) {
          return plist
        }
        if let parsed = Self.parseStringsFile(data) {
          return parsed
        }
      }
    }
    let candidates = Self.candidateBundles()
    for resources in candidates {
      let lprojBundle =
        resources.path(forResource: code, ofType: "lproj").flatMap { Bundle(path: $0) }
      if let lprojBundle {
        cacheLock.lock()
        bundleCache[code] = lprojBundle
        cacheLock.unlock()
      }
      let stringsURL: URL? =
        lprojBundle?.url(forResource: "Localizable", withExtension: "strings")
        ?? [
          resources.bundleURL.appendingPathComponent("\(code).lproj/Localizable.strings"),
          resources.bundleURL.appendingPathComponent("Resources/\(code).lproj/Localizable.strings"),
        ].first { FileManager.default.fileExists(atPath: $0.path) }

      if let url = stringsURL, let data = try? Data(contentsOf: url) {
        if let plist = try? PropertyListDecoder().decode([String: String].self, from: data) {
          return plist
        }
        if let parsed = Self.parseStringsFile(data) {
          return parsed
        }
      }
    }
    return nil
  }

  private static func candidateBundles() -> [Bundle] {
    var result: [Bundle] = [Bundle.main]
    let classBundle = Bundle(for: AppLocale.self)
    if classBundle.bundleURL != Bundle.main.bundleURL {
      result.append(classBundle)
    }
    return result
  }

  public static func normalize(_ languageCode: String) -> String {
    let lower = languageCode.replacingOccurrences(of: "_", with: "-").lowercased()
    if lower.hasPrefix("zh") {
      if lower.contains("hant") || lower.contains("tw") || lower.contains("hk")
        || lower.contains("mo")
      {
        return "zh-Hant"
      }
      return "zh-Hans"
    }
    if lower.hasPrefix("en") { return "en" }
    if lower.hasPrefix("ja") { return "ja" }
    if lower.hasPrefix("ko") { return "ko" }
    if lower.hasPrefix("es") { return "es" }
    if lower.hasPrefix("fr") { return "fr" }
    return "en"
  }

  private static func parseStringsFile(_ data: Data) -> [String: String]? {
    guard let text = String(data: data, encoding: .utf8) else { return nil }
    var result: [String: String] = [:]
    for rawLine in text.split(whereSeparator: \.isNewline) {
      let line = rawLine.trimmingCharacters(in: .whitespaces)
      guard line.hasPrefix("\"") else { continue }
      var idx = line.index(after: line.startIndex)
      guard let key = readQuoted(in: line, from: &idx) else { continue }
      while idx < line.endIndex && line[idx] != "\"" {
        idx = line.index(after: idx)
      }
      guard idx < line.endIndex else { continue }
      idx = line.index(after: idx)
      guard let value = readQuoted(in: line, from: &idx) else { continue }
      result[key] = value
    }
    return result.isEmpty ? nil : result
  }

  private static func readQuoted(in line: String, from idx: inout String.Index) -> String? {
    var out = ""
    while idx < line.endIndex {
      let ch = line[idx]
      idx = line.index(after: idx)
      if ch == "\"" { return out }
      if ch == "\\", idx < line.endIndex {
        let next = line[idx]
        idx = line.index(after: idx)
        switch next {
        case "n": out.append("\n")
        case "r": out.append("\r")
        case "t": out.append("\t")
        case "\"": out.append("\"")
        case "\\": out.append("\\")
        default: out.append(next)
        }
      } else {
        out.append(ch)
      }
    }
    return nil
  }
}
