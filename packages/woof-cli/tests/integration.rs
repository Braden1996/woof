#![expect(
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "a test fails by panicking, and each scenario reads top to bottom"
)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use woof_core::emit::GRAPH_FILENAME;
use woof_core::error::WoofError;
use woof_core::link::{LinkMode, PACKAGES_DIR_NAME, is_reparse_or_symlink, materialize_tree};
use woof_core::lockfile::{INSTALLED_LOCK_FILENAME, LOCKFILE_FILENAME, Lockfile};
use woof_core::ops::{self, InitOptions, InstallOptions, LockOptions};
use woof_core::{PackageKind, Store, TargetRuntime};
use zip::write::SimpleFileOptions;

/// Minimal zero-dependency async HTTP server for deterministic local tests.
struct MockHttpServer {
    base_url: String,
    handle: tokio::task::JoinHandle<()>,
}

impl MockHttpServer {
    async fn start(routes: BTreeMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock http listener");
        let addr = listener.local_addr().expect("local addr");
        let routes = Arc::new(routes);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let routes = Arc::clone(&routes);
                tokio::spawn(async move {
                    let mut buf = [0_u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.lines().next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or("/");

                    if let Some(body) = routes.get(path) {
                        let header =
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = socket.write_all(header.as_bytes()).await;
                        let _ = socket.write_all(body).await;
                    } else {
                        let header =
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found";
                        let _ = socket.write_all(header.as_bytes()).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });

        Self { base_url: format!("http://{addr}"), handle }
    }

    fn stop(self) {
        self.handle.abort();
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn build_zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    for (name, data) in files {
        writer.start_file(*name, SimpleFileOptions::default()).expect("start zip entry");
        writer.write_all(data).expect("write zip entry");
    }
    writer.finish().expect("finish zip").into_inner()
}

fn write_archive_dependency(project: &Path, url: &str, sha256: &str, fields: &str) {
    fs::write(
        project.join("woof.toml"),
        format!(
            "[package]\nname = \"app\"\n\n[dependencies]\nlib = {{ url = \"{url}\", sha256 = \"{sha256}\"{fields} }}\n"
        ),
    )
    .expect("write woof.toml");
}

#[tokio::test]
async fn github_mirror_drift_is_independent_of_cache_warmth() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().join("warm")).expect("open warm store");
    let root = project.path();
    let lock_path = root.join(LOCKFILE_FILENAME);
    let source = tempfile::tempdir().expect("source dir");
    let old_base = format!("file://{}", source.path().to_string_lossy().replace('\\', "/"));
    let asset = "org/lib/releases/download/v1/lib.zip";
    let local_archive = source.path().join(asset);
    fs::create_dir_all(local_archive.parent().expect("archive parent")).expect("create release directory");
    let archive = build_zip_bytes(&[("src/init.luau", b"return {}\n")]);
    let sha = sha256_hex(&archive);
    fs::write(local_archive, archive).expect("write local archive");
    let write_manifest = |base: &str| {
        fs::write(
            root.join("woof.toml"),
            format!(
                "[package]\nname = \"app\"\n[dependencies]\nlib = {{ github = \"org/lib\", tag = \"v1\", asset = \"lib.zip\", sha256 = \"{sha}\", github_base_url = \"{base}\" }}\n"
            ),
        )
        .expect("write release manifest");
    };

    write_manifest(&old_base);
    ops::install(root, &store, InstallOptions::default()).await.expect("install original release");
    let original_bytes = fs::read(&lock_path).expect("read original lock");
    let original = Lockfile::load(&lock_path).expect("load original lock");
    let offline = InstallOptions { offline: true, ..InstallOptions::default() };
    let frozen = InstallOptions { frozen: true, ..offline };

    // A moved mirror must be detected even though no new bytes are needed and
    // a verified CAS tree is available. No network request is permitted.
    let new_base = "https://mirror.example.invalid";
    write_manifest(new_base);
    let blob_only = Store::open(store_dir.path().join("blob-only")).expect("open second store");
    let cached_blob = blob_only.blob_path(&sha);
    fs::create_dir_all(cached_blob.parent().expect("blob parent")).expect("create blob parent");
    fs::copy(store.blob_path(&sha), &cached_blob).expect("seed blob-only cache");
    let empty = Store::open(store_dir.path().join("empty")).expect("open empty store");
    for cache in [&store, &blob_only, &empty] {
        let err = ops::install(root, cache, frozen).await.expect_err("frozen must reject mirror drift");
        assert!(matches!(err, WoofError::LockfileDrift(message) if message.contains("artifact URL")));
        assert_eq!(fs::read(&lock_path).expect("read preserved lock"), original_bytes);
    }

    ops::install(root, &store, offline).await.expect("update mirror without downloading");
    let updated = Lockfile::load(&lock_path).expect("load updated lock");
    assert_eq!(updated.packages[0].artifacts[0].url, format!("{new_base}/{asset}"));
    assert_eq!(updated.packages[0].tree_sha256, original.packages[0].tree_sha256);
    assert_eq!(updated.packages[0].artifacts[0].sha256, original.packages[0].artifacts[0].sha256);
    ops::install(root, &store, frozen).await.expect("frozen now accepts the updated mirror");
}

#[tokio::test]
async fn changing_strip_prefix_reextracts_cached_archive_in_both_directions() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let archive = build_zip_bytes(&[("lib-1.0.0/src/init.luau", b"return {}\n")]);
    let sha = sha256_hex(&archive);
    let server = MockHttpServer::start(BTreeMap::from([("/lib.zip".to_owned(), archive)])).await;
    let url = format!("{}/lib.zip", server.base_url);
    let root = project.path();
    let lock_path = root.join(LOCKFILE_FILENAME);
    let wrapped = root.join("luau_packages/lib/lib-1.0.0/src/init.luau");
    let stripped = root.join("luau_packages/lib/src/init.luau");

    write_archive_dependency(root, &url, &sha, ", strip_prefix = false");
    ops::install(root, &store, InstallOptions::default()).await.expect("install wrapped");
    let wrapped_lock = Lockfile::load(&lock_path).expect("load wrapped lock");
    assert!(wrapped.is_file());
    assert!(!stripped.exists());
    server.stop();

    let offline = InstallOptions { offline: true, ..InstallOptions::default() };
    write_archive_dependency(root, &url, &sha, ", strip_prefix = true");
    ops::install(root, &store, offline).await.expect("install stripped from cached archive");
    let stripped_lock = Lockfile::load(&lock_path).expect("load stripped lock");
    assert_ne!(stripped_lock.packages[0].tree_sha256, wrapped_lock.packages[0].tree_sha256);
    assert!(stripped.is_file());
    assert!(!wrapped.exists());
    ops::check(root, &store).await.expect("check stripped install");

    write_archive_dependency(root, &url, &sha, ", strip_prefix = false");
    ops::install(root, &store, offline).await.expect("restore wrapped layout from cached archive");
    assert_eq!(Lockfile::load(&lock_path).expect("load restored lock"), wrapped_lock);
    assert!(wrapped.is_file());
    assert!(!stripped.exists());
    ops::check(root, &store).await.expect("check restored wrapped install");
}

