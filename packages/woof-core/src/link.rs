use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::error::{Result, WoofError};
use crate::resolve::ResolvedPackage;

/// Directory name for installed Luau packages.
pub const PACKAGES_DIR_NAME: &str = "luau_packages";

/// Internal pnpm-style virtual store folder inside `luau_packages/`.
pub const VIRTUAL_STORE_DIR: &str = ".woof/pkgs";

/// Strategy for materializing files and alias links into `luau_packages/`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// Hardlink CAS trees into `.woof/pkgs/` (with copy fallback) and link aliases via
    /// Windows junctions / POSIX symlinks.
    #[default]
    Auto,
    /// Same as `Auto`, preferring hardlinks and directory junctions/symlinks.
    Hardlink,
    /// Full physical copies everywhere (no hardlinks or junctions/symlinks).
    Copy,
}

/// Information about a package materialized inside `luau_packages/`.
#[derive(Debug, Clone)]
pub struct MaterializedPackage {
    pub resolved: ResolvedPackage,
    /// Relative path inside project root to the package directory (`luau_packages/<alias>`
    /// for direct packages, or `luau_packages/.woof/pkgs/<slot>` for transitive-only packages).
    pub package_rel_dir: String,
    /// Relative path inside project root exposed for `.luaurc` aliases (incorporates `subpath`).
    pub alias_rel_target: String,
}

/// Returns `true` if `path` is a symlink or a Windows reparse point (including NTFS junctions).
pub fn is_reparse_or_symlink(path: &Path) -> Result<bool> {
    let meta = fs::symlink_metadata(path).map_err(|e| WoofError::io(path, e))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        Ok(meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    }
    #[cfg(not(windows))]
    {
        Ok(meta.file_type().is_symlink())
    }
}

/// Junction- and symlink-safe recursive directory removal.
///
/// Unlike naive recursive deletions, this inspects `symlink_metadata()` and Windows
/// `FILE_ATTRIBUTE_REPARSE_POINT` BEFORE descending into any entry. Junctions and symlinks
/// are detached directly without ever modifying or deleting their target directories.
pub fn safe_remove_dir_all(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(WoofError::io(path, e)),
    };

    if is_reparse_or_symlink(path)? {
        return remove_link_entry(path);
    }

    if !meta.is_dir() {
        fs::remove_file(path).map_err(|e| WoofError::io(path, e))?;
        return Ok(());
    }

    for entry_res in fs::read_dir(path).map_err(|e| WoofError::io(path, e))? {
        let entry = entry_res.map_err(|e| WoofError::io(path, e))?;
        let child = entry.path();
        safe_remove_dir_all(&child)?;
    }

    fs::remove_dir(path).map_err(|e| WoofError::io(path, e))?;
    Ok(())
}

fn remove_link_entry(path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        // On Windows, directory junctions and directory symlinks are removed with `remove_dir`,
        // while file symlinks are removed with `remove_file`.
        if fs::remove_dir(path).is_ok() {
            return Ok(());
        }
        fs::remove_file(path).map_err(|e| WoofError::io(path, e))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if fs::remove_file(path).is_ok() {
            return Ok(());
        }
        fs::remove_dir(path).map_err(|e| WoofError::io(path, e))?;
        Ok(())
    }
}

/// Create a directory link at `link_path` pointing to `target_dir`.
///
/// Uses an NTFS directory junction on Windows (requires no Administrator privileges or
/// Developer Mode) and a standard symlink on Unix.
pub fn create_dir_link(target_dir: &Path, link_path: &Path) -> Result<()> {
    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
    }
    if fs::symlink_metadata(link_path).is_ok() {
        safe_remove_dir_all(link_path)?;
    }

    #[cfg(windows)]
    {
        let abs_target = normalize_windows_junction_target(target_dir)?;
        junction::create(&abs_target, link_path).map_err(|e| WoofError::io(link_path, e))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let abs_target = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
        std::os::unix::fs::symlink(&abs_target, link_path).map_err(|e| WoofError::io(link_path, e))?;
        Ok(())
    }
}

