import Foundation

// MARK: - Primary Navigation & Routes

/// Two-tab primary navigation modeled on Quick Share: Receive & Send.
public enum MobileTab: String, CaseIterable, Identifiable, Sendable {
  case receive
  case send

  public var id: String { rawValue }

  public var label: String {
    switch self {
    case .receive: "接收"
    case .send: "发送"
    }
  }

  public func symbol(selected: Bool) -> MobileSymbol {
    switch self {
    case .receive: selected ? .tabReceiveFilled : .tabReceive
    case .send: selected ? .tabSendFilled : .tabSend
    }
  }
}

/// Hierarchical push destinations shared across tab NavigationStacks.
public enum MobileSettingsRoute: Hashable, Sendable {
  case root
  case visibility
  case protocols
  case trustedDevices
  case appearance
  case transferStorage
  case recentFiles
  case about
}

// MARK: - Device Visibility Scope

public enum VisibilityScope: String, CaseIterable, Identifiable, Codable, Sendable {
  case trustedOnly = "trusted_only"
  case everyoneTenMinutes = "everyone_10m"
  case everyoneAlways = "everyone_always"

  public var id: String { rawValue }

  public var title: String {
    switch self {
    case .trustedOnly: "仅已信任设备"
    case .everyoneTenMinutes: "所有人（10 分钟内）"
    case .everyoneAlways: "始终对附近可见"
    }
  }

  public var subtitle: String {
    switch self {
    case .trustedOnly: "仅限已完成密钥钉扎的 OmniDrop 信任设备"
    case .everyoneTenMinutes: "10 分钟内对附近的所有人可见"
    case .everyoneAlways: "持续对附近设备可见，陌生请求仍需手动确认"
    }
  }

  public var shortSummary: String {
    switch self {
    case .trustedOnly: "仅信任设备可见"
    case .everyoneTenMinutes: "对所有人可见（10 分钟内）"
    case .everyoneAlways: "始终对附近可见"
    }
  }
}

// MARK: - Device Visual Form Factor

public enum PeerFormFactor: String, Codable, Hashable, Sendable {
  case phone
  case laptop
  case tablet
  case desktop
  case web

  public var symbol: MobileSymbol {
    switch self {
    case .phone: .phone
    case .laptop: .laptop
    case .tablet: .tablet
    case .desktop: .desktop
    case .web: .globe
    }
  }

  public var deviceKind: DeviceKind {
    switch self {
    case .phone, .tablet: .mobile
    case .laptop, .desktop: .desktop
    case .web: .webGuest
    }
  }
}

// MARK: - Mock Content & Transfer Items

public struct MockShareItem: Identifiable, Hashable, Codable, Sendable {
  public let id: String
  public let kind: ItemKind
  public let name: String
  public let subtitle: String
  public let sizeBytes: UInt64
  public let symbolName: String
  public let tintHex: UInt32
  public let inlineText: String?
  public let isClipboardSnapshot: Bool
  public let folderItemCount: Int?

  public init(
    id: String = UUID().uuidString,
    kind: ItemKind,
    name: String,
    subtitle: String,
    sizeBytes: UInt64,
    symbolName: String,
    tintHex: UInt32,
    inlineText: String? = nil,
    isClipboardSnapshot: Bool = false,
    folderItemCount: Int? = nil
  ) {
    self.id = id
    self.kind = kind
    self.name = name
    self.subtitle = subtitle
    self.sizeBytes = sizeBytes
    self.symbolName = symbolName
    self.tintHex = tintHex
    self.inlineText = inlineText
    self.isClipboardSnapshot = isClipboardSnapshot
    self.folderItemCount = folderItemCount
  }

  public var sizeDisplay: String {
    if kind == .text || kind == .link {
      return "\(max(1, (inlineText ?? name).count)) 字"
    }
    return MobileFormatters.byteCount(sizeBytes)
  }
}

// MARK: - Nearby Peer Model

public struct MockNearbyDevice: Identifiable, Hashable, Sendable {
  public let id: String
  public var displayName: String
  public let formFactor: PeerFormFactor
  public let supportedProtocols: [ProtocolKind]
  public let availableChannels: [ChannelKind]
  public var trustLevel: TrustLevel
  public let keyFingerprint: String?
  public var keyMismatch: Bool
  public let requiresPin: Bool
  public let expectedPin: String?
  public let distanceHint: String

