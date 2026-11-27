use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Result, WoofError};
use crate::hash::normalize_sha256;

/// Canonical manifest filename.
pub const MANIFEST_FILENAME: &str = "woof.toml";

/// Kind of Luau package.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageKind {
    #[default]
    Library,
    Binary,
    Types,
    Addon,
}

impl fmt::Display for PackageKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Library => f.write_str("library"),
            Self::Binary => f.write_str("binary"),
            Self::Types => f.write_str("types"),
            Self::Addon => f.write_str("addon"),
        }
    }
}

/// Target Luau runtime environment.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetRuntime {
    #[default]
    Luau,
    Lune,
    Wow,
    Roblox,
}

impl fmt::Display for TargetRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Luau => f.write_str("luau"),
            Self::Lune => f.write_str("lune"),
            Self::Wow => f.write_str("wow"),
            Self::Roblox => f.write_str("roblox"),
        }
    }
}

/// Root `woof.toml` manifest structure.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub package: Option<PackageSection>,

    #[serde(default)]
    pub workspace: Option<WorkspaceSection>,

    #[serde(default)]
    pub luaurc: LuaurcConfig,

    #[serde(default)]
    pub dependencies: BTreeMap<String, DependencySpec>,

    #[serde(default, rename = "dev-dependencies")]
    pub dev_dependencies: BTreeMap<String, DependencySpec>,
}

/// `[package]` metadata section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSection {
    pub name: String,

    #[serde(default = "default_version")]
    pub version: String,

    #[serde(default)]
    pub kind: PackageKind,

    #[serde(default)]
    pub target: TargetRuntime,

    #[serde(default)]
    pub entry: Option<String>,

    #[serde(default)]
    pub definitions: Vec<String>,
}

/// `[workspace]` configuration section.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSection {
    #[serde(default)]
    pub members: Vec<String>,
}

/// `[luaurc]` synchronization configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LuaurcConfig {
    #[serde(default = "default_true")]
    pub sync: bool,

    #[serde(default)]
    pub path: Option<String>,
}

impl Default for LuaurcConfig {
    fn default() -> Self {
        Self { sync: true, path: None }
    }
}

/// Dependency specification inside `[dependencies]` or `[dev-dependencies]`.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencySpec {
    /// GitHub repository in `owner/repo` format.
    #[serde(default)]
    pub github: Option<String>,

    /// GitHub release tag (e.g. `v0.1.0`).
    #[serde(default)]
    pub tag: Option<String>,

    /// Single release asset filename (e.g. `luau-true-myth-0.1.0.zip`).
    #[serde(default)]
    pub asset: Option<String>,

    /// Multi-asset release map (`filename -> sha256`, empty string resolves via `SHA256SUMS`).
    #[serde(default)]
    pub assets: BTreeMap<String, String>,

    /// Optional GitHub base URL override (defaults to `https://github.com`).
    #[serde(default)]
    pub github_base_url: Option<String>,

    /// Direct URL to an archive (`.zip`, `.tar.gz`, `.tgz`) or raw file.
    #[serde(default)]
    pub url: Option<String>,

    /// Explicit SHA-256 hex digest for single `asset` or `url`.
    #[serde(default)]
    pub sha256: Option<String>,

    /// Checksums asset name (for GitHub releases, default `SHA256SUMS`) or URL.
    #[serde(default)]
    pub checksums: Option<String>,

    /// Local path dependency (relative to declaring manifest directory).
    #[serde(default)]
    pub path: Option<String>,

    /// Optional subdirectory inside the package exposed as the `.luaurc` alias target.
    #[serde(default)]
    pub subpath: Option<String>,

    /// Strip a single top-level directory component when extracting an archive.
    #[serde(default)]
    pub strip_prefix: bool,

    /// Optional package kind override when the upstream package has no `woof.toml`.
    #[serde(default)]
    pub kind: Option<PackageKind>,

    /// Optional target runtime override when the upstream package has no `woof.toml`.
    #[serde(default)]
    pub target: Option<TargetRuntime>,

    /// Optional entry module path relative to package root.
    #[serde(default)]
    pub entry: Option<String>,

    /// Explicit `.d.luau` definition files relative to package root.
    #[serde(default)]
    pub definitions: Vec<String>,
}