#[cfg(windows)]
fn normalize_windows_junction_target(target: &Path) -> Result<PathBuf> {
    let abs = if target.is_absolute() {
        target.to_path_buf()
    } else {
        std::env::current_dir().map_err(|e| WoofError::io(target, e))?.join(target)
    };
    let canonical = fs::canonicalize(&abs).unwrap_or(abs);
    // Strip extended verbatim `\\?\` prefix so tools that dislike verbatim paths work cleanly.
    let s = canonical.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") { Ok(PathBuf::from(stripped)) } else { Ok(canonical) }
}

/// Copy or hardlink all files from `src_tree` into `dest_dir`.
pub fn materialize_tree(src_tree: &Path, dest_dir: &Path, mode: LinkMode) -> Result<()> {
    transfer_tree(src_tree, dest_dir, mode, false)
}

// The source-tree filter is correct for raw package files, but a completed virtual slot
// contains Woof's generated nested dependencies and must be copied as a whole.
fn copy_materialized_tree(src_tree: &Path, dest_dir: &Path) -> Result<()> {
    transfer_tree(src_tree, dest_dir, LinkMode::Copy, true)
}

fn transfer_tree(src_tree: &Path, dest_dir: &Path, mode: LinkMode, include_nested_packages: bool) -> Result<()> {
    fs::create_dir_all(dest_dir).map_err(|e| WoofError::io(dest_dir, e))?;

    for entry_res in WalkDir::new(src_tree).follow_links(false) {
        let entry = entry_res.map_err(|e| {
            let p = e.path().unwrap_or(src_tree).to_path_buf();
            WoofError::io(p, std::io::Error::other(e.to_string()))
        })?;
        let src_path = entry.path();
        if src_path == src_tree {
            continue;
        }
        let rel = src_path
            .strip_prefix(src_tree)
            .map_err(|e| WoofError::io(src_path, std::io::Error::other(e.to_string())))?;

        // Never copy nested .git or nested luau_packages from local source packages.
        if rel
            .components()
            .any(|c| c.as_os_str() == ".git" || (!include_nested_packages && c.as_os_str() == PACKAGES_DIR_NAME))
        {
            continue;
        }

        let dst_path = dest_dir.join(rel);
        let ft = entry.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            fs::create_dir_all(&dst_path).map_err(|e| WoofError::io(&dst_path, e))?;
        } else if ft.is_file() {
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
            }
            link_or_copy_file(src_path, &dst_path, mode)?;
        }
    }
    Ok(())
}

fn link_or_copy_file(src: &Path, dst: &Path, mode: LinkMode) -> Result<()> {
    if mode != LinkMode::Copy && fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map_err(|e| WoofError::io(dst, e))?;
    Ok(())
}

