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
      // Closing the main window keeps OmniDrop resident in the menu bar.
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
    .tint(DesignTokens.brandPrimary)
    .sheet(isPresented: $showDropShelfFallbackSheet) {
      DropShelfView(store: store)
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
      .tint(DesignTokens.brandPrimary)
      .task {
        onAttachDelegate()
        await store.start()
      }
    }
  }
#endif

@main
struct OmniDropApp: App {
  #if os(macOS) && canImport(AppKit)
    @NSApplicationDelegateAdaptor(DesktopAppDelegate.self) private var appDelegate
  #endif

  @StateObject private var store = RuntimeStore()

  var body: some Scene {
    WindowGroup("OmniDrop", id: "main") {
      MainWindowHostView(
        store: store,
        onAttachDelegate: { attachDelegate() },
        onConfirmQuit: { confirmQuit() },
        onCancelQuit: { cancelQuit() }
      )
    }
    .defaultSize(width: 980, height: 660)

    #if os(macOS)
      Window("投放架", id: "drop-shelf") {
        DropShelfView(store: store)
          .tint(DesignTokens.brandPrimary)
      }
      .windowResizability(.contentSize)

      MenuBarExtra {
        TrayHostView(
          store: store,
          onAttachDelegate: { attachDelegate() },
          onRequestQuit: { requestQuit() }
        )
      } label: {
        Label("OmniDrop", systemImage: store.trayIconName)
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
