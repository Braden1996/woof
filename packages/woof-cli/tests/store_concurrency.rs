#![expect(clippy::expect_used, reason = "report unexpected errors in the test fixture")]

use std::fs::{self, File};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Running(Child);

impl Running {
    fn start(project: &Path, store: &Path, args: &[&str]) -> Self {
        Self(
            Command::new(env!("CARGO_BIN_EXE_woof"))
                .arg("--manifest-dir")
                .arg(project)
                .arg("--store-dir")
                .arg(store)
                .args(args)
                .stdout(Stdio::null())
                .spawn()
                .expect("start woof"),
        )
    }

    fn status_within(&mut self, duration: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + duration;
        loop {
            let status = self.0.try_wait().expect("wait for woof");
            if status.is_some() || Instant::now() >= deadline {
                return status;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn succeeds(&mut self) {
        assert!(self.status_within(Duration::from_secs(10)).expect("woof completes").success());
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn hold_store_lock(store: &Path) -> File {
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(store.join(".operation.lock"))
        .expect("open persistent store lock");
    file.lock().expect("acquire persistent store lock");
    file
}

#[test]
fn prune_and_nuke_wait_for_store_owner_and_keep_the_lock_rendezvous() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    let store = tmp.path().join("store");
    let staging = store.join("tmp/active");
    fs::create_dir_all(&project).expect("create project");
    fs::create_dir_all(&staging).expect("create staging");
    let old_marker = store.join("prior-generation");
    fs::write(&old_marker, "prior contents").expect("write store marker");

    let producer = hold_store_lock(&store);
    let mut prune = Running::start(&project, &store, &["store", "prune"]);
    let prune_status = prune.status_within(Duration::from_millis(350));
    assert_eq!(prune_status, None, "prune completed while a producer owns the store");
    assert!(staging.is_dir(), "active staging survives");
    drop(producer);
    prune.succeeds();
    assert!(!staging.exists(), "unowned staging is swept after release");

    // Use a handle opened before nuke. Acquiring it again afterwards must
    // still block a newly started command, not lock an unlinked former inode.
    let old_handle = hold_store_lock(&store);
    let mut nuke = Running::start(&project, &store, &["nuke", "--store"]);
    let nuke_status = nuke.status_within(Duration::from_millis(350));
    assert_eq!(nuke_status, None, "nuke completed while a producer owns the store");
    assert!(old_marker.is_file(), "nuke did not delete early");
    old_handle.unlock().expect("release store for nuke");
    nuke.succeeds();
    assert!(!old_marker.exists(), "nuke deletes store contents");
    assert!(store.join(".operation.lock").is_file(), "nuke keeps the lock file");

    old_handle.lock().expect("reacquire lock using old handle");
    let mut waiter = Running::start(&project, &store, &["store", "prune"]);
    let waiter_status = waiter.status_within(Duration::from_millis(350));
    assert_eq!(waiter_status, None, "new waiter bypassed the existing lock handle");
    drop(old_handle);
    waiter.succeeds();
}

#[test]
fn prune_preserves_a_download_until_install_registers_its_references() {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use woof_core::hash::sha256_bytes;

    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    let store = tmp.path().join("store");
    fs::create_dir(&project).expect("create project");

    let body = b"return 123\n";
    let sha = sha256_bytes(body);
    let listener = TcpListener::bind("127.0.0.1:0").expect("listen on loopback");
    let address = listener.local_addr().expect("read loopback address");
    let manifest = format!(
        "[package]\nname = 'app'\n[dependencies]\nlib = {{ url = 'http://{address}/init.luau', sha256 = '{sha}' }}\n"
    );
    fs::write(project.join("woof.toml"), manifest).expect("write manifest");

    let (release, resume) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("client connects");
        socket.set_read_timeout(Some(Duration::from_secs(10))).expect("supply request read limit");
        let mut reader = BufReader::new(&mut socket);
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line).expect("read request line") == 0 || line == "\r\n" {
                break;
            }
        }
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
            .expect("write response headers");
        socket.write_all(&body[..5]).expect("send initial body bytes");
        if resume.recv_timeout(Duration::from_secs(30)).is_ok() {
            socket.write_all(&body[5..]).expect("send remaining body bytes");
        }
    });
    let mut install = Running::start(&project, &store, &["install", "--link-mode", "copy"]);

    // The server cannot finish the response until we release it. The staging
    // pathname proves it is in flight; its size may be stale while it is open on NTFS.
    let deadline = Instant::now() + Duration::from_secs(15);
    let stage_path = loop {
        let staged = fs::read_dir(store.join("tmp"))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .find(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()));
        if let Some(staged) = staged {
            break staged.path();
        }
        assert_eq!(install.0.try_wait().expect("check install status"), None, "install exited before staging");
        assert!(Instant::now() < deadline, "the incoming artifact never reached staging");
        std::thread::sleep(Duration::from_millis(10));
    };

    let mut prune = Running::start(&project, &store, &["store", "prune"]);
    let prune_status = prune.status_within(Duration::from_millis(350));
    assert_eq!(prune_status, None, "prune ran while install was staging its artifact");
    assert!(stage_path.is_file(), "prune must not remove staging");
    release.send(()).expect("finish download");
    install.succeeds();
    prune.succeeds();
    server.join().expect("finish loopback server");

    assert!(project.join("luau_packages/lib/init.luau").is_file());
    assert!(store.join("blobs/sha256").join(&sha[..2]).join(&sha).is_file());
}

#[cfg(unix)]
#[test]
fn nuke_refuses_a_linked_store_before_cleaning_the_project() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = tmp.path().join("project");
    let store = tmp.path().join("store");
    let alternate = tmp.path().join("linked-store");
    let installed = project.join("luau_packages");
    fs::create_dir_all(&installed).expect("create installed package directory");
    fs::create_dir(&store).expect("create real store");
    fs::write(store.join("prior-generation"), "keep").expect("write store marker");
    std::os::unix::fs::symlink(&store, &alternate).expect("create store alias");

    let mut nuke = Running::start(&project, &alternate.join("."), &["nuke", "--store"]);
    let status = nuke.status_within(Duration::from_secs(10)).expect("nuke completes");
    assert!(!status.success());
    assert!(installed.is_dir(), "validate the store target before cleaning");
    assert!(store.join("prior-generation").is_file(), "keep the real store");
}
