use std::fs;
use std::io::{Cursor, Write as _};
use std::path::Path;
use std::process::Command;

use sha2::{Digest as _, Sha256};
use woof_core::link::safe_remove_dir_all;
use zip::write::SimpleFileOptions;

#[expect(clippy::expect_used, reason = "failure to construct a test fixture must fail the test")]
fn archive(dir: &Path, name: &str, entries: &[(&str, &[u8])]) -> String {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for &(path, bytes) in entries {
        zip.start_file(path, SimpleFileOptions::default()).expect("start fixture file");
        zip.write_all(bytes).expect("write fixture file");
    }
    let buffer = zip.finish().expect("finish fixture zip").into_inner();
    let file = dir.join(format!("{name}.zip"));
    let sha = format!("{:x}", Sha256::digest(&buffer));
    fs::write(&file, buffer).expect("write fixture zip");
    let path = file.to_string_lossy().replace('\\', "/");
    format!("{{ url = \"file://{path}\", sha256 = \"{sha}\", strip_prefix = false }}")
}

#[test]
fn check_validates_nested_aliases_and_materialized_edge_payloads() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("app");
    let store = tmp.path().join("store");
    fs::create_dir(&project).expect("mkdir project");

    let leaf_source = archive(tmp.path(), "leaf", &[("init.luau", b"return 42\n")]);
    let parent_manifest = format!("[package]\nname = \"parent\"\n[dependencies]\nleaf = {leaf_source}\n");
    let parent_source = archive(
        tmp.path(),
        "parent",
        &[("init.luau", b"return require(\"@leaf\")\n"), ("woof.toml", parent_manifest.as_bytes())],
    );
    fs::write(
        project.join("woof.toml"),
        format!("[package]\nname = \"app\"\n[dependencies]\nparent = {parent_source}\n"),
    )
    .expect("write project manifest");

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(&store)
            .args(args)
            .output()
            .expect("run CLI")
    };
    let output = run(&["install", "--offline"]);
    assert!(output.status.success(), "install: {}", String::from_utf8_lossy(&output.stderr));
    let expect_ok = || {
        let out = run(&["check"]);
        assert!(out.status.success(), "check: {}", String::from_utf8_lossy(&out.stderr));
    };
    let expect_failure = |message: &str| {
        let out = run(&["check"]);
        assert!(!out.status.success(), "check accepted {message}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("leaf"));
    };

    let parent = project.join("luau_packages/parent");
    let config = parent.join(".luaurc");
    let nested = parent.join("luau_packages/leaf");
    let config_bytes = fs::read(&config).expect("read generated wrapper config");
    let leaf_bytes = fs::read(nested.join("init.luau")).expect("read linked leaf");
    expect_ok();

    fs::write(&config, r#"{"aliases":{"leaf":"./missing"}}"#).expect("redirect generated alias");
    expect_failure("a misdirected generated alias");
    fs::write(&config, config_bytes).expect("restore generated alias");

    safe_remove_dir_all(&nested).expect("detach installed nested link only");
    expect_failure("a missing nested link");

    // Simulate a valid physical nested copy independently of how an installer produced it.
    // The canonical virtual slot remains intact throughout these two assertions.
    fs::create_dir(&nested).expect("create physical copied edge");
    let file = nested.join("init.luau");
    fs::write(&file, leaf_bytes).expect("write matching physical copy");
    expect_ok();
    fs::write(&file, b"return 100\n").expect("modify copied payload without touching CAS");
    expect_failure("a drifted nested copy");
}

#[test]
fn check_validates_only_woof_managed_aliases_in_the_configured_root_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("app");
    let store = tmp.path().join("store");
    fs::create_dir(&project).expect("mkdir project");
    let lib = archive(tmp.path(), "lib", &[("init.luau", b"return 42\n")]);
    let manifest =
        format!("[package]\nname = \"app\"\n[dependencies]\nlib = {lib}\n[luaurc]\npath = \"root.luaurc\"\n");
    fs::write(project.join("woof.toml"), &manifest).expect("write project manifest");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(&store)
            .args(args)
            .output()
            .expect("run CLI")
    };
    let install = run(&["install", "--offline"]);
    assert!(install.status.success(), "install: {}", String::from_utf8_lossy(&install.stderr));

    let config = project.join("root.luaurc");
    let original = fs::read(&config).expect("remember generated aliases");
    assert!(run(&["check"]).status.success(), "untouched install should check");
    let check_fails = || {
        let out = run(&["check"]);
        assert!(!out.status.success(), "check accepted drifted root aliases");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("root.luaurc") && stderr.contains("lib"), "{stderr}");
    };
    fs::write(&config, r#"{"aliases":{"lib":"./moved"}}"#).expect("redirect root alias");
    check_fails();
    fs::remove_file(&config).expect("remove root alias file");
    check_fails();
    let mut aliases: serde_json::Value = serde_json::from_slice(&original).expect("decode generated aliases");
    aliases["aliases"]["custom"] = serde_json::json!("./unmanaged");
    fs::write(&config, serde_json::to_vec(&aliases).expect("encode aliases")).expect("write unrelated alias");
    assert!(run(&["check"]).status.success(), "unmanaged alias should not affect check");

    fs::write(project.join("woof.toml"), format!("{manifest}sync = false\n")).expect("disable alias syncing");
    assert!(run(&["install", "--offline"]).status.success(), "install with syncing disabled");
    fs::remove_file(config).expect("remove disabled alias file");
    let out = run(&["check"]);
    assert!(out.status.success(), "check with syncing disabled: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn nested_root_aliases_are_relative_to_the_config_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("app");
    let store = tmp.path().join("store");
    let config_dir = project.join("src/nested");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    let config = config_dir.join(".luaurc");
    fs::write(&config, r#"{"languageMode":"strict","aliases":{"custom":"./local"}}"#).expect("write user config");
    let lib = archive(tmp.path(), "lib", &[("init.luau", b"return 42\n")]);
    fs::write(
        project.join("woof.toml"),
        format!("[package]\nname = \"app\"\n[dependencies]\nlib = {lib}\n[luaurc]\npath = \"src/nested/.luaurc\"\n"),
    )
    .expect("write manifest");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(&store)
            .args(args)
            .output()
            .expect("run CLI")
    };
    let install = run(&["install", "--offline"]);
    assert!(install.status.success(), "install: {}", String::from_utf8_lossy(&install.stderr));
    let read_config =
        || serde_json::from_slice::<serde_json::Value>(&fs::read(&config).expect("read config")).expect("parse config");
    let mut value = read_config();
    let target = value["aliases"]["lib"].as_str().expect("managed alias");
    assert_eq!(target, "../../luau_packages/lib");
    assert!(config_dir.join(target).join("init.luau").is_file());
    assert_eq!(value["languageMode"], "strict");
    assert_eq!(value["aliases"]["custom"], "./local");
    let lock = woof_core::lockfile::Lockfile::load(&project.join("woof.lock")).expect("read lock");
    assert_eq!(lock.managed_aliases()["lib"], "./luau_packages/lib");
    assert!(run(&["check"]).status.success());
    value["aliases"]["lib"] = serde_json::json!("./luau_packages/lib");
    fs::write(&config, serde_json::to_vec(&value).expect("serialize drift")).expect("write drift");
    let check = run(&["check"]);
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stderr).contains("../../luau_packages/lib"));
    assert!(run(&["install", "--frozen", "--offline"]).status.success());
    assert_eq!(read_config()["aliases"]["lib"], "../../luau_packages/lib");
    assert!(run(&["check"]).status.success());
}
