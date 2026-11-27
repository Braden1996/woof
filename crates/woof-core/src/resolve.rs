use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::archive::{ExtractLimits, materialize_artifact_to_dir};
use crate::error::{Result, WoofError};
use crate::fetch::{BlobFetchRequest, DEFAULT_MAX_CONCURRENCY, Fetcher};
use crate::hash::{hash_directory_tree, to_posix_path};
use crate::lockfile::{LOCKFILE_FILENAME, LockedArtifact, LockedPackage, LockedSource, Lockfile};
use crate::manifest::{
    DependencySource, DependencySpec, MANIFEST_FILENAME, Manifest, PackageKind, TargetRuntime,
};

/// A fully resolved package ready for lockfile writing and project materialization.
#[derive(Debug, Clone)]
pub struct ResolvedPackage {
    pub locked: LockedPackage,
    /// Directory containing the verified package contents (either inside the global CAS
    /// `trees/sha256/...` or a local filesystem directory for `path` dependencies).
    pub source_tree_dir: PathBuf,
    /// `true` if this package is backed by a local `path` dependency rather than the CAS store.
    pub is_local_path: bool,
}

/// Complete resolution result.
#[derive(Debug, Clone)]
pub struct ResolutionResult {
    pub packages: Vec<ResolvedPackage>,
    pub lockfile: Lockfile,
}

/// Resolution options.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResolveOptions {
    pub frozen: bool,
    pub max_concurrency: Option<usize>,
}

/// Resolve the root manifest, all workspace members, and all transitive dependencies.
pub async fn resolve_project(
    project_root: &Path,
    root_manifest: &Manifest,
    fetcher: &Fetcher,
    options: ResolveOptions,
) -> Result<ResolutionResult> {
    let lock_path = project_root.join(LOCKFILE_FILENAME);
    let existing_lock = if options.frozen || lock_path.is_file() {
        Some(Lockfile::load(&lock_path)?)
    } else {
        None
    };

    let mut ctx = ResolverContext {
        project_root: project_root.to_path_buf(),
        fetcher: fetcher.clone(),
        existing_lock: existing_lock.clone(),
        frozen: options.frozen,
        max_concurrency: options.max_concurrency.unwrap_or(DEFAULT_MAX_CONCURRENCY),
        resolved_by_id: BTreeMap::new(),
        direct_alias_to_id: BTreeMap::new(),
        checksum_cache: BTreeMap::new(),
    };

    // Collect direct dependencies from the root manifest + all workspace members.
    let mut root_edges: Vec<(PathBuf, String, DependencySpec, bool)> = Vec::new();
    for (alias, spec) in &root_manifest.dependencies {
        root_edges.push((
            project_root.to_path_buf(),
            alias.clone(),
            spec.clone(),
            false,
        ));
    }
    for (alias, spec) in &root_manifest.dev_dependencies {
        root_edges.push((
            project_root.to_path_buf(),
            alias.clone(),
            spec.clone(),
            true,
        ));
    }

    let member_dirs = root_manifest.workspace_member_dirs(project_root)?;
    for member_dir in member_dirs {
        let member_manifest_path = member_dir.join(MANIFEST_FILENAME);
        let member_manifest = Manifest::load(&member_manifest_path)?;
        for (alias, spec) in &member_manifest.dependencies {
            root_edges.push((member_dir.clone(), alias.clone(), spec.clone(), false));
        }
        for (alias, spec) in &member_manifest.dev_dependencies {
            root_edges.push((member_dir.clone(), alias.clone(), spec.clone(), true));
        }
    }

    let mut stack = Vec::new();
    for (base_dir, alias, spec, is_dev) in root_edges {
        ctx.resolve_edge(&base_dir, &alias, &spec, true, is_dev, &mut stack)
            .await?;
    }

    let packages: Vec<ResolvedPackage> = ctx.resolved_by_id.into_values().collect();
    let locked_pkgs: Vec<LockedPackage> = packages.iter().map(|p| p.locked.clone()).collect();
    let new_lockfile = Lockfile::new(locked_pkgs);

    if options.frozen
        && let Some(expected_lock) = &existing_lock
        && *expected_lock != new_lockfile
    {
        return Err(WoofError::LockfileDrift(
            "resolved graph differs from woof.lock (re-run `woof lock` or `woof install` without `--frozen`)"
                .to_string(),
        ));
    }

    Ok(ResolutionResult {
        packages,
        lockfile: new_lockfile,
    })
}

