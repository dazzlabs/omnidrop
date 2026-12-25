import Foundation

#if os(iOS) && canImport(omnidrop_runtime)
  import omnidrop_runtime
#endif

/// Structured Swift error surfaced by `MobileRuntimeClient` from UniFFI `RuntimeFfiError`.
public struct MobileRuntimeError: Error, Equatable, Sendable {
  public let code: String
  public let message: String
  public let retryable: Bool
  public let detailsJson: String?

  public init(code: String, message: String, retryable: Bool = false, detailsJson: String? = nil) {
    self.code = code
    self.message = message
    self.retryable = retryable
    self.detailsJson = detailsJson
  }

  /// Decodes `TRUST_KEY_MISMATCH` details payload if present.
  public func decodeKeyMismatchDetails() -> KeyMismatchAlertData? {
    guard code == "TRUST_KEY_MISMATCH",
      let detailsJson,
      let data = detailsJson.data(using: .utf8)
    else {
      return nil
    }
    return try? JSONDecoder().decode(KeyMismatchAlertData.self, from: data)
  }
}

/// Snapshot of runtime startup metadata mirrored from UniFFI `RuntimeStartInfo`.
public struct MobileStartInfo: Equatable, Sendable {
  public let mode: String
  public let ownerKind: String
  public let clientSessionId: String
  public let epoch: UInt64
  public let pid: UInt32
  public let attachedClients: UInt32
  public let ipcEndpoint: String
  public let lanListenPort: UInt16?

  public init(
    mode: String,
    ownerKind: String,
    clientSessionId: String,
    epoch: UInt64,
    pid: UInt32,
    attachedClients: UInt32,
    ipcEndpoint: String,
    lanListenPort: UInt16?
  ) {
    self.mode = mode
    self.ownerKind = ownerKind
    self.clientSessionId = clientSessionId
    self.epoch = epoch
    self.pid = pid
    self.attachedClients = attachedClients
    self.ipcEndpoint = ipcEndpoint
    self.lanListenPort = lanListenPort
  }
}

/// Thin typed wrapper over the UniFFI-generated `omnidrop_runtime` Swift bindings.
public final class MobileRuntimeClient: @unchecked Sendable {
  #if os(iOS) && canImport(omnidrop_runtime)
    private let handle: OmniDropRuntimeHandle
  #endif

  private let encoder: JSONEncoder
  private let decoder: JSONDecoder

  // MARK: - Preserved Static Smoke Helpers

  public static func runtimeVersion() -> String {
    #if os(iOS) && canImport(omnidrop_runtime)
      return omnidrop_runtime.runtimeVersion()
    #else
      return "unavailable"
    #endif
  }

  public static func ping() -> String {
    #if os(iOS) && canImport(omnidrop_runtime)
      return omnidrop_runtime.ping()
    #else
      return "unavailable"
    #endif
  }

  public static func greet(name: String) -> String {
    #if os(iOS) && canImport(omnidrop_runtime)
      return omnidrop_runtime.greet(name: name)
    #else
      return "OmniDrop runtime unavailable"
    #endif
  }

  // MARK: - Live Runtime Handle Lifecycle

  #if os(iOS) && canImport(omnidrop_runtime)
    private init(handle: OmniDropRuntimeHandle) {
      self.handle = handle
      self.encoder = JSONEncoder()
      self.decoder = JSONDecoder()
    }
  #else
    private init() {
      self.encoder = JSONEncoder()
      self.decoder = JSONDecoder()
    }
  #endif

  public static func startMobile(
    dataDir: String,
    defaultReceiveDir: String
  ) async throws -> MobileRuntimeClient {
    #if os(iOS) && canImport(omnidrop_runtime)
      do {
        let handle = try await omnidrop_runtime.startMobile(
          dataDir: dataDir,
          defaultReceiveDir: defaultReceiveDir
        )
        return MobileRuntimeClient(handle: handle)
      } catch {
        throw Self.mapFfiError(error)
      }
    #else
      throw MobileRuntimeError(
        code: "RUNTIME_IPC_UNAVAILABLE",
        message: "omnidrop_runtime module is not linked on this platform"
      )
    #endif
  }

