import Foundation

// MARK: - Canonical Domain Enums

public enum ProtocolKind: String, Codable, CaseIterable, Identifiable, Hashable, Sendable {
  case dazzdrop = "dazzdrop"
  case quickShare = "quick_share"
  case airdrop = "airdrop"
  case localsend = "localsend"

  public var id: String { rawValue }

  public var isNative: Bool { self == .dazzdrop }
  public var isThirdParty: Bool { !isNative }

  public var displayName: String {
    switch self {
    case .dazzdrop: return LocaleKeys.protocol.dazzdrop.name.tr()
    case .quickShare: return LocaleKeys.protocol.quickShare.name.tr()
    case .airdrop: return LocaleKeys.protocol.airdrop.name.tr()
    case .localsend: return LocaleKeys.protocol.localsend.name.tr()
    }
  }

  public var subtitle: String {
    switch self {
    case .dazzdrop: return LocaleKeys.protocol.dazzdrop.subtitle.tr()
    case .localsend: return LocaleKeys.protocol.localsend.subtitle.tr()
    case .quickShare: return LocaleKeys.protocol.quickShare.subtitle.tr()
    case .airdrop: return LocaleKeys.protocol.airdrop.subtitle.tr()
    }
  }

  public var systemImage: String {
    switch self {
    case .dazzdrop: return "bolt.shield.fill"
    case .localsend: return "wifi"
    case .quickShare: return "dot.radiowaves.left.and.right"
    case .airdrop: return "airplayaudio"
    }
  }
}

public enum AdapterStatus: String, Codable, Hashable, Sendable {
  case available
  case degraded
  case unsupported
  case disabled

  public var displayName: String {
    switch self {
    case .available: return LocaleKeys.adapter.status.available.tr()
    case .degraded: return LocaleKeys.adapter.status.degraded.tr()
    case .unsupported: return LocaleKeys.adapter.status.unsupported.tr()
    case .disabled: return LocaleKeys.adapter.status.disabled.tr()
    }
  }
}

public enum AdapterDirectionSupport: String, Codable, Hashable, Sendable {
  case sendAndReceive = "send_and_receive"
  case sendOnly = "send_only"
  case receiveOnly = "receive_only"
  case none = "none"

  public var canSend: Bool {
    self == .sendAndReceive || self == .sendOnly
  }

  public var canReceive: Bool {
    self == .sendAndReceive || self == .receiveOnly
  }

  public var displayName: String {
    switch self {
    case .sendAndReceive: return LocaleKeys.adapter.dir.both.tr()
    case .sendOnly: return LocaleKeys.adapter.dir.sendOnly.tr()
    case .receiveOnly: return LocaleKeys.adapter.dir.receiveOnly.tr()
    case .none: return LocaleKeys.adapter.dir.none.tr()
    }
  }
}

public enum DeviceKind: String, Codable, Hashable, Sendable {
  case desktop
  case mobile
  case webGuest = "web_guest"

  public var displayName: String {
    switch self {
    case .desktop: return LocaleKeys.device.kind.desktop.tr()
    case .mobile: return LocaleKeys.device.kind.mobile.tr()
    case .webGuest: return LocaleKeys.device.kind.webGuest.tr()
    }
  }

  public var systemImage: String {
    switch self {
    case .desktop: return "laptopcomputer"
    case .mobile: return "iphone"
    case .webGuest: return "globe"
    }
  }
}

public enum TrustLevel: String, Codable, CaseIterable, Hashable, Sendable {
  case untrusted
  case trusted
  case blocked

  public var displayName: String {
    switch self {
    case .trusted: return LocaleKeys.trust.trusted.tr()
    case .untrusted: return LocaleKeys.trust.untrusted.tr()
    case .blocked: return LocaleKeys.trust.blocked.tr()
    }
  }
}

public enum AutoAcceptPolicy: String, Codable, CaseIterable, Identifiable, Hashable, Sendable {
  case alwaysAsk = "always_ask"
  case trustedOnly = "trusted_only"
  case neverReceive = "never_receive"

  public var id: String { rawValue }

  public var displayName: String {
    switch self {
    case .alwaysAsk: return LocaleKeys.policy.autoAccept.alwaysAsk.tr()
    case .trustedOnly: return LocaleKeys.policy.autoAccept.trustedOnly.tr()
    case .neverReceive: return LocaleKeys.policy.autoAccept.neverReceive.tr()
    }
  }

  public var descriptionText: String {
    switch self {
    case .alwaysAsk:
      return LocaleKeys.policy.autoAccept.alwaysAskDesc.tr()
    case .trustedOnly:
      return LocaleKeys.policy.autoAccept.trustedOnlyDesc.tr()
    case .neverReceive:
      return LocaleKeys.policy.autoAccept.neverReceiveDesc.tr()
    }
  }
}

public enum ConflictPolicy: String, Codable, CaseIterable, Identifiable, Hashable, Sendable {
  case autoRename = "auto_rename"
  case overwrite = "overwrite"
  case skip = "skip"

  public var id: String { rawValue }

  public var displayName: String {
    switch self {
    case .autoRename: return LocaleKeys.policy.conflict.autoRename.tr()
    case .overwrite: return LocaleKeys.policy.conflict.overwrite.tr()
    case .skip: return LocaleKeys.policy.conflict.skip.tr()
    }
  }
}

public enum ConflictResolution: String, Codable, Hashable, Sendable {
  case none
  case renamed
  case overwritten
  case skipped

  public var displayName: String {
    switch self {
    case .none: return LocaleKeys.common.done.tr()
    case .renamed: return LocaleKeys.conflict.renamed.tr()
    case .overwritten: return LocaleKeys.conflict.overwritten.tr()
    case .skipped: return LocaleKeys.conflict.skipped.tr()
    }
  }
}

public enum TransferDirection: String, Codable, Hashable, Sendable {
  case outgoing
  case incoming

  public var displayName: String {
    switch self {
    case .outgoing: return LocaleKeys.transfer.dir.outgoing.tr()
    case .incoming: return LocaleKeys.transfer.dir.incoming.tr()
    }
  }
}

