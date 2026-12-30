use drift_testkit::{Mode, Server, payload};
use std::time::Duration;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use uuid::Uuid;
struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn invoke(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_drift"))
            .args(args)
            .current_dir(&self.0)
            .env("XDG_DATA_HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("configuration"))
            .env("LOCALAPPDATA", &self.0)
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let output = self.invoke(args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn preview_persist_export_and_remove() {
    let tmp = Sandbox::new();
    let url = "https://example.test/x[01-03]?token=abc&x=1";
    let preview = tmp.ok(&["batch", url, "--dry-run"]);
    assert_eq!(preview.lines().count(), 3);
    assert_eq!(tmp.ok(&["list"]), "");
    let ids = tmp.ok(&["batch", url, "--later"]);
    let json = tmp.ok(&["list", "--json"]);
    assert!(!json.contains("token"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap()["jobs"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    for name in ["jobs.txt", "jobs.json", "jobs.csv", "jobs.html"] {
        tmp.ok(&["export", name]);
        assert_eq!(tmp.ok(&["import", name, "--dry-run"]), preview);
        assert_eq!(tmp.invoke(&["export", name]).status.code(), Some(4));
    }
    let mut remove = vec!["remove"];
    remove.extend(ids.lines());
    tmp.ok(&remove);
    assert_eq!(tmp.ok(&["list"]), "");
}

#[test]
fn foreground_download() {
    let tmp = Sandbox::new();
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    tmp.ok(&[
        "add",
        &server.url,
        "--name",
        "saved",
        "--connections",
        "2",
        "--folder",
        ".",
    ]);
    assert_eq!(fs::read(tmp.0.join("saved")).unwrap(), *payload());
}

#[test]
fn forwards_to_running_engine() {
    use drift_engine::queue::Queue;
    let tmp = Sandbox::new();
    #[cfg(target_os = "macos")]
    let dir = tmp.0.join("Library/Application Support/Drift");
    #[cfg(not(target_os = "macos"))]
    let dir = tmp.0.join("Drift");
    let q = Queue::open(&dir).unwrap();
    q.configure(&tmp.0, 1, 2, false).unwrap();
    let _listener = drift_cli::Server::start(&dir, q.clone(), || {}).unwrap();
    let id = tmp.ok(&["add", "https://example.org/x", "--later"]);
    assert_eq!(q.snapshot().0[0].id, id.trim());
    tmp.ok(&["remove", id.trim()]);
    assert!(q.snapshot().0.is_empty());
}

#[cfg(unix)]
#[test]
fn startup_only_changes_the_test_login_profile_on_explicit_request() {
    let profile = Sandbox::new();
    #[cfg(target_os = "linux")]
    let entry = profile
        .0
        .join("configuration/autostart/io.github.hassanraza_ai.Drift.desktop");
    #[cfg(target_os = "macos")]
    let entry = profile
        .0
        .join("Library/LaunchAgents/io.github.hassanraza_ai.Drift.plist");
    assert_eq!(profile.ok(&["startup", "status"]).trim(), "not registered");
    assert!(!entry.exists());
    assert_eq!(profile.ok(&["startup", "enable"]).trim(), "registered");
    let registration = fs::read_to_string(&entry).unwrap();
    assert!(registration.contains("--open"));
    #[cfg(target_os = "linux")]
    assert!(registration.contains("Exec=\""));
    #[cfg(target_os = "macos")]
    assert!(
        Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&entry)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(profile.ok(&["startup", "status"]).trim(), "registered");
    assert_eq!(profile.ok(&["startup", "disable"]).trim(), "not registered");
    assert!(!entry.exists());
}

#[test]
fn portable_mode_does_not_touch_the_system_startup_registry() {
    let profile = Sandbox::new();
    let executable = profile
        .0
        .join(format!("drift{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_drift"), &executable).unwrap();
    fs::write(profile.0.join("drift.portable"), b"").unwrap();
    // Query only. This also guards the common entry point used by both mutations.
    let result = Command::new(executable)
        .args(["startup", "status"])
        .current_dir(&profile.0)
        .env("HOME", &profile.0)
        .env("XDG_CONFIG_HOME", &profile.0)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&result.stderr).contains("Portable"));
    assert!(!profile.0.join("autostart").exists());
}

#[test]
fn portable_flag_rebases_a_moved_queue_and_keeps_all_writes_in_data() {
    let tmp = Sandbox::new();
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    let job = tmp.ok(&[
        "--portable",
        "add",
        &server.url,
        "--name",
        "moved.bin",
        "--later",
    ]);
    assert!(tmp.0.join("data/drift.db").is_file());
    assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 1);
    assert!(
        !tmp.invoke(&[
            "--portable",
            "add",
            &server.url,
            "--folder",
            "outside",
            "--later"
        ])
        .status
        .success()
    );
    assert!(!tmp.0.join("outside").exists());
    let result = tmp.invoke(&[
        "--portable",
        "login",
        "set",
        "test",
        "https://example.org",
        "--stdin",
    ]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("portable mode"));
    let moved = Sandbox::new();
    fs::rename(tmp.0.join("data"), moved.0.join("data")).unwrap();
    moved.ok(&["--portable", "resume", job.trim()]);
    let final_path = moved.0.join("data/Downloads/moved.bin");
    assert_eq!(fs::read(&final_path).unwrap(), *payload());
    let json: serde_json::Value =
        serde_json::from_str(&moved.ok(&["--portable", "list", "--json"])).unwrap();
    assert_eq!(
        PathBuf::from(json["jobs"][0]["path"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        final_path.canonicalize().unwrap()
    );
    assert_eq!(fs::read_dir(&moved.0).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn portable_rejects_symlinked_destinations_and_profile_roots() {
    let tmp = Sandbox::new();
    let other = Sandbox::new();
    std::os::unix::fs::symlink(&other.0, tmp.0.join("data")).unwrap();
    assert!(!tmp.invoke(&["--portable", "list"]).status.success());
    assert_eq!(fs::read_dir(&other.0).unwrap().count(), 0);
    fs::remove_file(tmp.0.join("data")).unwrap();
    tmp.ok(&["--portable", "list"]);
    std::os::unix::fs::symlink(&other.0, tmp.0.join("data/escape")).unwrap();
    assert!(
        !tmp.invoke(&[
            "--portable",
            "add",
            "https://example.org/a",
            "--folder",
            "data/escape/subdir",
            "--later"
        ])
        .status
        .success()
    );
    assert_eq!(fs::read_dir(&other.0).unwrap().count(), 0);
}