#[tokio::test]
async fn frozen_install_rejects_strip_prefix_drift() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let archive = build_zip_bytes(&[("lib-1.0.0/src/init.luau", b"return {}\n")]);
    let sha = sha256_hex(&archive);
    let server = MockHttpServer::start(BTreeMap::from([("/lib.zip".to_owned(), archive)])).await;
    let url = format!("{}/lib.zip", server.base_url);
    let root = project.path();
    let lock_path = root.join(LOCKFILE_FILENAME);

    write_archive_dependency(root, &url, &sha, ", strip_prefix = true");
    ops::install(root, &store, InstallOptions::default()).await.expect("install stripped");
    let lock = fs::read(&lock_path).expect("read stripped lock");
    server.stop();

    write_archive_dependency(root, &url, &sha, ", strip_prefix = false");
    let options = InstallOptions { frozen: true, offline: true, ..InstallOptions::default() };
    let err = ops::install(root, &store, options).await.expect_err("frozen install must reject drift");
    assert!(matches!(err, WoofError::LockfileDrift(message) if message.contains("strip_prefix")));

    let empty_store = Store::open(store_dir.path().join("empty")).expect("open empty store");
    let err = ops::install(root, &empty_store, options).await.expect_err("drift takes precedence over a cache miss");
    assert!(matches!(err, WoofError::LockfileDrift(message) if message.contains("strip_prefix")));

    assert_eq!(fs::read(&lock_path).expect("read unchanged lock"), lock);
    assert!(root.join("luau_packages/lib/src/init.luau").is_file());
    assert!(!root.join("luau_packages/lib/lib-1.0.0").exists());
}

async fn assert_install_and_check_reject_package_path(
    files: &[(&str, &[u8])],
    fields: &str,
    field: &str,
    missing_path: &str,
    expect_strip_hint: bool,
) {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let archive = build_zip_bytes(files);
    let sha = sha256_hex(&archive);
    let server = MockHttpServer::start(BTreeMap::from([("/lib.zip".to_owned(), archive)])).await;
    let root = project.path();
    write_archive_dependency(root, &format!("{}/lib.zip", server.base_url), &sha, fields);

    ops::lock(root, &store, LockOptions::default()).await.expect("cache and lock archive");
    server.stop();
    let run_woof = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_woof"))
            .current_dir(root)
            .arg("--store-dir")
            .arg(store_dir.path())
            .args(args)
            .output()
            .expect("run woof");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "woof {args:?} should fail");
        assert!(stderr.contains(&format!("`{field}` path '{missing_path}'")), "{stderr}");
        assert_eq!(stderr.contains("did you mean `strip_prefix = true`?"), expect_strip_hint, "{stderr}");
    };

    run_woof(&["install", "--offline"]);
    assert!(!root.join(".luaurc").exists());
    assert!(!root.join(PACKAGES_DIR_NAME).exists());

    // Simulate an install created before path validation, with matching tree and receipt hashes.
    let lock = Lockfile::load(&root.join(LOCKFILE_FILENAME)).expect("load lock");
    let package = &lock.packages[0];
    materialize_tree(
        &store.tree_path(&package.tree_sha256),
        &root.join(package.effective_package_dir()),
        LinkMode::Copy,
    )
    .expect("recreate legacy install");
    lock.write_installed(root).expect("write matching installed receipt");
    run_woof(&["check"]);
}

#[tokio::test]
async fn install_and_check_suggest_stripping_wrapper_for_missing_subpath() {
    assert_install_and_check_reject_package_path(
        &[("lib-1.0.0/src/init.luau", b"return {}\n")],
        ", subpath = \"src\"",
        "subpath",
        "src",
        true,
    )
    .await;
}

#[tokio::test]
async fn install_and_check_reject_missing_definitions() {
    assert_install_and_check_reject_package_path(
        &[("lib-1.0.0/types/present.d.luau", b"declare present: number\n")],
        ", definitions = [\"lib-1.0.0/types/present.d.luau\", \"types/present.d.luau\"]",
        "definitions",
        "types/present.d.luau",
        true,
    )
    .await;
}

#[tokio::test]
async fn install_and_check_reject_missing_dependency_entry() {
    assert_install_and_check_reject_package_path(
        &[("lib-1.0.0/src/init.luau", b"return {}\n")],
        ", entry = \"src/init.luau\"",
        "entry",
        "src/init.luau",
        true,
    )
    .await;
}

#[tokio::test]
async fn install_and_check_reject_missing_upstream_entry() {
    assert_install_and_check_reject_package_path(
        &[("woof.toml", b"[package]\nname = \"lib\"\nentry = \"missing.luau\"\n"), ("src/init.luau", b"return {}\n")],
        "",
        "entry",
        "missing.luau",
        false,
    )
    .await;
}

