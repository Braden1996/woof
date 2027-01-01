#![expect(clippy::expect_used, reason = "test fixtures fail by panicking")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn woof(root: &Path, store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_woof"))
        .current_dir(root)
        .arg("--store-dir")
        .arg(store)
        .args(args)
        .output()
        .expect("run woof")
}

fn member(root: &Path, path: &str, dependency: &str) {
    let dir = root.join(path);
    fs::create_dir_all(&dir).expect("create member");
    fs::write(
        dir.join("woof.toml"),
        format!("[package]\nname = '{path}'\n[dependencies]\nshared = {{ path = '{dependency}' }}\n"),
    )
    .expect("write member manifest");
}

fn module(root: &Path, path: &str, source: &str) {
    let dir = root.join(path);
    fs::create_dir_all(&dir).expect("create dependency");
    fs::write(dir.join("init.luau"), source).expect("write dependency module");
}

#[test]
fn lint_rejects_same_relative_spelling_for_distinct_sources() {
    let tmp = tempfile::tempdir().expect("workspace fixture");
    let root = tmp.path().join("app");
    let store = tmp.path().join("store");
    member(&root, "a", "shared");
    member(&root, "b", "shared");
    module(&root, "a/shared", "return 1\n");
    module(&root, "b/shared", "return 2\n");
    fs::write(root.join("woof.toml"), "[workspace]\nmembers = ['a', 'b']\n").expect("write root manifest");

    let install = woof(&root, &store, &["install", "--offline", "--link-mode", "copy"]);
    assert!(!install.status.success(), "{install:?}");
    assert!(String::from_utf8_lossy(&install.stderr).contains("shared"), "{install:?}");

    let lint = woof(&root, &store, &["lint"]);
    let diagnostics = String::from_utf8_lossy(&lint.stdout);
    assert!(!lint.status.success() && diagnostics.contains("drift/alias-conflict"), "{lint:?}");
    assert!(diagnostics.contains("a/woof.toml") && diagnostics.contains("b/woof.toml"), "{diagnostics}");
    assert!(!root.join("woof.lock").exists());
}

#[test]
fn lint_accepts_different_relative_spellings_for_one_source() {
    let tmp = tempfile::tempdir().expect("workspace fixture");
    let root = tmp.path().join("app");
    let store = tmp.path().join("store");
    member(&root, "a", "../shared");
    module(&root, "shared", "return 1\n");
    fs::write(root.join("woof.toml"), "[workspace]\nmembers = ['a']\n[dependencies]\nshared = { path = 'shared' }\n")
        .expect("write root manifest");

    let install = woof(&root, &store, &["install", "--offline", "--link-mode", "copy"]);
    assert!(install.status.success(), "{install:?}");
    let check = woof(&root, &store, &["check"]);
    assert!(check.status.success(), "{check:?}");
    let lint = woof(&root, &store, &["lint"]);
    assert!(lint.status.success(), "{lint:?}");
    assert!(String::from_utf8_lossy(&lint.stdout).contains("linted 2 manifest(s) with 0 issues"), "{lint:?}");
}

#[test]
fn lint_still_reports_missing_local_path_as_declared() {
    let tmp = tempfile::tempdir().expect("workspace fixture");
    let root = tmp.path().join("app");
    let store = tmp.path().join("store");
    member(&root, "a", "./missing");
    fs::write(root.join("woof.toml"), "[workspace]\nmembers = ['a']\n").expect("write root manifest");

    let lint = woof(&root, &store, &["lint"]);
    let diagnostics = String::from_utf8_lossy(&lint.stdout);
    assert!(!lint.status.success(), "{lint:?}");
    assert!(diagnostics.contains("config/missing-path") && diagnostics.contains("'./missing'"), "{diagnostics}");
}
