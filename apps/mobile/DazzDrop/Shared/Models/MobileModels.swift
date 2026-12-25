import Foundation

// MARK: - Primary Navigation & Routes

/// Two-tab primary navigation: Receive & Send.
public enum MobileTab: String, CaseIterable, Identifiable, Sendable {
  case receive
  case send

  public var id: String { rawValue }

  public var label: String {
    switch self {
    case .receive: LocaleKeys.tab.receive.tr()
    case .send: LocaleKeys.tab.send.tr()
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
  public let symbol: MobileSymbol
  public let tintHex: UInt32
  public let inlineText: String?
  public let sourcePath: String?
  public let finalPath: String?
  public let isClipboardSnapshot: Bool
  public let folderItemCount: Int?

  public init(
    id: String = UUID().uuidString,
    kind: ItemKind,
    name: String,
    subtitle: String,
    sizeBytes: UInt64,
    symbol: MobileSymbol,
    tintHex: UInt32,
    inlineText: String? = nil,
    sourcePath: String? = nil,
    finalPath: String? = nil,
    isClipboardSnapshot: Bool = false,
    folderItemCount: Int? = nil
  ) {
    self.id = id
    self.kind = kind
    self.name = name
    self.subtitle = subtitle
    self.sizeBytes = sizeBytes
    self.symbol = symbol
    self.tintHex = tintHex
    self.inlineText = inlineText
    self.sourcePath = sourcePath
    self.finalPath = finalPath
    self.isClipboardSnapshot = isClipboardSnapshot
    self.folderItemCount = folderItemCount
  }

  public var sizeDisplay: String {
    if kind == .text || kind == .link {
      return LocaleKeys.common.charsCount.tr(max(1, (inlineText ?? name).count))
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
  public let publicKey: String?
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
    publicKey: String? = nil,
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
    self.publicKey = publicKey
    self.keyMismatch = keyMismatch
    self.requiresPin = requiresPin
    self.expectedPin = expectedPin
    self.distanceHint = distanceHint
  }

  public var supportsDazzDrop: Bool {
    supportedProtocols.contains(.dazzdrop)
  }

  /// Deterministic routing priority: DazzDrop always leads when present.
  public var preferredProtocol: ProtocolKind {
    if supportedProtocols.contains(.dazzdrop) { return .dazzdrop }
    return supportedProtocols.first ?? .dazzdrop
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
      return LocaleKeys.adapter.status.available.tr(directionSupport.displayName)
    case .degraded:
      return LocaleKeys.adapter.status.degraded.tr(directionSupport.displayName)
    case .unsupported:
      return LocaleKeys.adapter.status.unsupported.tr()
    case .disabled:
      return LocaleKeys.adapter.status.disabled.tr()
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
    guard let first = items.first else { return LocaleKeys.common.transferContent.tr() }
    if items.count == 1 {
      return first.name
    }
    return LocaleKeys.common.primaryTitleMulti.tr(first.name, items.count)
  }

  public var summarySubtitle: String {
    let sizeText =
      totalBytes > 0
      ? MobileFormatters.byteCount(totalBytes) : (items.first?.sizeDisplay ?? "")
    let dirText =
      direction == .incoming
      ? LocaleKeys.transfer.fromPeer.tr(peerDisplayName)
      : LocaleKeys.transfer.toPeer.tr(peerDisplayName)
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

// MARK: - Trust Record Model (DazzDrop Only)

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
  public let observedPublicKey: String?

  public init(
    id: String = UUID().uuidString,
    peerId: String,
    displayName: String,
    pinnedFingerprint: String,
    observedFingerprint: String,
    observedPublicKey: String? = nil
  ) {
    self.id = id
    self.peerId = peerId
    self.displayName = displayName
    self.pinnedFingerprint = pinnedFingerprint
    self.observedFingerprint = observedFingerprint
    self.observedPublicKey = observedPublicKey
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
  public var pendingPeerId: String?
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
    pendingPeerId: String? = nil,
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
    self.pendingPeerId = pendingPeerId
    self.pendingGuestLabel = pendingGuestLabel
    self.connectedGuestLabel = connectedGuestLabel
    self.presetItemCount = presetItemCount
    self.expiresAt = expiresAt
  }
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
