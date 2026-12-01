use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use directories::BaseDirs;
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempDir};

use crate::error::{Result, WoofError};
use crate::hash::{hash_directory_tree, normalize_sha256, sha256_bytes, sha256_file};
use crate::link::{is_reparse_or_symlink, safe_remove_dir_all};
use crate::lockfile::LOCKFILE_FILENAME;

/// Environment variable overriding the global CAS store directory.
pub const ENV_STORE_DIR: &str = "WOOF_STORE_DIR";

// A rendezvous for every process accessing this root. Nuke must retain it:
// a waiter can have the file open before it acquires the lock.
const OPERATION_LOCK_FILENAME: &str = ".operation.lock";
const LOCK_RETRY: Duration = Duration::from_millis(25);

/// Global content-addressed store (`store/v1`).
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

/// Exclusive lease for a sequence of low-level store calls.
///
/// Operations in `crate::ops` and the store's maintenance methods take their
/// own lease; do not call them while holding this one. Drop it to release the lock.
#[derive(Debug)]
pub struct StoreOperation<'a> {
    store: &'a Store,
    _file: File,
}

impl StoreOperation<'_> {
    pub(crate) fn validate_nuke_target(&self) -> Result<()> {
        // Inspect the terminal entry even when the input ends in a slash or `/.`.
        let root: PathBuf = self.store.root().components().collect();
        if is_reparse_or_symlink(&root)? {
            return Err(WoofError::InvalidOperation(format!(
                "cannot nuke linked store root '{}'; use the real directory path",
                root.display()
            )));
        }
        Ok(())
    }

    pub(crate) fn nuke_contents(&self) -> Result<()> {
        let root = self.store.root();
        for entry in fs::read_dir(root).map_err(|e| WoofError::io(root, e))? {
            let entry = entry.map_err(|e| WoofError::io(root, e))?;
            if entry.file_name() != OPERATION_LOCK_FILENAME {
                safe_remove_dir_all(&entry.path())?;
            }
        }
        Ok(())
    }
}

/// Summary returned by [`Store::prune`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PruneReport {
    pub removed_blobs: usize,
    pub removed_trees: usize,
    pub removed_stale_refs: usize,
    pub bytes_freed: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct ProjectRef {
    project_root: PathBuf,
    blobs: Vec<String>,
    trees: Vec<String>,
}

