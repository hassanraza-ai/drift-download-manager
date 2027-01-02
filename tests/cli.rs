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
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_drift"));
        command
            .args(args)
            .current_dir(&self.0)
            .env("XDG_DATA_HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("configuration"))
            .env("LOCALAPPDATA", &self.0)
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0);
        command
    }
    fn invoke(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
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
    assert!(!preview.contains("token"));
    let private = tmp.ok(&["batch", url, "--dry-run", "--include-private-urls"]);
    assert!(private.contains("token=abc&x=1"));
    assert_eq!(
        tmp.invoke(&["list", "--json", "--include-private-urls"])
            .status
            .code(),
        Some(2)
    );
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
        assert!(
            !fs::read_to_string(tmp.0.join(name))
                .unwrap()
                .contains("token")
        );
        let backup = format!("private-{name}");
        tmp.ok(&["export", &backup, "--include-private-urls"]);
        assert_eq!(
            tmp.ok(&["import", &backup, "--dry-run", "--include-private-urls"]),
            private
        );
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
        "--description",
        "January report",
        "--connections",
        "2",
        "--folder",
        ".",
    ]);
    assert_eq!(fs::read(tmp.0.join("saved")).unwrap(), *payload());
    let snapshot: serde_json::Value = serde_json::from_str(&tmp.ok(&["list", "--json"])).unwrap();
    let job = &snapshot["jobs"][0];
    assert_eq!(job["options"]["description"], "January report");
    assert!(job["added_at"].is_string() && job["completed_at"].is_string());
    let invalid = "x".repeat(257);
    assert!(
        !tmp.invoke(&["add", &server.url, "--description", &invalid, "--later"])
            .status
            .success()
    );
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
    let folder = tmp.0.join("New Folder");
    fs::create_dir(&folder).unwrap();
    let id = tmp.ok(&[
        "/d",
        "https://example.org/package?key=secret",
        "/p",
        folder.to_str().unwrap(),
        "/f",
        "Example.zip",
        "/q",
        "/n",
        "--header",
        "Accept: application/zip",
        "--header",
        "Accept-Language: en-GB",
    ]);
    let jobs = q.snapshot().0;
    assert_eq!(jobs.len(), 1);
    let added = &jobs[0];
    assert_eq!(added.id, id.trim());
    assert_eq!(added.status, drift_engine::queue::Status::Paused);
    assert_eq!(added.name, "Example.zip");
    assert_eq!(
        added.folder.canonicalize().unwrap(),
        folder.canonicalize().unwrap()
    );
    assert!(added.path.is_empty());
    assert_eq!(
        added.options.network.accept.as_deref(),
        Some("application/zip")
    );
    assert_eq!(
        added.options.network.accept_language.as_deref(),
        Some("en-GB")
    );
    let shown = tmp.ok(&["show", id.trim(), "--json"]);
    assert!(!shown.contains("en-GB") && !shown.contains("key=secret"));
    tmp.ok(&["remove", id.trim()]);
}

