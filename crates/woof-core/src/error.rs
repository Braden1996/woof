use std::path::PathBuf;

use thiserror::Error;

/// Result alias for `woof-core` operations.
pub type Result<T> = std::result::Result<T, WoofError>;

/// Structured errors returned by `woof-core`.
#[derive(Debug, Error)]
pub enum WoofError {
    #[error("I/O error at '{}': {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to parse manifest '{}': {source}", path.display())]
    ManifestParse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },

    #[error("invalid manifest '{}': {message}", path.display())]
    ManifestInvalid { path: PathBuf, message: String },

    #[error("lockfile not found at '{}' (run `woof lock` or `woof install` without `--frozen`)", .0.display())]
    LockfileMissing(PathBuf),

    #[error("failed to parse lockfile '{}': {source}", path.display())]
    LockfileParse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },

    #[error("lockfile is out of date with woof.toml: {0}")]
    LockfileDrift(String),

    #[error("failed to serialize TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),

    #[error("JSON error at '{}': {source}", path.display())]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("HTTP request failed for '{url}': {message}")]
    Http { url: String, message: String },

    #[error("offline mode enabled and '{resource}' is not present in the local CAS store")]
    OfflineCacheMiss { resource: String },

    #[error("SHA-256 mismatch for '{resource}': expected {expected}, got {actual}")]
    HashMismatch {
        resource: String,
        expected: String,
        actual: String,
    },

    #[error("checksum for '{filename}' not found in '{checksums_source}'")]
    ChecksumNotFound {
        filename: String,
        checksums_source: String,
    },

    #[error("invalid SHA-256 digest '{0}': expected 64 hexadecimal characters")]
    InvalidHash(String),

    #[error("security violation while extracting '{archive}': {reason}")]
    ArchiveSecurity { archive: String, reason: String },

    #[error("failed to extract archive '{archive}': {message}")]
    ArchiveExtract { archive: String, message: String },

    #[error("dependency cycle detected: {}", .0.join(" -> "))]
    DependencyCycle(Vec<String>),

    #[error("conflicting dependency '{alias}': existing '{existing}' vs incoming '{incoming}'")]
    DependencyConflict {
        alias: String,
        existing: String,
        incoming: String,
    },

    #[error("integrity check failed:\n  - {}", .0.join("\n  - "))]
    IntegrityCheckFailed(Vec<String>),

    #[error("{0}")]
    InvalidOperation(String),
}

impl WoofError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