struct ResolverContext {
    project_root: PathBuf,
    fetcher: Fetcher,
    existing_lock: Option<Lockfile>,
    frozen: bool,
    max_concurrency: usize,
    resolved_by_id: BTreeMap<String, ResolvedPackage>,
    direct_alias_to_id: BTreeMap<String, String>,
    checksum_cache: BTreeMap<String, BTreeMap<String, String>>,
}

impl ResolverContext {
    #[allow(clippy::too_many_lines)]
    fn resolve_edge<'a>(
        &'a mut self,
        declaring_dir: &'a Path,
        alias: &'a str,
        spec: &'a DependencySpec,
        direct: bool,
        dev: bool,
        stack: &'a mut Vec<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + 'a>> {
        Box::pin(async move {
            let manifest_path = declaring_dir.join(MANIFEST_FILENAME);
            let source = spec.source(&manifest_path, alias)?;
            let pkg_id = compute_package_id(&self.project_root, declaring_dir, &source);

            // Cycle detection
            if let Some(pos) = stack.iter().position(|id| id == &pkg_id) {
                let mut cycle = stack[pos..].to_vec();
                cycle.push(pkg_id);
                return Err(WoofError::DependencyCycle(cycle));
            }

            // Direct alias conflict detection
            if direct {
                if let Some(existing_id) = self.direct_alias_to_id.get(alias) {
                    if existing_id != &pkg_id {
                        return Err(WoofError::DependencyConflict {
                            alias: alias.to_string(),
                            existing: existing_id.clone(),
                            incoming: pkg_id,
                        });
                    }
                } else {
                    self.direct_alias_to_id
                        .insert(alias.to_string(), pkg_id.clone());
                }
            }

            // If already resolved, promote `direct` / `dev` flags as needed and return ID.
            if let Some(existing) = self.resolved_by_id.get_mut(&pkg_id) {
                if direct {
                    existing.locked.direct = true;
                }
                if !dev {
                    existing.locked.dev = false;
                }
                return Ok(pkg_id);
            }

            let prior_locked = self
                .existing_lock
                .as_ref()
                .and_then(|l| l.find_by_id(&pkg_id))
                .cloned();

            if self.frozen && prior_locked.is_none() {
                return Err(WoofError::LockfileDrift(format!(
                    "dependency '{alias}' ({pkg_id}) is not present in woof.lock"
                )));
            }

            // Materialize into CAS tree (or locate local path directory).
            let (locked_source, artifacts, tree_sha256, source_tree_dir, is_local_path) =
                match source {
                    DependencySource::Path { path } => {
                        let resolved_dir = declaring_dir.join(&path);
                        if !resolved_dir.is_dir() {
                            return Err(WoofError::ManifestInvalid {
                                path: manifest_path,
                                message: format!(
                                    "path dependency '{alias}' directory '{}' does not exist",
                                    resolved_dir.display()
                                ),
                            });
                        }
                        let canonical_dir = fs::canonicalize(&resolved_dir).unwrap_or(resolved_dir);
                        let tree_sha256 = hash_directory_tree(&canonical_dir)?;
                        let rel_from_root = relativize_for_lock(&self.project_root, &canonical_dir);
                        (
                            LockedSource::Path {
                                path: rel_from_root,
                            },
                            Vec::new(),
                            tree_sha256,
                            canonical_dir,
                            true,
                        )
                    }

                    DependencySource::GithubSingleAsset {
                        repo,
                        tag,
                        asset,
                        sha256,
                        checksums,
                        base_url,
                    } => {
                        let asset_url =
                            format!("{base_url}/{repo}/releases/download/{tag}/{asset}");
                        let checksums_url =
                            format!("{base_url}/{repo}/releases/download/{tag}/{checksums}");

                        let expected = self
                            .determine_expected_hash(
                                &asset,
                                sha256.as_deref(),
                                prior_locked.as_ref(),
                                Some(&checksums_url),
                            )
                            .await?;

                        let locked_src = LockedSource::Github {
                            repo,
                            tag,
                            asset: Some(asset.clone()),
                            assets: Vec::new(),
                            strip_prefix: spec.strip_prefix,
                        };

                        let (artifacts, tree_sha256, tree_dir) = self
                            .fetch_and_extract_to_cas(
                                vec![BlobFetchRequest {
                                    filename: asset,
                                    url: asset_url,
                                    expected_sha256: expected,
                                }],
                                prior_locked.as_ref(),
                                spec.strip_prefix,
                            )
                            .await?;

                        (locked_src, artifacts, tree_sha256, tree_dir, false)
                    }

                    DependencySource::GithubMultiAsset {
                        repo,
                        tag,
                        assets,
                        checksums,
                        base_url,
                    } => {
                        let checksums_url =
                            format!("{base_url}/{repo}/releases/download/{tag}/{checksums}");

                        let mut requests = Vec::with_capacity(assets.len());
                        let mut asset_names = Vec::with_capacity(assets.len());
                        for (filename, explicit_hash) in assets {
                            let url =
                                format!("{base_url}/{repo}/releases/download/{tag}/{filename}");
                            let expected = self
                                .determine_expected_hash(
                                    &filename,
                                    explicit_hash.as_deref(),
                                    prior_locked.as_ref(),
                                    Some(&checksums_url),
                                )
                                .await?;
                            asset_names.push(filename.clone());
                            requests.push(BlobFetchRequest {
                                filename,
                                url,
                                expected_sha256: expected,
                            });
                        }

                        let locked_src = LockedSource::Github {
                            repo,
                            tag,
                            asset: None,
                            assets: asset_names,
                            strip_prefix: spec.strip_prefix,
                        };

                        let (artifacts, tree_sha256, tree_dir) = self
                            .fetch_and_extract_to_cas(
                                requests,
                                prior_locked.as_ref(),
                                spec.strip_prefix,
                            )
                            .await?;

                        (locked_src, artifacts, tree_sha256, tree_dir, false)
                    }

                    DependencySource::Url {
                        url,
                        sha256,
                        checksums,
                    } => {
                        let filename = filename_from_url(&url);
                        let expected = self
                            .determine_expected_hash(
                                &filename,
                                sha256.as_deref(),
                                prior_locked.as_ref(),
                                checksums.as_deref(),
                            )
                            .await?;

                        let locked_src = LockedSource::Url {
                            url: url.clone(),
                            strip_prefix: spec.strip_prefix,
                        };

                        let (artifacts, tree_sha256, tree_dir) = self
                            .fetch_and_extract_to_cas(
                                vec![BlobFetchRequest {
                                    filename,
                                    url,
                                    expected_sha256: expected,
                                }],
                                prior_locked.as_ref(),
                                spec.strip_prefix,
                            )
                            .await?;

                        (locked_src, artifacts, tree_sha256, tree_dir, false)
                    }
                };

            // Inspect package's own `woof.toml` if present to discover metadata and transitive deps.
            let nested_manifest_path = source_tree_dir.join(MANIFEST_FILENAME);
            let nested_manifest = if nested_manifest_path.is_file() {
                Some(Manifest::load(&nested_manifest_path)?)
            } else {
                None
            };

            let nested_pkg = nested_manifest.as_ref().and_then(|m| m.package.as_ref());

            let kind = spec.kind.or_else(|| nested_pkg.map(|p| p.kind)).unwrap_or(
                if spec.definitions.is_empty() {
                    PackageKind::Library
                } else {
                    PackageKind::Types
                },
            );

            let target = spec
                .target
                .or_else(|| nested_pkg.map(|p| p.target))
                .unwrap_or(TargetRuntime::Luau);

            let entry = spec
                .entry
                .clone()
                .or_else(|| nested_pkg.and_then(|p| p.entry.clone()));

            let mut definitions_set = BTreeSet::new();
            if let Some(p) = nested_pkg {
                for d in &p.definitions {
                    definitions_set.insert(d.clone());
                }
            }
            for d in &spec.definitions {
                definitions_set.insert(d.clone());
            }
            // Auto-discover top-level `.d.luau` files for type-only packages if none were explicitly listed.
            if kind == PackageKind::Types && definitions_set.is_empty() {
                for d in discover_top_level_d_luau(&source_tree_dir) {
                    definitions_set.insert(d);
                }
            }
            let definitions: Vec<String> = definitions_set.into_iter().collect();

            // Recursively resolve transitive dependencies declared in the package's `woof.toml`.
            stack.push(pkg_id.clone());
            let mut dep_ids = Vec::new();
            if let Some(nested) = &nested_manifest {
                for (child_alias, child_spec) in &nested.dependencies {
                    let child_id = self
                        .resolve_edge(&source_tree_dir, child_alias, child_spec, false, dev, stack)
                        .await?;
                    dep_ids.push(child_id);
                }
            }
            stack.pop();
            dep_ids.sort();
            dep_ids.dedup();

            let locked = LockedPackage {
                id: pkg_id.clone(),
                alias: alias.to_string(),
                kind,
                target,
                direct,
                dev,
                source: locked_source,
                artifacts,
                tree_sha256,
                subpath: spec.subpath.clone(),
                entry,
                definitions,
                dependencies: dep_ids,
            };

            self.resolved_by_id.insert(
                pkg_id.clone(),
                ResolvedPackage {
                    locked,
                    source_tree_dir,
                    is_local_path,
                },
            );

            Ok(pkg_id)
        })
    }

