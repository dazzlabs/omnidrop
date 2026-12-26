import Foundation
import SwiftUI

#if os(iOS) && canImport(UIKit)
  import UIKit
#endif

#if os(iOS) && canImport(CoreImage)
  import CoreImage
  import CoreImage.CIFilterBuiltins
#endif

public enum MobilePlatform: Sendable, Equatable {
  case iOS
  case android
  case harmony
  case other

  public static let current: MobilePlatform = {
    #if os(iOS)
      return .iOS
    #elseif os(Android)
      return .android
    #elseif CROSS_SWIFTUI_HARMONY
      return .harmony
    #else
      return .other
    #endif
  }()

  public var displayName: String {
    switch self {
    case .iOS: return "iOS"
    case .android: return "Android"
    case .harmony: return "HarmonyOS"
    case .other: return "Mobile"
    }
  }
}

public enum PlatformPaths {
  public static let appContainerName = "io.dazzlabs.dazzdrop"
  public static let defaultReceiveFolderName = "DazzDrop"

  private static func crossSwiftFilesBaseURL() -> URL? {
    let env = ProcessInfo.processInfo.environment
    if let resDir = env["CROSS_SWIFTUI_RESOURCES_DIR"], !resDir.isEmpty {
      return URL(fileURLWithPath: resDir, isDirectory: true).deletingLastPathComponent()
    }
    if let home = env["HOME"], !home.isEmpty {
      return URL(fileURLWithPath: home, isDirectory: true)
    }
    return nil
  }

  public static func resolveDataDirectory() -> String {
    let fileManager = FileManager.default
    let baseURL: URL
    #if !os(iOS) && !os(macOS)
      if let filesBase = crossSwiftFilesBaseURL() {
        baseURL = filesBase.appendingPathComponent(appContainerName, isDirectory: true)
      } else if let appSupport = fileManager.urls(
        for: .applicationSupportDirectory, in: .userDomainMask
      ).first {
        baseURL = appSupport.appendingPathComponent(appContainerName, isDirectory: true)
      } else {
        baseURL = fileManager.temporaryDirectory.appendingPathComponent(
          appContainerName, isDirectory: true)
      }
    #else
      if let appSupport = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask)
        .first
      {
        baseURL = appSupport.appendingPathComponent(appContainerName, isDirectory: true)
      } else {
        baseURL = fileManager.temporaryDirectory.appendingPathComponent(
          appContainerName, isDirectory: true)
      }
    #endif
    try? fileManager.createDirectory(at: baseURL, withIntermediateDirectories: true)
    return baseURL.standardizedFileURL.resolvingSymlinksInPath().path
  }

  public static func resolveDefaultReceiveDirectory() -> String {
    let fileManager = FileManager.default
    let baseURL: URL
    #if !os(iOS) && !os(macOS)
      if let filesBase = crossSwiftFilesBaseURL() {
        baseURL = filesBase.appendingPathComponent(defaultReceiveFolderName, isDirectory: true)
      } else if let docs = fileManager.urls(for: .documentDirectory, in: .userDomainMask).first {
        baseURL = docs.appendingPathComponent(defaultReceiveFolderName, isDirectory: true)
      } else {
        baseURL = fileManager.temporaryDirectory.appendingPathComponent(
          defaultReceiveFolderName, isDirectory: true)
      }
    #else
      if let docs = fileManager.urls(for: .documentDirectory, in: .userDomainMask).first {
        baseURL = docs.appendingPathComponent(defaultReceiveFolderName, isDirectory: true)
      } else {
        baseURL = fileManager.temporaryDirectory.appendingPathComponent(
          defaultReceiveFolderName, isDirectory: true)
      }
    #endif
    try? fileManager.createDirectory(at: baseURL, withIntermediateDirectories: true)
    return baseURL.standardizedFileURL.resolvingSymlinksInPath().path
  }

  public static func resolveStagingDirectory() -> URL {
    let fileManager = FileManager.default
    let baseURL = URL(fileURLWithPath: resolveDataDirectory(), isDirectory: true)
      .appendingPathComponent("ui-staged", isDirectory: true)
    try? fileManager.createDirectory(at: baseURL, withIntermediateDirectories: true)
    return baseURL
  }

  public static func stagePickedFile(from url: URL) -> URL? {
    #if os(iOS) || os(macOS)
      let didAccess = url.startAccessingSecurityScopedResource()
      defer {
        if didAccess {
          url.stopAccessingSecurityScopedResource()
        }
      }
    #endif
    let fileManager = FileManager.default
    let destDir = resolveStagingDirectory()
      .appendingPathComponent(UUID().uuidString, isDirectory: true)
    do {
      try fileManager.createDirectory(at: destDir, withIntermediateDirectories: true)
      let destURL = destDir.appendingPathComponent(url.lastPathComponent)
      try fileManager.copyItem(at: url, to: destURL)
      return destURL.standardizedFileURL.resolvingSymlinksInPath()
    } catch {
      return nil
    }
  }
}

