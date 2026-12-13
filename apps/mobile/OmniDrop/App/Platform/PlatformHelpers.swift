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
  public static let appContainerName = "io.dazzlabs.omnidrop"
  public static let defaultReceiveFolderName = "OmniDrop"

  /// Resolves the canonical absolute data directory (`Application Support/io.dazzlabs.omnidrop`).
  public static func resolveDataDirectory() -> String {
    let fileManager = FileManager.default
    let baseURL: URL
    if let appSupport = fileManager.urls(for: .applicationSupportDirectory, in: .userDomainMask)
      .first
    {
      baseURL = appSupport.appendingPathComponent(appContainerName, isDirectory: true)
    } else {
      baseURL = fileManager.temporaryDirectory.appendingPathComponent(
        appContainerName, isDirectory: true)
    }
    try? fileManager.createDirectory(at: baseURL, withIntermediateDirectories: true)
    return baseURL.standardizedFileURL.resolvingSymlinksInPath().path
  }

  /// Resolves the canonical absolute default receive directory (`Documents/OmniDrop`).
  public static func resolveDefaultReceiveDirectory() -> String {
    let fileManager = FileManager.default
    let baseURL: URL
    if let docs = fileManager.urls(for: .documentDirectory, in: .userDomainMask).first {
      baseURL = docs.appendingPathComponent(defaultReceiveFolderName, isDirectory: true)
    } else {
      baseURL = fileManager.temporaryDirectory.appendingPathComponent(
        defaultReceiveFolderName, isDirectory: true)
    }
    try? fileManager.createDirectory(at: baseURL, withIntermediateDirectories: true)
    return baseURL.standardizedFileURL.resolvingSymlinksInPath().path
  }

  /// Copies an imported file URL (potentially security-scoped) into a staging area owned by the app
  /// so the runtime engine can read it reliably via a canonical absolute path.
  public static func stageImportedFile(from url: URL) throws -> URL {
    let didAccess = url.startAccessingSecurityScopedResource()
    defer {
      if didAccess {
        url.stopAccessingSecurityScopedResource()
      }
    }

    let fileManager = FileManager.default
    let stagingRoot = fileManager.temporaryDirectory
      .appendingPathComponent("omnidrop-outgoing-staging", isDirectory: true)
      .appendingPathComponent(UUID().uuidString, isDirectory: true)
    try fileManager.createDirectory(at: stagingRoot, withIntermediateDirectories: true)

    let targetName = url.lastPathComponent.isEmpty ? "file" : url.lastPathComponent
    let destination = stagingRoot.appendingPathComponent(targetName, isDirectory: false)
    if fileManager.fileExists(atPath: destination.path) {
      try fileManager.removeItem(at: destination)
    }
    try fileManager.copyItem(at: url, to: destination)
    return destination.standardizedFileURL.resolvingSymlinksInPath()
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
      _ = text
    #endif
  }

  public static func shareFile(atPath path: String) {
    #if os(iOS) && canImport(UIKit)
      let url = URL(fileURLWithPath: path)
      guard FileManager.default.fileExists(atPath: path) else { return }
      presentActivityController(items: [url])
    #else
      _ = path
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
  /// Generates a crisp QR code SwiftUI `Image` for the given payload, or `nil` when CoreImage is unavailable.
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