#[test]
fn cli_header_allowlist_and_compatibility_switches() {
    let tmp = Sandbox::new();
    let url = "https://example.org/archive";
    for rejected in [
        "Authorization: synthetic",
        "Cookie: synthetic",
        "Range: bytes=0-1",
        "Accept-Encoding: gzip",
        "Host: alternate.test",
        "Proxy-Authorization: synthetic",
        "Accept: abc\r\nInjected: c",
        "Accept-Language: ",
        "missing-colon",
        "Referer: https://example.org/path?private=1",
    ] {
        let output = tmp.invoke(&["add", url, "--header", rejected, "--dry-run"]);
        assert_eq!(output.status.code(), Some(2), "{rejected}");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("synthetic"));
    }
    assert_eq!(
        tmp.invoke(&[
            "add",
            url,
            "--header",
            "Accept: a",
            "--header",
            "accept: b",
            "--later"
        ])
        .status
        .code(),
        Some(2)
    );
    assert_eq!(tmp.invoke(&["/d", url, url, "/a"]).status.code(), Some(2));
    assert!(tmp.ok(&["list"]).is_empty());
    let id = tmp.ok(&["/D", url, "/A", "/N", "/F", "Capitalized.zip", "/P", "."]);
    let shown = tmp.ok(&["show", id.trim(), "--json"]);
    let job: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(job["schema"], 1);
    assert_eq!(job["jobs"][0]["name"], "Capitalized.zip");
    assert_eq!(job["jobs"][0]["status"], "Paused");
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

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a fresh private 32 MiB tmpfs in DRIFT_TEST_VOLUME"]
fn full_volume_pauses_all_and_resumes_without_user_action() {
    use drift_engine::queue::{Queue, Status};
    use std::{thread, time::Instant};
    let root = PathBuf::from(std::env::var_os("DRIFT_TEST_VOLUME").expect("private tmpfs"));
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    let volume = Sandbox(root.join(Uuid::new_v4().to_string()));
    fs::create_dir(&volume.0).unwrap();
    let filler = volume.0.join("reserved-space");
    fs::write(&filler, vec![1; 29 << 20]).unwrap();
    let profile = Sandbox::new();
    let server = Server::new(Mode::Ranges, Duration::from_millis(2));
    let queue = Queue::open_idle(&profile.0).unwrap();
    queue.configure(&volume.0, 2, 3, false).unwrap();
    let urls = ["one", "two", "three"].map(|key| format!("{}/{key}", server.url));
    queue.add(&urls.join("\n"), &volume.0).unwrap();
    queue
        .enqueue(
            &format!("{}/later", server.url),
            &volume.0,
            true,
            Default::default(),
        )
        .unwrap();
    queue.start();
    let wait = |target, timeout| {
        let deadline = Instant::now() + Duration::from_secs(timeout);
        loop {
            let (jobs, _, error) = queue.snapshot();
            assert!(error.is_empty(), "{error}");
            assert_eq!(jobs.len(), 4);
            assert_eq!(jobs[3].status, Status::Paused);
            assert!(!jobs[3].storage_paused);
            if jobs[..3].iter().all(|j| j.status == target) {
                return jobs;
            }
            assert!(
                Instant::now() < deadline,
                "waiting for {target:?}, got {:?}",
                jobs.iter()
                    .map(|j| (j.status, &j.error))
                    .collect::<Vec<_>>()
            );
            thread::sleep(Duration::from_millis(100));
        }
    };
    let jobs = wait(Status::Paused, 15);
    assert!(
        jobs[..3]
            .iter()
            .all(|j| j.storage_paused && !j.error.is_empty())
    );
    assert!(
        !urls
            .iter()
            .any(|url| volume.0.join(url.rsplit('/').next().unwrap()).exists())
    );
    fs::remove_file(filler).unwrap();
    for job in &wait(Status::Completed, 60)[..3] {
        assert!(!job.storage_paused);
        assert_eq!(fs::read(&job.path).unwrap(), *payload());
    }
}

#[test]
fn diagnostic_commands_only_export_valid_local_reports() {
    let tmp = Sandbox::new();
    assert_eq!(
        tmp.ok(&["--portable", "diagnostics", "preview"]).trim(),
        "No local report."
    );
    tmp.ok(&["--portable", "list"]);
    let report = tmp.0.join("data/last-panic.json");
    fs::write(&report, "private payload").unwrap();
    assert!(
        !tmp.ok(&["--portable", "diagnostics", "preview"])
            .contains("private payload")
    );
    assert!(
        !tmp.invoke(&["--portable", "diagnostics", "save", "data/out"])
            .status
            .success()
    );
    let body = serde_json::json!({"schema":1,"event":"panic","component":"engine",
        "version":env!("CARGO_PKG_VERSION"),"os":std::env::consts::OS,"architecture":std::env::consts::ARCH});
    fs::write(&report, body.to_string()).unwrap();
    assert_eq!(
        tmp.ok(&["--portable", "diagnostics", "preview"]).trim(),
        body.to_string()
    );
    assert!(
        !tmp.invoke(&["--portable", "diagnostics", "save", "outside"])
            .status
            .success()
    );
    tmp.ok(&["--portable", "diagnostics", "save", "data/out"]);
    assert_eq!(
        fs::read_to_string(tmp.0.join("data/out")).unwrap().trim(),
        body.to_string()
    );
    tmp.ok(&["--portable", "diagnostics", "clear"]);
    assert!(!report.exists());
}

