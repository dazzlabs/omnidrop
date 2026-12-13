//! UniFFI runtime bridge for OmniDrop.

#![allow(clippy::large_const_arrays)]

#[cfg(not(target_arch = "wasm32"))]
#[uniffi::export]
pub fn runtime_version() -> String {
    omnidrop_engine::version().to_string()
}

#[cfg(not(target_arch = "wasm32"))]
#[uniffi::export]
pub fn ping() -> String {
    omnidrop_engine::ping()
}

#[cfg(not(target_arch = "wasm32"))]
#[uniffi::export]
pub fn greet(name: String) -> String {
    omnidrop_engine::greet(&name)
}

#[cfg(not(target_arch = "wasm32"))]
uniffi::include_scaffolding!("api");

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn exports_delegate_to_engine_and_core() {
        assert_eq!(runtime_version(), omnidrop_engine::version());
        assert_eq!(runtime_version(), omnidrop_core::version());
        assert_eq!(ping(), "pong");
        assert_eq!(
            greet("OmniDrop".to_string()),
            format!(
                "Hello, OmniDrop! OmniDrop {} is ready.",
                omnidrop_engine::version()
            )
        );
    }
}
