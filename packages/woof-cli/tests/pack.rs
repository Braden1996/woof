#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::fmt::Write as _;
use std::fs;
use std::io::Read as _;
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

use woof_core::archive::{ExtractLimits, extract_zip_safe};
use woof_core::hash::sha256_file;
use woof_core::{Manifest, PackageKind, TargetRuntime};
use zip::ZipArchive;

fn write(root: &Path, rel: &str, contents: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    fs::write(path, contents).expect("write fixture");
}

fn woof(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_woof")).current_dir(cwd).args(args).output().expect("run woof")
}

fn assert_success(output: &Output) {
    assert!(output.status.success(), "woof failed: {}", String::from_utf8_lossy(&output.stderr));
}

fn zip_names(path: &Path) -> Vec<String> {
    let mut zip = ZipArchive::new(fs::File::open(path).expect("open ZIP")).expect("read ZIP");
    (0..zip.len())
        .map(|i| {
            let file = zip.by_index(i).expect("read ZIP member");
            assert_eq!(file.last_modified(), Some(zip::DateTime::default()));
            file.name().expect("ZIP member name").into_owned()
        })
        .collect()
}

#[test]
fn pack_library_rewrites_nested_entry_strips_tests_and_is_reproducible() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let project = root.join("project");
    let source = "packages/libraries/luau/pure/true-myth/src";
    write(
        &project,
        "woof.toml",
        &format!(
            r#"[package]
name = "true-myth"
version = "0.3.0"
kind = "library"
target = "luau"
entry = "{source}/nested/TrueMyth.luau"
definitions = ["{source}/nested/types.d.luau", "types/global.d.luau"]

[workspace]
members = ["packages/*"]

[dependencies]
leaf = {{ github = "org/leaf", tag = "v1.0.0", asset = "leaf.zip" }}

[dev-dependencies]
testlib = {{ path = "tests/testlib" }}
"#
        ),
    );
    write(&project, &format!("{source}/nested/TrueMyth.luau"), "return {}");
    write(&project, &format!("{source}/nested/types.d.luau"), "export type Api = string");
    write(&project, &format!("{source}/init.luau"), "return require('./nested/TrueMyth')");
    write(&project, &format!("{source}/nested/Maybe.spec.luau"), "return true");
    write(&project, &format!("{source}/Maybe.test.luau"), "return true");
    write(&project, "types/global.d.luau", "declare value: string");
    write(&project, "LICENSE", "MIT");
    write(&project, "README.md", "# TrueMyth");
    write(&project, "unrelated.luau", "return false");

    let args = ["-C", "project", "pack", "--out-dir", "dist"];
    assert_success(&woof(root, &args));
    let zip = root.join("dist/true-myth-0.3.0.zip");
    assert_eq!(
        zip_names(&zip),
        [
            "LICENSE",
            "README.md",
            "src/init.luau",
            "src/nested/TrueMyth.luau",
            "src/nested/types.d.luau",
            "types/global.d.luau",
            "woof.toml",
        ]
    );

    let extracted = root.join("extracted");
    extract_zip_safe(&zip, &extracted, &ExtractLimits::default(), false).expect("safely extract ZIP");
    let manifest = Manifest::load(&extracted.join("woof.toml")).expect("read packed manifest");
    let package = manifest.package.expect("package metadata");
    assert_eq!(package.entry.as_deref(), Some("src/nested/TrueMyth.luau"));
    assert_eq!(package.definitions, ["src/nested/types.d.luau", "types/global.d.luau"]);
    assert!(manifest.dependencies.contains_key("leaf"));
    assert!(manifest.dev_dependencies.is_empty());
    assert!(manifest.workspace.is_none());
    assert_eq!(
        fs::read_to_string(extracted.join("src/nested/TrueMyth.luau")).expect("read extracted entry"),
        "return {}"
    );

    let before = sha256_file(&zip).expect("hash first ZIP");
    fs::OpenOptions::new()
        .write(true)
        .open(project.join(source).join("init.luau"))
        .expect("open entry for timestamp update")
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
        .expect("update file timestamp");
    assert_success(&woof(root, &args));
    assert_eq!(before, sha256_file(&zip).expect("hash second ZIP"));

    assert_success(&woof(root, &["pack", "--manifest-dir", "project", "--out", "with-tests.zip", "--include-tests"]));
    let with_tests = zip_names(&root.join("with-tests.zip"));
    assert!(with_tests.contains(&"src/nested/Maybe.spec.luau".to_owned()));
    assert!(with_tests.contains(&"src/Maybe.test.luau".to_owned()));
}