#[test]
fn schedule_edits_preserve_other_anchors_and_check_names() {
    let tmp = Sandbox::new();
    fs::write(
        tmp.0.join("clock.json"),
        r#"{"trigger":{"every":3600},"action":"pause_all"}"#,
    )
    .unwrap();
    fs::write(
        tmp.0.join("bad.json"),
        r#"{"trigger":{"every":0},"action":"pause_all"}"#,
    )
    .unwrap();
    let read = || {
        serde_json::from_str::<serde_json::Value>(&tmp.ok(&["schedule", "list", "--json"])).unwrap()
    };
    tmp.ok(&["schedule", "add", "First", "clock.json"]);
    let first = read();
    assert!(first["schedules"]["First"]["next"].is_string());
    assert_eq!(
        tmp.invoke(&["schedule", "add", "First", "clock.json"])
            .status
            .code(),
        Some(4)
    );
    assert_eq!(
        tmp.invoke(&["schedule", "add", "Broken", "bad.json"])
            .status
            .code(),
        Some(2)
    );
    tmp.ok(&["schedule", "add", "Second", "clock.json"]);
    assert_eq!(read()["schedules"]["First"], first["schedules"]["First"]);
    tmp.ok(&["schedule", "remove", "Second"]);
    assert_eq!(read(), first);
    assert_eq!(
        tmp.invoke(&["schedule", "remove", "Second"]).status.code(),
        Some(3)
    );
}