    async fn determine_expected_hash(
        &mut self,
        filename: &str,
        explicit_sha256: Option<&str>,
        prior_locked: Option<&LockedPackage>,
        checksums_url: Option<&str>,
    ) -> Result<Option<String>> {
        let locked_hash = prior_locked.and_then(|lp| {
            lp.artifacts
                .iter()
                .find(|a| a.filename == filename)
                .map(|a| a.sha256.clone())
        });

        // If explicit hash is specified AND we are frozen, it must match the lockfile.
        if let Some(explicit) = explicit_sha256 {
            if self.frozen
                && let Some(locked) = &locked_hash
                && locked != explicit
            {
                return Err(WoofError::LockfileDrift(format!(
                    "manifest sha256 for '{filename}' ({explicit}) differs from woof.lock ({locked})"
                )));
            }
            return Ok(Some(explicit.to_string()));
        }

        // If lockfile already pins this artifact, trust & enforce the locked digest!
        if let Some(locked) = locked_hash {
            return Ok(Some(locked));
        }

        if self.frozen {
            return Err(WoofError::LockfileDrift(format!(
                "missing locked SHA-256 digest for '{filename}' in woof.lock"
            )));
        }

        // Non-frozen, no explicit sha256: resolve via release SHA256SUMS if available.
        if let Some(sums_url) = checksums_url {
            if !self.checksum_cache.contains_key(sums_url) {
                let map = self.fetcher.fetch_sha256sums(sums_url).await?;
                self.checksum_cache.insert(sums_url.to_string(), map);
            }
            let digest = self
                .checksum_cache
                .get(sums_url)
                .and_then(|m| m.get(filename))
                .cloned()
                .ok_or_else(|| WoofError::ChecksumNotFound {
                    filename: filename.to_string(),
                    checksums_source: sums_url.to_string(),
                })?;
            return Ok(Some(digest));
        }

        Ok(None)
    }

