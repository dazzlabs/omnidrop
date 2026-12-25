import Foundation
import dazzdrop_runtime

/// Explicit three-state patch helper for JSON endpoints supporting `Option<Option<T>>`.
enum JsonPatch<T: Encodable>: Encodable {
  case unchanged
  case clear
  case set(T)

  func encode(to encoder: Encoder) throws {
    var container = encoder.singleValueContainer()
    switch self {
    case .unchanged:
      break
    case .clear:
      try container.encodeNil()
    case .set(let value):
      try container.encode(value)
    }
  }
}

struct EmptyParams: Encodable {}

struct ProtocolConfigPatch: Encodable {
  let `protocol`: ProtocolKind
  var enabled: Bool?
  var requirePin: Bool?
  var pin: String?

  enum CodingKeys: String, CodingKey {
    case `protocol`
    case enabled
    case requirePin = "require_pin"
    case pin
  }
}

struct SettingsUpdatePatch: Encodable {
  var autoAcceptPolicy: AutoAcceptPolicy?
  var conflictPolicy: ConflictPolicy?
  var receiveDirectory: String?
  var discoverable: Bool?
  var allowEncryptedRelay: Bool?
  var relayEndpoint: JsonPatch<String> = .unchanged
  var allowWebSessions: Bool?
  var offerTimeoutSeconds: UInt32?
  var maxAutoAcceptBytes: JsonPatch<UInt64> = .unchanged
  var keepHistoryLimit: UInt32?
  var protocolConfigs: [ProtocolConfigPatch]?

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

  func encode(to encoder: Encoder) throws {
    var container = encoder.container(keyedBy: CodingKeys.self)
    if let autoAcceptPolicy { try container.encode(autoAcceptPolicy, forKey: .autoAcceptPolicy) }
    if let conflictPolicy { try container.encode(conflictPolicy, forKey: .conflictPolicy) }
    if let receiveDirectory { try container.encode(receiveDirectory, forKey: .receiveDirectory) }
    if let discoverable { try container.encode(discoverable, forKey: .discoverable) }
    if let allowEncryptedRelay {
      try container.encode(allowEncryptedRelay, forKey: .allowEncryptedRelay)
    }
    switch relayEndpoint {
    case .unchanged: break
    case .clear: try container.encodeNil(forKey: .relayEndpoint)
    case .set(let val): try container.encode(val, forKey: .relayEndpoint)
    }
    if let allowWebSessions { try container.encode(allowWebSessions, forKey: .allowWebSessions) }
    if let offerTimeoutSeconds {
      try container.encode(offerTimeoutSeconds, forKey: .offerTimeoutSeconds)
    }
    switch maxAutoAcceptBytes {
    case .unchanged: break
    case .clear: try container.encodeNil(forKey: .maxAutoAcceptBytes)
    case .set(let val): try container.encode(val, forKey: .maxAutoAcceptBytes)
    }
    if let keepHistoryLimit { try container.encode(keepHistoryLimit, forKey: .keepHistoryLimit) }
    if let protocolConfigs { try container.encode(protocolConfigs, forKey: .protocolConfigs) }
  }
}

struct TransferTargetParam: Encodable {
  var peerDeviceId: String?
  var webSessionId: String?

  enum CodingKeys: String, CodingKey {
    case peerDeviceId = "peer_device_id"
    case webSessionId = "web_session_id"
  }
}

/// Async client facade wrapping the UniFFI `DazzDropRuntimeHandle`.
final class RuntimeClient: @unchecked Sendable {
  private let handle: DazzDropRuntimeHandle
  private let encoder: JSONEncoder
  private let decoder: JSONDecoder

  init(handle: DazzDropRuntimeHandle) {
    self.handle = handle
    self.encoder = JSONEncoder()
    self.decoder = JSONDecoder()
  }

  // MARK: - Preserved Smoke Helpers

  static func runtimeVersion() -> String {
    dazzdrop_runtime.runtimeVersion()
  }

  static func ping() -> String {
    dazzdrop_runtime.ping()
  }

  static func greet(name: String) -> String {
    dazzdrop_runtime.greet(name: name)
  }

  // MARK: - Desktop Lifecycle