#[tokio::test]
async fn speedline_full_flow_github_assets_definitions_transitive_offline_and_determinism() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store_dir = tmp.path().join("cas-store");
    let project_dir = tmp.path().join("speedline");
    fs::create_dir_all(&project_dir).expect("mkdir project");

    // 1. Build mock `luau-true-myth` release zip.
    let truemyth_zip = build_zip_bytes(&[
        (
            "woof.toml",
            b"[package]\nname = \"luau-true-myth\"\nversion = \"0.1.0\"\nkind = \"library\"\ntarget = \"luau\"\nentry = \"src/init.luau\"\n",
        ),
        ("src/init.luau", b"return { Maybe = {}, Result = {} }\n"),
    ]);
    let truemyth_sha = sha256_hex(&truemyth_zip);

    // 2. Build mock `wow-forever-luau-types` multi-file raw assets (no zip!).
    let wow_d_luau = b"declare function GetTime(): number\n";
    let api_shapes = b"{\"functions\":[\"GetTime\"]}\n";
    let wow_d_sha = sha256_hex(wow_d_luau);
    let api_shapes_sha = sha256_hex(api_shapes);

    // Start server once routes are known — wait: wow-forever-myth's transitive woof.toml needs
    // the server base_url, so let's bind a tiny helper or construct routes after knowing URL?
    // Even simpler: wow-forever-myth declares a transitive dependency via a second zip with
    // explicit URL/github_base_url, or we can test transitive resolution with local path + mock HTTP!
    // Let's serve a pure helper zip whose sha256 is looked up from SHA256SUMS!
    let helper_zip = build_zip_bytes(&[("src/init.luau", b"return { version = '0.5.0' }\n")]);
    let helper_sha = sha256_hex(&helper_zip);
    let helper_sums = format!("{helper_sha}  wow-forever-myth-0.5.0.zip\n");

    let mut routes = BTreeMap::new();
    routes.insert(
        "/Braden1996/luau-true-myth/releases/download/v0.1.0/luau-true-myth-0.1.0.zip".to_owned(),
        truemyth_zip,
    );
    routes.insert(
        "/Braden1996/wow-forever-myth/releases/download/v0.5.0/wow-forever-myth-0.5.0.zip".to_owned(),
        helper_zip,
    );
    routes.insert(
        "/Braden1996/wow-forever-myth/releases/download/v0.5.0/SHA256SUMS".to_owned(),
        helper_sums.into_bytes(),
    );
    routes.insert(
        "/Braden1996/wow-forever-luau-types/releases/download/v0.6.0/wow-forever.d.luau".to_owned(),
        wow_d_luau.to_vec(),
    );
    routes.insert(
        "/Braden1996/wow-forever-luau-types/releases/download/v0.6.0/api-shapes.json".to_owned(),
        api_shapes.to_vec(),
    );

    let server = MockHttpServer::start(routes).await;

    // Pre-existing user `.luaurc` with custom languageMode & user alias that MUST be preserved.
    fs::write(
        project_dir.join(".luaurc"),
        "{\n  \"languageMode\": \"strict\",\n  \"aliases\": {\n    \"lune\": \"~/.lune/.typedefs/0.11.1/\"\n  }\n}\n",
    )
    .expect("write initial .luaurc");

    let manifest_toml = format!(
        r#"[package]
name = "speedline"
version = "0.1.0"
kind = "addon"
target = "wow"
entry = "src/init.luau"

[luaurc]
sync = true

[dependencies]
truemyth = {{ github = "Braden1996/luau-true-myth", tag = "v0.1.0", asset = "luau-true-myth-0.1.0.zip", sha256 = "{truemyth_sha}", subpath = "src", github_base_url = "{base}" }}
forevermyth = {{ github = "Braden1996/wow-forever-myth", tag = "v0.5.0", asset = "wow-forever-myth-0.5.0.zip", subpath = "src", target = "wow", github_base_url = "{base}" }}
wow-types = {{ github = "Braden1996/wow-forever-luau-types", tag = "v0.6.0", kind = "types", target = "wow", definitions = ["wow-forever.d.luau"], github_base_url = "{base}", assets = {{ "wow-forever.d.luau" = "{wow_d_sha}", "api-shapes.json" = "{api_shapes_sha}" }} }}
"#,
        base = server.base_url
    );
    fs::write(project_dir.join("woof.toml"), manifest_toml).expect("write woof.toml");

    let store = Store::open(store_dir.clone()).expect("open store");

    // Dry run should NOT write luau_packages/ or woof.lock.
    let dry = ops::install(
        &project_dir,
        &store,
        InstallOptions { frozen: false, offline: false, dry_run: true, link_mode: LinkMode::Auto },
    )
    .await
    .expect("dry-run install");
    assert!(dry.dry_run);
    assert_eq!(dry.package_count, 3);
    assert!(!project_dir.join(PACKAGES_DIR_NAME).exists());
    assert!(!project_dir.join(LOCKFILE_FILENAME).exists());

    // Real install (resolves SHA256SUMS for forevermyth, verifies explicit hashes for truemyth & wow-types).
    let report = ops::install(
        &project_dir,
        &store,
        InstallOptions { frozen: false, offline: false, dry_run: false, link_mode: LinkMode::Auto },
    )
    .await
    .expect("install succeeds");

    assert_eq!(report.package_count, 3);
    assert_eq!(report.direct_count, 3);
    assert_eq!(report.definition_count, 1);

    // Check materialized files & .d.luau export.
    assert!(project_dir.join("luau_packages/truemyth/src/init.luau").is_file());
    assert!(project_dir.join("luau_packages/forevermyth/src/init.luau").is_file());
    assert!(project_dir.join("luau_packages/wow-types/wow-forever.d.luau").is_file());
    assert!(project_dir.join("luau_packages/wow-types/api-shapes.json").is_file());

    // Check `luau_packages/.woof.lock` matches `woof.lock` byte-for-byte and carries aliases/defs.
    let lock_bytes = fs::read_to_string(project_dir.join(LOCKFILE_FILENAME)).expect("read woof.lock");
    let installed_lock_bytes = fs::read_to_string(project_dir.join(PACKAGES_DIR_NAME).join(INSTALLED_LOCK_FILENAME))
        .expect("read luau_packages/.woof.lock");
    assert_eq!(installed_lock_bytes, lock_bytes);
    assert!(
        !project_dir.join(PACKAGES_DIR_NAME).join(GRAPH_FILENAME).exists(),
        "woof should not emit a separate .woof-graph.json file"
    );

    let parsed_lock = Lockfile::load(&project_dir.join(LOCKFILE_FILENAME)).expect("load woof.lock");
    assert_eq!(parsed_lock.definitions(), vec!["luau_packages/wow-types/wow-forever.d.luau"]);
    let managed = parsed_lock.managed_aliases();
    assert_eq!(managed.get("truemyth").map(String::as_str), Some("./luau_packages/truemyth/src"));
    assert_eq!(managed.get("forevermyth").map(String::as_str), Some("./luau_packages/forevermyth/src"));
    // Type-only package should NOT pollute require aliases.
    assert!(!managed.contains_key("wow-types"));

    // Check `.luaurc` preserved user settings & user alias.
    let luaurc_val: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(project_dir.join(".luaurc")).expect("read luaurc"))
            .expect("parse luaurc");
    assert_eq!(luaurc_val["languageMode"], "strict");
    assert_eq!(luaurc_val["aliases"]["lune"], "~/.lune/.typedefs/0.11.1/");
    assert_eq!(luaurc_val["aliases"]["truemyth"], "./luau_packages/truemyth/src");

    // Check lockfile determinism: re-running `woof lock` yields byte-for-byte identical `woof.lock`.
    let lock_before = fs::read_to_string(project_dir.join(LOCKFILE_FILENAME)).expect("read lock before");
    ops::lock(&project_dir, &store, LockOptions { offline: false }).await.expect("re-lock");
    let lock_after = fs::read_to_string(project_dir.join(LOCKFILE_FILENAME)).expect("read lock after");
    assert_eq!(lock_before, lock_after, "woof.lock must be deterministic");

    // Verify `woof check` passes.
    let check_report = ops::check(&project_dir, &store).await.expect("check passes");
    assert_eq!(check_report.verified_packages, 3);

    // Shut down mock HTTP server completely and test OFFLINE + FROZEN install from warm CAS!
    server.stop();

    let clean_report = ops::clean(&project_dir, &store).expect("clean");
    assert!(clean_report.removed_packages_dir);
    assert!(!project_dir.join(PACKAGES_DIR_NAME).exists());

    // `.luaurc` after clean must still preserve user alias `lune` and drop managed aliases.
    let luaurc_cleaned: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(project_dir.join(".luaurc")).expect("read luaurc"))
            .expect("parse luaurc");
    assert_eq!(luaurc_cleaned["aliases"]["lune"], "~/.lune/.typedefs/0.11.1/");
    assert!(luaurc_cleaned["aliases"].get("truemyth").is_none());

    // Now install `--frozen --offline` with zero network!
    let offline_report = ops::install(
        &project_dir,
        &store,
        InstallOptions { frozen: true, offline: true, dry_run: false, link_mode: LinkMode::Auto },
    )
    .await
    .expect("offline frozen warm-cache install must succeed");
    assert_eq!(offline_report.package_count, 3);
    assert!(project_dir.join("luau_packages/wow-types/wow-forever.d.luau").is_file());

    // Verify `woof check` still passes after offline restore.
    ops::check(&project_dir, &store).await.expect("check passes after offline install");

    // Cold offline install into a brand-new empty store MUST fail closed with OfflineCacheMiss.
    let cold_store = Store::open(tmp.path().join("cold-store")).expect("open cold store");
    let err = ops::install(
        &project_dir,
        &cold_store,
        InstallOptions { frozen: true, offline: true, dry_run: false, link_mode: LinkMode::Auto },
    )
    .await
    .expect_err("cold offline install must fail");
    assert!(matches!(err, WoofError::OfflineCacheMiss { .. }));
}