/// Normalized dependency source variant validated from a [`DependencySpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencySource {
    GithubSingleAsset {
        repo: String,
        tag: String,
        asset: String,
        sha256: Option<String>,
        checksums: String,
        base_url: String,
    },
    GithubMultiAsset {
        repo: String,
        tag: String,
        assets: BTreeMap<String, Option<String>>,
        checksums: String,
        base_url: String,
    },
    Url {
        url: String,
        sha256: Option<String>,
        checksums: Option<String>,
    },
    Path {
        path: String,
    },
}

fn default_version() -> String {
    "0.1.0".to_string()
}

fn default_true() -> bool {
    true
}

impl Manifest {
    /// Load and validate a `woof.toml` manifest from disk.
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).map_err(|e| WoofError::io(path, e))?;
        let manifest: Self = toml::from_str(&raw).map_err(|source| WoofError::ManifestParse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
        manifest.validate(path)?;
        Ok(manifest)
    }

    /// Validate manifest invariants.
    pub fn validate(&self, path: &Path) -> Result<()> {
        if self.package.is_none() && self.workspace.is_none() {
            return Err(WoofError::ManifestInvalid {
                path: path.to_path_buf(),
                message: "manifest must contain at least a [package] or [workspace] section"
                    .to_string(),
            });
        }

        if let Some(pkg) = &self.package {
            if pkg.name.trim().is_empty() {
                return Err(WoofError::ManifestInvalid {
                    path: path.to_path_buf(),
                    message: "[package].name cannot be empty".to_string(),
                });
            }
            if let Some(entry) = &pkg.entry {
                validate_manifest_relpath(path, "[package].entry", entry)?;
            }
            for def in &pkg.definitions {
                validate_manifest_relpath(path, "[package].definitions", def)?;
            }
        }

        for (alias, spec) in self.dependencies.iter().chain(self.dev_dependencies.iter()) {
            validate_alias(path, alias)?;
            spec.validate(path, alias)?;
        }

        for alias in self.dependencies.keys() {
            if self.dev_dependencies.contains_key(alias) {
                return Err(WoofError::ManifestInvalid {
                    path: path.to_path_buf(),
                    message: format!(
                        "dependency '{alias}' cannot appear in both [dependencies] and [dev-dependencies]"
                    ),
                });
            }
        }

        Ok(())
    }

    /// Expand `[workspace].members` globs into sorted manifest directory paths.
    pub fn workspace_member_dirs(&self, root_dir: &Path) -> Result<Vec<PathBuf>> {
        let Some(ws) = &self.workspace else {
            return Ok(Vec::new());
        };
        let mut dirs = Vec::new();
        for pattern in &ws.members {
            let full_pattern = root_dir.join(pattern);
            let pattern_str = full_pattern.to_string_lossy();
            let entries = glob::glob(&pattern_str).map_err(|e| WoofError::ManifestInvalid {
                path: root_dir.join(MANIFEST_FILENAME),
                message: format!("invalid workspace member glob '{pattern}': {e}"),
            })?;
            for entry in entries {
                let member_dir = entry
                    .map_err(|e| WoofError::io(root_dir, std::io::Error::other(e.to_string())))?;
                if member_dir.is_dir() && member_dir.join(MANIFEST_FILENAME).is_file() {
                    dirs.push(member_dir);
                }
            }
        }
        dirs.sort();
        dirs.dedup();
        Ok(dirs)
    }

    /// Render a clean starter `woof.toml`.
    pub fn render_starter(
        name: &str,
        kind: PackageKind,
        target: TargetRuntime,
        workspace: bool,
    ) -> String {
        let mut out = String::new();
        out.push_str("[package]\n");
        let _ = writeln!(out, "name = \"{name}\"");
        out.push_str("version = \"0.1.0\"\n");
        let _ = writeln!(out, "kind = \"{kind}\"");
        let _ = writeln!(out, "target = \"{target}\"");
        if kind == PackageKind::Types {
            out.push_str("definitions = [\"types.d.luau\"]\n");
        } else {
            out.push_str("entry = \"src/init.luau\"\n");
        }
        if workspace {
            out.push_str("\n[workspace]\nmembers = [\"packages/*\"]\n");
        }
        out.push_str("\n[luaurc]\nsync = true\n");
        out.push_str("\n[dependencies]\n");
        out
    }
}

