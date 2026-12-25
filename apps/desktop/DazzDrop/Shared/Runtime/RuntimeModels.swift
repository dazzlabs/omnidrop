import Foundation

// MARK: - Canonical Domain Enums

enum RuntimeOwnerKind: String, Codable, Equatable, Hashable {
  case desktop
  case daemon
  case cliEphemeral = "cli_ephemeral"

  var displayName: String {
    switch self {
    case .desktop: return LocaleKeys.runtime.owner.desktop.tr()
    case .daemon: return LocaleKeys.runtime.owner.daemon.tr()
    case .cliEphemeral: return LocaleKeys.runtime.owner.cli.tr()
    }
  }
}

enum ClientKind: String, Codable, Equatable, Hashable {
  case desktop
  case mobile
  case cli
}

enum ProtocolKind: String, Codable, Equatable, Hashable, CaseIterable, Identifiable {
  case dazzdrop
  case localsend
  case quickShare = "quick_share"
  case airdrop

  var id: String { rawValue }

  var isNative: Bool { self == .dazzdrop }
  var isThirdParty: Bool { self != .dazzdrop }

  var displayName: String {
    switch self {
    case .dazzdrop: return LocaleKeys.protocol.dazzdrop.name.tr()
    case .localsend: return LocaleKeys.protocol.localsend.name.tr()
    case .quickShare: return LocaleKeys.protocol.quickShare.name.tr()
    case .airdrop: return LocaleKeys.protocol.airdrop.name.tr()
    }
  }

  var shortDescription: String {
    switch self {
    case .dazzdrop:
      return LocaleKeys.protocol.dazzdrop.desc.tr()
    case .localsend:
      return LocaleKeys.protocol.localsend.desc.tr()
    case .quickShare:
      return LocaleKeys.protocol.quickShare.desc.tr()
    case .airdrop:
      return LocaleKeys.protocol.airdrop.desc.tr()
    }
  }
}

enum AdapterStatus: String, Codable, Equatable, Hashable {
  case available
  case degraded
  case unsupported
  case disabled

  var displayName: String {
    switch self {
    case .available: return LocaleKeys.adapter.status.available.tr()
    case .degraded: return LocaleKeys.adapter.status.degraded.tr()
    case .unsupported: return LocaleKeys.adapter.status.unsupported.tr()
    case .disabled: return LocaleKeys.adapter.status.disabled.tr()
    }
  }
}

enum AdapterDirectionSupport: String, Codable, Equatable, Hashable {
  case sendAndReceive = "send_and_receive"
  case sendOnly = "send_only"
  case receiveOnly = "receive_only"
  case none

  var canSend: Bool { self == .sendAndReceive || self == .sendOnly }
  var canReceive: Bool { self == .sendAndReceive || self == .receiveOnly }

  var displayName: String {
    switch self {
    case .sendAndReceive: return LocaleKeys.adapter.dir.both.tr()
    case .sendOnly: return LocaleKeys.adapter.dir.sendOnly.tr()
    case .receiveOnly: return LocaleKeys.adapter.dir.receiveOnly.tr()
    case .none: return LocaleKeys.adapter.dir.none.tr()
    }
  }
}

enum DeviceKind: String, Codable, Equatable, Hashable {
  case desktop
  case mobile
  case webGuest = "web_guest"

  var displayName: String {
    switch self {
    case .desktop: return LocaleKeys.device.kind.desktop.tr()
    case .mobile: return LocaleKeys.device.kind.mobile.tr()
    case .webGuest: return LocaleKeys.device.kind.webGuest.tr()
    }
  }

  var symbolName: String {
    switch self {
    case .desktop: return "laptopcomputer"
    case .mobile: return "iphone"
    case .webGuest: return "globe"
    }
  }
}

enum TrustLevel: String, Codable, Equatable, Hashable {
  case untrusted
  case trusted
  case blocked

  var displayName: String {
    switch self {
    case .trusted: return LocaleKeys.trust.trusted.tr()
    case .untrusted: return LocaleKeys.trust.untrusted.tr()
    case .blocked: return LocaleKeys.trust.blocked.tr()
    }
  }
}