#[test]
fn pack_types_includes_extra_files_and_hashes_release_artifacts() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let project = root.join("types");
    write(
        &project,
        "woof.toml",
        r#"[package]
name = "wow-types"
version = "1.2.3-rc.1"
kind = "types"
target = "wow"
definitions = ['.\definitions\wow.d.luau', "./second.d.luau"]
"#,
    );
    write(&project, "definitions/wow.d.luau", "declare wow: string");
    write(&project, "second.d.luau", "declare second: string");
    write(&project, "definitions/api-shapes.json", "{}");
    write(&project, "luau-lsp.settings.json", r#"{"definitions":[]}"#);
    write(&project, "README.md", "WoW types");
    write(&project, "unused.json", "{}");
    write(root, "dist/TrueMyth.lua", "return {}");
    write(root, "dist/api-shapes.json", "{}");
    assert_success(&woof(
        root,
        &[
            "pack",
            "-C",
            "types",
            "--include",
            "definitions/api-shapes.json",
            "--include",
            "./luau-lsp.settings.json",
            "--checksums",
            "dist/SHA256SUMS",
            "--extra-artifact",
            "dist/api-shapes.json",
            "--extra-artifact",
            "dist/TrueMyth.lua",
        ],
    ));

    let archive_name = "wow-types-1.2.3-rc.1.zip";
    let zip_path = root.join(archive_name);
    assert_eq!(
        zip_names(&zip_path),
        [
            "README.md",
            "definitions/api-shapes.json",
            "definitions/wow.d.luau",
            "luau-lsp.settings.json",
            "second.d.luau",
            "woof.toml",
        ]
    );
    let mut zip = ZipArchive::new(fs::File::open(zip_path).expect("open ZIP")).expect("read ZIP");
    let mut text = String::new();
    zip.by_name("woof.toml").expect("read manifest entry").read_to_string(&mut text).expect("read manifest");
    write(root, "packed.toml", &text);
    let package = Manifest::load(&root.join("packed.toml")).expect("load manifest").package.expect("package");
    assert_eq!(package.kind, PackageKind::Types);
    assert_eq!(package.target, TargetRuntime::Wow);
    assert_eq!(package.definitions, ["definitions/wow.d.luau", "second.d.luau"]);
    assert!(package.entry.is_none());

    let mut expected = String::new();
    for (path, name) in [
        ("dist/TrueMyth.lua", "TrueMyth.lua"),
        ("dist/api-shapes.json", "api-shapes.json"),
        (archive_name, archive_name),
    ] {
        let digest = sha256_file(&root.join(path)).expect("hash output");
        writeln!(expected, "{digest}  {name}").expect("format SHA256SUMS line");
    }
    assert_eq!(fs::read_to_string(root.join("dist/SHA256SUMS")).expect("read SHA256SUMS"), expected);
}

#[test]
fn lint_runs_without_creating_a_store() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    write(root, "woof.toml", "[package]\nname = 'offline'\nentry = 'src/init.luau'\n");
    write(root, "src/init.luau", "return {}");
    let cache = root.join("cache");
    let store = cache.join("woof/store/v1");
    let default = Command::new(env!("CARGO_BIN_EXE_woof"))
        .current_dir(root)
        .env_remove("WOOF_STORE_DIR")
        .env("XDG_CACHE_HOME", &cache)
        .env("LOCALAPPDATA", &cache)
        .arg("lint")
        .output()
        .expect("run woof lint");
    assert_success(&default);
    assert!(!cache.exists());

    let override_path = root.join(".woof-store");
    let overridden = Command::new(env!("CARGO_BIN_EXE_woof"))
        .current_dir(root)
        .env("WOOF_STORE_DIR", &override_path)
        .args(["lint", "--json"])
        .output()
        .expect("run woof lint with store override");
    assert_success(&overridden);
    assert!(!override_path.exists());

    write(root, "cache", "A regular file that cannot contain a store");
    let blocked = Command::new(env!("CARGO_BIN_EXE_woof"))
        .current_dir(root)
        .args(["lint", "--store-dir"])
        .arg(&store)
        .output()
        .expect("run woof lint with an unusable store path");
    assert_success(&blocked);
}