public enum TransferState: String, Codable, Hashable, Sendable {
  case draft
  case offering
  case waitingAcceptance = "waiting_acceptance"
  case transferring
  case verifying
  case completed
  case rejected
  case cancelled
  case failed
  case expired

  public var isTerminal: Bool {
    switch self {
    case .completed, .rejected, .cancelled, .failed, .expired:
      return true
    case .draft, .offering, .waitingAcceptance, .transferring, .verifying:
      return false
    }
  }

  public var isInFlight: Bool {
    switch self {
    case .offering, .waitingAcceptance, .transferring, .verifying:
      return true
    default:
      return false
    }
  }

  public var requiresKeepAwake: Bool {
    self == .transferring || self == .verifying
  }

  public var displayName: String {
    switch self {
    case .draft: return LocaleKeys.transfer.state.offering.tr()
    case .offering: return LocaleKeys.transfer.state.offering.tr()
    case .waitingAcceptance: return LocaleKeys.transfer.state.waiting.tr()
    case .transferring: return LocaleKeys.transfer.state.transferring.tr()
    case .verifying: return LocaleKeys.transfer.state.verifying.tr()
    case .completed: return LocaleKeys.transfer.state.completed.tr()
    case .rejected: return LocaleKeys.transfer.state.rejected.tr()
    case .cancelled: return LocaleKeys.transfer.state.cancelled.tr()
    case .failed: return LocaleKeys.transfer.state.failed.tr()
    case .expired: return LocaleKeys.webSession.state.expired.tr()
    }
  }
}

public enum ItemKind: String, Codable, Hashable, Sendable {
  case file
  case directory
  case text
  case link

  public var displayName: String {
    switch self {
    case .file: return LocaleKeys.itemKind.file.tr()
    case .directory: return LocaleKeys.itemKind.directory.tr()
    case .text: return LocaleKeys.itemKind.text.tr()
    case .link: return LocaleKeys.itemKind.link.tr()
    }
  }

  public var systemImage: String {
    switch self {
    case .file: return "doc.fill"
    case .directory: return "folder.fill"
    case .text: return "text.alignleft"
    case .link: return "link"
    }
  }
}

public enum ChannelKind: String, Codable, CaseIterable, Hashable, Sendable {
  case lanDirect = "lan_direct"
  case proximityDirect = "proximity_direct"
  case encryptedRelay = "encrypted_relay"
  case webLocal = "web_local"
  case webRelay = "web_relay"

  public var isRelay: Bool {
    self == .encryptedRelay || self == .webRelay
  }

  public var isWeb: Bool {
    self == .webLocal || self == .webRelay
  }

  public var displayName: String {
    switch self {
    case .lanDirect: return LocaleKeys.channel.lanDirect.tr()
    case .proximityDirect: return LocaleKeys.channel.proximityDirect.tr()
    case .encryptedRelay: return LocaleKeys.channel.encryptedRelay.tr()
    case .webLocal: return LocaleKeys.channel.webLocal.tr()
    case .webRelay: return LocaleKeys.channel.webRelay.tr()
    }
  }

  public var systemImage: String {
    switch self {
    case .lanDirect, .webLocal: return "wifi"
    case .proximityDirect: return "antenna.radiowaves.left.and.right"
    case .encryptedRelay, .webRelay: return "lock.icloud"
    }
  }
}

public enum WebSessionMode: String, Codable, CaseIterable, Identifiable, Hashable, Sendable {
  case receiveFromWeb = "receive_from_web"
  case sendToWeb = "send_to_web"
  case bidirectional = "bidirectional"

  public var id: String { rawValue }

  public var displayName: String {
    switch self {
    case .receiveFromWeb: return LocaleKeys.webSession.mode.receive.tr()
    case .sendToWeb: return LocaleKeys.webSession.mode.send.tr()
    case .bidirectional: return LocaleKeys.webSession.mode.bidirectional.tr()
    }
  }
}

public enum WebSessionState: String, Codable, Hashable, Sendable {
  case active
  case paired
  case closed
  case expired

  public var isLive: Bool {
    self == .active || self == .paired
  }

  public var displayName: String {
    switch self {
    case .active: return LocaleKeys.webSession.state.active.tr()
    case .paired: return LocaleKeys.webSession.state.paired.tr()
    case .closed: return LocaleKeys.webSession.state.closed.tr()
    case .expired: return LocaleKeys.webSession.state.expired.tr()
    }
  }
}

// MARK: - Canonical Domain Entities

public struct LocalIdentityDTO: Codable, Equatable, Sendable {
  public let deviceId: String
  public let displayName: String
  public let deviceKind: DeviceKind
  public let publicKey: String
  public let keyFingerprint: String
  public let runtimeEpoch: String
  public let createdAt: UInt64
  public let updatedAt: UInt64

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case displayName = "display_name"
    case deviceKind = "device_kind"
    case publicKey = "public_key"
    case keyFingerprint = "key_fingerprint"
    case runtimeEpoch = "runtime_epoch"
    case createdAt = "created_at"
    case updatedAt = "updated_at"
  }
}

public struct ProtocolAdapterCapabilitiesDTO: Codable, Equatable, Hashable, Sendable {
  public let supportsFiles: Bool
  public let supportsDirectories: Bool
  public let supportsText: Bool
  public let supportsLinks: Bool
  public let supportsRelay: Bool
  public let supportsWebSession: Bool
  public let supportsTrustPinning: Bool
  public let supportsAutoAccept: Bool
  public let supportsPinVerification: Bool
  public let supportsCancel: Bool
  public let maxSingleItemBytes: UInt64?

  enum CodingKeys: String, CodingKey {
    case supportsFiles = "supports_files"
    case supportsDirectories = "supports_directories"
    case supportsText = "supports_text"
    case supportsLinks = "supports_links"
    case supportsRelay = "supports_relay"
    case supportsWebSession = "supports_web_session"
    case supportsTrustPinning = "supports_trust_pinning"
    case supportsAutoAccept = "supports_auto_accept"
    case supportsPinVerification = "supports_pin_verification"
    case supportsCancel = "supports_cancel"
    case maxSingleItemBytes = "max_single_item_bytes"
  }