impl DependencySpec {
    /// Validate a single dependency specification and parse its source.
    pub fn validate(&self, manifest_path: &Path, alias: &str) -> Result<()> {
        let _ = self.source(manifest_path, alias)?;
        if let Some(subpath) = &self.subpath {
            validate_manifest_relpath(
                manifest_path,
                &format!("dependencies.{alias}.subpath"),
                subpath,
            )?;
        }
        if let Some(entry) = &self.entry {
            validate_manifest_relpath(
                manifest_path,
                &format!("dependencies.{alias}.entry"),
                entry,
            )?;
        }
        for def in &self.definitions {
            validate_manifest_relpath(
                manifest_path,
                &format!("dependencies.{alias}.definitions"),
                def,
            )?;
        }
        Ok(())
    }

    /// Extract the normalized dependency source.
    pub fn source(&self, manifest_path: &Path, alias: &str) -> Result<DependencySource> {
        let mut count = 0u8;
        if self.github.is_some() {
            count += 1;
        }
        if self.url.is_some() {
            count += 1;
        }
        if self.path.is_some() {
            count += 1;
        }

        if count != 1 {
            return Err(WoofError::ManifestInvalid {
                path: manifest_path.to_path_buf(),
                message: format!(
                    "dependency '{alias}' must specify exactly one of `github`, `url`, or `path`"
                ),
            });
        }

        if let Some(repo) = &self.github {
            return self.parse_github_source(manifest_path, alias, repo);
        }

        if let Some(url) = &self.url {
            let trimmed = url.trim();
            validate_remote_url(manifest_path, alias, "url", trimmed)?;
            let sha256 = self
                .sha256
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(normalize_sha256)
                .transpose()?;
            return Ok(DependencySource::Url {
                url: trimmed.to_string(),
                sha256,
                checksums: self.checksums.clone(),
            });
        }

        if let Some(path) = &self.path {
            if path.trim().is_empty() {
                return Err(WoofError::ManifestInvalid {
                    path: manifest_path.to_path_buf(),
                    message: format!("path dependency '{alias}' cannot have an empty `path`"),
                });
            }
            return Ok(DependencySource::Path { path: path.clone() });
        }

        unreachable!("validated exactly one source")
    }

    fn parse_github_source(
        &self,
        manifest_path: &Path,
        alias: &str,
        repo: &str,
    ) -> Result<DependencySource> {
        validate_github_repo(manifest_path, alias, repo)?;
        let tag = self.tag.as_deref().filter(|t| !t.trim().is_empty()).ok_or_else(|| {
            WoofError::ManifestInvalid {
                path: manifest_path.to_path_buf(),
                message: format!("github dependency '{alias}' requires a non-empty `tag`"),
            }
        })?;

        let base_url = self
            .github_base_url
            .as_deref()
            .unwrap_or("https://github.com")
            .trim()
            .trim_end_matches('/')
            .to_string();
        validate_remote_url(manifest_path, alias, "github_base_url", &base_url)?;
        let checksums = self.checksums.clone().unwrap_or_else(|| "SHA256SUMS".to_string());

        if let Some(asset) = &self.asset {
            if !self.assets.is_empty() {
                return Err(WoofError::ManifestInvalid {
                    path: manifest_path.to_path_buf(),
                    message: format!(
                        "github dependency '{alias}' cannot specify both `asset` and `assets`"
                    ),
                });
            }
            validate_asset_filename(manifest_path, alias, asset)?;
            let sha256 = self
                .sha256
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(normalize_sha256)
                .transpose()?;
            return Ok(DependencySource::GithubSingleAsset {
                repo: repo.to_string(),
                tag: tag.to_string(),
                asset: asset.clone(),
                sha256,
                checksums,
                base_url,
            });
        }

        if !self.assets.is_empty() {
            if self.sha256.is_some() {
                return Err(WoofError::ManifestInvalid {
                    path: manifest_path.to_path_buf(),
                    message: format!(
                        "github dependency '{alias}' with `assets` map should put digests inside `assets`, not top-level `sha256`"
                    ),
                });
            }
            let mut normalized_assets = BTreeMap::new();
            for (name, hash) in &self.assets {
                validate_asset_filename(manifest_path, alias, name)?;
                let digest =
                    if hash.trim().is_empty() { None } else { Some(normalize_sha256(hash)?) };
                normalized_assets.insert(name.clone(), digest);
            }
            return Ok(DependencySource::GithubMultiAsset {
                repo: repo.to_string(),
                tag: tag.to_string(),
                assets: normalized_assets,
                checksums,
                base_url,
            });
        }

        Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!(
                "github dependency '{alias}' requires either `asset` or a non-empty `assets` table"
            ),
        })
    }
}