/// Materialize all resolved packages into `<project_root>/luau_packages/`.
pub fn materialize_project(
    project_root: &Path,
    packages: &[ResolvedPackage],
    mode: LinkMode,
) -> Result<Vec<MaterializedPackage>> {
    let packages_dir = project_root.join(PACKAGES_DIR_NAME);
    if fs::symlink_metadata(&packages_dir).is_ok() {
        safe_remove_dir_all(&packages_dir)?;
    }
    fs::create_dir_all(&packages_dir).map_err(|e| WoofError::io(&packages_dir, e))?;

    let virtual_pkgs_dir = packages_dir.join(VIRTUAL_STORE_DIR);
    fs::create_dir_all(&virtual_pkgs_dir).map_err(|e| WoofError::io(&virtual_pkgs_dir, e))?;

    // Map package ID -> materialized directory inside `.woof/pkgs/` (or local source dir).
    let mut id_to_target_dir: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut transitive_local_slots = Vec::new();

    // Pass 1: materialize every package into `.woof/pkgs/<slot>` (or prepare local path target).
    for pkg in packages {
        let short_hash = &pkg.locked.tree_sha256[..16.min(pkg.locked.tree_sha256.len())];
        let slot_name = format!("{}@{short_hash}", sanitize_slot_name(&pkg.locked.alias));
        let slot_dir = virtual_pkgs_dir.join(&slot_name);

        if pkg.is_local_path {
            if mode == LinkMode::Copy {
                materialize_tree(&pkg.source_tree_dir, &slot_dir, LinkMode::Copy)?;
                id_to_target_dir.insert(pkg.locked.id.clone(), slot_dir);
            } else {
                // For local path deps in Auto/Hardlink mode, point junctions directly to the local
                // source directory (safe_remove_dir_all guarantees we never touch the target!).
                // A transitive-only package has no top-level link; its virtual slot is
                // the path recorded in the lockfile.
                if !pkg.locked.direct {
                    transitive_local_slots.push((&pkg.source_tree_dir, slot_dir));
                }
                id_to_target_dir.insert(pkg.locked.id.clone(), pkg.source_tree_dir.clone());
            }
        } else if pkg.locked.uses_nested_wrapper() {
            // Materialize packages with transitive dependencies under `<slot>/pkg/` so
            // `<slot>/.luaurc` and `<slot>/luau_packages/` sit cleanly above the untouched
            // CAS tree without mutating hardlinks or affecting `tree_sha256`.
            materialize_tree(&pkg.source_tree_dir, &slot_dir.join("pkg"), mode)?;
            id_to_target_dir.insert(pkg.locked.id.clone(), slot_dir);
        } else {
            materialize_tree(&pkg.source_tree_dir, &slot_dir, mode)?;
            id_to_target_dir.insert(pkg.locked.id.clone(), slot_dir);
        }
    }

    // Install these links only after all tree writes, so a colliding slot can
    // never cause a later tree materialization to write through to a local source.
    for (source_dir, slot_dir) in transitive_local_slots {
        match fs::symlink_metadata(&slot_dir) {
            Ok(_) => {
                return Err(WoofError::InvalidOperation(format!(
                    "cannot link transitive local package: virtual slot '{}' is already occupied",
                    slot_dir.display()
                )));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => create_dir_link(source_dir, &slot_dir)?,
            Err(err) => return Err(WoofError::io(&slot_dir, err)),
        }
    }

    // Pass 2: wire pnpm-style nested `luau_packages/` links and per-package `.luaurc`
    // aliases for transitive deps of CAS packages so `luau-lsp` and `lune` resolve them natively.
    wire_nested_deps(packages, &id_to_target_dir, mode)?;

    // Pass 3: create top-level alias links inside `luau_packages/<alias>` for direct dependencies.
    let mut materialized = Vec::with_capacity(packages.len());
    for pkg in packages {
        if pkg.locked.direct {
            let top_link = packages_dir.join(&pkg.locked.alias);
            let target_dir = id_to_target_dir.get(&pkg.locked.id).ok_or_else(|| {
                WoofError::InvalidOperation(format!(
                    "internal error: missing materialized target for '{}'",
                    pkg.locked.id
                ))
            })?;
            if mode == LinkMode::Copy {
                copy_materialized_tree(target_dir, &top_link)?;
            } else {
                create_dir_link(target_dir, &top_link)?;
            }
        }
        let package_rel_dir = pkg.locked.effective_package_dir();
        let alias_rel_target = pkg.locked.effective_alias_target();

        materialized.push(MaterializedPackage { resolved: pkg.clone(), package_rel_dir, alias_rel_target });
    }

    Ok(materialized)
}

fn wire_nested_deps(
    packages: &[ResolvedPackage],
    id_to_target_dir: &BTreeMap<String, PathBuf>,
    mode: LinkMode,
) -> Result<()> {
    let id_to_pkg: BTreeMap<&str, &ResolvedPackage> = packages.iter().map(|p| (p.locked.id.as_str(), p)).collect();

    let wrappers = if mode == LinkMode::Copy {
        child_first_wrappers(&id_to_pkg)?
    } else {
        packages.iter().filter(|pkg| pkg.locked.uses_nested_wrapper()).collect()
    };
    for pkg in wrappers {
        let Some(parent_slot_dir) = id_to_target_dir.get(&pkg.locked.id) else {
            continue;
        };
        let nested_dir = parent_slot_dir.join(PACKAGES_DIR_NAME);
        fs::create_dir_all(&nested_dir).map_err(|e| WoofError::io(&nested_dir, e))?;

        let mut dep_entries: Vec<(String, &str)> = Vec::new();
        if pkg.locked.dependency_aliases.is_empty() {
            for dep_id in &pkg.locked.dependencies {
                if let Some(child_pkg) = id_to_pkg.get(dep_id.as_str()) {
                    dep_entries.push((child_pkg.locked.alias.clone(), dep_id.as_str()));
                }
            }
        } else {
            for (dep_alias, dep_id) in &pkg.locked.dependency_aliases {
                dep_entries.push((dep_alias.clone(), dep_id.as_str()));
            }
        }

        let mut nested_aliases = serde_json::Map::new();
        for (dep_alias, dep_id) in dep_entries {
            if let (Some(child_pkg), Some(child_target)) = (id_to_pkg.get(dep_id), id_to_target_dir.get(dep_id)) {
                let link_dst = nested_dir.join(&dep_alias);
                if mode == LinkMode::Copy {
                    copy_materialized_tree(child_target, &link_dst)?;
                } else {
                    create_dir_link(child_target, &link_dst)?;
                }
                let rel_target = child_pkg.locked.nested_alias_target(&dep_alias);
                nested_aliases.insert(dep_alias, serde_json::Value::String(rel_target));
            }
        }

        if !nested_aliases.is_empty() {
            let luaurc_path = parent_slot_dir.join(".luaurc");
            let doc = serde_json::json!({ "aliases": nested_aliases });
            let mut rendered = serde_json::to_string_pretty(&doc)
                .map_err(|source| WoofError::Json { path: luaurc_path.clone(), source })?;
            rendered.push('\n');
            fs::write(&luaurc_path, rendered).map_err(|e| WoofError::io(&luaurc_path, e))?;
        }
    }
    Ok(())
}

// A link can point to a child that will be wired later. A physical copy cannot.
// Order wrappers bottom-up; raw, non-wrapper children already exist after pass 1.
fn child_first_wrappers<'a>(id_to_pkg: &BTreeMap<&'a str, &'a ResolvedPackage>) -> Result<Vec<&'a ResolvedPackage>> {
    let mut remaining = BTreeMap::new();
    let mut parents = BTreeMap::<&str, Vec<&str>>::new();
    let mut ready = BTreeSet::new();
    for (&id, &pkg) in id_to_pkg {
        if !pkg.locked.uses_nested_wrapper() {
            continue;
        }
        let mut count = 0_usize;
        for child in &pkg.locked.dependencies {
            if id_to_pkg.get(child.as_str()).is_some_and(|p| p.locked.uses_nested_wrapper()) {
                count += 1;
                parents.entry(child.as_str()).or_default().push(id);
            }
        }
        remaining.insert(id, count);
        if count == 0 {
            ready.insert(id);
        }
    }

    let mut ordered = Vec::with_capacity(remaining.len());
    while let Some(id) = ready.pop_first() {
        ordered.push(id_to_pkg[id]);
        for parent in parents.get(id).into_iter().flatten() {
            if let Some(count) = remaining.get_mut(parent) {
                *count -= 1;
                if *count == 0 {
                    ready.insert(parent);
                }
            }
        }
    }

    if ordered.len() != remaining.len() {
        return Err(WoofError::InvalidOperation("cannot copy cyclic package wrappers".to_owned()));
    }
    Ok(ordered)
}

pub(crate) fn sanitize_slot_name(alias: &str) -> String {
    alias.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_remove_detaches_dir_link_without_touching_target() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target_dir = tmp.path().join("precious-local-lib");
        fs::create_dir_all(&target_dir).expect("mkdir target");
        let sentinel = target_dir.join("init.luau");
        fs::write(&sentinel, "return { ok = true }\n").expect("write sentinel");

        let container = tmp.path().join("luau_packages");
        fs::create_dir_all(&container).expect("mkdir container");
        let link_path = container.join("precious");
        create_dir_link(&target_dir, &link_path).expect("create dir link");

        assert!(is_reparse_or_symlink(&link_path).expect("detect link"));
        assert!(link_path.join("init.luau").is_file());

        safe_remove_dir_all(&container).expect("safe remove container");

        assert!(!container.exists(), "container should be removed");
        assert!(sentinel.is_file(), "target file MUST survive junction/symlink removal");
        assert_eq!(fs::read_to_string(&sentinel).expect("read sentinel"), "return { ok = true }\n");
    }
}