  public func supports(itemKind: ItemKind) -> Bool {
    switch itemKind {
    case .file: return supportsFiles
    case .directory: return supportsDirectories
    case .text: return supportsText
    case .link: return supportsLinks
    }
  }
}

public struct ProtocolAdapterStateDTO: Codable, Equatable, Identifiable, Sendable {
  public let protocolKind: ProtocolKind
  public let enabled: Bool
  public let status: AdapterStatus
  public let directionSupport: AdapterDirectionSupport
  public let statusReasonCode: String?
  public let capabilities: ProtocolAdapterCapabilitiesDTO

  public var id: String { protocolKind.rawValue }

  enum CodingKeys: String, CodingKey {
    case protocolKind = "protocol"
    case enabled
    case status
    case directionSupport = "direction_support"
    case statusReasonCode = "status_reason_code"
    case capabilities
  }

  public var statusSummary: String {
    switch status {
    case .available:
      return "\(status.displayName)（\(directionSupport.displayName)）"
    case .degraded:
      return "\(status.displayName)（\(directionSupport.displayName)）"
    case .unsupported:
      return LocaleKeys.adapter.unsupportedDetail.tr()
    case .disabled:
      return LocaleKeys.adapter.status.disabled.tr()
    }
  }
}

public struct ProtocolAdapterConfigDTO: Codable, Equatable, Identifiable, Sendable {
  public let protocolKind: ProtocolKind
  public let enabled: Bool
  public let requirePin: Bool
  public let pinConfigured: Bool

  public var id: String { protocolKind.rawValue }

  enum CodingKeys: String, CodingKey {
    case protocolKind = "protocol"
    case enabled
    case requirePin = "require_pin"
    case pinConfigured = "pin_configured"
  }
}

public struct DeviceEndpointDTO: Codable, Equatable, Hashable, Sendable {
  public let protocolKind: ProtocolKind
  public let protocolPeerId: String
  public let availableChannels: [ChannelKind]
  public let addressHint: String?
  public let verificationHint: String?
  public let lastSeenAt: UInt64

  enum CodingKeys: String, CodingKey {
    case protocolKind = "protocol"
    case protocolPeerId = "protocol_peer_id"
    case availableChannels = "available_channels"
    case addressHint = "address_hint"
    case verificationHint = "verification_hint"
    case lastSeenAt = "last_seen_at"
  }
}

public struct DeviceDTO: Codable, Equatable, Identifiable, Sendable {
  public let deviceId: String
  public let displayName: String
  public let deviceKind: DeviceKind
  public let endpoints: [DeviceEndpointDTO]
  public let preferredProtocol: ProtocolKind
  public let supportedProtocols: [ProtocolKind]
  public let publicKey: String?
  public let keyFingerprint: String?
  public let trustLevel: TrustLevel
  public let availableChannels: [ChannelKind]
  public let isOnline: Bool
  public let keyMismatch: Bool
  public let lastSeenAt: UInt64

  public var id: String { deviceId }

  public var supportsDazzDrop: Bool {
    supportedProtocols.contains(.dazzdrop)
  }

  /// Protocols ordered with `preferredProtocol` first.
  public var orderedProtocols: [ProtocolKind] {
    var result: [ProtocolKind] = [preferredProtocol]
    for proto in supportedProtocols where proto != preferredProtocol {
      result.append(proto)
    }
    return result
  }

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case displayName = "display_name"
    case deviceKind = "device_kind"
    case endpoints
    case preferredProtocol = "preferred_protocol"
    case supportedProtocols = "supported_protocols"
    case publicKey = "public_key"
    case keyFingerprint = "key_fingerprint"
    case trustLevel = "trust_level"
    case availableChannels = "available_channels"
    case isOnline = "is_online"
    case keyMismatch = "key_mismatch"
    case lastSeenAt = "last_seen_at"
  }
}

public struct TrustRecordDTO: Codable, Equatable, Identifiable, Sendable {
  public let deviceId: String
  public let displayNameSnapshot: String
  public let deviceKind: DeviceKind
  public let pinnedPublicKey: String?
  public let keyFingerprint: String?
  public let trustLevel: TrustLevel
  public let pairedVia: String?
  public let pairedAt: UInt64?
  public let createdAt: UInt64
  public let updatedAt: UInt64
  public let lastVerifiedAt: UInt64?

  public var id: String { deviceId }

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case displayNameSnapshot = "display_name_snapshot"
    case deviceKind = "device_kind"
    case pinnedPublicKey = "pinned_public_key"
    case keyFingerprint = "key_fingerprint"
    case trustLevel = "trust_level"
    case pairedVia = "paired_via"
    case pairedAt = "paired_at"
    case createdAt = "created_at"
    case updatedAt = "updated_at"
    case lastVerifiedAt = "last_verified_at"
  }
}

public struct ReceiveSettingsDTO: Codable, Equatable, Sendable {
  public let autoAcceptPolicy: AutoAcceptPolicy
  public let conflictPolicy: ConflictPolicy
  public let receiveDirectory: String
  public let discoverable: Bool
  public let allowEncryptedRelay: Bool
  public let relayEndpoint: String?
  public let allowWebSessions: Bool
  public let protocolConfigs: [ProtocolAdapterConfigDTO]
  public let offerTimeoutSeconds: UInt32
  public let maxAutoAcceptBytes: UInt64?
  public let keepHistoryLimit: UInt32
  public let updatedAt: UInt64

  enum CodingKeys: String, CodingKey {
    case autoAcceptPolicy = "auto_accept_policy"
    case conflictPolicy = "conflict_policy"
    case receiveDirectory = "receive_directory"
    case discoverable
    case allowEncryptedRelay = "allow_encrypted_relay"
    case relayEndpoint = "relay_endpoint"
    case allowWebSessions = "allow_web_sessions"
    case protocolConfigs = "protocol_configs"
    case offerTimeoutSeconds = "offer_timeout_seconds"
    case maxAutoAcceptBytes = "max_auto_accept_bytes"
    case keepHistoryLimit = "keep_history_limit"
    case updatedAt = "updated_at"
  }