#[tokio::test]
async fn sha256_mismatch_fails_closed_without_polluting_cas_or_workspace() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Store::open(tmp.path().join("store")).expect("open store");
    let project_dir = tmp.path().join("proj");
    fs::create_dir_all(&project_dir).expect("mkdir");

    let payload = build_zip_bytes(&[("init.luau", b"return 'tampered'\n")]);
    let mut routes = BTreeMap::new();
    routes.insert("/pkg.zip".to_owned(), payload);
    let server = MockHttpServer::start(routes).await;

    let wrong_sha = "0".repeat(64);
    fs::write(
        project_dir.join("woof.toml"),
        format!(
            "[package]\nname = \"proj\"\n\n[dependencies]\npkg = {{ url = \"{}/pkg.zip\", sha256 = \"{wrong_sha}\" }}\n",
            server.base_url
        ),
    )
    .expect("write manifest");

    let err = ops::install(&project_dir, &store, InstallOptions::default())
        .await
        .expect_err("hash mismatch must fail closed");
    assert!(matches!(err, WoofError::HashMismatch { .. }));
    assert!(!project_dir.join(PACKAGES_DIR_NAME).exists());
    assert!(!store.blob_path(&wrong_sha).exists());

    server.stop();
}

#[tokio::test]
async fn zip_slip_archive_rejected_during_install() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Store::open(tmp.path().join("store")).expect("open store");
    let project_dir = tmp.path().join("proj");
    fs::create_dir_all(&project_dir).expect("mkdir");

    let evil_zip = build_zip_bytes(&[("../escaped.luau", b"return 'pwned'\n")]);
    let evil_sha = sha256_hex(&evil_zip);
    let mut routes = BTreeMap::new();
    routes.insert("/evil.zip".to_owned(), evil_zip);
    let server = MockHttpServer::start(routes).await;

    fs::write(
        project_dir.join("woof.toml"),
        format!(
            "[package]\nname = \"proj\"\n\n[dependencies]\nevil = {{ url = \"{}/evil.zip\", sha256 = \"{evil_sha}\" }}\n",
            server.base_url
        ),
    )
    .expect("write manifest");

    let err =
        ops::install(&project_dir, &store, InstallOptions::default()).await.expect_err("zip-slip must be rejected");
    assert!(matches!(err, WoofError::ArchiveSecurity { .. }));
    assert!(!project_dir.join("escaped.luau").exists());
    assert!(!tmp.path().join("escaped.luau").exists());

    server.stop();
}

#[tokio::test]
async fn linked_transitive_local_package_has_a_checkable_slot() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let root = project.path();
    fs::create_dir(root.join("parent")).expect("parent dir");
    fs::create_dir(root.join("leaf")).expect("leaf dir");
    fs::write(root.join("woof.toml"), "[package]\nname = \"app\"\n[dependencies]\nparent = { path = \"parent\" }\n")
        .expect("root manifest");
    fs::write(
        root.join("parent/woof.toml"),
        "[package]\nname = \"parent\"\n[dependencies]\nleaf = { path = \"../leaf\" }\n",
    )
    .expect("parent manifest");
    let leaf = root.join("leaf/init.luau");

    for mode in [LinkMode::Auto, LinkMode::Hardlink] {
        fs::write(&leaf, "return 1\n").expect("local module");
        let opts = InstallOptions { offline: true, link_mode: mode, ..InstallOptions::default() };
        ops::install(root, &store, opts).await.expect("install local transitive dependency");
        ops::check(root, &store).await.expect("a successful install must check");
        let lock = Lockfile::load(&root.join(LOCKFILE_FILENAME)).expect("load lock");
        let item = lock.find_by_id("path:leaf").expect("transitive leaf");
        let installed_leaf = root.join(item.effective_package_dir());
        assert!(is_reparse_or_symlink(&installed_leaf).expect("inspect installed leaf link"));
        assert_eq!(
            fs::canonicalize(&installed_leaf).expect("canonical slot"),
            fs::canonicalize(root.join("leaf")).expect("canonical source")
        );
        assert!(!root.join("luau_packages/leaf").exists(), "must not expose a root alias");
        fs::write(&leaf, "return 2\n").expect("edit the actual local module");
        let err = ops::check(root, &store).await.expect_err("check must notice a changed local tree");
        assert!(matches!(err, WoofError::LockfileDrift(_)));
        ops::clean(root, &store).expect("clean linked install");
        assert!(!installed_leaf.exists());
        assert_eq!(fs::read_to_string(&leaf).expect("read untouched source"), "return 2\n");
    }
}

#[tokio::test]
async fn conflicting_transitive_local_slots_do_not_modify_the_sources() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let root = project.path();
    fs::write(
        root.join("woof.toml"),
        "[package]\nname = \"app\"\n[dependencies]\na = { path = \"a\" }\nb = { path = \"b\" }\n",
    )
    .expect("root manifest");
    for parent in ["a", "b"] {
        let dir = root.join(parent);
        fs::create_dir_all(dir.join("leaf")).expect("create local dirs");
        fs::write(dir.join("leaf/init.luau"), "return {}\n").expect("same content");
        fs::write(
            dir.join("woof.toml"),
            format!("[package]\nname = \"{parent}\"\n[dependencies]\nleaf = {{ path = \"leaf\" }}\n"),
        )
        .expect("parent manifest");
    }

    let err = ops::install(root, &store, InstallOptions { offline: true, ..InstallOptions::default() })
        .await
        .expect_err("distinct sources cannot both own the linked slot");
    assert!(matches!(err, WoofError::InvalidOperation(message) if message.contains("virtual slot")));
    assert!(!root.join(LOCKFILE_FILENAME).exists());
    ops::clean(root, &store).expect("remove partial package tree");
    for src in ["a/leaf/init.luau", "b/leaf/init.luau"] {
        assert_eq!(fs::read_to_string(root.join(src)).expect("preserved local source"), "return {}\n");
    }
}

