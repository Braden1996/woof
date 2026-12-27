use std::fs;
use std::process::Command;

#[test]
fn unusable_lock_path_does_not_replace_existing_install() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    let store = tmp.path().join("store");
    for (dep, code) in [("first", "return 1\n"), ("second", "return 2\n")] {
        let dir = project.join(dep);
        fs::create_dir_all(&dir).expect("mkdir dependency");
        fs::write(dir.join("init.luau"), code).expect("write dependency");
    }

    let manifest = project.join("woof.toml");
    let write_manifest = |dep: &str| {
        let text = format!("[package]\nname = \"app\"\n[dependencies]\nlib = {{ path = \"{dep}\" }}\n");
        fs::write(&manifest, text).expect("write manifest");
    };
    let install = || {
        Command::new(env!("CARGO_BIN_EXE_woof"))
            .arg("--manifest-dir")
            .arg(&project)
            .arg("--store-dir")
            .arg(&store)
            .args(["install", "--offline", "--link-mode", "copy"])
            .output()
            .expect("run woof")
    };

    write_manifest("first");
    let output = install();
    assert!(output.status.success(), "first install: {}", String::from_utf8_lossy(&output.stderr));
    let lock = project.join("woof.lock");
    let receipt = project.join("luau_packages/.woof.lock");
    let package = project.join("luau_packages/lib/init.luau");
    let aliases = project.join(".luaurc");
    let lock_bytes = fs::read(&lock).expect("read lock");
    let receipt_bytes = fs::read(&receipt).expect("read receipt");
    let alias_bytes = fs::read(&aliases).expect("read aliases");
    write_manifest("second");

    let assert_install_is_untouched = || {
        let output = install();
        assert!(!output.status.success(), "unusable lock should be reported");
        assert!(String::from_utf8_lossy(&output.stderr).contains("woof.lock"));
        assert_eq!(fs::read(&package).expect("original package survives"), b"return 1\n");
        assert_eq!(fs::read(&receipt).expect("original receipt survives"), receipt_bytes);
        assert_eq!(fs::read(&aliases).expect("original aliases survive"), alias_bytes);
    };

    fs::write(&lock, "[").expect("write malformed regular file");
    assert_install_is_untouched();
    assert_eq!(fs::read(&lock).expect("malformed input untouched"), b"[");
    fs::remove_file(&lock).expect("remove malformed lock");

    fs::create_dir(&lock).expect("install-path obstruction");
    assert_install_is_untouched();
    assert!(lock.is_dir());
    fs::remove_dir(&lock).expect("remove lock obstruction");

    #[cfg(unix)]
    {
        let missing_target = project.join("missing-lock-target");
        std::os::unix::fs::symlink(&missing_target, &lock).expect("create dangling lock link");
        assert_install_is_untouched();
        assert!(!missing_target.exists(), "do not publish through the dangling link");
        fs::remove_file(&lock).expect("remove dangling lock link");
    }

    fs::write(&lock, lock_bytes).expect("restore lock");
    let original_permissions = fs::metadata(&lock).expect("lock metadata").permissions();
    let mut readonly = original_permissions.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&lock, readonly).expect("make lock read-only");
    // Root or a filesystem that ignores the read-only flag cannot exercise this fixture.
    if fs::OpenOptions::new().write(true).open(&lock).is_err() {
        write_manifest("first");
        let unchanged = install();
        assert!(unchanged.status.success(), "unchanged read-only lock: {}", String::from_utf8_lossy(&unchanged.stderr));
        write_manifest("second");
        assert_install_is_untouched();
        assert_eq!(fs::read(&lock).expect("read preserved lock"), receipt_bytes);
    }
    fs::set_permissions(&lock, original_permissions).expect("restore lock permissions");
    let output = install();
    assert!(output.status.success(), "repair and retry: {}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::read(&package).expect("new package"), b"return 2\n");
    assert_eq!(fs::read(&receipt).expect("new receipt"), fs::read(&lock).expect("new lock"));
}