  public init(
    id: String,
    displayName: String,
    formFactor: PeerFormFactor,
    supportedProtocols: [ProtocolKind],
    availableChannels: [ChannelKind],
    trustLevel: TrustLevel = .untrusted,
    keyFingerprint: String? = nil,
    keyMismatch: Bool = false,
    requiresPin: Bool = false,
    expectedPin: String? = nil,
    distanceHint: String = "附近"
  ) {
    self.id = id
    self.displayName = displayName
    self.formFactor = formFactor
    self.supportedProtocols = supportedProtocols
    self.availableChannels = availableChannels
    self.trustLevel = trustLevel
    self.keyFingerprint = keyFingerprint
    self.keyMismatch = keyMismatch
    self.requiresPin = requiresPin
    self.expectedPin = expectedPin
    self.distanceHint = distanceHint
  }

  public var supportsOmniDrop: Bool {
    supportedProtocols.contains(.omnidrop)
  }

  /// Deterministic routing priority: OmniDrop always leads when present.
  public var preferredProtocol: ProtocolKind {
    if supportedProtocols.contains(.omnidrop) { return .omnidrop }
    return supportedProtocols.first ?? .omnidrop
  }

  public var orderedProtocols: [ProtocolKind] {
    var ordered: [ProtocolKind] = [preferredProtocol]
    for proto in supportedProtocols where proto != preferredProtocol {
      ordered.append(proto)
    }
    return ordered
  }

  public var primaryChannel: ChannelKind {
    availableChannels.first ?? .lanDirect
  }
}

// MARK: - Protocol Adapter Model

public struct MockAdapterState: Identifiable, Hashable, Codable, Sendable {
  public var id: String { protocolKind.rawValue }
  public let protocolKind: ProtocolKind
  public var enabled: Bool
  public var status: AdapterStatus
  public var directionSupport: AdapterDirectionSupport
  public var statusReasonCode: String?
  public var requirePin: Bool
  public var pinConfigured: Bool
  public let supportsFiles: Bool
  public let supportsDirectories: Bool
  public let supportsText: Bool
  public let supportsLinks: Bool
  public let supportsPinVerification: Bool

  public init(
    protocolKind: ProtocolKind,
    enabled: Bool,
    status: AdapterStatus,
    directionSupport: AdapterDirectionSupport = .sendAndReceive,
    statusReasonCode: String? = nil,
    requirePin: Bool = false,
    pinConfigured: Bool = false,
    supportsFiles: Bool = true,
    supportsDirectories: Bool = true,
    supportsText: Bool = true,
    supportsLinks: Bool = true,
    supportsPinVerification: Bool = false
  ) {
    self.protocolKind = protocolKind
    self.enabled = enabled
    self.status = status
    self.directionSupport = directionSupport
    self.statusReasonCode = statusReasonCode
    self.requirePin = requirePin
    self.pinConfigured = pinConfigured
    self.supportsFiles = supportsFiles
    self.supportsDirectories = supportsDirectories
    self.supportsText = supportsText
    self.supportsLinks = supportsLinks
    self.supportsPinVerification = supportsPinVerification
  }

  public func supports(itemKind: ItemKind) -> Bool {
    switch itemKind {
    case .file: supportsFiles
    case .directory: supportsDirectories
    case .text: supportsText
    case .link: supportsLinks
    }
  }

  public var statusSummary: String {
    switch status {
    case .available:
      return "可用（\(directionSupport.displayName)）"
    case .degraded:
      return "受限（\(directionSupport.displayName)）"
    case .unsupported:
      return "当前设备系统不支持此互通协议"
    case .disabled:
      return "已关闭"
    }
  }
}

// MARK: - Transfer & History Models

public struct MockTransferRecord: Identifiable, Hashable, Codable, Sendable {
  public let id: String
  public let direction: TransferDirection
  public var state: TransferState
  public let protocolKind: ProtocolKind
  public let channel: ChannelKind
  public let peerId: String
  public let peerDisplayName: String
  public let peerFormFactor: PeerFormFactor
  public let items: [MockShareItem]
  public let totalBytes: UInt64
  public var transferredBytes: UInt64
  public var speedBytesPerSec: UInt64
  public var verificationCode: String?
  public let dayGroup: String
  public let timeLabel: String
  public var conflictResolution: ConflictResolution
  public var errorSummary: String?
  public let isWebGuest: Bool