#[test]
fn rate_changes_reach_a_running_job_over_ipc() {
    use drift_engine::queue::{Queue, Status};
    use std::time::Instant;
    let tmp = Sandbox::new();
    #[cfg(target_os = "macos")]
    let dir = tmp.0.join("Library/Application Support/Drift");
    #[cfg(not(target_os = "macos"))]
    let dir = tmp.0.join("Drift");
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    assert_eq!(
        tmp.invoke(&["speed", "--global", "20000MiB"]).status.code(),
        Some(2)
    );
    assert_eq!(
        tmp.invoke(&["speed", "--job", "missing", "2MiB"])
            .status
            .code(),
        Some(3)
    );
    tmp.ok(&["speed", "--global", "2MiB"]);
    let id = tmp.ok(&[
        "add",
        &server.url,
        "--name",
        "paced.bin",
        "--folder",
        ".",
        "--later",
    ]);
    tmp.ok(&["speed", "--job", id.trim(), "1KiB"]);
    let queue = Queue::open_idle(&dir).unwrap();
    let listener = drift_cli::Server::start(&dir, queue.clone(), || {}).unwrap();
    let (jobs, settings, _) = queue.snapshot();
    assert_eq!(jobs[0].options.network.limit, 1024);
    assert_eq!(settings.automation.limits.global_kib, 2048);
    queue
        .action(&[id.trim().to_owned()], drift_engine::queue::Action::Resume)
        .unwrap();
    queue.start();
    let deadline = Instant::now() + Duration::from_secs(15);
    while server.requests.lock().unwrap().len() < 2 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(queue.snapshot().0[0].status, Status::Downloading);
    tmp.ok(&["speed", "--global", "1KiB/s"]);
    tmp.ok(&["speed", "--job", id.trim(), "0"]);
    std::thread::sleep(Duration::from_millis(450));
    assert_eq!(queue.snapshot().0[0].status, Status::Downloading);
    tmp.ok(&["speed", "--global", "0"]);
    let deadline = Instant::now() + Duration::from_secs(15);
    while queue.snapshot().0[0].status.busy() {
        assert!(
            Instant::now() < deadline,
            "A previous rate reservation stalled the worker"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(fs::read(tmp.0.join("paced.bin")).unwrap(), *payload());
    drop(listener);
    drop(queue);
    let queue = Queue::open_idle(&dir).unwrap();
    let (jobs, settings, _) = queue.snapshot();
    assert_eq!(jobs[0].options.network.limit, 0);
    assert_eq!(settings.automation.limits.global_kib, 0);
}

#[test]
fn killed_cli_resumes_the_waiting_mirror_with_original_deadline() {
    use std::{sync::Arc, thread, time::Instant};
    let tmp = Sandbox::new();
    let primary = Server::new(Mode::ServerError, Duration::ZERO);
    let mirror = Server::new(Mode::LimitedOnce, Duration::from_secs(5));
    let body = Arc::new(vec![b'D'; 1 << 20]);
    mirror.state.lock().unwrap().data = body.clone();
    let start = Instant::now();
    let mut child = tmp
        .command(&[
            "add",
            &primary.url,
            "--mirror",
            &mirror.url,
            "--name",
            "retry.bin",
            "--folder",
            ".",
            "--checksum",
            "sha256:c1f20ec39340dba5ffe00453a443fcfc0cc7c913a9a2a187acc2aaadd7bb8f74",
        ])
        .spawn()
        .unwrap();
    let checkpoint = loop {
        thread::sleep(Duration::from_millis(50));
        if start.elapsed() > Duration::from_secs(15) || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("Timed out waiting for the first mirror retry");
        }
        if mirror.requests.lock().unwrap().is_empty() {
            continue;
        }
        let status = tmp.invoke(&["list", "--json"]);
        if let Ok(jobs) = serde_json::from_slice::<serde_json::Value>(&status.stdout)
            && jobs["jobs"][0]["retry"]["source"] == 1
        {
            break jobs["jobs"][0]["retry"].clone();
        }
    };
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(checkpoint["attempt"], 1);
    let reopened = serde_json::from_str::<serde_json::Value>(&tmp.ok(&["list", "--json"])).unwrap();
    assert_eq!(reopened["jobs"][0]["retry"], checkpoint);
    mirror.state.lock().unwrap().delay = Duration::ZERO;
    tmp.ok(&["resume-all"]);
    assert!(start.elapsed() >= Duration::from_secs(5));
    assert_eq!(primary.requests.lock().unwrap().len(), 5);
    assert_eq!(fs::read(tmp.0.join("retry.bin")).unwrap(), *body);
}

#[test]
fn queue_scoped_controls_use_current_membership_and_skip_browser_reservations() {
    use drift_engine::queue::{Queue, Status};
    let tmp = Sandbox::new();
    #[cfg(target_os = "macos")]
    let dir = tmp.0.join("Library/Application Support/Drift");
    #[cfg(not(target_os = "macos"))]
    let dir = tmp.0.join("Drift");
    let q = Queue::open_idle(&dir).unwrap();
    q.configure(&tmp.0, 1, 2, false).unwrap();
    q.automation(
        serde_json::from_value(serde_json::json!({
            "queues":{"Books":{"active":1,"fifo":true}}
        }))
        .unwrap(),
    )
    .unwrap();
    let _listener = drift_cli::Server::start(&dir, q.clone(), || {}).unwrap();
    let main = tmp.ok(&["add", "https://example.org/a", "--later"]);
    let book = tmp.ok(&[
        "add",
        "https://example.org/b",
        "--later",
        "--queue",
        "Books",
    ]);
    let reserved = q
        .reserve_browser_download("https://example.org/c".parse().unwrap())
        .unwrap();
    assert_eq!(
        tmp.invoke(&["resume-all", "--queue", "missing"])
            .status
            .code(),
        Some(3)
    );
    assert_eq!(tmp.invoke(&["resume-all", "Books"]).status.code(), Some(2));
    assert_eq!(tmp.ok(&["resume-all", "--queue", "Books"]), book);
    let status = || q.snapshot().0.iter().map(|j| j.status).collect::<Vec<_>>();
    assert_eq!(status(), [Status::Paused, Status::Queued, Status::Paused]);
    assert_eq!(tmp.ok(&["resume-all"]), main);
    assert_eq!(tmp.ok(&["pause-all", "--queue", "Books"]), book);
    assert_eq!(status(), [Status::Queued, Status::Paused, Status::Paused]);
    q.request_queue(None, false).recv().unwrap().unwrap();
    assert_eq!(status(), [Status::Paused; 3]);
    assert!(q.finish_browser_download(reserved, false).unwrap());
}

#[test]
fn external_video_helper_is_opt_in_and_checked_again_at_start() {
    let tmp = Sandbox::new();
    let item = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
    let status = || {
        let raw = tmp.ok(&["video-helper", "status", "--json"]);
        serde_json::from_str::<serde_json::Value>(&raw).unwrap()["video_helper"]
            .as_bool()
            .unwrap()
    };
    assert!(!status());
    assert!(!tmp.invoke(&["add", item, "--later"]).status.success());
    tmp.ok(&["video-helper", "enable"]);
    assert!(status());
    tmp.ok(&["add", item, "--later"]);
    let list: serde_json::Value = serde_json::from_str(&tmp.ok(&["list", "--json"])).unwrap();
    let id = list["jobs"][0]["id"].as_str().unwrap();
    tmp.ok(&["video-helper", "disable"]);
    assert!(!status());
    let result = tmp.invoke(&["resume", id]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("video helper is off"));
}

#[test]
fn grab_toml_and_json_share_the_saved_project_and_guard_explicit_modes() {
    let tmp = Sandbox::new();
    let project = drift_grabber::Project {
        start_urls: vec!["https://example.invalid/docs/".into()],
        output_dir: tmp.0.join("archive"),
        max_pages: 3,
        ..Default::default()
    };
    fs::write(
        tmp.0.join("manual.json"),
        serde_json::to_vec(&project).unwrap(),
    )
    .unwrap();
    fs::write(
        tmp.0.join("manual.toml"),
        format!(
            "start_urls = [\"https://example.invalid/docs/\"]\noutput_dir = {}\nmax_pages = 3\n",
            serde_json::to_string(&project.output_dir).unwrap()
        ),
    )
    .unwrap();
    let missing = tmp.invoke(&["grab", "manual.toml", "--resume"]);
    assert!(String::from_utf8_lossy(&missing.stderr).contains("No saved project"));
    assert!(!project.output_dir.exists());
    assert_eq!(
        tmp.invoke(&["grab", "manual.toml", "--resume", "--start"])
            .status
            .code(),
        Some(2)
    );
    drift_grabber::prepare(&project).unwrap();
    {
        let db = rusqlite::Connection::open(project.output_dir.join("project.sqlite")).unwrap();
        // Make a terminal project that exports without DNS or network access.
        db.execute("UPDATE pages SET state='skipped',reason='fixture'", [])
            .unwrap();
    }
    let duplicate = tmp.invoke(&["grab", "manual.json", "--start"]);
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("already exists"));
    let legacy = tmp.ok(&["grab", "manual.json", "--json"]);
    let explicit = tmp.ok(&["grab", "manual.toml", "--json", "--resume"]);
    assert_eq!(legacy, explicit);
    let status: serde_json::Value = serde_json::from_str(&explicit).unwrap();
    assert_eq!(status["schema"], 1);
    assert_eq!(status["skipped"], 1);
    assert!(project.output_dir.join("report.json").is_file());
    fs::write(tmp.0.join("bad.toml"), "max_pages = 'private-seed-token'").unwrap();
    let invalid = tmp.invoke(&["grab", "bad.toml", "--start"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains("private-seed-token"));
}

#[test]
fn local_pac_rules_survive_reopen_and_reject_unsupported_configs() {
    let tmp = Sandbox::new();
    let origin = Server::new(Mode::Ranges, Duration::ZERO);
    let proxy = Server::proxy(Mode::Ranges, drift_testkit::Transport::HttpProxy);
    let pac = tmp.0.join("office.pac");
    fs::write(
        &pac,
        format!(
            r#"function FindProxyForURL(url, host) {{
        if (host == "127.0.0.1") return "DIRECT";
        return "PROXY {}";
    }}"#,
            proxy.url.trim_start_matches("http://")
        ),
    )
    .unwrap();
    let command = [
        "add",
        "http://files.invalid/file",
        "--name",
        "cached.bin",
        "--folder",
        ".",
        "--pac",
        "office.pac",
        "--later",
    ];
    let mut conflicting = command.to_vec();
    conflicting.extend(["--proxy", "http://127.0.0.1:1"]);
    assert!(!tmp.invoke(&conflicting).status.success());
    tmp.ok(&[
        "add",
        &origin.url,
        "--name",
        "direct.bin",
        "--folder",
        ".",
        "--pac",
        "office.pac",
    ]);
    assert_eq!(fs::read(tmp.0.join("direct.bin")).unwrap(), *payload());
    assert!(proxy.requests.lock().unwrap().is_empty());
    let id = tmp.ok(&command);
    fs::remove_file(&pac).unwrap();
    tmp.ok(&["resume", id.trim()]);
    assert_eq!(fs::read(tmp.0.join("cached.bin")).unwrap(), *payload());
    assert!(!proxy.requests.lock().unwrap().is_empty());
    fs::write(
        &pac,
        "function FindProxyForURL(url, host) { return 'PROXY test:private-marker@invalid:123'; }",
    )
    .unwrap();
    let invalid = tmp.invoke(&command);
    assert!(!invalid.status.success());
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains("private-marker"));
    fs::write(&pac, vec![b'x'; 16 * 1024 + 1]).unwrap();
    assert_eq!(tmp.invoke(&command).status.code(), Some(2));
}