  static func startDesktop(
    dataDir: String? = nil,
    explicitIpc: String? = nil,
    defaultReceiveDir: String? = nil
  ) async throws -> RuntimeClient {
    let resolvedDataDir = dataDir ?? ProcessInfo.processInfo.environment["DAZZDROP_DATA_DIR"]
    let resolvedExplicitIpc = explicitIpc ?? ProcessInfo.processInfo.environment["DAZZDROP_IPC"]
    let handle = try await dazzdrop_runtime.startDesktop(
      dataDir: resolvedDataDir,
      explicitIpc: resolvedExplicitIpc,
      defaultReceiveDir: defaultReceiveDir
    )
    return RuntimeClient(handle: handle)
  }

  func startInfo() -> RuntimeStartInfo {
    handle.startInfo()
  }

  func nextEvent() async throws -> String? {
    try await handle.nextEvent()
  }

  func shutdown() async throws {
    try await handle.shutdown()
  }

  // MARK: - Typed Control API Calls

  func call<Response: Decodable, Params: Encodable>(
    method: String,
    params: Params
  ) async throws -> Response {
    let data = try encoder.encode(params)
    let json = String(data: data, encoding: .utf8) ?? "{}"
    let raw = try await handle.call(method: method, paramsJson: json)
    guard let responseData = raw.data(using: .utf8) else {
      throw RuntimeFfiError.InvalidArgument(message: "Invalid UTF-8 response payload")
    }
    return try decoder.decode(Response.self, from: responseData)
  }

  func call<Response: Decodable>(method: String) async throws -> Response {
    let raw = try await handle.call(method: method, paramsJson: "{}")
    guard let responseData = raw.data(using: .utf8) else {
      throw RuntimeFfiError.InvalidArgument(message: "Invalid UTF-8 response payload")
    }
    return try decoder.decode(Response.self, from: responseData)
  }

  func callRaw<Params: Encodable>(method: String, params: Params) async throws -> String {
    let data = try encoder.encode(params)
    let json = String(data: data, encoding: .utf8) ?? "{}"
    return try await handle.call(method: method, paramsJson: json)
  }

  func callRaw(method: String) async throws -> String {
    try await handle.call(method: method, paramsJson: "{}")
  }

  // MARK: - Domain Convenience Methods

  func runtimeInfo() async throws -> RuntimeInstanceInfo {
    try await call(method: "runtime.info")
  }

  func subscribeEvents(epoch: String? = nil, lastSeq: UInt64? = nil) async throws
    -> EventsSubscribeResult
  {
    struct Params: Encodable {
      let epoch: String?
      let lastSeq: UInt64?
      enum CodingKeys: String, CodingKey {
        case epoch
        case lastSeq = "last_seq"
      }
    }
    return try await call(
      method: "events.subscribe",
      params: Params(epoch: epoch, lastSeq: lastSeq)
    )
  }

  func updateDisplayName(_ displayName: String) async throws -> LocalIdentity {
    struct Params: Encodable {
      let displayName: String
      enum CodingKeys: String, CodingKey {
        case displayName = "display_name"
      }
    }
    return try await call(
      method: "identity.update_display_name",
      params: Params(displayName: displayName)
    )
  }

  func updateSettings(_ patch: SettingsUpdatePatch) async throws -> ReceiveSettings {
    try await call(method: "settings.update", params: patch)
  }

  func listAdapters() async throws -> [ProtocolAdapterState] {
    try await call(method: "adapter.list")
  }

  func setAdapterEnabled(_ proto: ProtocolKind, enabled: Bool) async throws -> ProtocolAdapterState
  {
    struct Params: Encodable {
      let `protocol`: ProtocolKind
      let enabled: Bool
    }
    return try await call(
      method: "adapter.set_enabled",
      params: Params(protocol: proto, enabled: enabled)
    )
  }

  func startDiscovery() async throws {
    _ = try await callRaw(method: "discovery.start")
  }

  func refreshDiscovery() async throws {
    _ = try await callRaw(method: "discovery.refresh")
  }

  func listDevices(includeOfflineTrusted: Bool = true) async throws -> [Device] {
    struct Params: Encodable {
      let includeOfflineTrusted: Bool
      enum CodingKeys: String, CodingKey {
        case includeOfflineTrusted = "include_offline_trusted"
      }
    }
    return try await call(
      method: "discovery.list_devices",
      params: Params(includeOfflineTrusted: includeOfflineTrusted)
    )
  }

