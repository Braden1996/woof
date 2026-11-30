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
