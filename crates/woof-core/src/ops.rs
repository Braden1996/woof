use std::fs;
use std::path::{Path, PathBuf};

use crate::emit::{
    WoofGraph, build_graph, prune_luaurc_managed_aliases, read_existing_graph, sync_luaurc,
    write_graph,
};
use crate::error::{Result, WoofError};
use crate::fetch::Fetcher;
use crate::hash::hash_directory_tree;
use crate::link::{LinkMode, PACKAGES_DIR_NAME, materialize_project, safe_remove_dir_all};
use crate::lint::{LintReport, SyncReport, lint_workspace, sync_workspace};
use crate::lockfile::{LOCKFILE_FILENAME, Lockfile};
use crate::manifest::{MANIFEST_FILENAME, Manifest, PackageKind, TargetRuntime};
use crate::resolve::{ResolveOptions, resolve_project};
use crate::store::{PruneReport, Store};

/// Options for [`init`].
#[derive(Debug, Clone)]
pub struct InitOptions {
    pub name: Option<String>,
    pub kind: PackageKind,
    pub target: TargetRuntime,
    pub workspace: bool,
    pub force: bool,
}

/// Options for [`lock`].
#[derive(Debug, Clone, Copy, Default)]
pub struct LockOptions {
    pub offline: bool,
}

/// Options for [`install`].
#[derive(Debug, Clone, Copy, Default)]
pub struct InstallOptions {
    pub frozen: bool,
    pub offline: bool,
    pub dry_run: bool,
    pub link_mode: LinkMode,
}

/// Report returned by [`lock`].
#[derive(Debug, Clone)]
pub struct LockReport {
    pub lockfile_path: PathBuf,
    pub package_count: usize,
}

/// Report returned by [`install`].
#[derive(Debug, Clone)]
pub struct InstallReport {
    pub package_count: usize,
    pub direct_count: usize,
    pub definition_count: usize,
    pub dry_run: bool,
    pub graph: WoofGraph,
    pub luaurc_updated: Option<PathBuf>,
}

/// Report returned by [`check`].
#[derive(Debug, Clone)]
pub struct CheckReport {
    pub verified_packages: usize,
}

/// Report returned by [`clean`].
#[derive(Debug, Clone)]
pub struct CleanReport {
    pub removed_packages_dir: bool,
    pub pruned_aliases: usize,
}

/// Initialize a new `woof.toml` manifest in `dir`.
pub fn init(dir: &Path, options: &InitOptions) -> Result<PathBuf> {
    fs::create_dir_all(dir).map_err(|e| WoofError::io(dir, e))?;
    let manifest_path = dir.join(MANIFEST_FILENAME);
    if manifest_path.exists() && !options.force {
        return Err(WoofError::InvalidOperation(format!(
            "'{}' already exists (pass `--force` to overwrite)",
            manifest_path.display()
        )));
    }

    let name = options.name.clone().unwrap_or_else(|| {
        dir.file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("woof-project")
            .to_string()
    });

    let rendered = Manifest::render_starter(&name, options.kind, options.target, options.workspace);
    fs::write(&manifest_path, rendered).map_err(|e| WoofError::io(&manifest_path, e))?;
    Ok(manifest_path)
}

/// Resolve dependencies and write `woof.lock` without modifying `luau_packages/`.
pub async fn lock(project_root: &Path, store: &Store, options: LockOptions) -> Result<LockReport> {
    let manifest = Manifest::load(&project_root.join(MANIFEST_FILENAME))?;
    let fetcher = Fetcher::new(store.clone(), options.offline)?;

    let resolution = resolve_project(
        project_root,
        &manifest,
        &fetcher,
        ResolveOptions { frozen: false, max_concurrency: None },
    )
    .await?;

    let lock_path = project_root.join(LOCKFILE_FILENAME);
    resolution.lockfile.write(&lock_path)?;

    let (blobs, trees) = collect_store_refs(&resolution.lockfile);
    store.register_project_ref(project_root, &blobs, &trees)?;

    Ok(LockReport { lockfile_path: lock_path, package_count: resolution.lockfile.packages.len() })
}

