use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::emit::{
    PreparedLuaurc, WoofGraph, build_graph, check_luaurc_aliases, prepare_luaurc, prune_luaurc_managed_aliases,
    read_existing_graph,
};
use crate::error::{Result, WoofError};
use crate::fetch::Fetcher;
use crate::hash::hash_directory_tree;
use crate::link::{LinkMode, PACKAGES_DIR_NAME, materialize_project, safe_remove_dir_all};
use crate::lint::{LintReport, SyncReport, lint_workspace, sync_workspace};
use crate::lockfile::{INSTALLED_LOCK_FILENAME, LOCKFILE_FILENAME, LockedPackage, Lockfile};
use crate::manifest::{MANIFEST_FILENAME, Manifest, PackageKind, TargetRuntime};
use crate::resolve::{ResolveOptions, resolve_project, resolve_project_with_lock_text};
use crate::store::{PruneReport, Store};

mod installed_layout;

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
        dir.file_name().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("woof-project").to_owned()
    });

    let rendered = Manifest::render_starter(&name, options.kind, options.target, options.workspace);
    fs::write(&manifest_path, rendered).map_err(|e| WoofError::io(&manifest_path, e))?;
    Ok(manifest_path)
}

/// Resolve dependencies and write `woof.lock` without modifying `luau_packages/`.
pub async fn lock(project_root: &Path, store: &Store, options: LockOptions) -> Result<LockReport> {
    let _operation = store.lock_operation_async().await?;
    let manifest = Manifest::load(&project_root.join(MANIFEST_FILENAME))?;
    let lock_path = project_root.join(LOCKFILE_FILENAME);
    Lockfile::validate_project_path_kind(&lock_path)?;
    // A lock-only update leaves the previous installation in place. Its
    // receipt may identify CAS trees still backing installed local path links.
    let receipt_path = Lockfile::installed_lock_path(project_root);
    let installed_lock = match fs::symlink_metadata(&receipt_path) {
        Ok(_) => Some(Lockfile::load(&receipt_path)?),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(WoofError::io(&receipt_path, err)),
    };
    let fetcher = Fetcher::new(store.clone(), options.offline)?;

    let resolution =
        resolve_project(project_root, &manifest, &fetcher, ResolveOptions { frozen: false, max_concurrency: None })
            .await?;

    resolution.lockfile.write(&lock_path)?;

    let (blobs, trees) = collect_store_refs(&resolution.lockfile, installed_lock.as_ref());
    store.register_project_ref(project_root, &blobs, &trees)?;

    Ok(LockReport { lockfile_path: lock_path, package_count: resolution.lockfile.packages.len() })
}

