import DazzUI
import SwiftUI

#if os(macOS) && canImport(AppKit)
  import AppKit
#endif

#if os(macOS) && canImport(AppKit)
  @MainActor
  final class DesktopAppDelegate: NSObject, NSApplicationDelegate {
    weak var store: RuntimeStore?
    private var terminationApproved = false

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
      // Closing the main window keeps DazzDrop resident in the menu bar.
      false
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
      if terminationApproved {
        return .terminateNow
      }
      guard let store else { return .terminateNow }

      Task { @MainActor in
        let needsConfirmation = await store.evaluateQuitConfirmation()
        if needsConfirmation {
          DesktopPlatformServices.activateApp()
          store.showQuitConfirmation = true
        } else {
          await store.performCleanShutdown()
          self.terminationApproved = true
          NSApp.reply(toApplicationShouldTerminate: true)
        }
      }
      return .terminateLater
    }

    func confirmQuitFromDialog() {
      guard let store else {
        terminationApproved = true
        NSApp.reply(toApplicationShouldTerminate: true)
        return
      }
      store.showQuitConfirmation = false
      Task { @MainActor in
        await store.performCleanShutdown()
        self.terminationApproved = true
        NSApp.reply(toApplicationShouldTerminate: true)
      }
    }

    func cancelQuitFromDialog() {
      store?.showQuitConfirmation = false
      NSApp.reply(toApplicationShouldTerminate: false)
    }
  }
#endif

/// Bridges `openWindow` cleanly inside a View hierarchy (macOS 13.0-safe).
private struct MainWindowHostView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject var themePrefs: DesktopThemePreferences
  @ObservedObject private var appLocale = AppLocale.shared
  let onAttachDelegate: () -> Void
  let onConfirmQuit: () -> Void
  let onCancelQuit: () -> Void

  #if os(macOS)
    @Environment(\.openWindow) private var openWindow
  #endif
  @State private var showDropShelfFallbackSheet: Bool = false

  var body: some View {
    DesktopRootView(
      store: store,
      themePrefs: themePrefs,
      onOpenDropShelf: {
        #if os(macOS)
          openWindow(id: "drop-shelf")
          DesktopPlatformServices.activateApp()
        #else
          showDropShelfFallbackSheet = true
        #endif
      },
      onConfirmQuit: onConfirmQuit,
      onCancelQuit: onCancelQuit
    )
    .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
    .environment(\.locale, Locale(identifier: appLocale.languageCode))
    .overlayHost()
    .syncNativeWindowChrome()
    .sheet(isPresented: $showDropShelfFallbackSheet) {
      DropShelfView(store: store)
        .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
        .environment(\.locale, Locale(identifier: appLocale.languageCode))
    }
    .task {
      onAttachDelegate()
      await store.start()
    }
  }
}

#if os(macOS)
  private struct TrayHostView: View {
    @ObservedObject var store: RuntimeStore
    @ObservedObject var themePrefs: DesktopThemePreferences
    @ObservedObject private var appLocale = AppLocale.shared
    let onAttachDelegate: () -> Void
    let onRequestQuit: () -> Void
    @Environment(\.openWindow) private var openWindow

    var body: some View {
      TrayPopoverView(
        store: store,
        onOpenMainWindow: {
          openWindow(id: "main")
          DesktopPlatformServices.activateApp()
        },
        onOpenDropShelf: {
          openWindow(id: "drop-shelf")
          DesktopPlatformServices.activateApp()
        },
        onRequestQuit: onRequestQuit
      )
      .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
      .environment(\.locale, Locale(identifier: appLocale.languageCode))
      .overlayHost()
      .task {
        onAttachDelegate()
        await store.start()
      }
    }
  }
#endif

@main
struct DazzDropApp: App {
  #if os(macOS) && canImport(AppKit)
    @NSApplicationDelegateAdaptor(DesktopAppDelegate.self) private var appDelegate
  #endif

  @StateObject private var store = RuntimeStore()
  @StateObject private var themePrefs = DesktopThemePreferences.shared
  @ObservedObject private var appLocale = AppLocale.shared

  init() {
    #if os(macOS) && canImport(AppKit)
      // Pre-warm UIFoundation's NSParagraphArbitrator before SwiftUI's MetricsCache acquires
      // its non-recursive lock, preventing recursive lock abort when NSUserDefaults notifies
      // system typography observers on first text layout on macOS 26+.
      let warmString = NSAttributedString(
        string: "DazzDrop desktop typography prewarm line break",
        attributes: [.font: NSFont.systemFont(ofSize: 13)]
      )
      _ = warmString.boundingRect(
        with: NSSize(width: 24, height: 200),
        options: [.usesLineFragmentOrigin, .usesFontLeading]
      )
    #endif
  }

  var body: some Scene {
    WindowGroup(LocaleKeys.app.name.tr(), id: "main") {
      MainWindowHostView(
        store: store,
        themePrefs: themePrefs,
        onAttachDelegate: { attachDelegate() },
        onConfirmQuit: { confirmQuit() },
        onCancelQuit: { cancelQuit() }
      )
    }
    .defaultSize(width: 1020, height: 680)

    #if os(macOS)
      Window(LocaleKeys.app.dropShelf.tr(), id: "drop-shelf") {
        DropShelfView(store: store)
          .theme(family: themePrefs.family.rawValue, mode: themePrefs.mode, sizing: .system)
          .environment(\.locale, Locale(identifier: appLocale.languageCode))
          .overlayHost()
      }
      .windowResizability(.contentSize)

      MenuBarExtra {
        TrayHostView(
          store: store,
          themePrefs: themePrefs,
          onAttachDelegate: { attachDelegate() },
          onRequestQuit: { requestQuit() }
        )
      } label: {
        Label(LocaleKeys.app.name.tr(), systemImage: store.trayIconName)
      }
      .menuBarExtraStyle(.window)
    #endif
  }

  private func attachDelegate() {
    #if os(macOS) && canImport(AppKit)
      appDelegate.store = store
    #endif
  }

  private func requestQuit() {
    #if os(macOS) && canImport(AppKit)
      NSApp.terminate(nil)
    #else
      Task { await store.performCleanShutdown() }
    #endif
  }

  private func confirmQuit() {
    #if os(macOS) && canImport(AppKit)
      appDelegate.confirmQuitFromDialog()
    #else
      Task { await store.performCleanShutdown() }
    #endif
  }

  private func cancelQuit() {
    #if os(macOS) && canImport(AppKit)
      appDelegate.cancelQuitFromDialog()
    #endif
  }
}