  func probeEndpoint(host: String, port: UInt16) async throws -> Device {
    struct Params: Encodable {
      let host: String
      let port: UInt16
    }
    return try await call(
      method: "discovery.probe_endpoint",
      params: Params(host: host, port: port)
    )
  }

  func createPairingInvitation(ttlSeconds: UInt32? = nil) async throws -> PairingInvitation {
    struct Params: Encodable {
      let ttlSeconds: UInt32?
      enum CodingKeys: String, CodingKey {
        case ttlSeconds = "ttl_seconds"
      }
    }
    return try await call(
      method: "pairing.create_invitation",
      params: Params(ttlSeconds: ttlSeconds)
    )
  }

  func joinPairing(
    qrPayload: String? = nil,
    pairingCode: String? = nil,
    peerDeviceId: String? = nil
  ) async throws -> PairingSessionInfo {
    struct Params: Encodable {
      let qrPayload: String?
      let pairingCode: String?
      let peerDeviceId: String?
      enum CodingKeys: String, CodingKey {
        case qrPayload = "qr_payload"
        case pairingCode = "pairing_code"
        case peerDeviceId = "peer_device_id"
      }
    }
    return try await call(
      method: "pairing.join",
      params: Params(
        qrPayload: qrPayload,
        pairingCode: pairingCode,
        peerDeviceId: peerDeviceId
      )
    )
  }

  func confirmPairing(pairingId: String, expectedKeyFingerprint: String?) async throws {
    struct Params: Encodable {
      let pairingId: String
      let expectedKeyFingerprint: String?
      enum CodingKeys: String, CodingKey {
        case pairingId = "pairing_id"
        case expectedKeyFingerprint = "expected_key_fingerprint"
      }
    }
    _ = try await callRaw(
      method: "pairing.confirm",
      params: Params(
        pairingId: pairingId,
        expectedKeyFingerprint: expectedKeyFingerprint
      )
    )
  }

  func rejectPairing(pairingId: String) async throws {
    struct Params: Encodable {
      let pairingId: String
      enum CodingKeys: String, CodingKey {
        case pairingId = "pairing_id"
      }
    }
    _ = try await callRaw(method: "pairing.reject", params: Params(pairingId: pairingId))
  }

  func listTrustRecords() async throws -> [TrustRecord] {
    try await call(method: "trust.list")
  }

  func setTrustLevel(
    deviceId: String,
    trustLevel: TrustLevel,
    resetKeyPinning: Bool? = nil,
    expectedPublicKey: String? = nil,
    displayNameSnapshot: String? = nil,
    deviceKind: DeviceKind? = nil
  ) async throws -> TrustRecord {
    struct Params: Encodable {
      let deviceId: String
      let trustLevel: TrustLevel
      let resetKeyPinning: Bool?
      let expectedPublicKey: String?
      let displayNameSnapshot: String?
      let deviceKind: DeviceKind?

      enum CodingKeys: String, CodingKey {
        case deviceId = "device_id"
        case trustLevel = "trust_level"
        case resetKeyPinning = "reset_key_pinning"
        case expectedPublicKey = "expected_public_key"
        case displayNameSnapshot = "display_name_snapshot"
        case deviceKind = "device_kind"
      }
    }
    return try await call(
      method: "trust.set_level",
      params: Params(
        deviceId: deviceId,
        trustLevel: trustLevel,
        resetKeyPinning: resetKeyPinning,
        expectedPublicKey: expectedPublicKey,
        displayNameSnapshot: displayNameSnapshot,
        deviceKind: deviceKind
      )
    )
  }

  func removeTrustRecord(deviceId: String) async throws {
    struct Params: Encodable {
      let deviceId: String
      enum CodingKeys: String, CodingKey {
        case deviceId = "device_id"
      }
    }
    _ = try await callRaw(method: "trust.remove", params: Params(deviceId: deviceId))
  }

  func createDraft(items: [DraftItemInput], targetProtocol: ProtocolKind? = nil) async throws
    -> Transfer
  {
    struct Params: Encodable {
      let items: [DraftItemInput]
      let targetProtocol: ProtocolKind?
      enum CodingKeys: String, CodingKey {
        case items
        case targetProtocol = "target_protocol"
      }
    }
    return try await call(
      method: "transfer.create_draft",
      params: Params(items: items, targetProtocol: targetProtocol)
    )
  }