  public func config(for protocolKind: ProtocolKind) -> ProtocolAdapterConfigDTO? {
    protocolConfigs.first(where: { $0.protocolKind == protocolKind })
  }
}

public struct TransferItemDTO: Codable, Equatable, Identifiable, Sendable {
  public let itemId: String
  public let transferId: String
  public let kind: ItemKind
  public let name: String
  public let relativePath: String?
  public let mimeType: String?
  public let sizeBytes: UInt64
  public let transferredBytes: UInt64
  public let sha256: String?
  public let inlineText: String?
  public let sourcePath: String?
  public let finalPath: String?
  public let conflictResolution: ConflictResolution?
  public let isClipboardSnapshot: Bool

  public var id: String { itemId }

  enum CodingKeys: String, CodingKey {
    case itemId = "item_id"
    case transferId = "transfer_id"
    case kind
    case name
    case relativePath = "relative_path"
    case mimeType = "mime_type"
    case sizeBytes = "size_bytes"
    case transferredBytes = "transferred_bytes"
    case sha256
    case inlineText = "inline_text"
    case sourcePath = "source_path"
    case finalPath = "final_path"
    case conflictResolution = "conflict_resolution"
    case isClipboardSnapshot = "is_clipboard_snapshot"
  }
}

public struct TransferDTO: Codable, Equatable, Identifiable, Sendable {
  public let transferId: String
  public let direction: TransferDirection
  public var state: TransferState
  public var protocolKind: ProtocolKind?
  public let targetProtocol: ProtocolKind?
  public let peerDeviceId: String?
  public let peerDisplayName: String?
  public var channel: ChannelKind?
  public var verificationCode: String?
  public let webSessionId: String?
  public let conflictPolicyApplied: ConflictPolicy?
  public let receiveDirectoryApplied: String?
  public let itemCount: UInt32
  public var totalBytes: UInt64
  public var transferredBytes: UInt64
  public var errorCode: String?
  public var errorMessage: String?
  public let expiresAt: UInt64?
  public let createdAt: UInt64
  public let startedAt: UInt64?
  public let finishedAt: UInt64?
  public var items: [TransferItemDTO]?

  public var id: String { transferId }

  public var progressFraction: Double {
    guard totalBytes > 0 else {
      return state == .completed ? 1.0 : 0.0
    }
    return min(1.0, max(0.0, Double(transferredBytes) / Double(totalBytes)))
  }

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case direction
    case state
    case protocolKind = "protocol"
    case targetProtocol = "target_protocol"
    case peerDeviceId = "peer_device_id"
    case peerDisplayName = "peer_display_name"
    case channel
    case verificationCode = "verification_code"
    case webSessionId = "web_session_id"
    case conflictPolicyApplied = "conflict_policy_applied"
    case receiveDirectoryApplied = "receive_directory_applied"
    case itemCount = "item_count"
    case totalBytes = "total_bytes"
    case transferredBytes = "transferred_bytes"
    case errorCode = "error_code"
    case errorMessage = "error_message"
    case expiresAt = "expires_at"
    case createdAt = "created_at"
    case startedAt = "started_at"
    case finishedAt = "finished_at"
    case items
  }
}

public struct WebSessionDTO: Codable, Equatable, Identifiable, Sendable {
  public let sessionId: String
  public let mode: WebSessionMode
  public let state: WebSessionState
  public let channel: ChannelKind
  public let accessUrl: String
  public let qrPayload: String
  public let pairingCode: String
  public let pairedGuestId: String?
  public let pairedGuestLabel: String?
  public let presetTransferId: String?
  public let maxTransfers: UInt32?
  public let createdAt: UInt64
  public let expiresAt: UInt64
  public let closedAt: UInt64?

  public var id: String { sessionId }

  enum CodingKeys: String, CodingKey {
    case sessionId = "session_id"
    case mode
    case state
    case channel
    case accessUrl = "access_url"
    case qrPayload = "qr_payload"
    case pairingCode = "pairing_code"
    case pairedGuestId = "paired_guest_id"
    case pairedGuestLabel = "paired_guest_label"
    case presetTransferId = "preset_transfer_id"
    case maxTransfers = "max_transfers"
    case createdAt = "created_at"
    case expiresAt = "expires_at"
    case closedAt = "closed_at"
  }
}

public struct PendingWebPeerDTO: Codable, Equatable, Identifiable, Sendable {
  public let pendingPeerId: String
  public let pairedGuestLabel: String?
  public let remoteHint: String?

  public var id: String { pendingPeerId }

  enum CodingKeys: String, CodingKey {
    case pendingPeerId = "pending_peer_id"
    case pairedGuestLabel = "paired_guest_label"
    case remoteHint = "remote_hint"
  }
}

public struct ChannelCapabilitiesDTO: Codable, Equatable, Identifiable, Sendable {
  public let channel: ChannelKind
  public let discoveryMechanism: String
  public let natTraversal: Bool
  public let payloadGuidance: String
  public let e2eEncrypted: Bool
  public let offlineTolerant: Bool
  public let zeroKnowledgeRelay: Bool?
  public let clientlessBrowser: Bool
  public let supportsPersistentTrust: Bool

  public var id: String { channel.rawValue }

  enum CodingKeys: String, CodingKey {
    case channel
    case discoveryMechanism = "discovery_mechanism"
    case natTraversal = "nat_traversal"
    case payloadGuidance = "payload_guidance"
    case e2eEncrypted = "e2e_encrypted"
    case offlineTolerant = "offline_tolerant"
    case zeroKnowledgeRelay = "zero_knowledge_relay"
    case clientlessBrowser = "clientless_browser"
    case supportsPersistentTrust = "supports_persistent_trust"
  }
}

// MARK: - Control API Request & Response DTOs

public struct UpdateDisplayNameParams: Encodable, Sendable {
  public let displayName: String

  enum CodingKeys: String, CodingKey {
    case displayName = "display_name"
  }
}

public struct ProtocolConfigUpdateInput: Encodable, Sendable {
  public let protocolKind: ProtocolKind
  public let enabled: Bool?
  public let requirePin: Bool?
  public let pin: String?

