#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn woof(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_woof")).current_dir(root).args(args).output().expect("run woof")
}

fn release(alias: &str, base: &str, tag: &str, asset: &str, digest: char) -> String {
    format!(
        "[package]\nname = '{alias}'\n[dependencies]\n{alias} = {{ github = 'owner/repo', github_base_url = '{base}', tag = '{tag}', asset = '{asset}', sha256 = '{}' }}\n",
        digest.to_string().repeat(64)
    )
}

#[test]
fn sync_does_not_copy_release_metadata_between_git_hosts() {
    let work = tempfile::tempdir().expect("create workspace");
    let root = work.path();
    let a = root.join("woof.toml");
    let a1 = release("demo", "https://one.example", "v1.0.0", "one.zip", 'a');
    let original = format!("[workspace]\nmembers = ['other']\n{a1}");
    fs::write(&a, &original).expect("write root manifest");
    fs::create_dir(root.join("other")).expect("create member");
    fs::write(root.join("other/woof.toml"), release("other", "https://two.example", "v2.0.0", "two.zip", 'b'))
        .expect("write member manifest");

    let check = woof(root, &["sync", "--check"]);
    let sync = woof(root, &["sync"]);
    assert!(sync.status.success(), "{sync:?}");
    assert_eq!(fs::read_to_string(&a).expect("read root manifest"), original);
    assert!(check.status.success(), "separate hosts have no version drift: {check:?}");

    let result = woof(root, &["lint"]);
    assert!(result.status.success(), "{result:?}");
    let out = String::from_utf8(result.stdout).expect("decode lint");
    assert!(!out.contains("drift/alias-inconsistent"), "{out}");
}

#[test]
fn sync_groups_a_normalized_base_and_lint_distinguishes_same_alias_on_distinct_hosts() {
    let work = tempfile::tempdir().expect("create workspace");
    let root = work.path();
    let a = root.join("woof.toml");
    let a1 = release("demo", "https://one.example", "v1.0.0", "one.zip", 'a');
    fs::write(&a, format!("[workspace]\nmembers = ['other']\n{a1}")).expect("write root manifest");
    fs::create_dir(root.join("other")).expect("create member");
    let b = root.join("other/woof.toml");
    fs::write(&b, release("demo", "https://one.example///", "v2.0.0", "two.zip", 'b')).expect("write member");

    let result = woof(root, &["sync", "--check"]);
    assert!(!result.status.success(), "{result:?}");
    let result = woof(root, &["sync"]);
    assert!(result.status.success(), "{result:?}");
    let text = fs::read_to_string(&a).expect("read root manifest");
    assert!(text.contains("v2.0.0") && text.contains("two.zip") && text.contains(&"b".repeat(64)), "{text}");
    assert!(!text.contains("https://one.example///"), "retain local host spelling: {text}");
    assert!(woof(root, &["lint"]).status.success());

    fs::write(&b, release("demo", "https://two.example", "v2.0.0", "two.zip", 'b')).expect("switch host");
    let result = woof(root, &["lint"]);
    let out = String::from_utf8(result.stdout).expect("decode lint");
    assert!(!result.status.success() && out.contains("drift/alias-conflict"), "expected alias conflict: {out}");
}

#[test]
fn lint_detects_conflicting_multi_asset_digests() {
    let work = tempfile::tempdir().expect("create workspace");
    let root = work.path();
    let release = |digest: char| {
        format!(
            "[package]\nname = 'demo'\n[dependencies]\ndemo = {{ github = 'owner/repo', tag = 'v1.0.0', assets = {{ 'one.zip' = '{}', 'two.zip' = '{}' }} }}\n",
            digest.to_string().repeat(64),
            "c".repeat(64)
        )
    };
    fs::write(root.join("woof.toml"), format!("[workspace]\nmembers = ['other']\n{}", release('a')))
        .expect("write root manifest");
    fs::create_dir(root.join("other")).expect("create member");
    let member = root.join("other/woof.toml");
    fs::write(&member, release('b')).expect("write conflicting member");
    let result = woof(root, &["lint"]);
    let out = String::from_utf8(result.stdout).expect("decode lint");
    assert!(!result.status.success() && out.contains("drift/spec"), "expected asset digest drift: {out}");

    fs::write(&member, release('A')).expect("write equivalent digest");
    assert!(woof(root, &["lint"]).status.success(), "equivalent normalized digests should not drift");
}