/// Resolve, verify, fetch into the global CAS store, materialize `luau_packages/`,
/// emit `.woof-graph.json`, and synchronize `.luaurc`.
pub async fn install(
    project_root: &Path,
    store: &Store,
    options: InstallOptions,
) -> Result<InstallReport> {
    let manifest = Manifest::load(&project_root.join(MANIFEST_FILENAME))?;
    let fetcher = Fetcher::new(store.clone(), options.offline)?;

    let resolution = resolve_project(
        project_root,
        &manifest,
        &fetcher,
        ResolveOptions { frozen: options.frozen, max_concurrency: None },
    )
    .await?;

    if options.dry_run {
        let preview_materialized: Vec<crate::link::MaterializedPackage> = resolution
            .packages
            .iter()
            .map(|pkg| {
                let package_rel_dir = format!("{PACKAGES_DIR_NAME}/{}", pkg.locked.alias);
                let alias_rel_target = match &pkg.locked.subpath {
                    Some(sub) if !sub.trim().is_empty() => format!("{package_rel_dir}/{sub}"),
                    _ => package_rel_dir.clone(),
                };
                crate::link::MaterializedPackage {
                    resolved: pkg.clone(),
                    package_rel_dir,
                    alias_rel_target,
                }
            })
            .collect();
        let graph = build_graph(&manifest, &preview_materialized);
        return Ok(InstallReport {
            package_count: resolution.packages.len(),
            direct_count: resolution.packages.iter().filter(|p| p.locked.direct).count(),
            definition_count: graph.definitions.len(),
            dry_run: true,
            graph,
            luaurc_updated: None,
        });
    }

    // Preserve previously managed aliases before replacing `luau_packages/`.
    let previously_managed =
        read_existing_graph(project_root).map(|g| g.managed_aliases).unwrap_or_default();

    // Write lockfile unless `--frozen`.
    if !options.frozen {
        let lock_path = project_root.join(LOCKFILE_FILENAME);
        resolution.lockfile.write(&lock_path)?;
    }

    // Materialize `luau_packages/` from verified CAS trees and local paths.
    let materialized = materialize_project(project_root, &resolution.packages, options.link_mode)?;

    // Emit `.woof-graph.json` and update `.luaurc` non-destructively.
    let graph = build_graph(&manifest, &materialized);
    write_graph(project_root, &graph)?;
    let luaurc_updated =
        sync_luaurc(project_root, &manifest.luaurc, &graph.aliases, &previously_managed)?;

    // Register live CAS references for `woof store prune`.
    let (blobs, trees) = collect_store_refs(&resolution.lockfile);
    store.register_project_ref(project_root, &blobs, &trees)?;

    Ok(InstallReport {
        package_count: resolution.packages.len(),
        direct_count: resolution.packages.iter().filter(|p| p.locked.direct).count(),
        definition_count: graph.definitions.len(),
        dry_run: false,
        graph,
        luaurc_updated,
    })
}

