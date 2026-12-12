import Foundation
import omnidrop_runtime

/// Thin client facade over the UniFFI-generated `omnidrop_runtime` module.
enum RuntimeClient {
  static func runtimeVersion() -> String {
    omnidrop_runtime.runtimeVersion()
  }

  static func ping() -> String {
    omnidrop_runtime.ping()
  }

  static func greet(name: String) -> String {
    omnidrop_runtime.greet(name: name)
  }
}