  public init(
    id: String = UUID().uuidString,
    direction: TransferDirection,
    state: TransferState,
    protocolKind: ProtocolKind,
    channel: ChannelKind,
    peerId: String,
    peerDisplayName: String,
    peerFormFactor: PeerFormFactor,
    items: [MockShareItem],
    totalBytes: UInt64,
    transferredBytes: UInt64 = 0,
    speedBytesPerSec: UInt64 = 0,
    verificationCode: String? = nil,
    dayGroup: String = "今天",
    timeLabel: String = "刚刚",
    conflictResolution: ConflictResolution = .none,
    errorSummary: String? = nil,
    isWebGuest: Bool = false
  ) {
    self.id = id
    self.direction = direction
    self.state = state
    self.protocolKind = protocolKind
    self.channel = channel
    self.peerId = peerId
    self.peerDisplayName = peerDisplayName
    self.peerFormFactor = peerFormFactor
    self.items = items
    self.totalBytes = totalBytes
    self.transferredBytes = transferredBytes
    self.speedBytesPerSec = speedBytesPerSec
    self.verificationCode = verificationCode
    self.dayGroup = dayGroup
    self.timeLabel = timeLabel
    self.conflictResolution = conflictResolution
    self.errorSummary = errorSummary
    self.isWebGuest = isWebGuest
  }

  public var progressFraction: Double {
    guard totalBytes > 0 else {
      return state == .completed ? 1.0 : 0.0
    }
    return min(1.0, max(0.0, Double(transferredBytes) / Double(totalBytes)))
  }

  public var primaryTitle: String {
    guard let first = items.first else { return "传输内容" }
    if items.count == 1 {
      return first.name
    }
    return "\(first.name) 等 \(items.count) 项"
  }

  public var summarySubtitle: String {
    let sizeText =
      totalBytes > 0
      ? MobileFormatters.byteCount(totalBytes) : (items.first?.sizeDisplay ?? "")
    let dirText = direction == .incoming ? "来自 \(peerDisplayName)" : "发送至 \(peerDisplayName)"
    if sizeText.isEmpty {
      return "\(dirText) · \(protocolKind.displayName)"
    }
    return "\(dirText) · \(sizeText)"
  }
}

public struct MockHistoryGroup: Identifiable, Hashable, Sendable {
  public var id: String { day }
  public let day: String
  public let items: [MockTransferRecord]

  public init(day: String, items: [MockTransferRecord]) {
    self.day = day
    self.items = items
  }
}

// MARK: - Trust Record Model (OmniDrop Only)

public struct MockTrustRecord: Identifiable, Hashable, Codable, Sendable {
  public let id: String
  public var displayName: String
  public let formFactor: PeerFormFactor
  public let keyFingerprint: String
  public var trustLevel: TrustLevel
  public let pairedVia: String
  public let lastVerifiedLabel: String

  public init(
    id: String,
    displayName: String,
    formFactor: PeerFormFactor,
    keyFingerprint: String,
    trustLevel: TrustLevel,
    pairedVia: String,
    lastVerifiedLabel: String
  ) {
    self.id = id
    self.displayName = displayName
    self.formFactor = formFactor
    self.keyFingerprint = keyFingerprint
    self.trustLevel = trustLevel
    self.pairedVia = pairedVia
    self.lastVerifiedLabel = lastVerifiedLabel
  }
}

// MARK: - High-Priority Modals & Session Models

public struct MockIncomingOffer: Identifiable, Equatable, Sendable {
  public let id: String
  public let peerId: String
  public let senderName: String
  public let senderFormFactor: PeerFormFactor
  public let protocolKind: ProtocolKind
  public let channel: ChannelKind
  public let trustLevel: TrustLevel
  public let items: [MockShareItem]
  public let totalBytes: UInt64
  public let verificationCode: String?
  public let expiresAt: Date

  public init(
    id: String = UUID().uuidString,
    peerId: String,
    senderName: String,
    senderFormFactor: PeerFormFactor,
    protocolKind: ProtocolKind,
    channel: ChannelKind,
    trustLevel: TrustLevel,
    items: [MockShareItem],
    totalBytes: UInt64,
    verificationCode: String? = nil,
    expiresAt: Date = Date().addingTimeInterval(60)
  ) {
    self.id = id
    self.peerId = peerId
    self.senderName = senderName
    self.senderFormFactor = senderFormFactor
    self.protocolKind = protocolKind
    self.channel = channel
    self.trustLevel = trustLevel
    self.items = items
    self.totalBytes = totalBytes
    self.verificationCode = verificationCode
    self.expiresAt = expiresAt
  }
}

