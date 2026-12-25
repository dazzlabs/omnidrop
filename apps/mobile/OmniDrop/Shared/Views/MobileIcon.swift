import SwiftUI

/// Unified semantic icon catalog for OmniDrop Mobile.
public enum MobileSymbol: String, Sendable, Hashable, CaseIterable {
  case tabReceive
  case tabReceiveFilled
  case tabSend
  case tabSendFilled
  case settings
  case settingsFilled
  case help
  case qrCode
  case scan
  case paperclip
  case folder
  case photo
  case video
  case document
  case archive
  case textSnippet
  case link
  case clipboard
  case laptop
  case phone
  case tablet
  case desktop
  case globe
  case wifi
  case proximity
  case relay
  case shieldCheck
  case shieldWarning
  case lock
  case key
  case people
  case personCheck
  case eye
  case eyeOff
  case clock
  case checkmark
  case checkmarkCircleFilled
  case circle
  case dismiss
  case chevronRight
  case chevronDown
  case add
  case delete
  case copy
  case share
  case refresh
  case colorFilled
  case storageFilled
  case infoFilled
  case externalLink
  case warningFilled
  case interopDevices
  case arrowDownCircle
  case arrowUpCircle
  case sparkle

  public var systemName: String {
    switch self {
    case .tabReceive: "arrow.down.to.line"
    case .tabReceiveFilled: "arrow.down.to.line.compact"
    case .tabSend: "arrow.up.to.line"
    case .tabSendFilled: "arrow.up.to.line.compact"
    case .settings: "gearshape"
    case .settingsFilled: "gearshape.fill"
    case .help: "questionmark.circle"
    case .qrCode: "qrcode"
    case .scan: "qrcode.viewfinder"
    case .paperclip: "paperclip"
    case .folder: "folder.fill"
    case .photo: "photo.fill"
    case .video: "video.fill"
    case .document: "doc.text.fill"
    case .archive: "doc.zipper"
    case .textSnippet: "text.alignleft"
    case .link: "link"
    case .clipboard: "doc.on.clipboard"
    case .laptop: "laptopcomputer"
    case .phone: "iphone"
    case .tablet: "ipad"
    case .desktop: "desktopcomputer"
    case .globe: "globe"
    case .wifi: "wifi"
    case .proximity: "dot.radiowaves.left.and.right"
    case .relay: "lock.icloud"
    case .shieldCheck: "checkmark.shield.fill"
    case .shieldWarning: "exclamationmark.shield.fill"
    case .lock: "lock.fill"
    case .key: "key.fill"
    case .people: "person.2.fill"
    case .personCheck: "person.crop.circle.badge.checkmark"
    case .eye: "eye.fill"
    case .eyeOff: "eye.slash.fill"
    case .clock: "clock.fill"
    case .checkmark: "checkmark"
    case .checkmarkCircleFilled: "checkmark.circle.fill"
    case .circle: "circle"
    case .dismiss: "xmark"
    case .chevronRight: "chevron.right"
    case .chevronDown: "chevron.down"
    case .add: "plus"
    case .delete: "trash"
    case .copy: "doc.on.doc"
    case .share: "square.and.arrow.up"
    case .refresh: "arrow.clockwise"
    case .colorFilled: "paintpalette.fill"
    case .storageFilled: "internaldrive.fill"
    case .infoFilled: "info.circle.fill"
    case .externalLink: "arrow.up.right.square"
    case .warningFilled: "exclamationmark.triangle.fill"
    case .interopDevices: "iphone.and.arrow.forward"
    case .arrowDownCircle: "arrow.down.circle.fill"
    case .arrowUpCircle: "arrow.up.circle.fill"
    case .sparkle: "sparkles"
    }
  }

  public var image: Image {
    Image(systemName: systemName)
  }
}

public struct MobileIcon: View {
  public let symbol: MobileSymbol
  public let size: CGFloat
  public var weight: Font.Weight = .medium

  public init(_ symbol: MobileSymbol, size: CGFloat = 16, weight: Font.Weight = .medium) {
    self.symbol = symbol
    self.size = size
    self.weight = weight
  }

  public var body: some View {
    Image(systemName: symbol.systemName)
      .font(.system(size: size, weight: weight))
      .frame(width: size * 1.15, height: size * 1.15)
      .accessibilityHidden(true)
  }
}
