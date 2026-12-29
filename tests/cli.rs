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