public enum PlatformClipboard {
  public static func copy(_ text: String) {
    #if os(iOS) && canImport(UIKit)
      UIPasteboard.general.string = text
    #else
      _ = text
    #endif
  }

  public static func paste() -> String? {
    #if os(iOS) && canImport(UIKit)
      return UIPasteboard.general.string
    #else
      return nil
    #endif
  }
}

public enum PlatformKeyboard {
  @MainActor
  public static func dismiss() {
    #if os(iOS) && canImport(UIKit)
      UIApplication.shared.sendAction(
        #selector(UIResponder.resignFirstResponder),
        to: nil,
        from: nil,
        for: nil
      )
    #endif
  }
}

@MainActor
public enum PlatformScreenAwake {
  public static func setKeepAwake(_ enabled: Bool) {
    #if os(iOS) && canImport(UIKit)
      UIApplication.shared.isIdleTimerDisabled = enabled
    #else
      _ = enabled
    #endif
  }
}

@MainActor
public enum PlatformSystemActions {
  public static func openSystemSettings() {
    #if os(iOS) && canImport(UIKit)
      guard let url = URL(string: UIApplication.openSettingsURLString) else { return }
      if UIApplication.shared.canOpenURL(url) {
        UIApplication.shared.open(url, options: [:], completionHandler: nil)
      }
    #endif
  }

  public static func openURL(_ urlString: String) {
    #if os(iOS) && canImport(UIKit)
      guard let url = URL(string: urlString),
        let scheme = url.scheme?.lowercased(),
        scheme == "http" || scheme == "https"
      else {
        return
      }
      UIApplication.shared.open(url, options: [:], completionHandler: nil)
    #else
      _ = urlString
    #endif
  }

  public static func shareText(_ text: String) {
    #if os(iOS) && canImport(UIKit)
      presentActivityController(items: [text])
    #else
      PlatformClipboard.copy(text)
    #endif
  }

  public static func shareFileURL(_ url: URL) {
    #if os(iOS) && canImport(UIKit)
      presentActivityController(items: [url])
    #else
      PlatformClipboard.copy(url.path)
    #endif
  }

  #if os(iOS) && canImport(UIKit)
    private static func presentActivityController(items: [Any]) {
      let controller = UIActivityViewController(activityItems: items, applicationActivities: nil)
      guard
        let scene = UIApplication.shared.connectedScenes
          .compactMap({ $0 as? UIWindowScene })
          .first(where: { $0.activationState == .foregroundActive }),
        let root = scene.windows.first(where: { $0.isKeyWindow })?.rootViewController
      else {
        return
      }
      var presenter = root
      while let presented = presenter.presentedViewController {
        presenter = presented
      }
      if let popover = controller.popoverPresentationController {
        popover.sourceView = presenter.view
        popover.sourceRect = CGRect(
          x: presenter.view.bounds.midX,
          y: presenter.view.bounds.midY,
          width: 0,
          height: 0
        )
        popover.permittedArrowDirections = []
      }
      presenter.present(controller, animated: true)
    }
  #endif
}