    async fn fetch_and_extract_to_cas(
        &self,
        requests: Vec<BlobFetchRequest>,
        prior_locked: Option<&LockedPackage>,
        strip_prefix: bool,
    ) -> Result<(Vec<LockedArtifact>, String, PathBuf)> {
        // Fast path: if all requested blobs have expected hashes matching `prior_locked` AND
        // the verified CAS tree is already present, skip downloading/re-extracting completely!
        if let Some(locked) = prior_locked {
            let all_match_locked = requests.len() == locked.artifacts.len()
                && requests.iter().all(|req| {
                    req.expected_sha256.as_deref().is_some_and(|exp| {
                        locked
                            .artifacts
                            .iter()
                            .any(|a| a.filename == req.filename && a.sha256 == exp)
                    })
                });
            if all_match_locked
                && let Some(verified_tree) = self
                    .fetcher
                    .store()
                    .get_verified_tree(&locked.tree_sha256)?
            {
                return Ok((
                    locked.artifacts.clone(),
                    locked.tree_sha256.clone(),
                    verified_tree,
                ));
            }
        }

        // Fetch all blobs in parallel (each verified via streaming SHA-256 and cached in CAS).
        let fetched = self
            .fetcher
            .fetch_blobs_parallel(requests, self.max_concurrency)
            .await?;

        let artifacts: Vec<LockedArtifact> = fetched
            .iter()
            .map(|b| LockedArtifact {
                filename: b.filename.clone(),
                url: b.url.clone(),
                sha256: b.sha256.clone(),
            })
            .collect();

        // Extract all artifacts into a clean temporary staging directory, then commit atomically to CAS.
        let staging = self.fetcher.store().create_staging_dir()?;
        let limits = ExtractLimits::default();
        for blob in &fetched {
            materialize_artifact_to_dir(
                &blob.path,
                &blob.filename,
                staging.path(),
                &limits,
                strip_prefix,
            )?;
        }

        let (tree_sha256, tree_dir) = self.fetcher.store().commit_tree_from_staging(staging)?;

        if self.frozen
            && let Some(locked) = prior_locked
            && locked.tree_sha256 != tree_sha256
        {
            return Err(WoofError::HashMismatch {
                resource: locked.id.clone(),
                expected: locked.tree_sha256.clone(),
                actual: tree_sha256,
            });
        }

        Ok((artifacts, tree_sha256, tree_dir))
    }
}