enum AutoAcceptPolicy: String, Codable, Equatable, Hashable, CaseIterable, Identifiable {
  case alwaysAsk = "always_ask"
  case trustedOnly = "trusted_only"
  case neverReceive = "never_receive"

  var id: String { rawValue }

  var displayName: String {
    switch self {
    case .alwaysAsk: return LocaleKeys.policy.autoAccept.alwaysAsk.tr()
    case .trustedOnly: return LocaleKeys.policy.autoAccept.trustedOnly.tr()
    case .neverReceive: return LocaleKeys.policy.autoAccept.neverReceive.tr()
    }
  }

  var shortLabel: String {
    switch self {
    case .alwaysAsk: return LocaleKeys.policy.autoAccept.alwaysAsk.tr()
    case .trustedOnly: return LocaleKeys.policy.autoAccept.trustedShort.tr()
    case .neverReceive: return LocaleKeys.policy.autoAccept.neverReceive.tr()
    }
  }
}

enum TransferDirection: String, Codable, Equatable, Hashable {
  case outgoing
  case incoming

  var displayName: String {
    switch self {
    case .outgoing: return LocaleKeys.transfer.dir.outgoing.tr()
    case .incoming: return LocaleKeys.transfer.dir.incoming.tr()
    }
  }
}

enum TransferState: String, Codable, Equatable, Hashable {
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

  var isTerminal: Bool {
    switch self {
    case .completed, .rejected, .cancelled, .failed, .expired:
      return true
    case .draft, .offering, .waitingAcceptance, .transferring, .verifying:
      return false
    }
  }

  var isInFlight: Bool {
    switch self {
    case .offering, .waitingAcceptance, .transferring, .verifying:
      return true
    default:
      return false
    }
  }

  var displayName: String {
    switch self {
    case .draft: return LocaleKeys.transfer.state.draft.tr()
    case .offering: return LocaleKeys.transfer.state.offering.tr()
    case .waitingAcceptance: return LocaleKeys.transfer.state.waiting.tr()
    case .transferring: return LocaleKeys.transfer.state.transferring.tr()
    case .verifying: return LocaleKeys.transfer.state.verifying.tr()
    case .completed: return LocaleKeys.transfer.state.completed.tr()
    case .rejected: return LocaleKeys.transfer.state.rejected.tr()
    case .cancelled: return LocaleKeys.transfer.state.cancelled.tr()
    case .failed: return LocaleKeys.transfer.state.failed.tr()
    case .expired: return LocaleKeys.transfer.state.expired.tr()
    }
  }
}

enum ItemKind: String, Codable, Equatable, Hashable {
  case file
  case directory
  case text
  case link

  var displayName: String {
    switch self {
    case .file: return LocaleKeys.itemKind.file.tr()
    case .directory: return LocaleKeys.itemKind.directory.tr()
    case .text: return LocaleKeys.itemKind.text.tr()
    case .link: return LocaleKeys.itemKind.link.tr()
    }
  }

  var symbolName: String {
    switch self {
    case .file: return "doc.fill"
    case .directory: return "folder.fill"
    case .text: return "text.alignleft"
    case .link: return "link"
    }
  }
}

enum ChannelKind: String, Codable, Equatable, Hashable {
  case lanDirect = "lan_direct"
  case proximityDirect = "proximity_direct"
  case encryptedRelay = "encrypted_relay"
  case webLocal = "web_local"
  case webRelay = "web_relay"

  var displayName: String {
    switch self {
    case .lanDirect, .webLocal: return LocaleKeys.channel.lanDirect.tr()
    case .proximityDirect: return LocaleKeys.channel.proximityDirect.tr()
    case .encryptedRelay, .webRelay: return LocaleKeys.channel.encryptedRelay.tr()
    }
  }

  var symbolName: String {
    switch self {
    case .lanDirect, .webLocal: return "wifi"
    case .proximityDirect: return "dot.radiowaves.left.and.right"
    case .encryptedRelay, .webRelay: return "lock.icloud"
    }
  }