// Built only by the optional debug crash test command. Each child owns its
// entire portable directory. Opening it again must exercise real startup.
#[cfg(all(feature = "crash-tests", debug_assertions))]
mod crash_points {
    use super::*;
    use serde_json::json;
    fn stop(tmp: &Sandbox, command: &[&str], point: &str) {
        let result = tmp
            .command(command)
            .env("DRIFT_FAULT", point)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(86),
            "Missed {point}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stderr).contains("Drift test stop"));
    }
    fn jobs(tmp: &Sandbox) -> Vec<serde_json::Value> {
        let list = tmp.ok(&["--portable", "list", "--json"]);
        let snapshot: serde_json::Value = serde_json::from_str(&list).unwrap();
        snapshot["jobs"].as_array().unwrap().clone()
    }
    #[test]
    fn import_transaction_is_retried_once() {
        for point in ["legacy-backup:abort", "db-commit:abort"] {
            let tmp = Sandbox::new();
            let data = tmp.0.join("data");
            let folder = data.join("Downloads");
            fs::create_dir_all(&folder).unwrap();
            // On macOS TMPDIR may start at /var while the child sees
            // /private/var as its working directory. Persist the resolved
            // download directory just as a real portable queue does.
            let folder = folder.canonicalize().unwrap();
            let id = Uuid::new_v4().simple().to_string();
            let legacy=json!({"settings":{"folder":folder,"active":1,"connections":4},
                "jobs":[{"id":id,"url":"https://files.invalid/a","folder":folder,"name":"a","status":"Paused","received":0,"total":null}]}).to_string();
            fs::write(data.join("queue.json"), &legacy).unwrap();
            stop(&tmp, &["--portable", "list"], point);
            assert_eq!(
                fs::read_to_string(data.join("queue.json.bak")).unwrap(),
                legacy
            );
            for _ in 0..2 {
                let rows = jobs(&tmp);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["id"], id);
            }
        }
    }
    #[test]
    fn stopped_adaptive_split_resumes_from_the_durable_blocks() {
        let tmp = Sandbox::new();
        let server = Server::new(Mode::Ranges, Duration::from_millis(180));
        // Below 4 MiB starts with one range. Make the window long enough for
        // the adaptive scheduler to divide the remaining work.
        let expected = std::sync::Arc::new(payload()[..4 * 1024 * 1024 - 1].to_vec());
        server.state.lock().unwrap().data = expected.clone();
        let id = tmp.ok(&[
            "--portable",
            "add",
            &server.url,
            "--connections",
            "3",
            "--name",
            "split.bin",
            "--later",
        ]);
        let args = ["--portable", "resume", id.trim()];
        stop(&tmp, &args, "split:abort");
        server.state.lock().unwrap().delay = Duration::ZERO;
        server.requests.lock().unwrap().clear();
        tmp.ok(&args);
        assert_eq!(
            fs::read(tmp.0.join("data/Downloads/split.bin")).unwrap(),
            *expected
        );
        assert_eq!(jobs(&tmp)[0]["status"], "Completed");
    }
    #[test]
    fn replacement_link_is_recoverable() {
        trial("replace-link:abort", true);
    }
    #[test]
    fn transfer_boundaries_are_recoverable() {
        for point in [
            "probe:abort",
            "plan-split:abort",
            "write:abort",
            "write:7:abort",
            "sync:abort",
            "bitmap-before:abort",
            "bitmap-after:abort",
            "checksum:2:abort",
            "publish:abort",
            "publish-sync:abort",
        ] {
            trial(point, false);
        }
        trial("publish:abort", true);
    }
    fn trial(point: &str, replace: bool) {
        let tmp = Sandbox::new();
        let server = Server::new(Mode::Ranges, Duration::ZERO);
        let folder = tmp.0.join("data/Downloads");
        fs::create_dir_all(&folder).unwrap();
        let destination = folder.join("fixture.bin");
        let collision = if replace {
            fs::write(&destination, b"old contents").unwrap();
            "replace"
        } else {
            "number"
        };
        let id = tmp.ok(&[
            "--portable",
            "add",
            &server.url,
            "--connections",
            "3",
            "--collision",
            collision,
            "--name",
            "fixture.bin",
            "--checksum",
            "sha256:3f0bcd6079e01f724df13e77aa5e1bf636c9e5f992a648128ebdd8c2b686ec9f",
            "--later",
        ]);
        let id = id.trim();
        let args = ["--portable", "resume", id];
        stop(&tmp, &args, point);
        let published = point.starts_with("publish");
        if !published && replace {
            assert_eq!(fs::read(&destination).unwrap(), b"old contents");
        } else if !published {
            assert!(!destination.exists());
        }
        let requests = server.requests.lock().unwrap().len();
        let rows = jobs(&tmp);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], id);
        if published {
            assert_eq!(rows[0]["status"], "Completed");
            assert_eq!(server.requests.lock().unwrap().len(), requests);
        } else {
            assert_eq!(rows[0]["status"], "Paused");
            tmp.ok(&args);
        }
        assert_eq!(fs::read(&destination).unwrap(), *payload());
        assert_eq!(jobs(&tmp)[0]["status"], "Completed");
        assert_eq!(
            fs::read_dir(&folder).unwrap().count(),
            1,
            "Unexpected file after {point}"
        );
    }
}

