//! Pure path confinement, relative path sanitization, and conflict naming
//! helpers enforcing `specs/protocol.md` §6.2 and §6.3.

use crate::enums::{ConflictPolicy, ConflictResolution};
use crate::error::{CoreError, CoreResult, ErrorCode};

const MAX_AUTO_RENAME_ATTEMPTS: u32 = 100_000;

/// Reserved Windows device names (case-insensitive, with or without extension).
const RESERVED_DEVICE_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validates and normalizes an inbound relative path per `specs/protocol.md` §6.2.
///
/// Rejects:
/// - empty paths (`PATH_INVALID_NAME`),
/// - NUL bytes or ASCII control characters `U+0000..=U+001F` / `U+007F` (`PATH_INVALID_NAME`),
/// - absolute Unix paths (`/foo`), UNC prefixes (`//host`, `\\host`), and Windows
///   drive prefixes (`C:`, `C:/foo`, `C:\foo`) (`PATH_TRAVERSAL_REJECTED`),
/// - backslashes `\` (`PATH_INVALID_NAME`),
/// - `.`, `..`, or empty path segments such as `a//b` or trailing `/` (`PATH_TRAVERSAL_REJECTED`),
/// - cross-platform forbidden filename characters (`:`, `*`, `?`, `"`, `<`, `>`, `|`),
///   trailing dots/spaces, and Windows reserved device names (`PATH_INVALID_NAME`).
pub fn sanitize_relative_path(raw: &str) -> CoreResult<String> {
    if raw.is_empty() {
        return Err(CoreError::new(
            ErrorCode::PathInvalidName,
            "relative path must not be empty",
        ));
    }

    // Reject NUL bytes and control characters first.
    if raw
        .chars()
        .any(|c| c == '\0' || (c as u32) <= 0x1F || c == '\x7F')
    {
        return Err(CoreError::new(
            ErrorCode::PathInvalidName,
            "relative path contains NUL or control characters",
        ));
    }

    // Reject absolute paths, UNC prefixes, and Windows drive-letter prefixes.
    if raw.starts_with('/') || raw.starts_with(r"\\") || has_windows_drive_prefix(raw) {
        return Err(CoreError::new(
            ErrorCode::PathTraversalRejected,
            "absolute paths, UNC paths, and drive prefixes are rejected",
        ));
    }

    // Reject backslashes (backslash traversal disguise / non-canonical separators).
    if raw.contains('\\') {
        return Err(CoreError::new(
            ErrorCode::PathInvalidName,
            "relative path must use '/' separators and must not contain '\\'",
        ));
    }

    let mut segments = Vec::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(CoreError::new(
                ErrorCode::PathTraversalRejected,
                format!("invalid or traversal segment '{segment}' in relative path"),
            ));
        }

        validate_segment_name(segment)?;
        segments.push(segment);
    }

    Ok(segments.join("/"))
}

fn has_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn validate_segment_name(segment: &str) -> CoreResult<()> {
    // Reject cross-platform forbidden characters.
    if segment
        .chars()
        .any(|c| matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err(CoreError::new(
            ErrorCode::PathInvalidName,
            format!("path segment '{segment}' contains forbidden characters"),
        ));
    }

    // Reject trailing dots or spaces (invalid on Windows filesystems).
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Err(CoreError::new(
            ErrorCode::PathInvalidName,
            format!("path segment '{segment}' must not end with a dot or space"),
        ));
    }

    // Reject Windows reserved device names (e.g. CON, NUL.txt, COM1.log).
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    if RESERVED_DEVICE_NAMES.contains(&upper.as_str()) {
        return Err(CoreError::new(
            ErrorCode::PathInvalidName,
            format!("path segment '{segment}' uses a reserved device name"),
        ));
    }

    Ok(())
}

/// Outcome of resolving a file name against an existing directory using a [`ConflictPolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedConflictName {
    pub file_name: String,
    pub resolution: ConflictResolution,
}

/// Resolves a single target file name according to `policy` (`specs/protocol.md` §6.3).
///
/// - When `existing_check(file_name)` is `false`, returns the original name with
///   [`ConflictResolution::None`].
/// - When `existing_check(file_name)` is `true`:
///   - [`ConflictPolicy::Overwrite`] returns the original name with
///     [`ConflictResolution::Overwritten`].
///   - [`ConflictPolicy::Skip`] returns `Err(CoreError { code: StorageConflictSkipped, .. })`.
///   - [`ConflictPolicy::AutoRename`] probes `stem (1).ext`, `stem (2).ext`, ...
///     (or `name (1)`, `name (2)`, ... when there is no extension) until an unused
///     name is found, returning it with [`ConflictResolution::Renamed`].
pub fn resolve_conflict_name<F>(
    mut existing_check: F,
    file_name: &str,
    policy: ConflictPolicy,
) -> CoreResult<ResolvedConflictName>
where
    F: FnMut(&str) -> bool,
{
    let normalized = sanitize_relative_path(file_name)?;
    if normalized.contains('/') {
        return Err(CoreError::new(
            ErrorCode::PathInvalidName,
            "resolve_conflict_name expects a single file name without '/'",
        ));
    }

    if !existing_check(&normalized) {
        return Ok(ResolvedConflictName {
            file_name: normalized,
            resolution: ConflictResolution::None,
        });
    }

    match policy {
        ConflictPolicy::Overwrite => Ok(ResolvedConflictName {
            file_name: normalized,
            resolution: ConflictResolution::Overwritten,
        }),
        ConflictPolicy::Skip => Err(CoreError::new(
            ErrorCode::StorageConflictSkipped,
            format!("target '{normalized}' already exists and conflict_policy is skip"),
        )),
        ConflictPolicy::AutoRename => {
            let (stem, ext) = split_stem_and_extension(&normalized);
            for index in 1..=MAX_AUTO_RENAME_ATTEMPTS {
                let candidate = match ext {
                    Some(extension) => format!("{stem} ({index}).{extension}"),
                    None => format!("{stem} ({index})"),
                };
                if !existing_check(&candidate) {
                    return Ok(ResolvedConflictName {
                        file_name: candidate,
                        resolution: ConflictResolution::Renamed,
                    });
                }
            }
            Err(CoreError::new(
                ErrorCode::StorageIoError,
                format!("exhausted auto_rename attempts for '{normalized}'"),
            ))
        }
    }
}

fn split_stem_and_extension(file_name: &str) -> (&str, Option<&str>) {
    match file_name.rsplit_once('.') {
        // Leading-dot hidden files such as `.gitignore` have no extension.
        Some(("", _)) | None => (file_name, None),
        Some((stem, ext)) => (stem, Some(ext)),
    }
}