  var isRelay: Bool {
    self == .encryptedRelay || self == .webRelay
  }
}

enum ConflictPolicy: String, Codable, Equatable, Hashable, CaseIterable, Identifiable {
  case autoRename = "auto_rename"
  case overwrite
  case skip

  var id: String { rawValue }

  var displayName: String {
    switch self {
    case .autoRename: return LocaleKeys.policy.conflict.autoRename.tr()
    case .overwrite: return LocaleKeys.policy.conflict.overwrite.tr()
    case .skip: return LocaleKeys.policy.conflict.skip.tr()
    }
  }
}

enum ConflictResolution: String, Codable, Equatable, Hashable {
  case none
  case renamed
  case overwritten
  case skipped

  var displayName: String? {
    switch self {
    case .none: return nil
    case .renamed: return LocaleKeys.conflict.renamed.tr()
    case .overwritten: return LocaleKeys.conflict.overwritten.tr()
    case .skipped: return LocaleKeys.conflict.skipped.tr()
    }
  }
}

enum WebSessionMode: String, Codable, Equatable, Hashable, CaseIterable, Identifiable {
  case receiveFromWeb = "receive_from_web"
  case sendToWeb = "send_to_web"
  case bidirectional

  var id: String { rawValue }

  var displayName: String {
    switch self {
    case .receiveFromWeb: return LocaleKeys.webSession.mode.receive.tr()
    case .sendToWeb: return LocaleKeys.webSession.mode.send.tr()
    case .bidirectional: return LocaleKeys.webSession.mode.bidirectional.tr()
    }
  }
}

enum WebSessionState: String, Codable, Equatable, Hashable {
  case active
  case paired
  case closed
  case expired

  var isTerminal: Bool { self == .closed || self == .expired }

  var displayName: String {
    switch self {
    case .active: return LocaleKeys.webSession.state.active.tr()
    case .paired: return LocaleKeys.webSession.state.paired.tr()
    case .closed: return LocaleKeys.webSession.state.closed.tr()
    case .expired: return LocaleKeys.webSession.state.expired.tr()
    }
  }
}

// MARK: - Canonical Domain Entities

struct RuntimeInstanceInfo: Codable, Equatable {
  let epoch: String
  let ownerKind: RuntimeOwnerKind
  let pid: UInt32
  let startedAt: UInt64
  let attachedClients: UInt32
  let ipcEndpoint: String

  enum CodingKeys: String, CodingKey {
    case epoch
    case ownerKind = "owner_kind"
    case pid
    case startedAt = "started_at"
    case attachedClients = "attached_clients"
    case ipcEndpoint = "ipc_endpoint"
  }
}

struct LocalIdentity: Codable, Equatable {
  let deviceId: String
  var displayName: String
  let deviceKind: DeviceKind
  let publicKey: String
  let keyFingerprint: String
  let runtimeEpoch: String
  let createdAt: UInt64
  let updatedAt: UInt64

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

struct ProtocolAdapterCapabilities: Codable, Equatable, Hashable {
  let supportsFiles: Bool
  let supportsDirectories: Bool
  let supportsText: Bool
  let supportsLinks: Bool
  let supportsRelay: Bool
  let supportsWebSession: Bool
  let supportsTrustPinning: Bool
  let supportsAutoAccept: Bool
  let supportsPinVerification: Bool
  let supportsCancel: Bool
  let maxSingleItemBytes: UInt64?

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

  func supports(kind: ItemKind) -> Bool {
    switch kind {
    case .file: return supportsFiles
    case .directory: return supportsDirectories
    case .text: return supportsText
    case .link: return supportsLinks
    }
  }
}

struct ProtocolAdapterState: Codable, Equatable, Identifiable {
  let `protocol`: ProtocolKind
  let enabled: Bool
  let status: AdapterStatus
  let directionSupport: AdapterDirectionSupport
  let statusReasonCode: String?
  let capabilities: ProtocolAdapterCapabilities

  var id: ProtocolKind { `protocol` }