#[tokio::test]
async fn windows_junction_safe_local_dep_install_clean_and_store_prune() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Store::open(tmp.path().join("store")).expect("open store");

    // Local sibling library with a transitive child library.
    let child_dir = tmp.path().join("child-lib");
    fs::create_dir_all(child_dir.join("src")).expect("mkdir child");
    fs::write(
        child_dir.join("woof.toml"),
        "[package]\nname = \"child-lib\"\nversion = \"0.1.0\"\nentry = \"src/init.luau\"\n",
    )
    .expect("write child manifest");
    fs::write(child_dir.join("src/init.luau"), "return { child = true }\n").expect("write child");

    let parent_dir = tmp.path().join("parent-lib");
    fs::create_dir_all(parent_dir.join("src")).expect("mkdir parent");
    fs::write(
        parent_dir.join("woof.toml"),
        "[package]\nname = \"parent-lib\"\nversion = \"0.1.0\"\nentry = \"src/init.luau\"\n\n[dependencies]\nchild = { path = \"../child-lib\" }\n",
    )
    .expect("write parent manifest");
    fs::write(parent_dir.join("src/init.luau"), "return { parent = true }\n").expect("write parent");

    // Also add an unused orphan blob in the CAS store to verify `woof store prune`.
    let (orphan_sha, orphan_path) = store.put_blob_bytes("orphan", b"unused-bytes", None).expect("put orphan");
    assert!(orphan_path.is_file());

    let project_dir = tmp.path().join("app");
    fs::create_dir_all(&project_dir).expect("mkdir app");
    fs::write(
        project_dir.join("woof.toml"),
        "[package]\nname = \"app\"\n\n[dependencies]\nparent = { path = \"../parent-lib\", subpath = \"src\" }\n",
    )
    .expect("write app manifest");

    let report =
        ops::install(&project_dir, &store, InstallOptions::default()).await.expect("install local + transitive");
    assert_eq!(report.package_count, 2);
    assert_eq!(report.direct_count, 1);

    let link_path = project_dir.join("luau_packages/parent");
    assert!(
        is_reparse_or_symlink(&link_path).expect("reparse/symlink check"),
        "expected junction/symlink at {}",
        link_path.display()
    );
    assert!(link_path.join("src/init.luau").is_file());

    // `woof clean` MUST remove `luau_packages/` without harming `../parent-lib`!
    ops::clean(&project_dir, &store).expect("clean");
    assert!(!project_dir.join(PACKAGES_DIR_NAME).exists());
    assert!(
        parent_dir.join("src/init.luau").is_file(),
        "local path dependency target MUST remain intact after junction-safe clean"
    );

    // `woof store prune` MUST collect the unreferenced orphan blob.
    let prune = ops::store_prune(&store).expect("prune");
    assert_eq!(prune.removed_blobs, 1);
    assert!(!store.blob_path(&orphan_sha).exists());
}

#[tokio::test]
async fn detects_dependency_cycle_and_supports_workspace_members() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = Store::open(tmp.path().join("store")).expect("open store");

    // 1. Cycle test: a -> b -> a
    let a_dir = tmp.path().join("cycle-a");
    let b_dir = tmp.path().join("cycle-b");
    fs::create_dir_all(&a_dir).expect("mkdir a");
    fs::create_dir_all(&b_dir).expect("mkdir b");
    fs::write(a_dir.join("woof.toml"), "[package]\nname = \"a\"\n\n[dependencies]\nb = { path = \"../cycle-b\" }\n")
        .expect("write a");
    fs::write(b_dir.join("woof.toml"), "[package]\nname = \"b\"\n\n[dependencies]\na = { path = \"../cycle-a\" }\n")
        .expect("write b");

    let err = ops::lock(&a_dir, &store, LockOptions { offline: true }).await.expect_err("cycle must error");
    assert!(matches!(err, WoofError::DependencyCycle(_)));

    // 2. Workspace members test
    let ws_root = tmp.path().join("ws");
    let pkg_shared = ws_root.join("packages/shared");
    let pkg_member = ws_root.join("packages/member-a");
    fs::create_dir_all(pkg_shared.join("src")).expect("mkdir shared");
    fs::create_dir_all(pkg_member.join("src")).expect("mkdir member");
    fs::write(pkg_shared.join("src/init.luau"), "return 42\n").expect("write shared luau");
    fs::write(pkg_shared.join("woof.toml"), "[package]\nname = \"shared\"\nentry = \"src/init.luau\"\n")
        .expect("write shared toml");
    fs::write(
        pkg_member.join("woof.toml"),
        "[package]\nname = \"member-a\"\n\n[dependencies]\nshared = { path = \"../shared\", subpath = \"src\" }\n",
    )
    .expect("write member toml");
    fs::write(ws_root.join("woof.toml"), "[workspace]\nmembers = [\"packages/*\"]\n").expect("write root ws toml");

    let install_res = ops::install(&ws_root, &store, InstallOptions::default()).await.expect("workspace install");
    assert_eq!(install_res.package_count, 1);
    assert!(ws_root.join("luau_packages/shared/src/init.luau").is_file());
}

#[test]
fn cli_binary_init_and_store_path_smoke_test() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project_dir = tmp.path().join("my-addon");
    let store_dir = tmp.path().join("store");
    let bin = Path::new(env!("CARGO_BIN_EXE_woof"));

    let out = Command::new(bin)
        .args([
            "-C",
            project_dir.to_str().expect("utf8 path"),
            "--store-dir",
            store_dir.to_str().expect("utf8 path"),
            "init",
            "--name",
            "my-addon",
            "--kind",
            "addon",
            "--target",
            "wow",
        ])
        .output()
        .expect("run woof init");
    assert!(out.status.success(), "woof init failed: {}", String::from_utf8_lossy(&out.stderr));
    let toml_text = fs::read_to_string(project_dir.join("woof.toml")).expect("read woof.toml");
    assert!(toml_text.contains("name = \"my-addon\""));
    assert!(toml_text.contains("kind = \"addon\""));
    assert!(toml_text.contains("target = \"wow\""));

    // Verify `woof-core::ops::init` rejects overwrite without `--force`.
    let dup = ops::init(
        &project_dir,
        &InitOptions {
            name: Some("my-addon".to_owned()),
            kind: PackageKind::Addon,
            target: TargetRuntime::Wow,
            workspace: false,
            force: false,
        },
    );
    dup.unwrap_err();

    let store_path_out = Command::new(bin)
        .args(["--store-dir", store_dir.to_str().expect("utf8 path"), "store", "path"])
        .output()
        .expect("run woof store path");
    assert!(store_path_out.status.success());
    assert_eq!(String::from_utf8_lossy(&store_path_out.stdout).trim(), store_dir.to_str().expect("utf8 path"));
}

#[tokio::test]
async fn a_direct_alias_takes_precedence_over_the_first_transitive_alias() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let options = InstallOptions { offline: true, ..InstallOptions::default() };
    let root = project.path();
    for name in ["parent", "leaf"] {
        fs::create_dir(root.join(name)).expect("create local package");
    }
    fs::write(root.join("leaf/init.luau"), "return {}\n").expect("leaf module");
    fs::write(
        root.join("parent/woof.toml"),
        "[package]\nname = \"parent\"\n[dependencies]\ninner_leaf = { path = \"../leaf\" }\n",
    )
    .expect("parent manifest");

    for parent_alias in ["a_parent", "zz_parent"] {
        fs::write(
            root.join("woof.toml"),
            format!("[package]\nname = \"app\"\n[dependencies]\n{parent_alias} = {{ path = \"parent\" }}\nz_leaf = {{ path = \"leaf\" }}\n"),
        )
        .expect("root manifest");
        let report = ops::install(root, &store, options).await.expect("install local diamond");
        let lock = Lockfile::load(&root.join(LOCKFILE_FILENAME)).expect("load lockfile");
        let leaf = lock.find_by_id("path:leaf").expect("leaf in lockfile");
        let parent = lock.find_by_id("path:parent").expect("parent in lockfile");
        assert!(leaf.direct);
        assert_eq!(leaf.alias, "z_leaf");
        assert_eq!(parent.dependency_aliases.get("inner_leaf").map(String::as_str), Some("path:leaf"));
        assert!(root.join("luau_packages/z_leaf/init.luau").is_file());
        assert!(!root.join("luau_packages/inner_leaf").exists());
        assert_eq!(report.graph.aliases.get("z_leaf").map(String::as_str), Some("./luau_packages/z_leaf"));
        assert!(!report.graph.aliases.contains_key("inner_leaf"));
        let luaurc: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(".luaurc")).expect("read .luaurc")).expect("parse .luaurc");
        assert_eq!(luaurc["aliases"]["z_leaf"], "./luau_packages/z_leaf");
        assert!(luaurc["aliases"].get("inner_leaf").is_none());
        ops::check(root, &store).await.expect("verify promoted install");
    }
}