/// Returns `true` if `url` uses plaintext `http://` targeting a loopback host
/// (`localhost`, `127.0.0.1`, or `[::1]`).
pub(crate) fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = if authority.starts_with('[') {
        authority.split(']').next().map_or("", |h| h.trim_start_matches('['))
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

fn validate_remote_url(manifest_path: &Path, alias: &str, field: &str, url: &str) -> Result<()> {
    if url.is_empty() {
        return Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!("dependency '{alias}' `{field}` cannot be empty"),
        });
    }
    if url.starts_with("https://") || url.starts_with("file://") || is_loopback_http(url) {
        return Ok(());
    }
    if url.starts_with("http://") {
        return Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!(
                "dependency '{alias}' `{field}` uses insecure plaintext `http://` ('{url}'); use `https://` (only loopback `http://127.0.0.1` / `http://localhost` is allowed)"
            ),
        });
    }
    Err(WoofError::ManifestInvalid {
        path: manifest_path.to_path_buf(),
        message: format!(
            "dependency '{alias}' `{field}` must use `https://` or `file://` (got '{url}')"
        ),
    })
}

fn validate_alias(manifest_path: &Path, alias: &str) -> Result<()> {
    if alias.is_empty()
        || alias == "."
        || alias == ".."
        || alias == ".woof"
        || alias.starts_with('.')
        || alias.ends_with('.')
        || crate::archive::is_windows_reserved_name(alias)
        || !alias.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!(
                "invalid dependency alias '{alias}': must contain only ASCII alphanumerics, `_`, `-`, or `.`, not start/end with `.`, and not be a reserved device name"
            ),
        });
    }
    Ok(())
}

fn validate_github_repo(manifest_path: &Path, alias: &str, repo: &str) -> Result<()> {
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!(
                "invalid github repository '{repo}' for dependency '{alias}': expected `owner/repo`"
            ),
        });
    }
    Ok(())
}

fn validate_asset_filename(manifest_path: &Path, alias: &str, filename: &str) -> Result<()> {
    if filename.is_empty()
        || filename == "."
        || filename == ".."
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains('\0')
    {
        return Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!(
                "invalid asset filename '{filename}' for dependency '{alias}': must be a plain filename"
            ),
        });
    }
    Ok(())
}

fn validate_manifest_relpath(manifest_path: &Path, field: &str, rel: &str) -> Result<()> {
    if rel.trim().is_empty() || rel.contains('\0') {
        return Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!("{field} cannot be empty or contain NUL bytes"),
        });
    }
    let normalized = rel.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(WoofError::ManifestInvalid {
            path: manifest_path.to_path_buf(),
            message: format!("{field} '{rel}' must be a relative path"),
        });
    }
    for part in normalized.split('/') {
        if part.contains(':') || crate::archive::is_windows_reserved_name(part) {
            return Err(WoofError::ManifestInvalid {
                path: manifest_path.to_path_buf(),
                message: format!("{field} '{rel}' contains a disallowed path component '{part}'"),
            });
        }
    }
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WoofError::ManifestInvalid {
                    path: manifest_path.to_path_buf(),
                    message: format!("{field} '{rel}' cannot traverse outside the package root"),
                });
            }
        }
    }
    Ok(())
}