fn compute_package_id(
    project_root: &Path,
    declaring_dir: &Path,
    source: &DependencySource,
) -> String {
    match source {
        DependencySource::GithubSingleAsset {
            repo, tag, asset, ..
        } => format!("github:{repo}@{tag}:{asset}"),
        DependencySource::GithubMultiAsset {
            repo, tag, assets, ..
        } => {
            let names: Vec<&str> = assets.keys().map(String::as_str).collect();
            format!("github:{repo}@{tag}:[{}]", names.join(","))
        }
        DependencySource::Url { url, .. } => format!("url:{url}"),
        DependencySource::Path { path } => {
            let abs = declaring_dir.join(path);
            let canonical = fs::canonicalize(&abs).unwrap_or(abs);
            let rel = relativize_for_lock(project_root, &canonical);
            format!("path:{rel}")
        }
    }
}

fn relativize_for_lock(project_root: &Path, target: &Path) -> String {
    let canonical_root =
        fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    if let Ok(stripped) = target.strip_prefix(&canonical_root) {
        let p = to_posix_path(stripped);
        if p.is_empty() { ".".to_string() } else { p }
    } else {
        target.to_string_lossy().replace('\\', "/")
    }
}

fn filename_from_url(url: &str) -> String {
    let no_query = url.split('?').next().unwrap_or(url);
    let no_frag = no_query.split('#').next().unwrap_or(no_query);
    no_frag
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("artifact")
        .to_string()
}

fn discover_top_level_d_luau(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.path().is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".d.luau") {
                    found.push(name);
                }
            }
        }
    }
    found.sort();
    found
}