#[tokio::test]
async fn distinct_top_level_aliases_for_one_package_fail_before_replacing_install() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let options = InstallOptions { offline: true, ..InstallOptions::default() };
    let root = project.path();
    fs::create_dir(root.join("dep")).expect("create local package");
    fs::write(root.join("dep/init.luau"), "return {}\n").expect("module");
    fs::write(root.join("woof.toml"), "[package]\nname = \"app\"\n[dependencies]\nkeep = { path = \"dep\" }\n")
        .expect("first manifest");
    ops::install(root, &store, options).await.expect("install one alias");
    let installed_lock = root.join(PACKAGES_DIR_NAME).join(INSTALLED_LOCK_FILENAME);
    let original = fs::read(&installed_lock).expect("read installed lock");
    let luaurc_path = root.join(".luaurc");
    let original_config = fs::read(&luaurc_path).expect("read original .luaurc");

    fs::write(
        root.join("woof.toml"),
        "[package]\nname = \"app\"\n[dependencies]\nkeep = { path = \"dep\" }\nnew = { path = \"dep\" }\n",
    )
    .expect("manifest with ambiguous aliases");
    let err = ops::install(root, &store, options).await.expect_err("cannot silently drop a direct alias");
    assert!(matches!(err, WoofError::ManifestInvalid { message, .. }
        if message.contains("path:dep") && message.contains("'keep'") && message.contains("'new'")));
    assert_eq!(fs::read(&installed_lock).expect("read preserved installed lock"), original);
    assert_eq!(fs::read(luaurc_path).expect("read preserved .luaurc"), original_config);
    assert!(root.join("luau_packages/keep/init.luau").is_file());
    assert!(!root.join("luau_packages/new").exists());
}

#[tokio::test]
async fn workspace_rejects_case_distinct_direct_aliases_before_install() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let options = InstallOptions { offline: true, ..InstallOptions::default() };
    let root = project.path();
    for (dir, value) in [("dep1", "return 1\n"), ("dep2", "return 2\n")] {
        fs::create_dir(root.join(dir)).expect("dependency directory");
        fs::write(root.join(dir).join("init.luau"), value).expect("module");
    }
    fs::create_dir(root.join("member")).expect("member directory");
    fs::write(root.join("member/woof.toml"), "[package]\nname = \"member\"\n").expect("member manifest");
    fs::write(
        root.join("woof.toml"),
        "[workspace]\nmembers = [\"member\"]\n[dependencies]\nKeep = { path = \"dep1\" }\n",
    )
    .expect("root manifest");
    ops::install(root, &store, options).await.expect("install prior valid alias");
    ops::check(root, &store).await.expect("verify prior install");
    let paths = [
        root.join(LOCKFILE_FILENAME),
        root.join(PACKAGES_DIR_NAME).join(INSTALLED_LOCK_FILENAME),
        root.join(".luaurc"),
    ];
    let before = paths.each_ref().map(|path| fs::read(path).expect("read prior metadata"));

    for (root_alias, member_alias) in [("Lib", "lib"), ("lib", "Lib")] {
        fs::write(
            root.join("woof.toml"),
            format!("[workspace]\nmembers = [\"member\"]\n[dependencies]\n{root_alias} = {{ path = \"dep1\" }}\n"),
        )
        .expect("conflicting root");
        fs::write(
            root.join("member/woof.toml"),
            format!("[package]\nname = \"member\"\n[dependencies]\n{member_alias} = {{ path = \"../dep2\" }}\n"),
        )
        .expect("conflicting member");
        let err = ops::install(root, &store, options).await.expect_err("case-insensitive aliases conflict");
        assert!(
            matches!(err, WoofError::ManifestInvalid { message, .. } if message.contains("Lib") && message.contains("lib") && message.contains("case-insensitive"))
        );
        assert_eq!(paths.each_ref().map(|path| fs::read(path).expect("read preserved metadata")), before);
        assert_eq!(
            fs::read_to_string(root.join("luau_packages/Keep/init.luau")).expect("read preserved module"),
            "return 1\n"
        );
        assert!(!root.join("luau_packages/Lib").exists());
        assert!(!root.join("luau_packages/lib").exists());
    }

    fs::write(
        root.join("woof.toml"),
        "[workspace]\nmembers = [\"member\"]\n[dependencies]\nKeep = { path = \"dep1\" }\n",
    )
    .expect("restore root alias");
    fs::write(
        root.join("member/woof.toml"),
        "[package]\nname = \"member\"\n[dependencies]\nKeep = { path = \"../dep1\" }\n",
    )
    .expect("share exact alias");
    ops::install(root, &store, options).await.expect("same spelling and source remain valid");
    ops::check(root, &store).await.expect("verify shared alias");
}

#[tokio::test]
async fn workspace_members_can_share_one_direct_alias() {
    let project = tempfile::tempdir().expect("project dir");
    let store_dir = tempfile::tempdir().expect("store dir");
    let store = Store::open(store_dir.path().to_path_buf()).expect("open store");
    let root = project.path();
    fs::create_dir(root.join("dep")).expect("dependency directory");
    fs::write(root.join("dep/init.luau"), "return {}\n").expect("module");
    fs::write(root.join("woof.toml"), "[workspace]\nmembers = [\"members/*\"]\n").expect("workspace manifest");
    for member in ["a", "b"] {
        let dir = root.join("members").join(member);
        fs::create_dir_all(&dir).expect("member directory");
        fs::write(
            dir.join("woof.toml"),
            format!("[package]\nname = \"{member}\"\n[dependencies]\nshared = {{ path = \"../../dep\" }}\n"),
        )
        .expect("member manifest");
    }
    let report = ops::install(root, &store, InstallOptions { offline: true, ..InstallOptions::default() })
        .await
        .expect("members can use the same alias");
    assert_eq!(report.direct_count, 1);
    assert_eq!(report.graph.aliases.get("shared").map(String::as_str), Some("./luau_packages/shared"));
    ops::check(root, &store).await.expect("verify shared alias");
}

