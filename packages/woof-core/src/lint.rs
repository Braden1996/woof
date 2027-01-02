//! Syncpack-style workspace drift checker, auto-sync, and config linter for `woof.toml`.
//!
//! Audits the root manifest and every `[workspace] members` manifest for:
//! - `drift/version`: the same upstream GitHub repo pinned to different tags across members
//! - `drift/alias-conflict`: the same alias name mapped to different sources across members
//! - `drift/alias-inconsistent`: the same GitHub repo imported under different aliases across members
//! - `drift/spec`: the same package given conflicting `subpath`, `sha256`, `assets`, `kind`, or `target`
//! - `security/unpinned-hash`: remote dependency omitting explicit `sha256` in `woof.toml`
//! - `config/empty-workspace-glob`: `[workspace].members` pattern matching zero member manifests
//! - `config/missing-path`: declared `[package].entry`, `[package].definitions`, or `path` dependency missing on disk
//! - `config/target-mismatch`: incompatible target pairing (e.g. `wow` depending on `roblox`)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, InlineTable, Item, Value};

use crate::error::{Result, WoofError};
use crate::hash::to_posix_path;
use crate::manifest::{DependencySource, DependencySpec, MANIFEST_FILENAME, Manifest, TargetRuntime};

/// Severity of a [`LintDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LintSeverity {
    Error,
    Warning,
}

/// A single diagnostic emitted by [`lint_workspace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintDiagnostic {
    pub file: String,
    pub rule: String,
    pub severity: LintSeverity,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Summary returned by [`lint_workspace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintReport {
    pub manifests_checked: usize,
    pub diagnostics: Vec<LintDiagnostic>,
}

impl LintReport {
    pub fn error_count(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.severity == LintSeverity::Error).count()
    }

    pub fn warning_count(&self) -> usize {
        self.diagnostics.iter().filter(|d| d.severity == LintSeverity::Warning).count()
    }
}

/// One mismatched workspace dependency detected or fixed by [`sync_workspace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionMismatch {
    pub repo: String,
    pub target_tag: String,
    pub entries: Vec<MismatchEntry>,
}

/// Individual manifest occurrence inside a [`VersionMismatch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MismatchEntry {
    pub file: String,
    pub section: String,
    pub alias: String,
    pub current_tag: String,
}

/// Summary returned by [`sync_workspace`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub mismatches: Vec<VersionMismatch>,
    pub updated_files: Vec<String>,
}

#[derive(Debug, Clone)]
struct LoadedManifest {
    dir: PathBuf,
    rel_file: String,
    manifest: Manifest,
}

#[derive(Debug, Clone)]
struct DepOccurrence {
    file: String,
    section: &'static str,
    alias: String,
    spec: DependencySpec,
    source: DependencySource,
}

/// Audit root + workspace member `woof.toml` manifests for version drift, config errors,
/// and security best practices.
pub fn lint_workspace(project_root: &Path) -> Result<LintReport> {
    let mut diagnostics = Vec::new();
    let loaded = load_all_manifests(project_root, &mut diagnostics)?;

    let mut occurrences = Vec::new();
    for item in &loaded {
        lint_single_manifest(item, &mut diagnostics, &mut occurrences)?;
    }

    lint_cross_manifest_drift(&occurrences, &mut diagnostics);

    diagnostics.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.file.cmp(&b.file))
            .then_with(|| a.rule.cmp(&b.rule))
            .then_with(|| a.message.cmp(&b.message))
    });

    Ok(LintReport { manifests_checked: loaded.len(), diagnostics })
}