public struct MockKeyMismatchAlert: Identifiable, Equatable, Sendable {
  public let id: String
  public let peerId: String
  public let displayName: String
  public let pinnedFingerprint: String
  public let observedFingerprint: String

  public init(
    id: String = UUID().uuidString,
    peerId: String,
    displayName: String,
    pinnedFingerprint: String,
    observedFingerprint: String
  ) {
    self.id = id
    self.peerId = peerId
    self.displayName = displayName
    self.pinnedFingerprint = pinnedFingerprint
    self.observedFingerprint = observedFingerprint
  }
}

public struct MockPinRetryContext: Identifiable, Equatable, Sendable {
  public let id: UUID
  public let peer: MockNearbyDevice
  public let items: [MockShareItem]
  public let protocolKind: ProtocolKind
  public var errorMessage: String?

  public init(
    id: UUID = UUID(),
    peer: MockNearbyDevice,
    items: [MockShareItem],
    protocolKind: ProtocolKind,
    errorMessage: String? = nil
  ) {
    self.id = id
    self.peer = peer
    self.items = items
    self.protocolKind = protocolKind
    self.errorMessage = errorMessage
  }
}

public struct MockPairingChallenge: Identifiable, Equatable, Sendable {
  public let id: String
  public let peerName: String
  public let formFactor: PeerFormFactor
  public let sasCode: String
  public let peerFingerprint: String
  public let localFingerprint: String
  public let expiresAt: Date

  public init(
    id: String = UUID().uuidString,
    peerName: String,
    formFactor: PeerFormFactor,
    sasCode: String,
    peerFingerprint: String,
    localFingerprint: String,
    expiresAt: Date = Date().addingTimeInterval(120)
  ) {
    self.id = id
    self.peerName = peerName
    self.formFactor = formFactor
    self.sasCode = sasCode
    self.peerFingerprint = peerFingerprint
    self.localFingerprint = localFingerprint
    self.expiresAt = expiresAt
  }
}

public struct MockWebSession: Identifiable, Equatable, Sendable {
  public let id: String
  public let mode: WebSessionMode
  public var state: WebSessionState
  public let channel: ChannelKind
  public let accessUrl: String
  public let pairingCode: String
  public let qrPayload: String
  public var pendingGuestLabel: String?
  public var connectedGuestLabel: String?
  public let presetItemCount: Int
  public let expiresAt: Date

  public init(
    id: String = UUID().uuidString,
    mode: WebSessionMode,
    state: WebSessionState = .active,
    channel: ChannelKind = .webLocal,
    accessUrl: String,
    pairingCode: String,
    qrPayload: String,
    pendingGuestLabel: String? = nil,
    connectedGuestLabel: String? = nil,
    presetItemCount: Int = 0,
    expiresAt: Date = Date().addingTimeInterval(600)
  ) {
    self.id = id
    self.mode = mode
    self.state = state
    self.channel = channel
    self.accessUrl = accessUrl
    self.pairingCode = pairingCode
    self.qrPayload = qrPayload
    self.pendingGuestLabel = pendingGuestLabel
    self.connectedGuestLabel = connectedGuestLabel
    self.presetItemCount = presetItemCount
    self.expiresAt = expiresAt
  }
}

public struct SendPrecheckOutcome: Equatable, Sendable {
  public let isAllowed: Bool
  public let reason: String?
  public let suggestedProtocol: ProtocolKind?

  public static let allowed = SendPrecheckOutcome(
    isAllowed: true, reason: nil, suggestedProtocol: nil)
}

public struct MobileToastMessage: Equatable, Identifiable, Sendable {
  public let id: UUID
  public let text: String
  public let icon: MobileSymbol
  public let isError: Bool

  public init(
    id: UUID = UUID(),
    text: String,
    icon: MobileSymbol = .checkmark,
    isError: Bool = false
  ) {
    self.id = id
    self.text = text
    self.icon = icon
    self.isError = isError
  }
}