#[tokio::test]
async fn transitive_deps_emit_nested_luaurc_and_pass_integrity_check() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project_dir = tmp.path().join("app");
    let store_dir = tmp.path().join("store");
    fs::create_dir_all(&project_dir).expect("mkdir app");

    let tail_zip = build_zip_bytes(&[("tail-1.0.0/src/init.luau", b"return { value = 42 }\n")]);
    let tail_sha = sha256_hex(&tail_zip);
    let tail_server = MockHttpServer::start(BTreeMap::from([
        ("/org/tail/releases/download/v1.0.0/tail-1.0.0.zip".to_owned(), tail_zip),
        (
            "/org/tail/releases/download/v1.0.0/SHA256SUMS".to_owned(),
            format!("{tail_sha}  tail-1.0.0.zip\n").into_bytes(),
        ),
    ]))
    .await;

    let leaf_manifest = format!(
        "[package]\nname = \"leaf\"\nversion = \"1.0.0\"\n[dependencies]\n         tail = {{ github = \"org/tail\", tag = \"v1.0.0\", asset = \"tail-1.0.0.zip\", subpath = \"src\", strip_prefix = true, github_base_url = \"{}\" }}\n",
        tail_server.base_url
    );
    let leaf_zip = build_zip_bytes(&[
        ("leaf-1.0.0/src/init.luau", b"return require(\"@tail\")\n"),
        ("leaf-1.0.0/woof.toml", leaf_manifest.as_bytes()),
    ]);
    let leaf_sha = sha256_hex(&leaf_zip);

    // Start mock server first so pkg A's manifest can point to its base_url.
    let mut routes = BTreeMap::new();
    routes.insert("/org/zleaf/releases/download/v1.0.0/leaf-1.0.0.zip".to_owned(), leaf_zip);
    routes.insert(
        "/org/zleaf/releases/download/v1.0.0/SHA256SUMS".to_owned(),
        format!("{leaf_sha}  leaf-1.0.0.zip\n").into_bytes(),
    );
    let leaf_server = MockHttpServer::start(routes).await;

    // Package A depends on Package B under alias `inner_leaf`.
    let pkg_a_toml = format!(
        "[package]\nname = \"mid\"\nversion = \"1.0.0\"\n\n\
         [dependencies]\n\
         inner_leaf = {{ github = \"org/zleaf\", tag = \"v1.0.0\", asset = \"leaf-1.0.0.zip\", subpath = \"src\", strip_prefix = true, github_base_url = \"{}\" }}\n",
        leaf_server.base_url
    );
    let mid_zip = build_zip_bytes(&[
        ("mid-1.0.0/src/init.luau", b"local Leaf = require(\"@inner_leaf\")\nreturn Leaf\n"),
        ("mid-1.0.0/woof.toml", pkg_a_toml.as_bytes()),
    ]);
    let mid_sha = sha256_hex(&mid_zip);

    let mut mid_routes = BTreeMap::new();
    mid_routes.insert("/org/mid/releases/download/v1.0.0/mid-1.0.0.zip".to_owned(), mid_zip);
    mid_routes.insert(
        "/org/mid/releases/download/v1.0.0/SHA256SUMS".to_owned(),
        format!("{mid_sha}  mid-1.0.0.zip\n").into_bytes(),
    );
    let mid_server = MockHttpServer::start(mid_routes).await;

    fs::write(
        project_dir.join("woof.toml"),
        format!(
            "[package]\nname = \"app\"\n\n\
             [dependencies]\n\
             mid = {{ github = \"org/mid\", tag = \"v1.0.0\", asset = \"mid-1.0.0.zip\", subpath = \"src\", strip_prefix = true, github_base_url = \"{}\" }}\n",
            mid_server.base_url
        ),
    )
    .expect("write root woof.toml");

    let store = Store::open(store_dir.clone()).expect("open store");
    let report = ops::install(&project_dir, &store, InstallOptions::default()).await.expect("install");
    assert_eq!(report.package_count, 3);
    assert_eq!(report.direct_count, 1);

    // Direct package `mid` has nested deps so it uses `<slot>/pkg/` with `.luaurc` above `pkg/`.
    assert!(project_dir.join("luau_packages/mid/pkg/src/init.luau").is_file());
    assert!(project_dir.join("luau_packages/mid/luau_packages/inner_leaf/pkg/src/init.luau").is_file());

    let nested_luaurc: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(project_dir.join("luau_packages/mid/.luaurc")).expect("read nested .luaurc"),
    )
    .expect("parse nested .luaurc");
    assert_eq!(nested_luaurc["aliases"]["inner_leaf"], "./luau_packages/inner_leaf/pkg/src");

    let root_luaurc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(project_dir.join(".luaurc")).expect("read root .luaurc"))
            .expect("parse root .luaurc");
    assert_eq!(root_luaurc["aliases"]["mid"], "./luau_packages/mid/pkg/src");
    assert!(root_luaurc["aliases"].get("inner_leaf").is_none());

    // `woof.lock` carries `package_dir`, `alias_target`, and `dependency_aliases`.
    let lock = Lockfile::load(&project_dir.join(LOCKFILE_FILENAME)).expect("load lock");
    let mid_pkg = lock.packages.iter().find(|p| p.alias == "mid").expect("mid pkg");
    assert_eq!(mid_pkg.package_dir.as_deref(), Some("luau_packages/mid/pkg"));
    assert_eq!(mid_pkg.alias_target.as_deref(), Some("luau_packages/mid/pkg/src"));
    assert!(mid_pkg.dependency_aliases.contains_key("inner_leaf"));

    // Integrity check passes on transitive packages (untouched CAS tree under `pkg/`).
    let checked = ops::check(&project_dir, &store).await.expect("woof check passes");
    assert_eq!(checked.verified_packages, 3);

    // Tampering with `luau_packages/.woof.lock` fails `woof check`.
    fs::write(project_dir.join(PACKAGES_DIR_NAME).join(INSTALLED_LOCK_FILENAME), "# drifted\n")
        .expect("corrupt receipt");
    ops::check(&project_dir, &store).await.unwrap_err();

    mid_server.stop();
    leaf_server.stop();
    tail_server.stop();

    let output = Command::new(env!("CARGO_BIN_EXE_woof"))
        .arg("--manifest-dir")
        .arg(&project_dir)
        .arg("--store-dir")
        .arg(&store_dir)
        .args(["install", "--offline", "--frozen", "--link-mode", "copy"])
        .output()
        .expect("run copy install CLI");
    assert!(output.status.success(), "copy install: {}", String::from_utf8_lossy(&output.stderr));
    let copied_mid = project_dir.join("luau_packages/mid");
    assert!(!is_reparse_or_symlink(&copied_mid).expect("inspect copy"));
    let copied_leaf = copied_mid.join("luau_packages/inner_leaf");
    assert!(copied_leaf.join("pkg/src/init.luau").is_file(), "mid's alias must point at its copied dependency");
    assert!(!is_reparse_or_symlink(&copied_leaf).expect("inspect copied dependency"));
    let copied_luaurc: serde_json::Value =
        serde_json::from_slice(&fs::read(copied_leaf.join(".luaurc")).expect("read leaf aliases"))
            .expect("parse leaf aliases");
    assert_eq!(copied_luaurc["aliases"]["tail"], "./luau_packages/tail/src");
    assert!(copied_leaf.join("luau_packages/tail/src/init.luau").is_file(), "child wrapper must include grandchild");
    ops::check(&project_dir, &store).await.expect("copy layout integrity");
}