/// Syncpack-style version alignment across all workspace `woof.toml` files.
///
/// Groups GitHub release dependencies by base URL and `owner/repo`. When a repository is pinned to multiple
/// tags across workspace manifests, picks the highest version tag (with its matching `asset`,
/// `assets`, and `sha256`) and either reports the mismatch (`check_only = true`) or rewrites
/// out-of-date manifests in place while preserving comments (`check_only = false`).
pub fn sync_workspace(project_root: &Path, check_only: bool) -> Result<SyncReport> {
    let mut ignored = Vec::new();
    let loaded = load_all_manifests(project_root, &mut ignored)?;

    let mut by_repo: BTreeMap<(String, String), Vec<DepOccurrence>> = BTreeMap::new();
    for item in &loaded {
        let manifest_path = item.dir.join(MANIFEST_FILENAME);
        for (section, map) in
            [("dependencies", &item.manifest.dependencies), ("dev-dependencies", &item.manifest.dev_dependencies)]
        {
            for (alias, spec) in map {
                let source = spec.source(&manifest_path, alias)?;
                if let Some((base_url, repo)) = github_coordinate(&source) {
                    by_repo.entry((base_url.to_owned(), repo.to_owned())).or_default().push(DepOccurrence {
                        file: item.rel_file.clone(),
                        section,
                        alias: alias.clone(),
                        spec: spec.clone(),
                        source,
                    });
                }
            }
        }
    }

    let mut mismatches = Vec::new();
    let mut edits_by_file: BTreeMap<String, Vec<(&'static str, String, DependencySpec)>> = BTreeMap::new();

    for ((base_url, repo), occs) in by_repo {
        let tags: BTreeSet<&str> = occs.iter().filter_map(|o| github_tag_of(&o.source)).collect();
        if tags.len() <= 1 {
            continue;
        }

        // Choose the highest version tag as the canonical winner.
        let Some(winner) = occs.iter().max_by(|a, b| {
            let ta = github_tag_of(&a.source).unwrap_or_default();
            let tb = github_tag_of(&b.source).unwrap_or_default();
            compare_tags(ta, tb)
        }) else {
            continue;
        };
        let target_tag = github_tag_of(&winner.source).unwrap_or_default().to_owned();

        let mut entries = Vec::new();
        for occ in &occs {
            let current_tag = github_tag_of(&occ.source).unwrap_or_default().to_owned();
            entries.push(MismatchEntry {
                file: occ.file.clone(),
                section: occ.section.to_owned(),
                alias: occ.alias.clone(),
                current_tag: current_tag.clone(),
            });
            if current_tag != target_tag {
                edits_by_file.entry(occ.file.clone()).or_default().push((
                    occ.section,
                    occ.alias.clone(),
                    winner.spec.clone(),
                ));
            }
        }

        mismatches.push(VersionMismatch { repo: github_label(&base_url, &repo), target_tag, entries });
    }

    let mut updated_files = Vec::new();
    if !check_only {
        for (rel_file, edits) in edits_by_file {
            let full_path = project_root.join(&rel_file);
            apply_toml_sync_edits(&full_path, &edits)?;
            updated_files.push(rel_file);
        }
    }

    Ok(SyncReport { mismatches, updated_files })
}

fn load_all_manifests(project_root: &Path, diagnostics: &mut Vec<LintDiagnostic>) -> Result<Vec<LoadedManifest>> {
    let root_path = project_root.join(MANIFEST_FILENAME);
    let root_manifest = Manifest::load(&root_path)?;

    let mut loaded = vec![LoadedManifest {
        dir: project_root.to_path_buf(),
        rel_file: MANIFEST_FILENAME.to_owned(),
        manifest: root_manifest.clone(),
    }];

    if let Some(ws) = &root_manifest.workspace {
        for pattern in &ws.members {
            let full_pattern = project_root.join(pattern);
            let pattern_str = full_pattern.to_string_lossy();
            let mut matched_any = false;
            if let Ok(entries) = glob::glob(&pattern_str) {
                for dir in entries.flatten() {
                    if dir.is_dir() && dir.join(MANIFEST_FILENAME).is_file() {
                        matched_any = true;
                    }
                }
            }
            if !matched_any {
                diagnostics.push(LintDiagnostic {
                    file: MANIFEST_FILENAME.to_owned(),
                    rule: "config/empty-workspace-glob".to_owned(),
                    severity: LintSeverity::Warning,
                    message: format!(
                        "`[workspace].members` pattern '{pattern}' matched no member directories containing `woof.toml`"
                    ),
                    hint: Some("remove the stale glob or add a `woof.toml` in a matching folder".to_owned()),
                });
            }
        }

        for member_dir in root_manifest.workspace_member_dirs(project_root)? {
            let member_manifest_path = member_dir.join(MANIFEST_FILENAME);
            let member_manifest = Manifest::load(&member_manifest_path)?;
            let rel = member_manifest_path
                .strip_prefix(project_root)
                .map_or_else(|_| member_manifest_path.display().to_string(), to_posix_path);
            loaded.push(LoadedManifest { dir: member_dir, rel_file: rel, manifest: member_manifest });
        }
    }

    Ok(loaded)
}

fn lint_single_manifest(
    item: &LoadedManifest,
    diagnostics: &mut Vec<LintDiagnostic>,
    occurrences: &mut Vec<DepOccurrence>,
) -> Result<()> {
    let manifest_path = item.dir.join(MANIFEST_FILENAME);

    if let Some(pkg) = &item.manifest.package {
        if let Some(entry) = &pkg.entry
            && !item.dir.join(entry).is_file()
        {
            diagnostics.push(LintDiagnostic {
                file: item.rel_file.clone(),
                rule: "config/missing-path".to_owned(),
                severity: LintSeverity::Error,
                message: format!("[package].entry '{entry}' does not exist on disk"),
                hint: Some("create the entry file or update `[package].entry`".to_owned()),
            });
        }
        for def in &pkg.definitions {
            if !item.dir.join(def).is_file() {
                diagnostics.push(LintDiagnostic {
                    file: item.rel_file.clone(),
                    rule: "config/missing-path".to_owned(),
                    severity: LintSeverity::Error,
                    message: format!("[package].definitions file '{def}' does not exist on disk"),
                    hint: Some("create the `.d.luau` file or remove it from `definitions`".to_owned()),
                });
            }
        }
    }

    let owner_target = item.manifest.package.as_ref().map(|p| p.target);

    for (section, map) in
        [("dependencies", &item.manifest.dependencies), ("dev-dependencies", &item.manifest.dev_dependencies)]
    {
        for (alias, spec) in map {
            let mut source = spec.source(&manifest_path, alias)?;

            if let DependencySource::Path { path } = &mut source {
                let dir = item.dir.join(path.as_str());
                if !dir.is_dir() {
                    diagnostics.push(LintDiagnostic {
                        file: item.rel_file.clone(),
                        rule: "config/missing-path".to_owned(),
                        severity: LintSeverity::Error,
                        message: format!("[{section}].{alias} path '{path}' does not exist on disk"),
                        hint: None,
                    });
                }
                // Compare the resolved directory, not the path spelling in each manifest.
                // This is the same canonicalization used by the resolver for local package IDs.
                let canonical = fs::canonicalize(&dir).unwrap_or(dir);
                *path = canonical.to_string_lossy().into_owned();
            }

            lint_unpinned_hashes(&item.rel_file, section, alias, &source, diagnostics);

            // Incompatible target pairing warning (`wow` <-> `roblox`).
            if let (Some(parent_target), Some(dep_target)) = (owner_target, spec.target)
                && matches!(
                    (parent_target, dep_target),
                    (TargetRuntime::Wow, TargetRuntime::Roblox) | (TargetRuntime::Roblox, TargetRuntime::Wow)
                )
            {
                diagnostics.push(LintDiagnostic {
                    file: item.rel_file.clone(),
                    rule: "config/target-mismatch".to_owned(),
                    severity: LintSeverity::Warning,
                    message: format!(
                        "package targets `{parent_target}` but [{section}].{alias} targets `{dep_target}`"
                    ),
                    hint: Some("verify that this dependency is compatible with the package runtime".to_owned()),
                });
            }

            occurrences.push(DepOccurrence {
                file: item.rel_file.clone(),
                section,
                alias: alias.clone(),
                spec: spec.clone(),
                source,
            });
        }
    }

    Ok(())
}

fn lint_unpinned_hashes(
    file: &str,
    section: &str,
    alias: &str,
    source: &DependencySource,
    diagnostics: &mut Vec<LintDiagnostic>,
) {
    match source {
        DependencySource::GithubSingleAsset { sha256: None, .. } | DependencySource::Url { sha256: None, .. } => {
            diagnostics.push(LintDiagnostic {
                file: file.to_owned(),
                rule: "security/unpinned-hash".to_owned(),
                severity: LintSeverity::Warning,
                message: format!("[{section}].{alias} omits an explicit `sha256` in `woof.toml`"),
                hint: Some(
                    "pin `sha256 = \"...\"` in `woof.toml` or commit `woof.lock` and install with `--frozen`"
                        .to_owned(),
                ),
            });
        }
        DependencySource::GithubMultiAsset { assets, .. } if assets.values().any(Option::is_none) => {
            diagnostics.push(LintDiagnostic {
                file: file.to_owned(),
                rule: "security/unpinned-hash".to_owned(),
                severity: LintSeverity::Warning,
                message: format!("[{section}].{alias} has one or more assets without an explicit `sha256` digest"),
                hint: Some(
                    "fill in every asset SHA-256 in `assets = { ... }` or enforce `woof.lock` with `--frozen`"
                        .to_owned(),
                ),
            });
        }
        DependencySource::GithubSingleAsset { .. }
        | DependencySource::GithubMultiAsset { .. }
        | DependencySource::Url { .. }
        | DependencySource::Path { .. } => {}
    }
}

fn lint_cross_manifest_drift(occurrences: &[DepOccurrence], diagnostics: &mut Vec<LintDiagnostic>) {
    // 1. Check same GitHub repo pinned to different tags or inconsistent aliases.
    let mut by_repo: BTreeMap<(&str, &str), Vec<&DepOccurrence>> = BTreeMap::new();
    for occ in occurrences {
        if let Some(coordinate) = github_coordinate(&occ.source) {
            by_repo.entry(coordinate).or_default().push(occ);
        }
    }

    for ((base_url, repo), occs) in by_repo {
        let repo = github_label(base_url, repo);
        let tags: BTreeSet<&str> = occs.iter().filter_map(|o| github_tag_of(&o.source)).collect();
        if tags.len() > 1 {
            let detail: Vec<String> = occs
                .iter()
                .map(|o| format!("{} ({}={})", o.file, o.alias, github_tag_of(&o.source).unwrap_or("?")))
                .collect();
            diagnostics.push(LintDiagnostic {
                file: occs[0].file.clone(),
                rule: "drift/version".to_owned(),
                severity: LintSeverity::Error,
                message: format!(
                    "github repository '{repo}' is pinned to multiple tags across workspace: {}",
                    detail.join(", ")
                ),
                hint: Some("run `woof sync` to align workspace members to one version".to_owned()),
            });
        }

        let aliases: BTreeSet<&str> = occs.iter().map(|o| o.alias.as_str()).collect();
        if aliases.len() > 1 {
            let names: Vec<&str> = aliases.into_iter().collect();
            diagnostics.push(LintDiagnostic {
                file: occs[0].file.clone(),
                rule: "drift/alias-inconsistent".to_owned(),
                severity: LintSeverity::Warning,
                message: format!(
                    "github repository '{repo}' is imported under multiple aliases across workspace: {}",
                    names.join(", ")
                ),
                hint: Some("use one consistent alias name across workspace members".to_owned()),
            });
        }
    }

    // 2. Check same alias name mapped to different sources or specs across workspace members.
    let mut by_alias: BTreeMap<&str, Vec<&DepOccurrence>> = BTreeMap::new();
    for occ in occurrences {
        by_alias.entry(occ.alias.as_str()).or_default().push(occ);
    }

    for (alias, occs) in by_alias {
        let mut distinct_coords = BTreeSet::new();
        let mut distinct_specs = BTreeSet::new();
        for occ in &occs {
            distinct_coords.insert(canonical_source_key(&occ.source));
            distinct_specs.insert((
                occ.spec.subpath.clone(),
                occ.spec.sha256.clone(),
                occ.spec.kind,
                occ.spec.target,
                occ.spec.strip_prefix,
            ));
        }

        if distinct_coords.len() > 1 {
            let files: Vec<String> = occs.iter().map(|o| o.file.clone()).collect();
            diagnostics.push(LintDiagnostic {
                file: occs[0].file.clone(),
                rule: "drift/alias-conflict".to_owned(),
                severity: LintSeverity::Error,
                message: format!("alias '{alias}' points to different sources across manifests ({})", files.join(", ")),
                hint: Some("align the dependency source or give distinct packages distinct aliases".to_owned()),
            });
        } else if distinct_specs.len() > 1 {
            let files: Vec<String> = occs.iter().map(|o| o.file.clone()).collect();
            diagnostics.push(LintDiagnostic {
                file: occs[0].file.clone(),
                rule: "drift/spec".to_owned(),
                severity: LintSeverity::Error,
                message: format!(
                    "alias '{alias}' has mismatched options (`subpath`/`sha256`/`kind`/`target`) across manifests ({})",
                    files.join(", ")
                ),
                hint: Some("keep dependency spec options identical across workspace members".to_owned()),
            });
        }
    }
}

const fn github_coordinate(source: &DependencySource) -> Option<(&str, &str)> {
    match source {
        DependencySource::GithubSingleAsset { repo, base_url, .. }
        | DependencySource::GithubMultiAsset { repo, base_url, .. } => Some((base_url.as_str(), repo.as_str())),
        DependencySource::Url { .. } | DependencySource::Path { .. } => None,
    }
}

fn github_label(base_url: &str, repo: &str) -> String {
    if base_url == "https://github.com" { repo.to_owned() } else { format!("{base_url}/{repo}") }
}

const fn github_tag_of(source: &DependencySource) -> Option<&str> {
    match source {
        DependencySource::GithubSingleAsset { tag, .. } | DependencySource::GithubMultiAsset { tag, .. } => {
            Some(tag.as_str())
        }
        DependencySource::Url { .. } | DependencySource::Path { .. } => None,
    }
}

fn canonical_source_key(source: &DependencySource) -> (Option<&str>, String) {
    let base_url = github_coordinate(source).map(|(base_url, _)| base_url);
    let location = match source {
        DependencySource::GithubSingleAsset { repo, tag, asset, .. } => {
            format!("github:{repo}@{tag}:{asset}")
        }
        DependencySource::GithubMultiAsset { repo, tag, assets, .. } => {
            let names: Vec<&str> = assets.keys().map(String::as_str).collect();
            format!("github:{repo}@{tag}:[{}]", names.join(","))
        }
        DependencySource::Url { url, .. } => format!("url:{url}"),
        DependencySource::Path { path } => format!("path:{path}"),
    };
    (base_url, location)
}

/// Prefer semantic version tags to other tags and compare them by precedence.
/// Break ties, or compare two non-version tags, by their raw names.
fn compare_tags(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;

    let version_a = semver::Version::parse(a.strip_prefix('v').unwrap_or(a));
    let version_b = semver::Version::parse(b.strip_prefix('v').unwrap_or(b));
    match (version_a, version_b) {
        (Ok(va), Ok(vb)) => va.cmp_precedence(&vb).then_with(|| a.cmp(b)),
        (Ok(_), Err(_)) => Ordering::Greater,
        (Err(_), Ok(_)) => Ordering::Less,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

fn apply_toml_sync_edits(manifest_path: &Path, edits: &[(&'static str, String, DependencySpec)]) -> Result<()> {
    let raw = fs::read_to_string(manifest_path).map_err(|e| WoofError::io(manifest_path, e))?;
    let mut doc = raw.parse::<DocumentMut>().map_err(|e| WoofError::ManifestInvalid {
        path: manifest_path.to_path_buf(),
        message: format!("failed to parse TOML for sync edit: {e}"),
    })?;

    for (section, alias, winner) in edits {
        let Some(section_table) = doc.get_mut(section).and_then(Item::as_table_like_mut) else {
            continue;
        };
        let Some(entry) = section_table.get_mut(alias).and_then(Item::as_table_like_mut) else {
            continue;
        };

        // A release's metadata is one record: missing fields on the winner must not
        // leave behind values from the previous release.
        for (field, value) in [
            ("tag", winner.tag.as_deref()),
            ("asset", winner.asset.as_deref()),
            ("sha256", winner.sha256.as_deref()),
            ("checksums", winner.checksums.as_deref()),
        ] {
            if let Some(value) = value {
                entry.insert(field, toml_edit::value(value));
            } else {
                entry.remove(field);
            }
        }
        if winner.assets.is_empty() {
            entry.remove("assets");
        } else {
            let mut assets = InlineTable::new();
            for (name, digest) in &winner.assets {
                assets.insert(name, Value::from(digest.as_str()));
            }
            entry.insert("assets", Item::Value(Value::InlineTable(assets)));
        }
    }

    fs::write(manifest_path, doc.to_string()).map_err(|e| WoofError::io(manifest_path, e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_tag_comparison_handles_multi_digit_components() {
        assert_eq!(compare_tags("v0.10.0", "v0.2.0"), std::cmp::Ordering::Greater);
        assert_eq!(compare_tags("v1.0.0", "v0.99.9"), std::cmp::Ordering::Greater);
        assert_eq!(compare_tags("v0.5.0", "v0.5.0"), std::cmp::Ordering::Equal);
    }

    #[test]
    fn release_tags_outrank_prereleases_with_the_same_version() {
        assert!(compare_tags("v1.2.3", "v1.2.3-rc.1").is_gt());
        assert!(compare_tags("v1.2.3-rc.10", "v1.2.3-rc.2").is_gt());
    }

    #[test]
    fn mixed_tag_order_is_transitive() {
        assert!(compare_tags("v2.0.0", "v1.0.0-camera").is_gt());
        assert!(compare_tags("v10.0.0", "v2.0.0").is_gt());
        assert!(compare_tags("v1.0.0-camera", "v15-daily").is_gt());
        assert!(compare_tags("v10.0.0", "v15-daily").is_gt());
        assert!(compare_tags("nightly-b", "nightly-a").is_gt());
    }
}
