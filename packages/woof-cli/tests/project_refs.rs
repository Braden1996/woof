#![expect(clippy::expect_used, reason = "test fixtures fail by panicking")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use woof_core::Store;

fn prune(store: &Store, project: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_woof"))
        .arg("--manifest-dir")
        .arg(project)
        .arg("--store-dir")
        .arg(store.root())
        .args(["store", "prune"])
        .output()
        .expect("run woof store prune")
}

#[test]
fn prune_keeps_cache_when_a_published_reference_cannot_be_read() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("live-project");
    fs::create_dir(&project).expect("make project");
    fs::write(project.join("woof.lock"), "fixture").expect("write live project marker");
    let store = Store::open(tmp.path().join("store")).expect("open store");

    let (digest, blob) = store.put_blob_bytes("fixture", b"cached blob", None).expect("cache blob");
    let dir = store.create_staging_dir().expect("create staging directory");
    fs::write(dir.path().join("payload"), "cached tree").expect("stage tree");
    let (tree_digest, tree) = store.commit_tree_from_staging(dir).expect("commit tree");
    store.register_project_ref(&project, &[digest], &[tree_digest]).expect("register live project");
    let reference = fs::read_dir(store.refs_dir())
        .expect("list project references")
        .next()
        .expect("a project reference")
        .expect("open reference entry")
        .path();
    let good = fs::read(&reference).expect("read previous reference");
    fs::write(&reference, b"{").expect("simulate a truncated reference left by an interrupted writer");

    let rejected = prune(&store, &project);
    assert!(!rejected.status.success(), "prune should not sweep with unknown liveness");
    let diagnostic = String::from_utf8_lossy(&rejected.stderr);
    assert!(diagnostic.contains("reference"), "{diagnostic}");
    assert_eq!(fs::read(&reference).expect("retain reference for repair"), b"{");
    assert!(blob.is_file(), "do not delete the referenced blob");
    assert!(tree.is_dir(), "do not delete the referenced tree");

    fs::write(&reference, good).expect("repair reference");
    let completed = prune(&store, &project);
    assert!(completed.status.success(), "{}", String::from_utf8_lossy(&completed.stderr));
    assert!(blob.is_file());
    assert!(tree.is_dir());
}

#[test]
fn registering_again_replaces_the_reference_and_prune_ignores_unpublished_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("live-project");
    fs::create_dir(&project).expect("make project");
    fs::write(project.join("woof.lock"), "fixture").expect("write live project marker");
    let store = Store::open(tmp.path().join("store")).expect("open store");
    let (old_digest, old) = store.put_blob_bytes("fixture", b"old", None).expect("cache old blob");
    let (new_digest, new) = store.put_blob_bytes("fixture", b"new", None).expect("cache new blob");
    store.register_project_ref(&project, &[old_digest], &[]).expect("publish old record");
    store.register_project_ref(&project, &[new_digest], &[]).expect("publish replacement record");

    let unpublished = store.refs_dir().join(".staged-write");
    fs::write(&unpublished, b"{").expect("write unpublished record");
    let completed = prune(&store, &project);
    assert!(completed.status.success(), "{}", String::from_utf8_lossy(&completed.stderr));
    assert!(unpublished.is_file(), "unpublished record is not interpreted as a reference");
    assert!(!old.exists(), "old reference was replaced");
    assert!(new.is_file(), "new reference is live");
}

#[cfg(target_os = "linux")]
#[test]
fn prune_keeps_cache_when_a_live_project_cannot_be_inspected() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = tempfile::tempdir().expect("tempdir");
    let ancestor = tmp.path().join("ancestor");
    let project = ancestor.join("project");
    fs::create_dir_all(&project).expect("make project");
    fs::write(project.join("woof.lock"), "fixture").expect("write live project marker");
    let store = Store::open(tmp.path().join("store")).expect("open store");
    let (digest, blob) = store.put_blob_bytes("fixture", b"cached blob", None).expect("cache blob");
    let folder = store.create_staging_dir().expect("create staging directory");
    fs::write(folder.path().join("payload"), "cached tree").expect("stage tree");
    let (tree_digest, tree) = store.commit_tree_from_staging(folder).expect("commit tree");
    store.register_project_ref(&project, &[digest], &[tree_digest]).expect("register live project");
    let reference = fs::read_dir(store.refs_dir())
        .expect("list references")
        .next()
        .expect("one reference")
        .expect("open reference entry")
        .path();

    let original = fs::metadata(&ancestor).expect("read original permissions").permissions();
    fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o000)).expect("deny traversal");
    let inaccessible = fs::metadata(&project).is_err_and(|err| err.kind() == std::io::ErrorKind::PermissionDenied);
    let rejected = inaccessible.then(|| prune(&store, &project));
    fs::set_permissions(&ancestor, original).expect("restore traversal");
    let Some(rejected) = rejected else {
        // Root or a test runner with DAC override cannot exercise this OS error.
        return;
    };

    assert!(!rejected.status.success(), "prune should not assume an inaccessible project disappeared");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("ancestor"));
    assert!(reference.is_file(), "retain the record");
    assert!(blob.is_file(), "retain the blob");
    assert!(tree.is_dir(), "retain the tree");

    fs::remove_dir_all(&project).expect("actually remove the project");
    let completed = prune(&store, &ancestor);
    assert!(completed.status.success(), "{}", String::from_utf8_lossy(&completed.stderr));
    assert!(!reference.exists(), "prune can reclaim a missing project's record");
    assert!(!blob.exists(), "prune can reclaim its blob");
    assert!(!tree.exists(), "prune can reclaim its tree");
}