#[test]
fn invalid_alias_configuration_does_not_replace_existing_install() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    let store = tmp.path().join("store");
    for (dep, code) in [("first", "return 1\n"), ("second", "return 2\n")] {
        let dir = project.join(dep);
        fs::create_dir_all(&dir).expect("create dependency");
        fs::write(dir.join("init.luau"), code).expect("write dependency");
    }

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(&store)
            .args(args)
            .output()
            .expect("run woof")
    };
    let write_manifest = |dep: &str| {
        let text = format!("[package]\nname = \"app\"\n[dependencies]\nlib = {{ path = \"{dep}\" }}\n");
        fs::write(project.join("woof.toml"), text).expect("write manifest");
    };
    let install = ["install", "--offline", "--link-mode", "copy"];
    write_manifest("first");
    let out = run(&install);
    assert!(out.status.success(), "first install: {}", String::from_utf8_lossy(&out.stderr));
    let lock_path = project.join(LOCKFILE_FILENAME);
    let stamp_path = project.join(PACKAGES_DIR_NAME).join(INSTALLED_LOCK_FILENAME);
    let old_lock = fs::read(&lock_path).expect("read original lock");
    let old_stamp = fs::read(&stamp_path).expect("read original stamp");
    let old_luaurc = fs::read(project.join(".luaurc")).expect("read original alias file");

    write_manifest("second");
    for invalid_alias_file in ["{", r#"{"aliases":[]}"#] {
        fs::write(project.join(".luaurc"), invalid_alias_file).expect("write invalid alias configuration");
        let out = run(&install);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains(".luaurc"));
        assert_eq!(fs::read(&lock_path).expect("project lock survives"), old_lock);
        assert_eq!(fs::read(&stamp_path).expect("installed stamp survives"), old_stamp);
        assert_eq!(
            fs::read_to_string(project.join("luau_packages/lib/init.luau")).expect("old package survives"),
            "return 1\n"
        );
    }

    fs::write(project.join(".luaurc"), old_luaurc).expect("repair alias file");
    let out = run(&install);
    assert!(out.status.success(), "retry install: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        fs::read_to_string(project.join("luau_packages/lib/init.luau")).expect("read replaced package"),
        "return 2\n"
    );
}

#[cfg(unix)]
#[test]
fn read_only_luaurc_does_not_replace_existing_install() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    let store = tmp.path().join("store");
    fs::create_dir_all(project.join("dep")).expect("create dependency");
    fs::write(project.join("dep/init.luau"), "return 1\n").expect("write dependency");
    let write_manifest = |alias: &str| {
        fs::write(
            project.join("woof.toml"),
            format!("[package]\nname = \"app\"\n[dependencies]\n{alias} = {{ path = \"dep\" }}\n"),
        )
        .expect("write manifest");
    };
    let run_install = || {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(&store)
            .args(["install", "--offline", "--link-mode", "copy"])
            .output()
            .expect("run woof")
    };

    write_manifest("oldlib");
    let luaurc = project.join(".luaurc");
    fs::write(&luaurc, r#"{"aliases":{"user":"./custom"}}"#).expect("write user aliases");
    assert!(run_install().status.success());
    let lock = project.join(LOCKFILE_FILENAME);
    let receipt = project.join(PACKAGES_DIR_NAME).join(INSTALLED_LOCK_FILENAME);
    let old_lock = fs::read(&lock).expect("read old project lock");
    let old_receipt = fs::read(&receipt).expect("read old receipt");
    let old_luaurc = fs::read(&luaurc).expect("read old aliases");

    write_manifest("newlib");
    fs::set_permissions(&luaurc, fs::Permissions::from_mode(0o444)).expect("make aliases read-only");
    // Root or a filesystem that ignores mode bits cannot exercise this fixture.
    if fs::OpenOptions::new().write(true).open(&luaurc).is_ok() {
        return;
    }
    let out = run_install();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains(".luaurc"));
    assert_eq!(fs::read(&luaurc).expect("read preserved aliases"), old_luaurc);
    assert_eq!(fs::read(lock).expect("read preserved project lock"), old_lock);
    assert_eq!(fs::read(receipt).expect("read preserved receipt"), old_receipt);
    assert!(project.join("luau_packages/oldlib/init.luau").is_file());
    assert!(!project.join("luau_packages/newlib").exists());

    fs::set_permissions(&luaurc, fs::Permissions::from_mode(0o644)).expect("allow alias updates");
    assert!(run_install().status.success());
    let aliases: serde_json::Value =
        serde_json::from_slice(&fs::read(luaurc).expect("read new aliases")).expect("parse new aliases");
    assert!(aliases["aliases"].get("oldlib").is_none());
    assert_eq!(aliases["aliases"]["newlib"], "./luau_packages/newlib");
    assert_eq!(aliases["aliases"]["user"], "./custom");
}

fn assert_frozen_receipt(preserve_formatting: bool) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    let dep = project.join("dep");
    fs::create_dir_all(&dep).expect("create dependency");
    let source_path = dep.join("init.luau");
    fs::write(&source_path, "return 1\n").expect("write dependency");
    fs::write(project.join("woof.toml"), "[package]\nname = 'app'\n[dependencies]\nlib = { path = 'dep' }\n")
        .expect("write manifest");
    let store = tmp.path().join("store");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(&store)
            .args(args)
            .output()
            .expect("run woof")
    };
    let successful = |args: &[&str]| {
        let out = run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    successful(&["install", "--offline", "--link-mode", "copy"]);
    let root_lock = project.join(LOCKFILE_FILENAME);
    let receipt = project.join(PACKAGES_DIR_NAME).join(INSTALLED_LOCK_FILENAME);
    let installed = project.join(PACKAGES_DIR_NAME).join("lib/init.luau");
    let mut expected = fs::read(&root_lock).expect("read canonical root lock");
    if preserve_formatting {
        expected.extend_from_slice(b"\n# Keep this comment verbatim.\n");
        fs::write(&root_lock, &expected).expect("write non-canonical root lock");
    }

    let frozen = ["install", "--offline", "--frozen", "--link-mode", "copy"];
    successful(&frozen);
    assert_eq!(fs::read(&root_lock).expect("read unchanged root lock"), expected);
    assert_eq!(fs::read(&receipt).expect("read installed receipt"), expected);
    successful(&["check"]);

    fs::write(source_path, "return 2\n").expect("change local dependency");
    let failure = run(&frozen);
    assert!(!failure.status.success(), "frozen install accepted changed dependency");
    assert!(String::from_utf8_lossy(&failure.stderr).contains("woof.lock"));
    assert_eq!(fs::read(&root_lock).expect("read root lock after rejection"), expected);
    assert_eq!(fs::read(&receipt).expect("read preserved receipt"), expected);
    assert_eq!(fs::read_to_string(installed).expect("read preserved installation"), "return 1\n");
}

#[test]
fn frozen_install_stamps_canonical_lock_verbatim() {
    assert_frozen_receipt(false);
}

#[test]
fn frozen_install_stamps_noncanonical_lock_verbatim() {
    assert_frozen_receipt(true);
}