  enum CodingKeys: String, CodingKey {
    case protocolKind = "protocol"
    case enabled
    case requirePin = "require_pin"
    case pin
  }
}

public struct SettingsUpdateParams: Encodable, Sendable {
  public var autoAcceptPolicy: AutoAcceptPolicy?
  public var conflictPolicy: ConflictPolicy?
  public var receiveDirectory: String?
  public var discoverable: Bool?
  public var allowEncryptedRelay: Bool?
  public var relayEndpoint: String?
  public var clearRelayEndpoint: Bool = false
  public var allowWebSessions: Bool?
  public var offerTimeoutSeconds: UInt32?
  public var maxAutoAcceptBytes: UInt64?
  public var clearMaxAutoAcceptBytes: Bool = false
  public var keepHistoryLimit: UInt32?
  public var protocolConfigs: [ProtocolConfigUpdateInput]?

  enum CodingKeys: String, CodingKey {
    case autoAcceptPolicy = "auto_accept_policy"
    case conflictPolicy = "conflict_policy"
    case receiveDirectory = "receive_directory"
    case discoverable
    case allowEncryptedRelay = "allow_encrypted_relay"
    case relayEndpoint = "relay_endpoint"
    case allowWebSessions = "allow_web_sessions"
    case offerTimeoutSeconds = "offer_timeout_seconds"
    case maxAutoAcceptBytes = "max_auto_accept_bytes"
    case keepHistoryLimit = "keep_history_limit"
    case protocolConfigs = "protocol_configs"
  }

  public func encode(to encoder: Encoder) throws {
    var container = encoder.container(keyedBy: CodingKeys.self)
    if let autoAcceptPolicy { try container.encode(autoAcceptPolicy, forKey: .autoAcceptPolicy) }
    if let conflictPolicy { try container.encode(conflictPolicy, forKey: .conflictPolicy) }
    if let receiveDirectory { try container.encode(receiveDirectory, forKey: .receiveDirectory) }
    if let discoverable { try container.encode(discoverable, forKey: .discoverable) }
    if let allowEncryptedRelay {
      try container.encode(allowEncryptedRelay, forKey: .allowEncryptedRelay)
    }
    if clearRelayEndpoint {
      try container.encodeNil(forKey: .relayEndpoint)
    } else if let relayEndpoint {
      try container.encode(relayEndpoint, forKey: .relayEndpoint)
    }
    if let allowWebSessions { try container.encode(allowWebSessions, forKey: .allowWebSessions) }
    if let offerTimeoutSeconds {
      try container.encode(offerTimeoutSeconds, forKey: .offerTimeoutSeconds)
    }
    if clearMaxAutoAcceptBytes {
      try container.encodeNil(forKey: .maxAutoAcceptBytes)
    } else if let maxAutoAcceptBytes {
      try container.encode(maxAutoAcceptBytes, forKey: .maxAutoAcceptBytes)
    }
    if let keepHistoryLimit { try container.encode(keepHistoryLimit, forKey: .keepHistoryLimit) }
    if let protocolConfigs { try container.encode(protocolConfigs, forKey: .protocolConfigs) }
  }
}

public struct AdapterSetEnabledParams: Encodable, Sendable {
  public let protocolKind: ProtocolKind
  public let enabled: Bool

  enum CodingKeys: String, CodingKey {
    case protocolKind = "protocol"
    case enabled
  }
}

public struct DiscoveryStatusResult: Decodable, Sendable {
  public let active: Bool
}

public struct DiscoveryRefreshResult: Decodable, Sendable {
  public let refreshedAt: UInt64

  enum CodingKeys: String, CodingKey {
    case refreshedAt = "refreshed_at"
  }
}

public struct DiscoveryListDevicesParams: Encodable, Sendable {
  public let includeOfflineTrusted: Bool

  enum CodingKeys: String, CodingKey {
    case includeOfflineTrusted = "include_offline_trusted"
  }
}

public struct ProbeEndpointParams: Encodable, Sendable {
  public let host: String?
  public let port: UInt16?
  public let endpoint: String?
  public let expectedDeviceId: String?

  enum CodingKeys: String, CodingKey {
    case host
    case port
    case endpoint
    case expectedDeviceId = "expected_device_id"
  }
}

public struct DraftItemInput: Codable, Equatable, Identifiable, Sendable {
  public let id: String
  public let kind: ItemKind
  public let name: String?
  public let sourcePath: String?
  public let relativePath: String?
  public let inlineText: String?
  public let mimeType: String?
  public let sizeBytes: UInt64?
  public let isClipboardSnapshot: Bool

  public init(
    id: String = UUID().uuidString,
    kind: ItemKind,
    name: String? = nil,
    sourcePath: String? = nil,
    relativePath: String? = nil,
    inlineText: String? = nil,
    mimeType: String? = nil,
    sizeBytes: UInt64? = nil,
    isClipboardSnapshot: Bool = false
  ) {
    self.id = id
    self.kind = kind
    self.name = name
    self.sourcePath = sourcePath
    self.relativePath = relativePath
    self.inlineText = inlineText
    self.mimeType = mimeType
    self.sizeBytes = sizeBytes
    self.isClipboardSnapshot = isClipboardSnapshot
  }

  enum CodingKeys: String, CodingKey {
    case kind
    case name
    case sourcePath = "source_path"
    case relativePath = "relative_path"
    case inlineText = "inline_text"
    case mimeType = "mime_type"
    case sizeBytes = "size_bytes"
    case isClipboardSnapshot = "is_clipboard_snapshot"
  }

