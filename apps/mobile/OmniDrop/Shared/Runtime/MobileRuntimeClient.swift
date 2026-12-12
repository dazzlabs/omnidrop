import Foundation

#if canImport(omnidrop_runtime)
  import omnidrop_runtime
#endif

/// Thin bridge over the UniFFI-generated `omnidrop_runtime` Swift bindings.
public enum MobileRuntimeClient {
  public static func runtimeVersion() -> String {
    #if canImport(omnidrop_runtime)
      return omnidrop_runtime.runtimeVersion()
    #else
      return "unavailable"
    #endif
  }

  public static func ping() -> String {
    #if canImport(omnidrop_runtime)
      return omnidrop_runtime.ping()
    #else
      return "unavailable"
    #endif
  }

  public static func greet(name: String) -> String {
    #if canImport(omnidrop_runtime)
      return omnidrop_runtime.greet(name: name)
    #else
      return "OmniDrop runtime unavailable"
    #endif
  }
}
