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

#[test]
fn lock_keeps_installed_archive_local_dependencies_live_until_reinstall() {
    use std::io::{Cursor, Write as _};

    use woof_core::hash::sha256_bytes;
    use woof_core::lockfile::Lockfile;
    use zip::write::SimpleFileOptions;

    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    fs::create_dir(&project).expect("make project");
    let store = Store::open(tmp.path().join("store")).expect("open store");

    let write_release = |version: &str, child: &str| {
        let archive = tmp.path().join(format!("parent-{version}.zip"));
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (path, contents) in [
            ("woof.toml", "[package]\nname = 'parent'\n[dependencies]\nchild = { path = 'child' }\n"),
            ("init.luau", "return require('@child')\n"),
            ("child/init.luau", child),
        ] {
            zip.start_file(path, SimpleFileOptions::default()).expect("start archive entry");
            zip.write_all(contents.as_bytes()).expect("write archive entry");
        }
        let bytes = zip.finish().expect("finish archive").into_inner();
        fs::write(&archive, &bytes).expect("write release archive");
        let url = archive.to_string_lossy().replace('\\', "/");
        let sha = sha256_bytes(&bytes);
        fs::write(
            project.join("woof.toml"),
            format!("[package]\nname = 'app'\n[dependencies]\nparent = {{ url = 'file://{url}', sha256 = '{sha}' }}\n"),
        )
        .expect("write project manifest");
    };
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(store.root())
            .args(args)
            .output()
            .expect("run woof");
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    };

    write_release("1", "return 1\n");
    run(&["install", "--offline"]);
    run(&["check"]);
    let lock_path = project.join("woof.lock");
    let receipt = Lockfile::installed_lock_path(&project);
    let original_receipt = fs::read(&receipt).expect("read installed receipt");
    let old = Lockfile::load(&lock_path).expect("load old lockfile");
    let old_parent = old.packages.iter().find(|pkg| pkg.alias == "parent").expect("parent package");
    let old_tree = store.tree_path(&old_parent.tree_sha256);
    let old_blob = store.blob_path(&old_parent.artifacts[0].sha256);
    let child = project.join("luau_packages/parent/luau_packages/child/init.luau");
    assert_eq!(fs::read_to_string(&child).expect("read installed child"), "return 1\n");

    write_release("2", "return 2\n");
    // Updating only the lockfile must not invalidate an existing linked installation.
    run(&["lock", "--offline"]);
    assert_ne!(fs::read(&lock_path).expect("read new lock"), original_receipt);
    assert_eq!(fs::read(&receipt).expect("read unchanged receipt"), original_receipt);
    run(&["store", "prune"]);
    assert_eq!(fs::read_to_string(&child).expect("read installed child after prune"), "return 1\n");
    assert!(old_tree.is_dir());
    assert!(old_blob.is_file());

    // A second lock-only selection supersedes the uninstalled intermediate.
    let intermediate = Lockfile::load(&lock_path).expect("load intermediate lockfile");
    let parent = intermediate.packages.iter().find(|pkg| pkg.alias == "parent").expect("intermediate parent");
    let intermediate_tree = store.tree_path(&parent.tree_sha256);
    let intermediate_blob = store.blob_path(&parent.artifacts[0].sha256);
    write_release("3", "return 3\n");
    run(&["lock", "--offline"]);
    run(&["store", "prune"]);
    assert!(old_tree.is_dir());
    assert!(!intermediate_tree.exists());
    assert!(!intermediate_blob.exists());

    // Once install replaces the old receipt, the old generation can be reclaimed.
    run(&["install", "--offline", "--frozen"]);
    run(&["check"]);
    run(&["store", "prune"]);
    assert_eq!(fs::read_to_string(&child).expect("read updated installed child"), "return 3\n");
    assert!(!old_tree.exists());
    assert!(!old_blob.exists());
}

#[test]
fn lock_rejects_invalid_installed_receipt_before_changing_project_lock() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    fs::create_dir(&project).expect("make project");
    let store = Store::open(tmp.path().join("store")).expect("open store");
    fs::write(project.join("woof.toml"), "[package]\nname = 'app'\n").expect("write project manifest");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(store.root())
            .args(args)
            .output()
            .expect("run woof")
    };
    assert!(run(&["install", "--offline"]).status.success());
    let lock_path = project.join("woof.lock");
    let receipt = project.join("luau_packages/.woof.lock");
    let previous = fs::read(&lock_path).expect("read previous lock");
    fs::create_dir(project.join("child")).expect("create local dependency");
    fs::write(project.join("child/init.luau"), "return 2\n").expect("write local dependency");
    fs::write(project.join("woof.toml"), "[package]\nname = 'app'\n[dependencies]\nchild = { path = 'child' }\n")
        .expect("change manifest");
    fs::write(&receipt, "{").expect("simulate an invalid installed receipt");

    let rejected = run(&["lock", "--offline"]);
    assert!(!rejected.status.success(), "lock accepted an invalid receipt");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains(".woof.lock"));
    assert_eq!(fs::read(&lock_path).expect("read preserved lock"), previous);
    assert_eq!(fs::read(&receipt).expect("read preserved receipt"), b"{");
}
