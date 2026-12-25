import Foundation

#if os(macOS) && canImport(AppKit)
  import AppKit
#endif

/// Snapshot of system clipboard contents captured ONLY on explicit user action.
enum ClipboardSnapshot {
  case empty
  case items([DraftItemInput])
}

/// Platform-specific desktop integrations with strict `#if os(macOS)` guards for CrossSwift portability.
@MainActor
enum DesktopPlatformServices {
  /// Resolves default receive directory (`~/Downloads/DazzDrop`) and creates it if missing.
  static func defaultReceiveDirectory() -> String {
    let base =
      FileManager.default.urls(for: .downloadsDirectory, in: .userDomainMask).first
      ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Downloads")
    let target = base.appendingPathComponent("DazzDrop", isDirectory: true)
    try? FileManager.default.createDirectory(at: target, withIntermediateDirectories: true)
    return target.standardizedFileURL.path
  }

  /// Copies plain text to the system clipboard.
  static func copyToClipboard(_ text: String) {
    #if os(macOS) && canImport(AppKit)
      let pasteboard = NSPasteboard.general
      pasteboard.clearContents()
      pasteboard.setString(text, forType: .string)
    #endif
  }

  /// Explicitly captures a one-shot snapshot of the current system clipboard.
  /// Never polled automatically; invoked solely on explicit user click or shortcut.
  static func readClipboardSnapshotOnce() -> ClipboardSnapshot {
    #if os(macOS) && canImport(AppKit)
      let pasteboard = NSPasteboard.general

      if let urls = pasteboard.readObjects(
        forClasses: [NSURL.self],
        options: [.urlReadingFileURLsOnly: true]
      ) as? [URL], !urls.isEmpty {
        let items: [DraftItemInput] = urls.compactMap { url in
          guard url.isFileURL else { return nil }
          let path = url.standardizedFileURL.path
          var isDir: ObjCBool = false
          guard FileManager.default.fileExists(atPath: path, isDirectory: &isDir) else {
            return nil
          }
          return isDir.boolValue
            ? DraftItemInput.directory(path: path, isClipboard: true)
            : DraftItemInput.file(path: path, isClipboard: true)
        }
        if !items.isEmpty {
          return .items(items)
        }
      }

      if let rawString = pasteboard.string(forType: .string) {
        let trimmed = rawString.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty {
          if let url = URL(string: trimmed),
            let scheme = url.scheme?.lowercased(),
            scheme == "http" || scheme == "https",
            url.host != nil
          {
            return .items([DraftItemInput.link(trimmed, isClipboard: true)])
          }
          return .items([DraftItemInput.text(rawString, name: "剪贴板文本", isClipboard: true)])
        }
      }
      return .empty
    #else
      return .empty
    #endif
  }

  /// Picks one or more files from the native file dialog.
  static func pickFiles() -> [DraftItemInput] {
    #if os(macOS) && canImport(AppKit)
      let panel = NSOpenPanel()
      panel.title = "选择要发送的文件"
      panel.canChooseFiles = true
      panel.canChooseDirectories = false
      panel.allowsMultipleSelection = true
      panel.resolvesAliases = false
      guard panel.runModal() == .OK else { return [] }
      return panel.urls.map { DraftItemInput.file(path: $0.standardizedFileURL.path) }
    #else
      return []
    #endif
  }

  /// Picks one or more directories from the native folder dialog.
  static func pickFolders() -> [DraftItemInput] {
    #if os(macOS) && canImport(AppKit)
      let panel = NSOpenPanel()
      panel.title = "选择要发送的文件夹"
      panel.canChooseFiles = false
      panel.canChooseDirectories = true
      panel.allowsMultipleSelection = true
      panel.resolvesAliases = false
      guard panel.runModal() == .OK else { return [] }
      return panel.urls.map { DraftItemInput.directory(path: $0.standardizedFileURL.path) }
    #else
      return []
    #endif
  }

  /// Picks a single writable directory for receiving files.
  static func pickReceiveDirectory(initialPath: String? = nil) -> String? {
    #if os(macOS) && canImport(AppKit)
      let panel = NSOpenPanel()
      panel.title = "选择接收保存文件夹"
      panel.canChooseFiles = false
      panel.canChooseDirectories = true
      panel.canCreateDirectories = true
      panel.allowsMultipleSelection = false
      if let initialPath, !initialPath.isEmpty {
        panel.directoryURL = URL(fileURLWithPath: initialPath, isDirectory: true)
      }
      guard panel.runModal() == .OK, let url = panel.url else { return nil }
      return url.standardizedFileURL.path
    #else
      return nil
    #endif
  }

  /// Reveals a saved file or directory in Finder; returns false if the item no longer exists.
  @discardableResult
  static func revealInFileManager(path: String) -> Bool {
    guard FileManager.default.fileExists(atPath: path) else { return false }
    #if os(macOS) && canImport(AppKit)
      let url = URL(fileURLWithPath: path)
      NSWorkspace.shared.activateFileViewerSelecting([url])
      return true
    #else
      return false
    #endif
  }

  /// Opens an explicit user-clicked http/https URL in the default browser.
  static func openURL(_ urlString: String) {
    guard let url = URL(string: urlString),
      let scheme = url.scheme?.lowercased(),
      scheme == "http" || scheme == "https"
    else { return }
    #if os(macOS) && canImport(AppKit)
      NSWorkspace.shared.open(url)
    #endif
  }

  /// Opens macOS System Settings for privacy/network/Bluetooth permissions.
  static func openSystemSettings() {
    #if os(macOS) && canImport(AppKit)
      if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy") {
        NSWorkspace.shared.open(url)
      }
    #endif
  }

  /// Activates the application and brings the main window forward.
  static func activateApp() {
    #if os(macOS) && canImport(AppKit)
      NSApp.activate(ignoringOtherApps: true)
      if let main = NSApp.windows.first(where: {
        $0.canBecomeMain && $0.title == "DazzDrop"
      }) {
        main.makeKeyAndOrderFront(nil)
      }
    #endif
  }

  /// Converts dropped file URLs into `DraftItemInput` values.
  static func draftItems(fromFileURLs urls: [URL]) -> [DraftItemInput] {
    urls.compactMap { url in
      guard url.isFileURL else { return nil }
      let path = url.standardizedFileURL.path
      var isDir: ObjCBool = false
      guard FileManager.default.fileExists(atPath: path, isDirectory: &isDir) else {
        return nil
      }
      return isDir.boolValue
        ? DraftItemInput.directory(path: path)
        : DraftItemInput.file(path: path)
    }
  }
}