/// Verify `woof.lock` matches `woof.toml`, and cryptographically verify materialized trees
/// inside `luau_packages/`.
pub async fn check(project_root: &Path, store: &Store) -> Result<CheckReport> {
    let manifest = Manifest::load(&project_root.join(MANIFEST_FILENAME))?;
    let lockfile = Lockfile::load(&project_root.join(LOCKFILE_FILENAME))?;

    // Validate lockfile matches manifest offline & frozen.
    let fetcher = Fetcher::new(store.clone(), true)?;
    let _resolution = resolve_project(
        project_root,
        &manifest,
        &fetcher,
        ResolveOptions { frozen: true, max_concurrency: None },
    )
    .await?;

    let mut errors = Vec::new();
    let Some(graph) = read_existing_graph(project_root) else {
        return Err(WoofError::IntegrityCheckFailed(vec![format!(
            "missing '{PACKAGES_DIR_NAME}/.woof-graph.json' (run `woof install`)"
        )]));
    };

    for locked in &lockfile.packages {
        // Also verify any cached CAS blobs for this package are untampered.
        for artifact in &locked.artifacts {
            let _ = store.get_verified_blob(&artifact.sha256)?;
        }

        let Some(gp) = graph.packages.iter().find(|p| p.id == locked.id) else {
            errors.push(format!("package '{}' missing from .woof-graph.json", locked.id));
            continue;
        };

        let installed_dir = project_root.join(&gp.package_dir);
        if !installed_dir.is_dir() {
            errors.push(format!(
                "materialized directory '{}' for '{}' is missing",
                installed_dir.display(),
                locked.id
            ));
            continue;
        }

        // Canonicalize the link target so we hash the actual files through junctions/symlinks safely.
        let actual_root = fs::canonicalize(&installed_dir).unwrap_or(installed_dir);
        match hash_directory_tree(&actual_root) {
            Ok(actual_tree_sha) => {
                if actual_tree_sha != locked.tree_sha256 {
                    errors.push(format!(
                        "tree hash mismatch for '{}': expected {}, got {}",
                        locked.id, locked.tree_sha256, actual_tree_sha
                    ));
                }
            }
            Err(e) => {
                errors.push(format!("failed to hash '{}': {e}", locked.id));
            }
        }
    }

    if !errors.is_empty() {
        return Err(WoofError::IntegrityCheckFailed(errors));
    }

    Ok(CheckReport { verified_packages: lockfile.packages.len() })
}

/// Safely remove `luau_packages/` (junction-safe) and prune `woof`-managed aliases from `.luaurc`.
pub fn clean(project_root: &Path, store: &Store) -> Result<CleanReport> {
    let manifest_path = project_root.join(MANIFEST_FILENAME);
    let luaurc_cfg = if manifest_path.is_file() {
        Manifest::load(&manifest_path)?.luaurc
    } else {
        crate::manifest::LuaurcConfig::default()
    };

    let managed_aliases =
        read_existing_graph(project_root).map(|g| g.managed_aliases).unwrap_or_default();
    let pruned_aliases = managed_aliases.len();

    prune_luaurc_managed_aliases(project_root, &luaurc_cfg, &managed_aliases)?;

    let packages_dir = project_root.join(PACKAGES_DIR_NAME);
    let removed_packages_dir = if fs::symlink_metadata(&packages_dir).is_ok() {
        safe_remove_dir_all(&packages_dir)?;
        true
    } else {
        false
    };

    store.unregister_project_ref(project_root)?;

    Ok(CleanReport { removed_packages_dir, pruned_aliases })
}

/// Garbage-collect unreferenced blobs and trees in the global CAS store.
pub fn store_prune(store: &Store) -> Result<PruneReport> {
    store.prune()
}

/// Audit workspace manifests for version drift, config errors, and unpinned hashes.
pub fn lint(project_root: &Path) -> Result<LintReport> {
    lint_workspace(project_root)
}

/// Check or fix version mismatches across workspace member `woof.toml` files.
pub fn sync(project_root: &Path, check_only: bool) -> Result<SyncReport> {
    sync_workspace(project_root, check_only)
}

/// Wipe project `luau_packages/` + managed `.luaurc` aliases, and optionally nuke the entire
/// global CAS store.
pub fn nuke(project_root: &Path, store: &Store, include_store: bool) -> Result<()> {
    let _ = clean(project_root, store)?;
    if include_store {
        store.nuke()?;
    }
    Ok(())
}

fn collect_store_refs(lockfile: &Lockfile) -> (Vec<String>, Vec<String>) {
    let mut blobs = Vec::new();
    let mut trees = Vec::new();
    for pkg in &lockfile.packages {
        if !pkg.artifacts.is_empty() {
            trees.push(pkg.tree_sha256.clone());
            for artifact in &pkg.artifacts {
                blobs.push(artifact.sha256.clone());
            }
        }
    }
    blobs.sort();
    blobs.dedup();
    trees.sort();
    trees.dedup();
    (blobs, trees)
}