impl Store {
    /// Open a CAS store at `root`. Data directories are created on first use.
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root).map_err(|e| WoofError::io(&root, e))?;
        Ok(Self { root })
    }

    fn open_lock_file(&self) -> Result<(PathBuf, File)> {
        let path = self.root.join(OPERATION_LOCK_FILENAME);
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| WoofError::io(&path, e))?;
        Ok((path, file))
    }

    /// Exclude other Woof commands while making a sequence of low-level store calls.
    /// This blocks the current thread; an async caller can use [`Self::lock_operation_async`].
    pub fn lock_operation(&self) -> Result<StoreOperation<'_>> {
        let (path, file) = self.open_lock_file()?;
        file.lock().map_err(|e| WoofError::io(&path, e))?;
        Ok(StoreOperation { store: self, _file: file })
    }

    /// Asynchronously wait for the exclusive lease used by [`Self::lock_operation`].
    /// Dropping a pending acquisition closes its handle instead of leaving a blocked worker.
    pub async fn lock_operation_async(&self) -> Result<StoreOperation<'_>> {
        let (path, file) = self.open_lock_file()?;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(StoreOperation { store: self, _file: file }),
                Err(TryLockError::WouldBlock) => tokio::time::sleep(LOCK_RETRY).await,
                Err(TryLockError::Error(err)) => return Err(WoofError::io(&path, err)),
            }
        }
    }

    /// Resolve the default platform CAS store path (`%LOCALAPPDATA%\woof\store\v1` on Windows,
    /// `$XDG_CACHE_HOME/woof/store/v1` on Linux, `~/Library/Caches/woof/store/v1` on macOS).
    pub fn default_dir() -> Result<PathBuf> {
        if let Ok(override_dir) = std::env::var(ENV_STORE_DIR)
            && !override_dir.trim().is_empty()
        {
            return Ok(PathBuf::from(override_dir));
        }
        let dirs = BaseDirs::new().ok_or_else(|| {
            WoofError::InvalidOperation("could not determine platform cache directory; set WOOF_STORE_DIR".to_owned())
        })?;
        Ok(dirs.cache_dir().join("woof").join("store").join("v1"))
    }

    /// Root path of the store.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs").join("sha256")
    }

    pub fn trees_dir(&self) -> PathBuf {
        self.root.join("trees").join("sha256")
    }

    pub fn refs_dir(&self) -> PathBuf {
        self.root.join("refs")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    /// Path to a blob by its normalized SHA-256 digest.
    pub fn blob_path(&self, sha256: &str) -> PathBuf {
        let prefix = &sha256[..2];
        self.blobs_dir().join(prefix).join(sha256)
    }

    /// Path to an extracted package tree by its canonical tree SHA-256 digest.
    pub fn tree_path(&self, tree_sha256: &str) -> PathBuf {
        let prefix = &tree_sha256[..2];
        self.trees_dir().join(prefix).join(tree_sha256)
    }

    fn ensure_dirs(&self) -> Result<()> {
        for dir in [self.blobs_dir(), self.trees_dir(), self.refs_dir(), self.tmp_dir()] {
            fs::create_dir_all(&dir).map_err(|e| WoofError::io(&dir, e))?;
        }
        Ok(())
    }

    /// Verify a blob exists in the CAS and matches its SHA-256 digest.
    pub fn get_verified_blob(&self, expected_sha256: &str) -> Result<Option<PathBuf>> {
        let digest = normalize_sha256(expected_sha256)?;
        let path = self.blob_path(&digest);
        if !path.is_file() {
            return Ok(None);
        }
        let actual = sha256_file(&path)?;
        if actual != digest {
            let _ = fs::remove_file(&path);
            return Err(WoofError::HashMismatch { resource: path.display().to_string(), expected: digest, actual });
        }
        Ok(Some(path))
    }

    /// Verify an extracted tree exists in the CAS and matches its canonical tree SHA-256.
    pub fn get_verified_tree(&self, expected_tree_sha256: &str) -> Result<Option<PathBuf>> {
        let digest = normalize_sha256(expected_tree_sha256)?;
        let path = self.tree_path(&digest);
        if !path.is_dir() {
            return Ok(None);
        }
        let actual = hash_directory_tree(&path)?;
        if actual != digest {
            let _ = safe_remove_dir_all(&path);
            return Err(WoofError::HashMismatch { resource: path.display().to_string(), expected: digest, actual });
        }
        Ok(Some(path))
    }

    /// Create a temporary file inside `store/v1/tmp/` for atomic blob staging.
    pub fn create_temp_file(&self) -> Result<NamedTempFile> {
        self.ensure_dirs()?;
        NamedTempFile::new_in(self.tmp_dir()).map_err(|e| WoofError::io(self.tmp_dir(), e))
    }

    /// Create a temporary directory inside `store/v1/tmp/` for atomic tree extraction.
    pub fn create_staging_dir(&self) -> Result<TempDir> {
        self.ensure_dirs()?;
        TempDir::new_in(self.tmp_dir()).map_err(|e| WoofError::io(self.tmp_dir(), e))
    }

    /// Atomically commit a staged temp file into `blobs/sha256/<ab>/<digest>`.
    pub fn commit_blob_from_temp(&self, temp_file: NamedTempFile, actual_sha256: &str) -> Result<PathBuf> {
        let digest = normalize_sha256(actual_sha256)?;
        let dest = self.blob_path(&digest);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
        }
        if dest.is_file() {
            drop(temp_file);
            return Ok(dest);
        }
        match temp_file.persist(&dest) {
            Ok(_) => Ok(dest),
            Err(err) => {
                if dest.is_file() {
                    Ok(dest)
                } else {
                    Err(WoofError::io(&dest, err.error))
                }
            }
        }
    }

    /// Write raw bytes atomically into the blob store after verifying an optional expected digest.
    pub fn put_blob_bytes(
        &self,
        resource: &str,
        bytes: &[u8],
        expected_sha256: Option<&str>,
    ) -> Result<(String, PathBuf)> {
        let actual = sha256_bytes(bytes);
        if let Some(expected) = expected_sha256 {
            let expected = normalize_sha256(expected)?;
            if actual != expected {
                return Err(WoofError::HashMismatch { resource: resource.to_owned(), expected, actual });
            }
        }
        let mut temp = self.create_temp_file()?;
        temp.write_all(bytes).map_err(|e| WoofError::io(temp.path(), e))?;
        temp.flush().map_err(|e| WoofError::io(temp.path(), e))?;
        let dest = self.commit_blob_from_temp(temp, &actual)?;
        Ok((actual, dest))
    }

    /// Compute canonical tree hash of `staging_dir` and atomically commit it to `trees/sha256/`.
    pub fn commit_tree_from_staging(&self, staging_dir: TempDir) -> Result<(String, PathBuf)> {
        let tree_sha = hash_directory_tree(staging_dir.path())?;
        let dest = self.tree_path(&tree_sha);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
        }
        if dest.is_dir() {
            drop(staging_dir);
            return Ok((tree_sha, dest));
        }

        let staging_path = staging_dir.keep();
        match fs::rename(&staging_path, &dest) {
            Ok(()) => Ok((tree_sha, dest)),
            Err(err) => {
                let _ = safe_remove_dir_all(&staging_path);
                if dest.is_dir() { Ok((tree_sha, dest)) } else { Err(WoofError::io(&dest, err)) }
            }
        }
    }

    /// Register a project's live blob & tree references so `woof store prune` preserves them.
    pub fn register_project_ref(&self, project_root: &Path, blobs: &[String], trees: &[String]) -> Result<()> {
        self.ensure_dirs()?;
        let canonical_root = fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        let ref_file = self.ref_file_path(&canonical_root);
        let record = ProjectRef { project_root: canonical_root, blobs: blobs.to_vec(), trees: trees.to_vec() };
        let payload =
            serde_json::to_vec_pretty(&record).map_err(|source| WoofError::Json { path: ref_file.clone(), source })?;
        // Put staging in the same directory so the publication is a rename even
        // when a store's data directories have different mount points.
        let refs_dir = self.refs_dir();
        let mut staged = NamedTempFile::new_in(&refs_dir).map_err(|e| WoofError::io(&refs_dir, e))?;
        staged.write_all(&payload).map_err(|e| WoofError::io(staged.path(), e))?;
        staged.as_file().sync_all().map_err(|e| WoofError::io(staged.path(), e))?;
        staged.persist(&ref_file).map_err(|e| WoofError::io(&ref_file, e.error))?;
        Ok(())
    }

    /// Remove a project's GC registration (called by `woof clean` / `woof nuke`).
    pub fn unregister_project_ref(&self, project_root: &Path) -> Result<()> {
        let canonical_root = fs::canonicalize(project_root).unwrap_or_else(|_| project_root.to_path_buf());
        let ref_file = self.ref_file_path(&canonical_root);
        if ref_file.is_file() {
            fs::remove_file(&ref_file).map_err(|e| WoofError::io(&ref_file, e))?;
        }
        Ok(())
    }

    /// Garbage-collect unreferenced blobs, unreferenced trees, stale project refs, and temp leftovers.
    pub fn prune(&self) -> Result<PruneReport> {
        let _operation = self.lock_operation()?;
        self.ensure_dirs()?;
        let mut report = PruneReport::default();
        let mut live_blobs = BTreeSet::new();
        let mut live_trees = BTreeSet::new();
        let mut stale_refs = Vec::new();

        // 1. Read every published reference before deleting anything. A missing
        // or malformed record is not evidence that its artifacts are unreferenced.
        for entry_res in fs::read_dir(self.refs_dir()).map_err(|e| WoofError::io(self.refs_dir(), e))? {
            let entry = entry_res.map_err(|e| WoofError::io(self.refs_dir(), e))?;
            let path = entry.path();
            if !is_published_ref(&path) {
                continue;
            }
            let raw = fs::read_to_string(&path).map_err(|e| WoofError::io(&path, e))?;
            let proj_ref: ProjectRef = serde_json::from_str(&raw).map_err(|e| {
                WoofError::InvalidOperation(format!(
                    "cannot prune: invalid project reference '{}': {e}; recreate the reference before retrying",
                    path.display()
                ))
            })?;

            if project_is_active(&proj_ref.project_root)? {
                live_blobs.extend(proj_ref.blobs);
                live_trees.extend(proj_ref.trees);
            } else {
                stale_refs.push(path);
            }
        }
        for path in stale_refs {
            if fs::remove_file(path).is_ok() {
                report.removed_stale_refs += 1;
            }
        }

        // 2. Remove unreferenced blobs.
        if let Ok(shards) = fs::read_dir(self.blobs_dir()) {
            for shard_res in shards.flatten() {
                let shard = shard_res.path();
                if !shard.is_dir() {
                    continue;
                }
                if let Ok(items) = fs::read_dir(&shard) {
                    for item_res in items.flatten() {
                        let item = item_res.path();
                        let name = item_res.file_name().to_string_lossy().into_owned();
                        if !live_blobs.contains(&name) {
                            if let Ok(meta) = fs::symlink_metadata(&item) {
                                report.bytes_freed = report.bytes_freed.saturating_add(meta.len());
                            }
                            if item.is_file() && fs::remove_file(&item).is_ok() {
                                report.removed_blobs += 1;
                            }
                        }
                    }
                }
                // Remove empty shard directory if possible.
                let _ = fs::remove_dir(&shard);
            }
        }

        // 3. Remove unreferenced trees.
        if let Ok(shards) = fs::read_dir(self.trees_dir()) {
            for shard_res in shards.flatten() {
                let shard = shard_res.path();
                if !shard.is_dir() {
                    continue;
                }
                if let Ok(items) = fs::read_dir(&shard) {
                    for item_res in items.flatten() {
                        let item = item_res.path();
                        let name = item_res.file_name().to_string_lossy().into_owned();
                        if !live_trees.contains(&name) {
                            report.bytes_freed = report.bytes_freed.saturating_add(dir_size_bytes(&item));
                            if safe_remove_dir_all(&item).is_ok() {
                                report.removed_trees += 1;
                            }
                        }
                    }
                }
                let _ = fs::remove_dir(&shard);
            }
        }

        // 4. Clean orphaned temp staging artifacts.
        if let Ok(entries) = fs::read_dir(self.tmp_dir()) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    let _ = safe_remove_dir_all(&p);
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
        }

        Ok(report)
    }

    /// Wipe the global CAS store, keeping the lock rendezvous for existing and future waiters.
    pub fn nuke(&self) -> Result<()> {
        let operation = self.lock_operation()?;
        operation.validate_nuke_target()?;
        operation.nuke_contents()
    }

    fn ref_file_path(&self, canonical_project_root: &Path) -> PathBuf {
        let key = sha256_bytes(canonical_project_root.to_string_lossy().as_bytes());
        self.refs_dir().join(format!("{key}.json"))
    }
}

fn metadata_if_present(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(WoofError::io(path, err)),
    }
}

// A permissions or I/O error is not evidence that project state disappeared.
fn project_is_active(root: &Path) -> Result<bool> {
    if !metadata_if_present(root)?.is_some_and(|meta| meta.is_dir()) {
        return Ok(false);
    }
    if metadata_if_present(&root.join(LOCKFILE_FILENAME))?.is_some_and(|meta| meta.is_file()) {
        return Ok(true);
    }
    Ok(metadata_if_present(&root.join("luau_packages"))?.is_some_and(|meta| meta.is_dir()))
}

fn is_published_ref(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "json")
        && path
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn dir_size_bytes(path: &Path) -> u64 {
    walkdir::WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(fs::Metadata::is_file)
        .map(|m| m.len())
        .sum()
}