  enum CodingKeys: String, CodingKey {
    case `protocol`
    case enabled
    case status
    case directionSupport = "direction_support"
    case statusReasonCode = "status_reason_code"
    case capabilities
  }

  var canSendNow: Bool {
    enabled && (status == .available || status == .degraded) && directionSupport.canSend
  }
}

struct ProtocolAdapterConfig: Codable, Equatable, Identifiable {
  let `protocol`: ProtocolKind
  var enabled: Bool
  var requirePin: Bool
  let pinConfigured: Bool

  var id: ProtocolKind { `protocol` }

  enum CodingKeys: String, CodingKey {
    case `protocol`
    case enabled
    case requirePin = "require_pin"
    case pinConfigured = "pin_configured"
  }
}

struct DeviceEndpoint: Codable, Equatable, Hashable {
  let `protocol`: ProtocolKind
  let protocolPeerId: String
  let availableChannels: [ChannelKind]
  let addressHint: String?
  let verificationHint: String?
  let lastSeenAt: UInt64

  enum CodingKeys: String, CodingKey {
    case `protocol`
    case protocolPeerId = "protocol_peer_id"
    case availableChannels = "available_channels"
    case addressHint = "address_hint"
    case verificationHint = "verification_hint"
    case lastSeenAt = "last_seen_at"
  }
}

struct Device: Codable, Equatable, Identifiable {
  let deviceId: String
  let displayName: String
  let deviceKind: DeviceKind
  let endpoints: [DeviceEndpoint]
  let preferredProtocol: ProtocolKind
  let supportedProtocols: [ProtocolKind]
  let publicKey: String?
  let keyFingerprint: String?
  let trustLevel: TrustLevel
  let availableChannels: [ChannelKind]
  let isOnline: Bool
  let keyMismatch: Bool
  let lastSeenAt: UInt64

  var id: String { deviceId }

  var supportsDazzDrop: Bool {
    supportedProtocols.contains(.dazzdrop)
      || endpoints.contains(where: { $0.`protocol` == .dazzdrop })
  }