public enum PlatformQRCode {
  public static func makeImage(from payload: String) -> Image? {
    #if os(iOS) && canImport(UIKit) && canImport(CoreImage)
      guard let data = payload.data(using: .utf8), !data.isEmpty else {
        return nil
      }
      let filter = CIFilter.qrCodeGenerator()
      filter.setValue(data, forKey: "inputMessage")
      filter.setValue("M", forKey: "inputCorrectionLevel")
      guard let output = filter.outputImage else {
        return nil
      }
      let scaled = output.transformed(by: CGAffineTransform(scaleX: 10, y: 10))
      let context = CIContext()
      guard let cgImage = context.createCGImage(scaled, from: scaled.extent) else {
        return nil
      }
      return Image(uiImage: UIImage(cgImage: cgImage))
    #else
      _ = payload
      return nil
    #endif
  }
}

// MARK: - Portable iOS 26/27 & CrossSwift View Modifiers

extension View {
  @ViewBuilder
  public func mobilePreferredColorScheme(_ scheme: ColorScheme?) -> some View {
    #if os(iOS)
      self.preferredColorScheme(scheme)
    #else
      self
    #endif
  }

  @ViewBuilder
  public func mobileSheetDetents(isLarge: Bool = false) -> some View {
    #if os(iOS)
      if isLarge {
        self.presentationDetents([.large])
          .presentationDragIndicator(.visible)
      } else {
        self.presentationDetents([.medium, .large])
          .presentationDragIndicator(.visible)
      }
    #else
      self
    #endif
  }

  @ViewBuilder
  public func mobileNoAutocapitalization() -> some View {
    #if os(iOS)
      self.textInputAutocapitalization(.never)
        .autocorrectionDisabled()
    #else
      self
    #endif
  }

  @ViewBuilder
  public func mobileGlassCapsule(
    interactive: Bool = true,
    fallbackFill: Color,
    fallbackStroke: Color
  ) -> some View {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        self.glassEffect(interactive ? .regular.interactive() : .regular, in: Capsule())
      } else {
        self
          .background(fallbackFill, in: Capsule())
          .overlay(Capsule().stroke(fallbackStroke, lineWidth: 0.5))
      }
    #else
      self
        .background(fallbackFill, in: Capsule())
        .overlay(Capsule().stroke(fallbackStroke, lineWidth: 0.5))
    #endif
  }

  @ViewBuilder
  public func mobileGlassButtonStyle(prominent: Bool = false) -> some View {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        if prominent {
          self.buttonStyle(.glassProminent)
        } else {
          self.buttonStyle(.glass)
        }
      } else {
        if prominent {
          self.buttonStyle(.borderedProminent).buttonBorderShape(.capsule)
        } else {
          self.buttonStyle(.bordered).buttonBorderShape(.capsule)
        }
      }
    #else
      if prominent {
        self.buttonStyle(.borderedProminent)
      } else {
        self.buttonStyle(.bordered)
      }
    #endif
  }

  @ViewBuilder
  public func mobileConcentricClip(minimumRadius: CGFloat = MobileMetrics.cardCornerRadius)
    -> some View
  {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        self.clipShape(
          ConcentricRectangle(
            corners: .concentric(minimum: .fixed(minimumRadius)),
            isUniform: true
          )
        )
      } else {
        self.clipShape(RoundedRectangle(cornerRadius: minimumRadius, style: .continuous))
      }
    #else
      self.clipShape(RoundedRectangle(cornerRadius: minimumRadius, style: .continuous))
    #endif
  }

  @ViewBuilder
  public func mobileScrollEdgeSoft() -> some View {
    #if os(iOS)
      if #available(iOS 26.0, *) {
        self.scrollEdgeEffectStyle(.soft, for: .all)
      } else {
        self
      }
    #else
      self
    #endif
  }

  @ViewBuilder
  public func mobileGroupedListCanvas(_ color: Color) -> some View {
    #if os(iOS)
      self
        .scrollContentBackground(.hidden)
        .background(color.ignoresSafeArea())
    #else
      self.background(color)
    #endif
  }

  @ViewBuilder
  public func mobileHideTabBar() -> some View {
    #if os(iOS)
      self.toolbar(.hidden, for: .tabBar)
    #else
      self
    #endif
  }

  @ViewBuilder
  public func mobileInteractiveDismissDisabled(_ isDisabled: Bool = true) -> some View {
    #if os(iOS)
      self.interactiveDismissDisabled(isDisabled)
    #else
      self
    #endif
  }
}
