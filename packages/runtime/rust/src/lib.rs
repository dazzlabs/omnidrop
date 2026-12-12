//! UniFFI runtime bridge for OmniDrop.

#[cfg(not(target_arch = "wasm32"))]
#[uniffi::export]
pub fn runtime_version() -> String {
    omnidrop_core::version().to_string()
}

#[cfg(not(target_arch = "wasm32"))]
#[uniffi::export]
pub fn ping() -> String {
    omnidrop_core::ping()
}

#[cfg(not(target_arch = "wasm32"))]
#[uniffi::export]
pub fn greet(name: String) -> String {
    omnidrop_core::greet(&name)
}

#[cfg(not(target_arch = "wasm32"))]
uniffi::include_scaffolding!("api");

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn exports_delegate_to_core() {
        assert_eq!(runtime_version(), omnidrop_core::version());
        assert_eq!(ping(), "pong");
        assert_eq!(
            greet("OmniDrop".to_string()),
            format!(
                "Hello, OmniDrop! OmniDrop {} is ready.",
                omnidrop_core::version()
            )
        );
    }
}