  var isPureThirdParty: Bool {
    !supportsDazzDrop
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

struct TrustRecord: Codable, Equatable, Identifiable {
  let deviceId: String
  let displayNameSnapshot: String
  let deviceKind: DeviceKind
  let pinnedPublicKey: String?
  let keyFingerprint: String?
  let trustLevel: TrustLevel
  let pairedVia: String?
  let pairedAt: UInt64?
  let createdAt: UInt64
  let updatedAt: UInt64
  let lastVerifiedAt: UInt64?

  var id: String { deviceId }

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

struct ReceiveSettings: Codable, Equatable {
  var autoAcceptPolicy: AutoAcceptPolicy
  var conflictPolicy: ConflictPolicy
  var receiveDirectory: String
  var discoverable: Bool
  var allowEncryptedRelay: Bool
  var relayEndpoint: String?
  var allowWebSessions: Bool
  var protocolConfigs: [ProtocolAdapterConfig]
  var offerTimeoutSeconds: UInt32
  var maxAutoAcceptBytes: UInt64?
  var keepHistoryLimit: UInt32
  var updatedAt: UInt64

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
}

struct TransferItem: Codable, Equatable, Identifiable {
  let itemId: String
  let transferId: String
  let kind: ItemKind
  let name: String
  let relativePath: String?
  let mimeType: String?
  let sizeBytes: UInt64
  var transferredBytes: UInt64
  let sha256: String?
  let inlineText: String?
  let sourcePath: String?
  let finalPath: String?
  let conflictResolution: ConflictResolution?
  let isClipboardSnapshot: Bool

  var id: String { itemId }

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

struct Transfer: Codable, Equatable, Identifiable {
  let transferId: String
  let direction: TransferDirection
  var state: TransferState
  var `protocol`: ProtocolKind?
  var targetProtocol: ProtocolKind?
  var peerDeviceId: String?
  var peerDisplayName: String?
  var channel: ChannelKind?
  var verificationCode: String?
  var webSessionId: String?
  var conflictPolicyApplied: ConflictPolicy?
  var receiveDirectoryApplied: String?
  var itemCount: UInt32
  var totalBytes: UInt64
  var transferredBytes: UInt64
  var errorCode: String?
  var errorMessage: String?
  var expiresAt: UInt64?
  let createdAt: UInt64
  var startedAt: UInt64?
  var finishedAt: UInt64?
  var items: [TransferItem]?

  var id: String { transferId }

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case direction
    case state
    case `protocol`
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

struct WebSession: Codable, Equatable, Identifiable {
  let sessionId: String
  let mode: WebSessionMode
  var state: WebSessionState
  let channel: ChannelKind
  let accessUrl: String
  let qrPayload: String
  let pairingCode: String
  let sessionSecretRef: String?
  var pairedGuestId: String?
  var pairedGuestLabel: String?
  var presetTransferId: String?
  var maxTransfers: UInt32?
  let createdAt: UInt64
  let expiresAt: UInt64
  var closedAt: UInt64?

  var id: String { sessionId }

  enum CodingKeys: String, CodingKey {
    case sessionId = "session_id"
    case mode
    case state
    case channel
    case accessUrl = "access_url"
    case qrPayload = "qr_payload"
    case pairingCode = "pairing_code"
    case sessionSecretRef = "session_secret_ref"
    case pairedGuestId = "paired_guest_id"
    case pairedGuestLabel = "paired_guest_label"
    case presetTransferId = "preset_transfer_id"
    case maxTransfers = "max_transfers"
    case createdAt = "created_at"
    case expiresAt = "expires_at"
    case closedAt = "closed_at"
  }
}

struct PendingWebPeer: Codable, Equatable, Identifiable {
  let pendingPeerId: String
  let pairedGuestLabel: String
  let remoteHint: String?

  var id: String { pendingPeerId }

  enum CodingKeys: String, CodingKey {
    case pendingPeerId = "pending_peer_id"
    case pairedGuestLabel = "paired_guest_label"
    case remoteHint = "remote_hint"
  }
}

// MARK: - Control API Request / Response DTOs

struct DraftItemInput: Codable, Equatable {
  let kind: ItemKind
  var name: String?
  var sourcePath: String?
  var relativePath: String?
  var inlineText: String?
  var mimeType: String?
  var sizeBytes: UInt64?
  var isClipboardSnapshot: Bool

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

  static func file(path: String, isClipboard: Bool = false) -> DraftItemInput {
    let standardized = URL(fileURLWithPath: path).standardizedFileURL.path
    return DraftItemInput(
      kind: .file,
      name: URL(fileURLWithPath: standardized).lastPathComponent,
      sourcePath: standardized,
      relativePath: nil,
      inlineText: nil,
      mimeType: nil,
      sizeBytes: nil,
      isClipboardSnapshot: isClipboard
    )
  }

  static func directory(path: String, isClipboard: Bool = false) -> DraftItemInput {
    let standardized = URL(fileURLWithPath: path).standardizedFileURL.path
    return DraftItemInput(
      kind: .directory,
      name: URL(fileURLWithPath: standardized).lastPathComponent,
      sourcePath: standardized,
      relativePath: nil,
      inlineText: nil,
      mimeType: nil,
      sizeBytes: nil,
      isClipboardSnapshot: isClipboard
    )
  }

  static func text(_ value: String, name: String? = nil, isClipboard: Bool = false)
    -> DraftItemInput
  {
    DraftItemInput(
      kind: .text,
      name: name ?? LocaleKeys.common.textSnippet.tr(),
      sourcePath: nil,
      relativePath: nil,
      inlineText: value,
      mimeType: "text/plain",
      sizeBytes: UInt64(value.utf8.count),
      isClipboardSnapshot: isClipboard
    )
  }

  static func link(_ urlString: String, isClipboard: Bool = false) -> DraftItemInput {
    DraftItemInput(
      kind: .link,
      name: URL(string: urlString)?.host ?? LocaleKeys.itemKind.link.tr(),
      sourcePath: nil,
      relativePath: nil,
      inlineText: urlString,
      mimeType: "text/uri-list",
      sizeBytes: UInt64(urlString.utf8.count),
      isClipboardSnapshot: isClipboard
    )
  }
}

struct TransferListPage: Codable, Equatable {
  let transfers: [Transfer]
  let nextCursor: String?

  enum CodingKeys: String, CodingKey {
    case transfers
    case nextCursor = "next_cursor"
  }
}

struct EventsSubscribeResult: Codable, Equatable {
  let subscriptionId: String
  let epoch: String
  let baselineSeq: UInt64

  enum CodingKeys: String, CodingKey {
    case subscriptionId = "subscription_id"
    case epoch
    case baselineSeq = "baseline_seq"
  }
}

struct PairingInvitation: Codable, Equatable {
  let pairingId: String
  let qrPayload: String
  let pairingCode: String
  let lanHint: String?
  let expiresAt: UInt64

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case qrPayload = "qr_payload"
    case pairingCode = "pairing_code"
    case lanHint = "lan_hint"
    case expiresAt = "expires_at"
  }
}

struct PairingSessionInfo: Codable, Equatable, Identifiable {
  let pairingId: String
  let peerDeviceId: String?
  let peerDisplayName: String?
  let keyFingerprint: String?
  let peerKeyFingerprint: String?
  let sasCode: String
  let expiresAt: UInt64?
  let peerDevice: Device?

  var id: String { pairingId }

  var resolvedDisplayName: String {
    peerDisplayName ?? peerDevice?.displayName ?? peerDeviceId ?? "对端设备"
  }

  var resolvedFingerprint: String {
    keyFingerprint ?? peerKeyFingerprint ?? peerDevice?.keyFingerprint ?? ""
  }

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case peerDeviceId = "peer_device_id"
    case peerDisplayName = "peer_display_name"
    case keyFingerprint = "key_fingerprint"
    case peerKeyFingerprint = "peer_key_fingerprint"
    case sasCode = "sas_code"
    case expiresAt = "expires_at"
    case peerDevice = "peer_device"
  }
}

struct KeyMismatchInfo: Codable, Equatable, Identifiable {
  let deviceId: String
  let displayName: String?
  let pinnedFingerprint: String
  let observedFingerprint: String
  let observedPublicKey: String?
  let channel: ChannelKind?

  var id: String { "\(deviceId)-\(observedFingerprint)" }

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case displayName = "display_name"
    case pinnedFingerprint = "pinned_fingerprint"
    case observedFingerprint = "observed_fingerprint"
    case observedPublicKey = "observed_public_key"
    case channel
  }
}

struct TransferProgressInfo: Codable, Equatable {
  let transferId: String
  let currentItemId: String?
  let transferredBytes: UInt64
  let totalBytes: UInt64
  let completedItems: UInt32
  let totalItems: UInt32
  let bytesPerSecond: UInt64

  var fraction: Double {
    guard totalBytes > 0 else {
      return totalItems > 0 ? Double(completedItems) / Double(totalItems) : 0
    }
    return min(1.0, max(0.0, Double(transferredBytes) / Double(totalBytes)))
  }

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

// MARK: - Event Envelopes & Payloads

struct RuntimeSnapshot: Codable, Equatable {
  let identity: LocalIdentity
  let settings: ReceiveSettings
  let adapters: [ProtocolAdapterState]
  let devices: [Device]
  let activeTransfers: [Transfer]
  let activeWebSessions: [WebSession]
  let snapshotSeq: UInt64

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

enum RuntimeEventKind: String, Codable, Equatable {
  case runtimeSnapshot = "runtime.snapshot"
  case adapterStateChanged = "adapter.state_changed"
  case deviceDiscovered = "device.discovered"
  case deviceUpdated = "device.updated"
  case deviceLost = "device.lost"
  case pairingRequested = "pairing.requested"
  case pairingCompleted = "pairing.completed"
  case pairingFailed = "pairing.failed"
  case trustKeyMismatch = "trust.key_mismatch"
  case transferOfferReceived = "transfer.offer_received"
  case transferStateChanged = "transfer.state_changed"
  case transferProgress = "transfer.progress"
  case transferCompleted = "transfer.completed"
  case webSessionUpdated = "web_session.updated"
  case runtimeWarning = "runtime.warning"
  case runtimeError = "runtime.error"
}

struct RawEventEnvelope: Decodable {
  let epoch: String
  let seq: UInt64
  let timestamp: UInt64
  let event: RuntimeEventKind
}

struct TypedEventEnvelope<Payload: Decodable>: Decodable {
  let epoch: String
  let seq: UInt64
  let timestamp: UInt64
  let event: RuntimeEventKind
  let payload: Payload
}

struct DeviceEnvelopePayload: Decodable {
  let device: Device
}

struct DeviceLostPayload: Decodable {
  let deviceId: String
  let reason: String?

  enum CodingKeys: String, CodingKey {
    case deviceId = "device_id"
    case reason
  }
}

struct PairingCompletedPayload: Decodable {
  let pairingId: String
  let deviceId: String
  let trustRecord: TrustRecord?

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case deviceId = "device_id"
    case trustRecord = "trust_record"
  }
}

struct PairingFailedPayload: Decodable {
  let pairingId: String
  let deviceId: String?
  let errorCode: String

  enum CodingKeys: String, CodingKey {
    case pairingId = "pairing_id"
    case deviceId = "device_id"
    case errorCode = "error_code"
  }
}

struct IncomingOffer: Decodable, Equatable, Identifiable {
  let transfer: Transfer
  let `protocol`: ProtocolKind
  let peerDevice: Device?
  let channel: ChannelKind
  let autoAccepted: Bool
  let verificationCode: String?
  let expiresAt: UInt64?

  var id: String { transfer.transferId }

  var resolvedVerificationCode: String? {
    let code = verificationCode ?? transfer.verificationCode
    return (code?.isEmpty == false) ? code : nil
  }

  var resolvedPeerName: String {
    peerDevice?.displayName ?? transfer.peerDisplayName ?? "附近设备"
  }

  var verificationHint: String? {
    peerDevice?.endpoints.first(where: { $0.`protocol` == self.`protocol` })?.verificationHint
  }

  enum CodingKeys: String, CodingKey {
    case transfer
    case `protocol`
    case peerDevice = "peer_device"
    case channel
    case autoAccepted = "auto_accepted"
    case verificationCode = "verification_code"
    case expiresAt = "expires_at"
  }
}

struct TransferStateChangedPayload: Decodable {
  let transferId: String
  let direction: TransferDirection?
  let `protocol`: ProtocolKind?
  let previousState: TransferState?
  let state: TransferState
  let channel: ChannelKind?
  let verificationCode: String?
  let errorCode: String?

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case direction
    case `protocol`
    case previousState = "previous_state"
    case state
    case channel
    case verificationCode = "verification_code"
    case errorCode = "error_code"
  }
}

struct TransferCompletedPayload: Decodable {
  let transferId: String
  let direction: TransferDirection?
  let `protocol`: ProtocolKind?
  let items: [TransferItem]?

  enum CodingKeys: String, CodingKey {
    case transferId = "transfer_id"
    case direction
    case `protocol`
    case items
  }
}

struct WebSessionUpdatedPayload: Decodable {
  let session: WebSession?
  let pendingPeer: PendingWebPeer?

  enum CodingKeys: String, CodingKey {
    case webSession = "web_session"
    case session
    case pendingPeer = "pending_peer"
  }

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    self.session =
      try container.decodeIfPresent(WebSession.self, forKey: .webSession)
      ?? container.decodeIfPresent(WebSession.self, forKey: .session)
    self.pendingPeer = try container.decodeIfPresent(PendingWebPeer.self, forKey: .pendingPeer)
  }
}

struct RuntimeNoticePayload: Decodable {
  let errorCode: String?
  let code: String?
  let message: String?
  let recoverable: Bool?

  var resolvedCode: String {
    errorCode ?? code ?? "INTERNAL_ERROR"
  }

  enum CodingKeys: String, CodingKey {
    case errorCode = "error_code"
    case code
    case message
    case recoverable
  }
}