#[test]
fn settings_patch_preserves_unrelated_preferences_and_rejects_partial_changes() {
    use serde_json::{Value, json};
    let tmp = Sandbox::new();
    let read = || serde_json::from_str::<Value>(&tmp.ok(&["settings", "show"])).unwrap();
    let choices: Value = serde_json::from_str(&tmp.ok(&["settings", "choices"])).unwrap();
    assert!(
        choices["languages"]
            .as_array()
            .unwrap()
            .contains(&json!("ur"))
    );
    assert_eq!(choices["default_shortcuts"]["Quit"], "Ctrl+Q");
    assert_eq!(choices["default_shortcuts"].as_object().unwrap().len(), 18);
    assert_eq!(choices["history_columns"][12], "site");
    assert_eq!(choices["history_views"].as_array().unwrap().len(), 6);
    // Saving resolves directory aliases (macOS /var and Windows short paths).
    // Compare the actual destinations and all remaining settings exactly.
    let verify = |saved: &Value, expected: &Value| {
        assert_eq!(
            saved.as_object().unwrap().len(),
            expected.as_object().unwrap().len()
        );
        for (name, value) in expected.as_object().unwrap() {
            if name == "folder" {
                assert_eq!(
                    fs::canonicalize(saved[name].as_str().unwrap()).unwrap(),
                    fs::canonicalize(value.as_str().unwrap()).unwrap()
                );
            } else {
                assert_eq!(&saved[name], value, "{name}");
            }
        }
    };
    let defaults = read();
    assert_eq!(defaults["active"], 5);
    assert_eq!(defaults["connections"], 4);
    assert_eq!(defaults["theme"], "dark");
    assert_eq!(defaults["language"], "en");
    assert_eq!(defaults["shortcuts"], json!({}));
    assert_eq!(defaults["history_views"], json!({}));
    assert_eq!(defaults["history"]["sort"], Value::Null);
    assert_eq!(defaults["watch_clipboard"], true);
    assert!(defaults.get("video_helper").is_none());
    let file = tmp.0.join("prefs.json");
    fs::write(&file, defaults.to_string()).unwrap();
    tmp.ok(&["settings", "apply", "prefs.json"]);
    verify(&read(), &defaults);
    let mut layout = defaults["history"].clone();
    layout["group"] = json!("site");
    layout["sort"] = json!([12, false]);
    let folder = tmp.0.join("My files");
    let patch = json!({
        "active":50, "connections":8, "global_connections":20, "host_connections":7,
        "global_kib":1024, "host_kib":256, "folder":folder,
        "watch_clipboard":false, "clipboard_minimum_links":2, "clipboard_extensions":"zip,tar.gz",
        "clipboard_included_sites":"files.example.org", "clipboard_excluded_sites":"private.example.org",
        "clipboard_https_only":true, "clipboard_skip_query":true,
        "theme":"contrast", "accent":"amber", "zoom":150, "compact":true,
        "language":"ur", "shortcuts":{"Quit":"Alt+F4","Batch links":"Ctrl+Shift+B"},
        "history":layout,"history_views":{"paused":layout},
        "tray":true, "close":"tray", "floating":true, "notify_finished":true,
        "notify_failed":true, "sound_finished":true, "sound_failed":true,
        "prevent_sleep":true, "panic_reports":true
    });
    assert_eq!(
        patch.as_object().unwrap().len(),
        defaults.as_object().unwrap().len()
    );
    fs::write(&file, patch.to_string()).unwrap();
    let saved: Value = serde_json::from_str(&tmp.ok(&["settings", "apply", "prefs.json"])).unwrap();
    assert_eq!(saved, read());
    verify(&saved, &patch);
    fs::write(&file, r#"{"connections":11}"#).unwrap();
    tmp.ok(&["settings", "apply", "prefs.json"]);
    let mut expected = saved;
    expected["connections"] = json!(11);
    assert_eq!(read(), expected);
    fs::write(&file, r#"{"shortcuts":{"Quit":null},"history":{"description":true},"history_views":{"paused":null,"failed":{"priority":true}}}"#).unwrap();
    tmp.ok(&["settings", "apply", "prefs.json"]);
    expected["shortcuts"]
        .as_object_mut()
        .unwrap()
        .remove("Quit");
    expected["history"]["description"] = json!(true);
    let mut failed = expected["history"].clone();
    failed["priority"] = json!(true);
    expected["history_views"] = json!({"failed":failed});
    assert_eq!(read(), expected);
    for input in [
        r#"{}"#,
        r#"{"active":0}"#,
        r#"{"active":51}"#,
        r#"{"active":1,"theme":"ultraviolet"}"#,
        r#"{"active":1,"zoom":210}"#,
        r#"{"active":1,"connections":33}"#,
        r#"{"active":1,"tray":false}"#,
        r#"{"active":1,"folder":"relative"}"#,
        r#"{"active":1,"host_connections":0}"#,
        r#"{"active":1,"watch_clipboard":1}"#,
        r#"{"active":1,"clipboard_included_sites":"https://example.org"}"#,
        r#"{"active":1,"video_helper":true}"#,
        r#"{"active":1,"language":"xx-unknown"}"#,
        r#"{"active":1,"shortcuts":{"Quit":"Ctrl+N"}}"#,
        r#"{"active":1,"shortcuts":{"Mystery":"F9"}}"#,
        r#"{"active":1,"shortcuts":{"Quit":"Ctrl+C"}}"#,
        r#"{"active":1,"history":{"sort":[16,true]}}"#,
        r#"{"active":1,"history":{"order":[0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,0]}}"#,
        r#"{"active":1,"history":{"group":"none"}}"#,
        r#"{"active":1,"history_views":{"paused":{"sort":[9,true]}}}"#,
        r#"{"active":1,"history_views":{"arbitrary":{}}}"#,
        r#"{"active":1,"history_views":{"all":{"unknown":true}}}"#,
        r#"{"active":1,"global_kib":null}"#,
    ] {
        fs::write(&file, input).unwrap();
        assert!(
            !tmp.invoke(&["settings", "apply", "prefs.json"])
                .status
                .success(),
            "{input}"
        );
    }
    fs::write(file, vec![b' '; 65537]).unwrap();
    assert!(
        !tmp.invoke(&["settings", "apply", "prefs.json"])
            .status
            .success()
    );
    assert_eq!(read(), expected);
}

#[test]
fn settings_patch_reaches_a_running_engine() {
    let tmp = Sandbox::new();
    let dir = if cfg!(target_os = "macos") {
        tmp.0.join("Library/Application Support/Drift")
    } else {
        tmp.0.join("Drift")
    };
    let queue = drift_engine::queue::Queue::open_idle(&dir).unwrap();
    queue.configure(&tmp.0, 1, 3, false).unwrap();
    let _listener = drift_cli::Server::start(&dir, queue.clone(), || {}).unwrap();
    fs::write(
        tmp.0.join("patch.json"),
        r#"{"active":4,"clipboard_skip_query":true,"language":"fr","shortcuts":{"Quit":"Alt+F4"},"history":{"site":true},"history_views":{"paused":{"description":true}}}"#,
    )
    .unwrap();
    tmp.ok(&["settings", "apply", "patch.json"]);
    let current = queue.snapshot().1;
    assert_eq!(current.active, 4);
    assert_eq!(current.connections, 3);
    assert!(!current.watch_clipboard);
    assert!(current.desktop.clipboard.skip_query);
    assert_eq!(current.desktop.language, "fr");
    assert_eq!(current.desktop.shortcuts["Quit"], "Alt+F4");
    assert!(current.desktop.history.site);
    assert!(current.desktop.history_views["paused"].description);
    let read: serde_json::Value = serde_json::from_str(&tmp.ok(&["settings", "show"])).unwrap();
    assert_eq!(read["active"], 4);
}