  public init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    self.id = UUID().uuidString
    self.kind = try container.decode(ItemKind.self, forKey: .kind)
    self.name = try container.decodeIfPresent(String.self, forKey: .name)
    self.sourcePath = try container.decodeIfPresent(String.self, forKey: .sourcePath)
    self.relativePath = try container.decodeIfPresent(String.self, forKey: .relativePath)
    self.inlineText = try container.decodeIfPresent(String.self, forKey: .inlineText)
    self.mimeType = try container.decodeIfPresent(String.self, forKey: .mimeType)
    self.sizeBytes = try container.decodeIfPresent(UInt64.self, forKey: .sizeBytes)
    self.isClipboardSnapshot =
      try container.decodeIfPresent(Bool.self, forKey: .isClipboardSnapshot) ?? false
  }

  public func encode(to encoder: Encoder) throws {
    var container = encoder.container(keyedBy: CodingKeys.self)
    try container.encode(kind, forKey: .kind)
    try container.encodeIfPresent(name, forKey: .name)
    try container.encodeIfPresent(sourcePath, forKey: .sourcePath)
    try container.encodeIfPresent(relativePath, forKey: .relativePath)
    try container.encodeIfPresent(inlineText, forKey: .inlineText)
    try container.encodeIfPresent(mimeType, forKey: .mimeType)
    try container.encodeIfPresent(sizeBytes, forKey: .sizeBytes)
    try container.encode(isClipboardSnapshot, forKey: .isClipboardSnapshot)
  }

  public var displayTitle: String {
    if let name, !name.isEmpty { return name }
    if let inlineText, !inlineText.isEmpty {
      return String(inlineText.prefix(40))
    }
    return kind.displayName
  }
}

public struct TransferTargetInput: Encodable, Sendable {
  public let peerDeviceId: String?
  public let webSessionId: String?

  enum CodingKeys: String, CodingKey {
    case peerDeviceId = "peer_device_id"
    case webSessionId = "web_session_id"
  }
}

public struct TransferCreateAndSendParams: Encodable, Sendable {
  public let target: TransferTargetInput
  public let items: [DraftItemInput]
  public let protocolKind: ProtocolKind?
  public let preferredChannel: ChannelKind?
  public let verificationPin: String?
  public let detachOnDisconnect: Bool?

  enum CodingKeys: String, CodingKey {
    case target
    case items
    case protocolKind = "protocol"
    case preferredChannel = "preferred_channel"
    case verificationPin = "verification_pin"
    case detachOnDisconnect = "detach_on_disconnect"
  }
}

public struct TransferAcceptParams: Encodable, Sendable {
  public let transferId: String
  public let receiveDirectory: String?
  public let conflictPolicy: ConflictPolicy?
  public let verificationCodeConfirmed: Bool?

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case receiveDirectory = "receive_directory"
    case conflictPolicy = "conflict_policy"
    case verificationCodeConfirmed = "verification_code_confirmed"
  }
}

public struct TransferRejectParams: Encodable, Sendable {
  public let transferId: String
  public let reason: String?

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case reason
  }
}

public struct TransferIdParams: Encodable, Sendable {
  public let transferId: String

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
  }
}

public struct TransferListParams: Encodable, Sendable {
  public let direction: TransferDirection?
  public let states: [TransferState]?
  public let limit: Int?
  public let cursor: String?
}

public struct TransferListResult: Decodable, Sendable {
  public let transfers: [TransferDTO]
  public let nextCursor: String?

  enum CodingKeys: String, CodingKey {
    case transfers
    case nextCursor = "next_cursor"
  }
}

public struct TransferDeleteHistoryResult: Decodable, Sendable {
  public let transferId: String
  public let deleted: Bool

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case deleted
  }
}

public struct TransferClearHistoryParams: Encodable, Sendable {
  public let beforeTimestamp: UInt64?

  enum CodingKeys: String, CodingKey {
    case beforeTimestamp = "before_timestamp"
  }
}

public struct TransferClearHistoryResult: Decodable, Sendable {
  public let deletedCount: Int

  enum CodingKeys: String, CodingKey {
    case deletedCount = "deleted_count"
  }
}

public struct PairingCreateInvitationParams: Encodable, Sendable {
  public let allowRelay: Bool?
  public let ttlSeconds: UInt32?

  enum CodingKeys: String, CodingKey {
    case allowRelay = "allow_relay"
    case ttlSeconds = "ttl_seconds"
  }
}

public struct PairingInvitationResult: Decodable, Equatable, Sendable {
  public let pairingId: String
  public let qrPayload: String
  public let pairingCode: String
  public let lanHint: String?
  public let expiresAt: UInt64

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case qrPayload = "qr_payload"
    case pairingCode = "pairing_code"
    case lanHint = "lan_hint"
    case expiresAt = "expires_at"
  }
}

public struct PairingJoinParams: Encodable, Sendable {
  public let qrPayload: String?
  public let pairingCode: String?
  public let peerDeviceId: String?

  enum CodingKeys: String, CodingKey {
    case qrPayload = "qr_payload"
    case pairingCode = "pairing_code"
    case peerDeviceId = "peer_device_id"
  }
}

public struct PairingChallengeDTO: Decodable, Equatable, Identifiable, Sendable {
  public let pairingId: String
  public let peerDevice: DeviceDTO?
  public let peerDeviceId: String?
  public let peerDisplayName: String?
  public let keyFingerprint: String?
  public let peerKeyFingerprint: String?
  public let sasCode: String
  public let channel: ChannelKind?
  public let expiresAt: UInt64?

  public var id: String { pairingId }

  public var resolvedDisplayName: String {
    if let name = peerDevice?.displayName, !name.isEmpty { return name }
    if let name = peerDisplayName, !name.isEmpty { return name }
    return LocaleKeys.common.nearbyDevice.tr()
  }

  public var resolvedFingerprint: String {
    if let fp = keyFingerprint, !fp.isEmpty { return fp }
    if let fp = peerKeyFingerprint, !fp.isEmpty { return fp }
    if let fp = peerDevice?.keyFingerprint, !fp.isEmpty { return fp }
    return ""
  }

  public var resolvedDeviceKind: DeviceKind {
    peerDevice?.deviceKind ?? .desktop
  }

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case peerDevice = "peer_device"
    case peerDeviceId = "peer_device_id"
    case peerDisplayName = "peer_display_name"
    case keyFingerprint = "key_fingerprint"
    case peerKeyFingerprint = "peer_key_fingerprint"
    case sasCode = "sas_code"
    case channel
    case expiresAt = "expires_at"
  }
}

public struct PairingConfirmParams: Encodable, Sendable {
  public let pairingId: String
  public let expectedKeyFingerprint: String?

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case expectedKeyFingerprint = "expected_key_fingerprint"
  }
}