/// Resolve, verify, fetch into the global CAS store, materialize `luau_packages/`,
/// stamp `luau_packages/.woof.lock`, and synchronize `.luaurc`.
pub async fn install(project_root: &Path, store: &Store, options: InstallOptions) -> Result<InstallReport> {
    let _operation = store.lock_operation_async().await?;
    let manifest = Manifest::load(&project_root.join(MANIFEST_FILENAME))?;
    // Frozen installs only read the project lock. An unusable destination should stop
    // a non-frozen install before it materializes the replacement package tree.
    if !options.frozen {
        Lockfile::validate_project_path_kind(&project_root.join(LOCKFILE_FILENAME))?;
    }
    let fetcher = Fetcher::new(store.clone(), options.offline)?;

    let (resolution, frozen_lock_text) = resolve_project_with_lock_text(
        project_root,
        &manifest,
        &fetcher,
        ResolveOptions { frozen: options.frozen, max_concurrency: None },
    )
    .await?;

    for package in &resolution.packages {
        validate_package_paths(&package.locked, &package.source_tree_dir)?;
    }

    if options.dry_run {
        let preview_materialized: Vec<crate::link::MaterializedPackage> = resolution
            .packages
            .iter()
            .map(|pkg| crate::link::MaterializedPackage {
                resolved: pkg.clone(),
                package_rel_dir: pkg.locked.effective_package_dir(),
                alias_rel_target: pkg.locked.effective_alias_target(),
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
    let previously_managed = read_previously_managed_aliases(project_root);
    // Reject invalid alias configuration before replacing any installed project files.
    let luaurc =
        prepare_luaurc(project_root, &manifest.luaurc, &resolution.lockfile.managed_aliases(), &previously_managed)?;
    if let Some(prepared) = &luaurc {
        prepared.validate_write_access()?;
    }

    // Materialize `luau_packages/` from verified CAS trees and local paths.
    let materialized = materialize_project(project_root, &resolution.packages, options.link_mode)?;
    for package in &materialized {
        if package.resolved.is_local_path && !package.resolved.locked.direct && options.link_mode != LinkMode::Copy {
            // Transitive local links use the already validated source directory directly.
            continue;
        }
        validate_package_paths(&package.resolved.locked, &project_root.join(&package.package_rel_dir))?;
    }

    // Stamp the receipt with the exact lockfile text we validated or just generated.
    if let Some(text) = frozen_lock_text {
        Lockfile::write_installed_text(project_root, &text)?;
    } else {
        let lock_path = project_root.join(LOCKFILE_FILENAME);
        resolution.lockfile.write(&lock_path)?;
        resolution.lockfile.write_installed(project_root)?;
    }

    let graph = build_graph(&manifest, &materialized);
    let luaurc_updated = luaurc.map(PreparedLuaurc::write).transpose()?;

    // Register live CAS references for `woof store prune`.
    let (blobs, trees) = collect_store_refs(&resolution.lockfile, None);
    store.register_project_ref(project_root, &blobs, &trees)?;

    Ok(InstallReport {
        package_count: resolution.packages.len(),
        direct_count: resolution.packages.iter().filter(|p| p.locked.direct).count(),
        definition_count: resolution.lockfile.definitions().len(),
        dry_run: false,
        graph,
        luaurc_updated,
    })
}

/// Verify `woof.lock` matches `woof.toml`, verify `luau_packages/.woof.lock` matches `woof.lock`,
/// and verify materialized trees and Woof-managed root and nested aliases.
pub async fn check(project_root: &Path, store: &Store) -> Result<CheckReport> {
    let _operation = store.lock_operation_async().await?;
    let manifest = Manifest::load(&project_root.join(MANIFEST_FILENAME))?;
    let lock_path = project_root.join(LOCKFILE_FILENAME);
    let lockfile = Lockfile::load(&lock_path)?;

    // Validate lockfile matches manifest offline & frozen.
    let fetcher = Fetcher::new(store.clone(), true)?;
    let _resolution =
        resolve_project(project_root, &manifest, &fetcher, ResolveOptions { frozen: true, max_concurrency: None })
            .await?;

    let installed_lock_path = Lockfile::installed_lock_path(project_root);
    let installed_bytes = fs::read(&installed_lock_path).map_err(|_missing| {
        WoofError::IntegrityCheckFailed(vec![format!(
            "missing '{PACKAGES_DIR_NAME}/{INSTALLED_LOCK_FILENAME}' (run `woof install`)"
        )])
    })?;
    let expected_bytes = fs::read(&lock_path).map_err(|e| WoofError::io(&lock_path, e))?;
    if installed_bytes != expected_bytes {
        return Err(WoofError::IntegrityCheckFailed(vec![format!(
            "'{PACKAGES_DIR_NAME}/{INSTALLED_LOCK_FILENAME}' does not match '{LOCKFILE_FILENAME}' (run `woof install --frozen`)"
        )]));
    }

    let mut errors = Vec::new();
    for locked in &lockfile.packages {
        // Also verify any cached CAS blobs for this package are untampered.
        for artifact in &locked.artifacts {
            let _ = store.get_verified_blob(&artifact.sha256)?;
        }

        let installed_dir = project_root.join(locked.effective_package_dir());
        if !installed_dir.is_dir() {
            errors.push(format!("materialized directory '{}' for '{}' is missing", installed_dir.display(), locked.id));
            continue;
        }

        // Canonicalize the link target so we hash the actual files through junctions/symlinks safely.
        let actual_root = fs::canonicalize(&installed_dir).unwrap_or(installed_dir);
        if let Err(err) = validate_package_paths(locked, &actual_root) {
            errors.push(err.to_string());
        }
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

    check_luaurc_aliases(project_root, &manifest.luaurc, &lockfile, &mut errors);
    installed_layout::check_nested_layout(project_root, &lockfile, &mut errors);

    if !errors.is_empty() {
        return Err(WoofError::IntegrityCheckFailed(errors));
    }

    Ok(CheckReport { verified_packages: lockfile.packages.len() })
}

fn validate_package_paths(package: &LockedPackage, root: &Path) -> Result<()> {
    let paths = package
        .subpath
        .iter()
        .map(|path| ("subpath", path))
        .chain(package.entry.iter().map(|path| ("entry", path)))
        .chain(package.definitions.iter().map(|path| ("definitions", path)));
    let mut paths = paths.peekable();
    if paths.peek().is_none() {
        return Ok(());
    }

    let root = fs::canonicalize(root).map_err(|err| WoofError::io(root, err))?;
    for (field, path) in paths {
        let is_expected_type: fn(&Path) -> bool = if field == "subpath" { Path::is_dir } else { Path::is_file };
        let exists_inside_root = |candidate: &Path| {
            fs::canonicalize(candidate).is_ok_and(|target| target.starts_with(&root) && is_expected_type(&target))
        };
        if exists_inside_root(&root.join(path)) {
            continue;
        }

        let expected_type = if field == "subpath" { "directory" } else { "file" };
        let mut message = format!(
            "dependency '{}' `{field}` path '{path}' must refer to an existing {expected_type} inside the package tree",
            package.alias
        );
        if package.source.strip_prefix() == Some(false)
            && let Some(wrapper) = single_top_level_dir(&root)
            && exists_inside_root(&wrapper.join(path))
        {
            let wrapper = wrapper.file_name().unwrap_or_default().to_string_lossy();
            let _ = write!(message, " (found '{wrapper}/{path}', did you mean `strip_prefix = true`?)");
        }
        return Err(WoofError::InvalidOperation(message));
    }
    Ok(())
}

fn single_top_level_dir(root: &Path) -> Option<PathBuf> {
    let mut entries = fs::read_dir(root).ok()?;
    let first = entries.next()?.ok()?;
    (entries.next().is_none() && first.file_type().ok()?.is_dir()).then(|| first.path())
}

/// Safely remove `luau_packages/` (junction-safe) and prune `woof`-managed aliases from `.luaurc`.
pub fn clean(project_root: &Path, store: &Store) -> Result<CleanReport> {
    let _operation = store.lock_operation()?;
    clean_locked(project_root, store)
}

fn clean_locked(project_root: &Path, store: &Store) -> Result<CleanReport> {
    let manifest_path = project_root.join(MANIFEST_FILENAME);
    let luaurc_cfg = if manifest_path.is_file() {
        Manifest::load(&manifest_path)?.luaurc
    } else {
        crate::manifest::LuaurcConfig::default()
    };

    let managed_aliases = read_previously_managed_aliases(project_root);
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

fn read_previously_managed_aliases(project_root: &Path) -> Vec<String> {
    if let Some(installed) = Lockfile::read_installed(project_root) {
        return installed.managed_aliases().into_keys().collect();
    }
    // Backward-compatible migration fallback for pre-v0.2.0 `.woof-graph.json` installs.
    read_existing_graph(project_root).map(|g| g.managed_aliases).unwrap_or_default()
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
    let operation = store.lock_operation()?;
    if include_store {
        operation.validate_nuke_target()?;
    }
    let _ = clean_locked(project_root, store)?;
    if include_store {
        operation.nuke_contents()?;
    }
    Ok(())
}

fn collect_store_refs(lockfile: &Lockfile, installed: Option<&Lockfile>) -> (Vec<String>, Vec<String>) {
    let mut blobs = Vec::new();
    let mut trees = Vec::new();
    for pkg in std::iter::once(lockfile).chain(installed).flat_map(|lock| &lock.packages) {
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