  public func startInfo() -> MobileStartInfo {
    #if os(iOS) && canImport(omnidrop_runtime)
      let info = handle.startInfo()
      return MobileStartInfo(
        mode: info.mode,
        ownerKind: info.ownerKind,
        clientSessionId: info.clientSessionId,
        epoch: info.epoch,
        pid: info.pid,
        attachedClients: info.attachedClients,
        ipcEndpoint: info.ipcEndpoint,
        lanListenPort: info.lanListenPort
      )
    #else
      return MobileStartInfo(
        mode: "unavailable",
        ownerKind: "desktop",
        clientSessionId: "",
        epoch: 0,
        pid: 0,
        attachedClients: 0,
        ipcEndpoint: "",
        lanListenPort: nil
      )
    #endif
  }

  public func callRaw(method: String, paramsJson: String = "") async throws -> String {
    #if os(iOS) && canImport(omnidrop_runtime)
      do {
        return try await handle.call(method: method, paramsJson: paramsJson)
      } catch {
        throw Self.mapFfiError(error)
      }
    #else
      throw MobileRuntimeError(
        code: "RUNTIME_IPC_UNAVAILABLE",
        message: "omnidrop_runtime unavailable for \(method)"
      )
    #endif
  }

  public func call<Result: Decodable>(
    method: String,
    as type: Result.Type = Result.self
  ) async throws -> Result {
    let raw = try await callRaw(method: method, paramsJson: "")
    return try decodeResponse(raw, as: type)
  }

  public func call<Params: Encodable, Result: Decodable>(
    method: String,
    params: Params,
    as type: Result.Type = Result.self
  ) async throws -> Result {
    let data = try encoder.encode(params)
    guard let json = String(data: data, encoding: .utf8) else {
      throw MobileRuntimeError(
        code: "INVALID_ARGUMENT",
        message: "Failed to encode control parameters as UTF-8"
      )
    }
    let raw = try await callRaw(method: method, paramsJson: json)
    return try decodeResponse(raw, as: type)
  }

  public func nextEvent() async throws -> RuntimeEventEnvelope? {
    #if os(iOS) && canImport(omnidrop_runtime)
      do {
        guard let raw = try await handle.nextEvent() else {
          return nil
        }
        guard let data = raw.data(using: .utf8) else {
          throw MobileRuntimeError(
            code: "INTERNAL_ERROR",
            message: "Received non-UTF8 event payload"
          )
        }
        return try decoder.decode(RuntimeEventEnvelope.self, from: data)
      } catch let runtimeErr as MobileRuntimeError {
        throw runtimeErr
      } catch {
        throw Self.mapFfiError(error)
      }
    #else
      return nil
    #endif
  }

  public func shutdown() async throws {
    #if os(iOS) && canImport(omnidrop_runtime)
      do {
        try await handle.shutdown()
      } catch {
        throw Self.mapFfiError(error)
      }
    #endif
  }

  private func decodeResponse<Result: Decodable>(_ raw: String, as type: Result.Type) throws
    -> Result
  {
    guard let data = raw.data(using: .utf8) else {
      throw MobileRuntimeError(
        code: "INTERNAL_ERROR",
        message: "Control response was not valid UTF-8"
      )
    }
    do {
      return try decoder.decode(type, from: data)
    } catch {
      throw MobileRuntimeError(
        code: "INTERNAL_ERROR",
        message: "Failed to decode control response: \(error.localizedDescription)"
      )
    }
  }

  #if os(iOS) && canImport(omnidrop_runtime)
    private static func mapFfiError(_ error: Error) -> MobileRuntimeError {
      if let ffiError = error as? RuntimeFfiError {
        switch ffiError {
        case .Control(let code, let message, let retryable, let detailsJson):
          return MobileRuntimeError(
            code: code,
            message: message,
            retryable: retryable,
            detailsJson: detailsJson
          )
        case .Transport(let code, let message):
          return MobileRuntimeError(
            code: code,
            message: message,
            retryable: true,
            detailsJson: nil
          )
        case .InvalidArgument(let message):
          return MobileRuntimeError(
            code: "INVALID_ARGUMENT",
            message: message,
            retryable: false,
            detailsJson: nil
          )
        }
      }
      return MobileRuntimeError(
        code: "INTERNAL_ERROR",
        message: error.localizedDescription
      )
    }
  #endif
}