public struct PairingRejectParams: Encodable, Sendable {
  public let pairingId: String
  public let reason: String?

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case reason
  }
}

public struct PairingRejectResult: Decodable, Sendable {
  public let pairingId: String
  public let status: String

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case status
  }
}

public struct TrustListParams: Encodable, Sendable {
  public let trustLevel: TrustLevel?

  enum CodingKeys: String, CodingKey {
    case trustLevel = "trust_level"
  }
}

public struct TrustSetLevelParams: Encodable, Sendable {
  public let deviceId: String
  public let trustLevel: TrustLevel
  public let resetKeyPinning: Bool?
  public let expectedPublicKey: String?
  public let displayNameSnapshot: String?
  public let deviceKind: DeviceKind?

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case trustLevel = "trust_level"
    case resetKeyPinning = "reset_key_pinning"
    case expectedPublicKey = "expected_public_key"
    case displayNameSnapshot = "display_name_snapshot"
    case deviceKind = "device_kind"
  }
}

public struct TrustRemoveParams: Encodable, Sendable {
  public let deviceId: String

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
  }
}

public struct TrustRemoveResult: Decodable, Sendable {
  public let deviceId: String
  public let removed: Bool

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case removed
  }
}

public struct WebSessionCreateParams: Encodable, Sendable {
  public let mode: WebSessionMode
  public let presetTransferId: String?
  public let items: [DraftItemInput]?
  public let preferredChannel: ChannelKind?
  public let maxTransfers: UInt32?
  public let ttlSeconds: UInt32?

  enum CodingKeys: String, CodingKey {
    case mode
    case presetTransferId = "preset_transfer_id"
    case items
    case preferredChannel = "preferred_channel"
    case maxTransfers = "max_transfers"
    case ttlSeconds = "ttl_seconds"
  }
}

public struct WebSessionPeerDecisionParams: Encodable, Sendable {
  public let sessionId: String
  public let pendingPeerId: String

  enum CodingKeys: String, CodingKey {
    case sessionId = "session_id"
    case pendingPeerId = "pending_peer_id"
  }
}

public struct WebSessionCloseParams: Encodable, Sendable {
  public let sessionId: String

  enum CodingKeys: String, CodingKey {
    case sessionId = "session_id"
  }
}

public struct EventsSubscribeParams: Encodable, Sendable {
  public let epoch: String?
  public let lastSeq: UInt64?

  enum CodingKeys: String, CodingKey {
    case epoch
    case lastSeq = "last_seq"
  }
}

public struct EventsSubscribeResult: Decodable, Sendable {
  public let subscriptionId: String
  public let epoch: String
  public let baselineSeq: UInt64

  enum CodingKeys: String, CodingKey {
    case subscriptionId = "subscription_id"
    case epoch
    case baselineSeq = "baseline_seq"
  }
}

// MARK: - Event Stream DTOs

public struct RuntimeSnapshotPayload: Decodable, Sendable {
  public let identity: LocalIdentityDTO
  public let settings: ReceiveSettingsDTO
  public let adapters: [ProtocolAdapterStateDTO]
  public let devices: [DeviceDTO]
  public let activeTransfers: [TransferDTO]
  public let activeWebSessions: [WebSessionDTO]
  public let snapshotSeq: UInt64

  enum CodingKeys: String, CodingKey {
    case identity
    case settings
    case adapters
    case devices
    case activeTransfers = "active_transfers"
    case activeWebSessions = "active_web_sessions"
    case snapshotSeq = "snapshot_seq"
  }
}

public struct DeviceEventPayload: Decodable, Sendable {
  public let device: DeviceDTO
}

public struct DeviceLostPayload: Decodable, Sendable {
  public let deviceId: String
  public let reason: String?

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case reason
  }
}

public struct PairingCompletedPayload: Decodable, Sendable {
  public let pairingId: String
  public let deviceId: String
  public let trustRecord: TrustRecordDTO?

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case deviceId = "device_id"
    case trustRecord = "trust_record"
  }
}

public struct PairingFailedPayload: Decodable, Sendable {
  public let pairingId: String
  public let deviceId: String?
  public let errorCode: String

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case deviceId = "device_id"
    case errorCode = "error_code"
  }
}

public struct KeyMismatchAlertData: Codable, Equatable, Identifiable, Sendable {
  public let deviceId: String
  public let displayName: String?
  public let pinnedFingerprint: String
  public let observedFingerprint: String
  public let observedPublicKey: String?
  public let channel: ChannelKind?

  public var id: String { "\(deviceId):\(observedFingerprint)" }

  public var resolvedDisplayName: String {
    if let displayName, !displayName.isEmpty { return displayName }
    return LocaleKeys.common.pairedDevice.tr()
  }

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case displayName = "display_name"
    case pinnedFingerprint = "pinned_fingerprint"
    case observedFingerprint = "observed_fingerprint"
    case observedPublicKey = "observed_public_key"
    case channel
  }
}

public struct IncomingOfferPayload: Decodable, Equatable, Identifiable, Sendable {
  public let transfer: TransferDTO
  public let protocolKind: ProtocolKind
  public let peerDevice: DeviceDTO?
  public let channel: ChannelKind
  public let autoAccepted: Bool
  public let verificationCode: String?
  public let expiresAt: UInt64?

  public var id: String { transfer.transferId }

  public var effectiveVerificationCode: String? {
    if let code = verificationCode, !code.isEmpty { return code }
    if let code = transfer.verificationCode, !code.isEmpty { return code }
    return nil
  }

  enum CodingKeys: String, CodingKey {
    case transfer
    case protocolKind = "protocol"
    case peerDevice = "peer_device"
    case channel
    case autoAccepted = "auto_accepted"
    case verificationCode = "verification_code"
    case expiresAt = "expires_at"
  }
}

public struct TransferStateChangedPayload: Decodable, Sendable {
  public let transferId: String
  public let direction: TransferDirection?
  public let protocolKind: ProtocolKind?
  public let previousState: TransferState?
  public let state: TransferState
  public let channel: ChannelKind?
  public let verificationCode: String?
  public let errorCode: String?

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case direction
    case protocolKind = "protocol"
    case previousState = "previous_state"
    case state
    case channel
    case verificationCode = "verification_code"
    case errorCode = "error_code"
  }
}