  func updateDraft(
    transferId: String,
    addItems: [DraftItemInput] = [],
    removeItemIds: [String] = [],
    targetProtocol: JsonPatch<ProtocolKind> = .unchanged
  ) async throws -> Transfer {
    struct Params: Encodable {
      let transferId: String
      let addItems: [DraftItemInput]
      let removeItemIds: [String]
      let targetProtocol: JsonPatch<ProtocolKind>

      enum CodingKeys: String, CodingKey {
        case transferId = "transfer_id"
        case addItems = "add_items"
        case removeItemIds = "remove_item_ids"
        case targetProtocol = "target_protocol"
      }

      func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(transferId, forKey: .transferId)
        if !addItems.isEmpty { try container.encode(addItems, forKey: .addItems) }
        if !removeItemIds.isEmpty { try container.encode(removeItemIds, forKey: .removeItemIds) }
        switch targetProtocol {
        case .unchanged: break
        case .clear: try container.encodeNil(forKey: .targetProtocol)
        case .set(let proto): try container.encode(proto, forKey: .targetProtocol)
        }
      }
    }
    return try await call(
      method: "transfer.update_draft",
      params: Params(
        transferId: transferId,
        addItems: addItems,
        removeItemIds: removeItemIds,
        targetProtocol: targetProtocol
      )
    )
  }

  func submitDraft(
    transferId: String,
    target: TransferTargetParam,
    proto: ProtocolKind? = nil,
    preferredChannel: ChannelKind? = nil,
    verificationPin: String? = nil
  ) async throws -> Transfer {
    struct Params: Encodable {
      let transferId: String
      let target: TransferTargetParam
      let `protocol`: ProtocolKind?
      let preferredChannel: ChannelKind?
      let verificationPin: String?

      enum CodingKeys: String, CodingKey {
        case transferId = "transfer_id"
        case target
        case `protocol`
        case preferredChannel = "preferred_channel"
        case verificationPin = "verification_pin"
      }
    }
    return try await call(
      method: "transfer.submit_draft",
      params: Params(
        transferId: transferId,
        target: target,
        protocol: proto,
        preferredChannel: preferredChannel,
        verificationPin: verificationPin
      )
    )
  }

  func createAndSend(
    target: TransferTargetParam,
    items: [DraftItemInput],
    proto: ProtocolKind? = nil,
    preferredChannel: ChannelKind? = nil,
    verificationPin: String? = nil
  ) async throws -> Transfer {
    struct Params: Encodable {
      let target: TransferTargetParam
      let items: [DraftItemInput]
      let `protocol`: ProtocolKind?
      let preferredChannel: ChannelKind?
      let verificationPin: String?

      enum CodingKeys: String, CodingKey {
        case target
        case items
        case `protocol`
        case preferredChannel = "preferred_channel"
        case verificationPin = "verification_pin"
      }
    }
    return try await call(
      method: "transfer.create_and_send",
      params: Params(
        target: target,
        items: items,
        protocol: proto,
        preferredChannel: preferredChannel,
        verificationPin: verificationPin
      )
    )
  }

  func acceptTransfer(
    transferId: String,
    receiveDirectory: String? = nil,
    conflictPolicy: ConflictPolicy? = nil,
    verificationCodeConfirmed: Bool? = nil
  ) async throws -> Transfer {
    struct Params: Encodable {
      let transferId: String
      let receiveDirectory: String?
      let conflictPolicy: ConflictPolicy?
      let verificationCodeConfirmed: Bool?

      enum CodingKeys: String, CodingKey {
        case transferId = "transfer_id"
        case receiveDirectory = "receive_directory"
        case conflictPolicy = "conflict_policy"
        case verificationCodeConfirmed = "verification_code_confirmed"
      }
    }
    return try await call(
      method: "transfer.accept",
      params: Params(
        transferId: transferId,
        receiveDirectory: receiveDirectory,
        conflictPolicy: conflictPolicy,
        verificationCodeConfirmed: verificationCodeConfirmed
      )
    )
  }

  func rejectTransfer(transferId: String) async throws -> Transfer {
    struct Params: Encodable {
      let transferId: String
      enum CodingKeys: String, CodingKey {
        case transferId = "transfer_id"
      }
    }
    return try await call(method: "transfer.reject", params: Params(transferId: transferId))
  }

  func cancelTransfer(transferId: String) async throws -> Transfer {
    struct Params: Encodable {
      let transferId: String
      enum CodingKeys: String, CodingKey {
        case transferId = "transfer_id"
      }
    }
    return try await call(method: "transfer.cancel", params: Params(transferId: transferId))
  }

  func getTransfer(transferId: String) async throws -> Transfer {
    struct Params: Encodable {
      let transferId: String
      enum CodingKeys: String, CodingKey {
        case transferId = "transfer_id"
      }
    }
    return try await call(method: "transfer.get", params: Params(transferId: transferId))
  }

  func listTransfers(
    direction: TransferDirection? = nil,
    states: [TransferState]? = nil,
    limit: Int? = 50,
    cursor: String? = nil
  ) async throws -> TransferListPage {
    struct Params: Encodable {
      let direction: TransferDirection?
      let states: [TransferState]?
      let limit: Int?
      let cursor: String?
    }
    return try await call(
      method: "transfer.list",
      params: Params(direction: direction, states: states, limit: limit, cursor: cursor)
    )
  }

  func deleteTransferHistory(transferId: String) async throws {
    struct Params: Encodable {
      let transferId: String
      enum CodingKeys: String, CodingKey {
        case transferId = "transfer_id"
      }
    }
    _ = try await callRaw(
      method: "transfer.delete_history",
      params: Params(transferId: transferId)
    )
  }

  func clearTransferHistory(beforeTimestamp: UInt64? = nil) async throws {
    struct Params: Encodable {
      let beforeTimestamp: UInt64?
      enum CodingKeys: String, CodingKey {
        case beforeTimestamp = "before_timestamp"
      }
    }
    _ = try await callRaw(
      method: "transfer.clear_history",
      params: Params(beforeTimestamp: beforeTimestamp)
    )
  }

  func createWebSession(
    mode: WebSessionMode,
    presetTransferId: String? = nil,
    maxTransfers: UInt32? = nil,
    ttlSeconds: UInt32? = nil
  ) async throws -> WebSession {
    struct Params: Encodable {
      let mode: WebSessionMode
      let presetTransferId: String?
      let maxTransfers: UInt32?
      let ttlSeconds: UInt32?

      enum CodingKeys: String, CodingKey {
        case mode
        case presetTransferId = "preset_transfer_id"
        case maxTransfers = "max_transfers"
        case ttlSeconds = "ttl_seconds"
      }
    }
    return try await call(
      method: "web_session.create",
      params: Params(
        mode: mode,
        presetTransferId: presetTransferId,
        maxTransfers: maxTransfers,
        ttlSeconds: ttlSeconds
      )
    )
  }

  func approveWebPeer(sessionId: String, pendingPeerId: String) async throws -> WebSession {
    struct Params: Encodable {
      let sessionId: String
      let pendingPeerId: String
      enum CodingKeys: String, CodingKey {
        case sessionId = "session_id"
        case pendingPeerId = "pending_peer_id"
      }
    }
    return try await call(
      method: "web_session.approve_peer",
      params: Params(sessionId: sessionId, pendingPeerId: pendingPeerId)
    )
  }

  func rejectWebPeer(sessionId: String, pendingPeerId: String) async throws {
    struct Params: Encodable {
      let sessionId: String
      let pendingPeerId: String
      enum CodingKeys: String, CodingKey {
        case sessionId = "session_id"
        case pendingPeerId = "pending_peer_id"
      }
    }
    _ = try await callRaw(
      method: "web_session.reject_peer",
      params: Params(sessionId: sessionId, pendingPeerId: pendingPeerId)
    )
  }

  func closeWebSession(sessionId: String) async throws {
    struct Params: Encodable {
      let sessionId: String
      enum CodingKeys: String, CodingKey {
        case sessionId = "session_id"
      }
    }
    _ = try await callRaw(method: "web_session.close", params: Params(sessionId: sessionId))
  }

  func listWebSessions() async throws -> [WebSession] {
    try await call(method: "web_session.list")
  }
}