#[test]
fn pack_requires_local_production_dependency_directories_in_the_archive() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let project = root.join("project");
    write(
        &project,
        "woof.toml",
        "[package]\nname = 'demo'\nentry = 'src/init.luau'\n[dependencies]\nshared = { path = 'packages/shared' }\n",
    );
    write(&project, "src/init.luau", "return {}");
    write(&project, "packages/shared/init.luau", "return true");
    write(root, "dist/demo.zip", "previous archive");
    write(root, "dist/SHA256SUMS", "previous checksums");
    let args = ["-C", "project", "pack", "--out", "dist/demo.zip", "--sha256sums", "dist/SHA256SUMS"];

    let missing = woof(root, &args);
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(!missing.status.success(), "pack succeeded with missing dependency: {stderr}");
    assert!(stderr.contains("local dependency 'shared'"), "wrong error: {stderr}");
    assert_eq!(fs::read(root.join("dist/demo.zip")).expect("previous archive"), b"previous archive");
    assert_eq!(fs::read(root.join("dist/SHA256SUMS")).expect("previous checksums"), b"previous checksums");

    let with_dependency = args.into_iter().chain(["--include", "packages/shared/init.luau"]).collect::<Vec<_>>();
    assert_success(&woof(root, &with_dependency));
    assert!(zip_names(&root.join("dist/demo.zip")).contains(&"packages/shared/init.luau".to_owned()));
}

#[test]
fn pack_requires_transitive_local_production_dependencies_in_the_archive() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let project = root.join("project");
    write(
        &project,
        "woof.toml",
        "[package]\nname = 'demo'\nentry = 'src/init.luau'\n[dependencies]\nparent = { path = 'packages/parent' }\n",
    );
    write(&project, "src/init.luau", "return true");
    write(
        &project,
        "packages/parent/woof.toml",
        "[package]\nname = 'parent'\nentry = 'init.luau'\n[dependencies]\nchild = { path = '../child' }\n[dev-dependencies]\ntestlib = { path = '../testlib' }\n",
    );
    write(&project, "packages/parent/init.luau", "return true");
    write(&project, "packages/child/init.luau", "return true");
    write(root, "dist/demo.zip", "previous archive");
    write(root, "dist/SHA256SUMS", "previous checksums");
    let args = [
        "-C",
        "project",
        "pack",
        "--out",
        "dist/demo.zip",
        "--sha256sums",
        "dist/SHA256SUMS",
        "--include",
        "packages/parent/woof.toml",
        "--include",
        "packages/parent/init.luau",
    ];

    let missing = woof(root, &args);
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(!missing.status.success(), "pack succeeded with missing transitive dependency: {stderr}");
    assert!(stderr.contains("local dependency 'child'"), "wrong error: {stderr}");
    assert_eq!(fs::read(root.join("dist/demo.zip")).expect("previous archive"), b"previous archive");
    assert_eq!(fs::read(root.join("dist/SHA256SUMS")).expect("previous checksums"), b"previous checksums");

    let complete = args.into_iter().chain(["--include", "packages/child/init.luau"]).collect::<Vec<_>>();
    assert_success(&woof(root, &complete));
    let archive = root.join("dist/demo.zip");
    let url = format!("file://{}", archive.to_string_lossy().replace('\\', "/"));
    let digest = sha256_file(&archive).expect("hash complete archive");
    write(
        root,
        "consumer/woof.toml",
        &format!("[package]\nname = 'consumer'\n[dependencies]\ndemo = {{ url = '{url}', sha256 = '{digest}' }}\n"),
    );
    assert_success(&woof(
        root,
        &["-C", "consumer", "--store-dir", "store", "install", "--offline", "--link-mode", "copy"],
    ));
    assert_success(&woof(root, &["-C", "consumer", "--store-dir", "store", "check"]));
}
