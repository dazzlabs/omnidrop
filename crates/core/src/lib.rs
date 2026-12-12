//! Pure platform-agnostic core library for OmniDrop.

/// Returns the crate semantic version string.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Returns a static health-check response.
pub fn ping() -> String {
    "pong".to_string()
}

/// Builds a greeting message including the current OmniDrop core version.
pub fn greet(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        format!("Hello! OmniDrop {} is ready.", version())
    } else {
        format!("Hello, {trimmed}! OmniDrop {} is ready.", version())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_non_empty() {
        assert_eq!(version(), env!("CARGO_PKG_VERSION"));
        assert!(!version().is_empty());
    }

    #[test]
    fn ping_returns_pong() {
        assert_eq!(ping(), "pong");
    }

    #[test]
    fn greet_formats_trimmed_name() {
        assert_eq!(
            greet("  OmniDrop  "),
            format!("Hello, OmniDrop! OmniDrop {} is ready.", version())
        );
    }

    #[test]
    fn greet_handles_blank_name() {
        assert_eq!(
            greet("   "),
            format!("Hello! OmniDrop {} is ready.", version())
        );
    }
}