public struct TransferProgressPayload: Decodable, Equatable, Sendable {
  public let transferId: String
  public let currentItemId: String?
  public let transferredBytes: UInt64
  public let totalBytes: UInt64
  public let completedItems: UInt32
  public let totalItems: UInt32
  public let bytesPerSecond: UInt64

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case currentItemId = "current_item_id"
    case transferredBytes = "transferred_bytes"
    case totalBytes = "total_bytes"
    case completedItems = "completed_items"
    case totalItems = "total_items"
    case bytesPerSecond = "bytes_per_second"
  }
}

public struct TransferCompletedPayload: Decodable, Sendable {
  public let transferId: String
  public let direction: TransferDirection?
  public let protocolKind: ProtocolKind?
  public let items: [TransferItemDTO]?

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case direction
    case protocolKind = "protocol"
    case items
  }
}

public struct WebSessionUpdatedPayload: Decodable, Sendable {
  public let webSession: WebSessionDTO
  public let pendingPeer: PendingWebPeerDTO?

  enum CodingKeys: String, CodingKey {
    case webSession = "web_session"
    case session
    case pendingPeer = "pending_peer"
  }

  public init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    if let ws = try container.decodeIfPresent(WebSessionDTO.self, forKey: .webSession) {
      self.webSession = ws
    } else {
      self.webSession = try container.decode(WebSessionDTO.self, forKey: .session)
    }
    self.pendingPeer = try container.decodeIfPresent(PendingWebPeerDTO.self, forKey: .pendingPeer)
  }
}

public struct RuntimeWarningPayload: Decodable, Sendable {
  public let code: String
  public let message: String
}

public struct RuntimeErrorPayload: Decodable, Sendable {
  public let errorCode: String
  public let recoverable: Bool
  public let message: String

  enum CodingKeys: String, CodingKey {
    case errorCode = "error_code"
    case recoverable
    case message
  }
}

public enum RuntimeEventPayload: Sendable {
  case runtimeSnapshot(RuntimeSnapshotPayload)
  case adapterStateChanged(ProtocolAdapterStateDTO)
  case deviceDiscovered(DeviceDTO)
  case deviceUpdated(DeviceDTO)
  case deviceLost(DeviceLostPayload)
  case pairingRequested(PairingChallengeDTO)
  case pairingCompleted(PairingCompletedPayload)
  case pairingFailed(PairingFailedPayload)
  case trustKeyMismatch(KeyMismatchAlertData)
  case transferOfferReceived(IncomingOfferPayload)
  case transferStateChanged(TransferStateChangedPayload)
  case transferProgress(TransferProgressPayload)
  case transferCompleted(TransferCompletedPayload)
  case webSessionUpdated(WebSessionUpdatedPayload)
  case runtimeWarning(RuntimeWarningPayload)
  case runtimeError(RuntimeErrorPayload)
  case unknown(String)
}

public struct RuntimeEventEnvelope: Decodable, Sendable {
  public let epoch: String
  public let seq: UInt64
  public let timestamp: UInt64
  public let kind: String
  public let payload: RuntimeEventPayload

  enum CodingKeys: String, CodingKey {
    case epoch
    case seq
    case timestamp
    case event
    case payload
  }

  public init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    self.epoch = try container.decode(String.self, forKey: .epoch)
    self.seq = try container.decode(UInt64.self, forKey: .seq)
    self.timestamp = try container.decode(UInt64.self, forKey: .timestamp)
    let eventName = try container.decode(String.self, forKey: .event)
    self.kind = eventName

    switch eventName {
    case "runtime.snapshot":
      self.payload = .runtimeSnapshot(
        try container.decode(RuntimeSnapshotPayload.self, forKey: .payload))
    case "adapter.state_changed":
      self.payload = .adapterStateChanged(
        try container.decode(ProtocolAdapterStateDTO.self, forKey: .payload))
    case "device.discovered":
      let wrapped = try container.decode(DeviceEventPayload.self, forKey: .payload)
      self.payload = .deviceDiscovered(wrapped.device)
    case "device.updated":
      let wrapped = try container.decode(DeviceEventPayload.self, forKey: .payload)
      self.payload = .deviceUpdated(wrapped.device)
    case "device.lost":
      self.payload = .deviceLost(try container.decode(DeviceLostPayload.self, forKey: .payload))
    case "pairing.requested":
      self.payload = .pairingRequested(
        try container.decode(PairingChallengeDTO.self, forKey: .payload))
    case "pairing.completed":
      self.payload = .pairingCompleted(
        try container.decode(PairingCompletedPayload.self, forKey: .payload))
    case "pairing.failed":
      self.payload = .pairingFailed(
        try container.decode(PairingFailedPayload.self, forKey: .payload))
    case "trust.key_mismatch":
      self.payload = .trustKeyMismatch(
        try container.decode(KeyMismatchAlertData.self, forKey: .payload))
    case "transfer.offer_received":
      self.payload = .transferOfferReceived(
        try container.decode(IncomingOfferPayload.self, forKey: .payload))
    case "transfer.state_changed":
      self.payload = .transferStateChanged(
        try container.decode(TransferStateChangedPayload.self, forKey: .payload))
    case "transfer.progress":
      self.payload = .transferProgress(
        try container.decode(TransferProgressPayload.self, forKey: .payload))
    case "transfer.completed":
      self.payload = .transferCompleted(
        try container.decode(TransferCompletedPayload.self, forKey: .payload))
    case "web_session.updated":
      self.payload = .webSessionUpdated(
        try container.decode(WebSessionUpdatedPayload.self, forKey: .payload))
    case "runtime.warning":
      self.payload = .runtimeWarning(
        try container.decode(RuntimeWarningPayload.self, forKey: .payload))
    case "runtime.error":
      self.payload = .runtimeError(
        try container.decode(RuntimeErrorPayload.self, forKey: .payload))
    default:
      self.payload = .unknown(eventName)
    }
  }
}
