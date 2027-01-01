use crate::{
    queue::{Action, Job, Queue, Status},
    transfer::{self, filename, publish, validate_url, write_json},
};
use drift_testkit::{Mode, Server, Source, payload};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("drift-test-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn eventually<T>(mut condition: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(result) = condition() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the download queue"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait(queue: &Queue, index: usize, status: Status) -> Job {
    eventually(|| {
        let job = queue.snapshot().0[index].clone();
        assert!(
            job.status != Status::Failed || status == Status::Failed,
            "{}",
            job.error
        );
        (job.status == status).then_some(job)
    })
}

fn setup() -> (Scratch, Queue, PathBuf) {
    let tmp = Scratch::new();
    let folder = tmp.0.join("Downloads");
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    queue.configure(&folder, 1, 4, true).unwrap();
    (tmp, queue, folder)
}

fn verify(job: &Job, bytes: &[u8]) {
    assert_eq!(fs::read(&job.path).unwrap(), bytes);
    assert_eq!(job.received, bytes.len() as u64);
    assert_eq!(job.total, Some(bytes.len() as u64));
    assert!(!job.stage().exists());
}

#[test]
fn preserve_server_modification_times_after_publication() {
    for mode in [Mode::Ranges, Mode::Ignore, Mode::Broken] {
        let server = Server::new(mode, Duration::ZERO);
        server.state.lock().unwrap().modified = Some("Sat, 01 Jan 2000 00:00:00 GMT");
        let (_tmp, queue, folder) = setup();
        queue.add(&server.url, &folder).unwrap();
        let job = wait(&queue, 0, Status::Completed);
        verify(&job, &payload());
        let modified = fs::metadata(&job.path).unwrap().modified().unwrap();
        assert_eq!(
            modified,
            std::time::UNIX_EPOCH + Duration::from_secs(946684800)
        );
    }
}

#[test]
fn ipv6_only_parallel_download() {
    let listener = std::net::TcpListener::bind("[::1]:0").unwrap();
    let server = Server::listen(listener, Mode::Ranges, Duration::ZERO);
    let (_tmp, queue, folder) = setup();
    queue.add(&server.url, &folder).unwrap();
    let job = wait(&queue, 0, Status::Completed);
    verify(&job, &payload());
    assert!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, v)| v.is_some())
            .count()
            >= 2
    );
}

#[test]
fn redirect_parallel_download_and_collision() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    let existing = folder.join("sample.bin");
    fs::write(&existing, "keep me").unwrap();
    queue
        .add(&format!("{}/redirect", server.url), &folder)
        .unwrap();
    let job = wait(&queue, 0, Status::Completed);
    assert_eq!(job.name, "sample (1).bin");
    assert_eq!(fs::read_to_string(existing).unwrap(), "keep me");
    assert_eq!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, validator)| validator.is_some())
            .count(),
        3
    );
    verify(&job, &payload());
}

#[test]
fn pause_reopen_and_resume_with_fewer_connections() {
    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::from_millis(13));
    queue.add(&server.url, &folder).unwrap();
    let id = eventually(|| {
        let job = &queue.snapshot().0[0];
        (job.received > 512 * 1024).then(|| job.id.clone())
    });
    queue
        .action(std::slice::from_ref(&id), Action::Pause)
        .unwrap();
    let paused = wait(&queue, 0, Status::Paused);
    assert!(paused.received < payload().len() as u64);
    queue.begin_close();
    assert!(queue.finish_close().unwrap());
    drop(queue);
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    assert_eq!(queue.snapshot().0[0].status, Status::Paused);
    queue.configure(&folder, 1, 1, true).unwrap();
    server.requests.lock().unwrap().clear();
    queue.action(&[id], Action::Resume).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &payload());
    let initial = (0..3)
        .map(|index| index * payload().len() / 3)
        .collect::<Vec<_>>();
    assert!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(range, validator)| {
                validator.is_some() && range.is_some_and(|(offset, _)| !initial.contains(&offset))
            })
    );
}

#[test]
fn changed_etag_discards_partial_data() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::from_millis(13));
    queue.add(&server.url, &folder).unwrap();
    let id = eventually(|| {
        let job = &queue.snapshot().0[0];
        (job.received > 512 * 1024).then(|| job.id.clone())
    });
    queue
        .action(std::slice::from_ref(&id), Action::Pause)
        .unwrap();
    wait(&queue, 0, Status::Paused);
    let replacement: Arc<Vec<u8>> = Arc::new(payload().iter().map(|byte| byte ^ 0xff).collect());
    *server.state.lock().unwrap() = Source {
        data: replacement.clone(),
        modified: None,
        mode: Mode::Ranges,
        etag: "\"b\"",
        delay: Duration::ZERO,
    };
    queue.action(&[id], Action::Resume).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &replacement);
}

#[test]
fn fall_back_from_invalid_ranges_and_advance_queue() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Broken, Duration::from_millis(3));
    queue
        .add(&format!("{}/one\n{}/two", server.url, server.url), &folder)
        .unwrap();
    assert_eq!(queue.snapshot().0[1].status, Status::Queued);
    verify(&wait(&queue, 0, Status::Completed), &payload());
    verify(&wait(&queue, 1, Status::Completed), &payload());
    assert_eq!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(range, _)| range.is_none())
            .count(),
        2
    );
}

#[test]
fn handle_unknown_size_empty_and_truncated_responses() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Unknown, Duration::ZERO);
    server.state.lock().unwrap().data = Arc::new(b"unknown length".to_vec());
    queue.add(&server.url, &folder).unwrap();
    verify(&wait(&queue, 0, Status::Completed), b"unknown length");
    {
        let mut source = server.state.lock().unwrap();
        source.data = Arc::new(Vec::new());
        source.mode = Mode::Ranges;
    }
    queue.add(&server.url, &folder).unwrap();
    verify(&wait(&queue, 1, Status::Completed), b"");
    {
        let mut source = server.state.lock().unwrap();
        source.data = payload();
        source.mode = Mode::Truncated;
    }
    queue.add(&server.url, &folder).unwrap();
    let failed = wait(&queue, 2, Status::Failed);
    assert!(failed.path.is_empty());
    server.state.lock().unwrap().mode = Mode::Ignore;
    queue.action(&[failed.id], Action::Resume).unwrap();
    verify(&wait(&queue, 2, Status::Completed), &payload());
}

#[test]
fn cancel_removes_partial_but_remove_preserves_completed_file() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::from_millis(13));
    queue
        .add(&format!("{}/one\n{}/two", server.url, server.url), &folder)
        .unwrap();
    let id = eventually(|| {
        let job = &queue.snapshot().0[0];
        (job.received > 128 * 1024).then(|| job.id.clone())
    });
    queue.action(&[id], Action::Cancel).unwrap();
    let cancelled = wait(&queue, 0, Status::Cancelled);
    assert!(!cancelled.stage().exists());
    let completed = wait(&queue, 1, Status::Completed);
    queue.action(&[completed.id], Action::Remove).unwrap();
    assert!(PathBuf::from(completed.path).is_file());
    assert_eq!(queue.snapshot().0.len(), 1);
}

#[test]
fn recover_published_file_and_preserve_legacy_backup() {
    let tmp = Scratch::new();
    let folder = tmp.0.join("files");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(tmp.0.join("state")).unwrap();
    let queue_path = tmp.0.join("state/queue.json");
    let id = Uuid::new_v4().simple().to_string();
    let stage = folder.join(format!(".drift-{id}.partial"));
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("full"), b"complete").unwrap();
    publish(&stage, &stage.join("full"), &folder, "example.bin").unwrap();
    write_json(
        &queue_path,
        &json!({
            "settings": { "folder": folder, "active": 1, "connections": 4 },
            "jobs": [{ "id": id, "url": "https://example.test/one", "folder": folder,
                "name": "example.bin", "status": "Downloading", "rate": 12,
                "received": 1, "total": 8, "path": "", "error": "" }]
        }),
    )
    .unwrap();
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    verify(&wait(&queue, 0, Status::Completed), b"complete");
    assert_eq!(
        fs::read(&queue_path).unwrap(),
        fs::read(tmp.0.join("state/queue.json.bak")).unwrap()
    );
    let persisted =
        serde_json::to_value(transfer::Database::open(&tmp.0.join("state")).unwrap().1).unwrap();
    assert_eq!(persisted["jobs"][0]["status"], "Completed");
    assert!(Queue::open(&tmp.0.join("state")).is_err());
}

#[test]
fn only_interrupted_legacy_parts_are_reclassified_at_import() {
    let tmp = Scratch::new();
    let folder = tmp.0.join("files");
    let first = Uuid::new_v4().simple().to_string();
    let second = Uuid::new_v4().simple().to_string();
    let stage = folder.join(format!(".drift-{first}.partial"));
    fs::create_dir_all(&stage).unwrap();
    let path = tmp.0.join("queue.json");
    let job = |id: &str| {
        json!({
            "id":id,"url":"https://files.example/a","folder":folder,
            "name":"a","status":"Queued","received":0,"total":null
        })
    };
    write_json(
        &path,
        &json!({
            "settings":{"folder":folder,"active":1,"connections":4},
            "jobs":[job(&first),job(&second)]
        }),
    )
    .unwrap();
    fs::write(stage.join("parts.json"), b"{}").unwrap();
    let (mut db, mut state) = transfer::Database::open(&tmp.0).unwrap();
    assert_eq!(state.jobs[0].status, Status::Paused);
    assert_eq!(state.jobs[1].status, Status::Queued);
    assert_eq!(
        fs::read(&path).unwrap(),
        fs::read(tmp.0.join("queue.json.bak")).unwrap()
    );
    state.jobs[0].status = Status::Queued;
    db.save(&state).unwrap();
    drop(db);
    assert_eq!(
        transfer::Database::open(&tmp.0).unwrap().1.jobs[0].status,
        Status::Queued
    );
}

#[test]
fn resumes_data_written_by_the_python_release() {
    let tmp = Scratch::new();
    let folder = tmp.0.join("files");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(tmp.0.join("state")).unwrap();
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    let id = Uuid::new_v4().simple().to_string();
    let stage = folder.join(format!(".drift-{id}.partial"));
    fs::create_dir(&stage).unwrap();
    let total = payload().len();
    fs::write(stage.join("part-0"), &payload()[..65536]).unwrap();
    let url = format!("{}/file", server.url);
    write_json(
        &stage.join("parts.json"),
        &json!({
            "identity": [url, total, ["ETag", "\"a\""]],
            "count": 3
        }),
    )
    .unwrap();
    write_json(&tmp.0.join("state/queue.json"), &json!({
        "settings": { "folder": folder, "active": 1, "connections": 4 },
        "jobs": [{ "id": id, "url": url, "folder": folder, "name": "sample.bin",
            "status": "Paused", "rate": 0, "received": 65536, "total": total, "path": "", "error": "" }]
    })).unwrap();
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    queue.action(&[id], Action::Resume).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &payload());
    assert!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(range, _)| { range.is_some_and(|(start, _)| start == 65536) })
    );
}

#[test]
fn paths_and_protocols_are_validated() {
    for url in [
        "file:///private",
        "https://user@example.test/x",
        "https://example.test:0/x",
        "https://example.test/a b",
    ] {
        assert!(validate_url(url).is_err());
    }
    let url = validate_url("https://example.test/CON.txt").unwrap();
    assert_eq!(filename(&url, None), "_CON.txt");
    let mut headers = http::HeaderMap::new();
    headers.insert(
        "content-disposition",
        "attachment; filename=legacy.zip; filename*=UTF-8''caf%C3%A9.zip"
            .parse()
            .unwrap(),
    );
    assert_eq!(filename(&url, Some(&headers)), "café.zip");
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    queue
        .add(&format!("{}/unsupported", server.url), &folder)
        .unwrap();
    assert!(
        wait(&queue, 0, Status::Failed)
            .error
            .contains("unsupported URL")
    );
}

#[test]
fn killed_transfer_recovers_from_durable_bitmap() {
    const CHILD: &str = "DRIFT_TEST_CRASH_STAGE";
    if let Some(path) = std::env::var_os(CHILD) {
        transfer::download(
            &std::env::var("DRIFT_TEST_URL").unwrap(),
            &PathBuf::from(path),
            2,
            &AtomicBool::new(false),
            |_, _| {},
            |_| {},
        )
        .unwrap();
        return;
    }
    let tmp = Scratch::new();
    let stage = tmp.0.join("stage");
    let server = Server::new(Mode::Ranges, Duration::from_millis(65));
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::killed_transfer_recovers_from_durable_bitmap",
        ])
        .env(CHILD, &stage)
        .env("DRIFT_TEST_URL", &server.url)
        .spawn()
        .unwrap();
    eventually(|| {
        assert!(
            child.try_wait().unwrap().is_none(),
            "transfer ended before first checkpoint"
        );
        stage.join("ranges.bin").exists().then_some(())
    });
    child.kill().unwrap();
    child.wait().unwrap();
    server.state.lock().unwrap().delay = Duration::ZERO;
    let resumed = std::cell::Cell::new(0);
    let file = transfer::download(
        &server.url,
        &stage,
        1,
        &AtomicBool::new(false),
        |_, count| resumed.set(count),
        |_| {},
    )
    .unwrap();
    assert!(resumed.get() > 0 && resumed.get() < payload().len() as u64);
    assert_eq!(fs::read(file).unwrap(), *payload());
}

#[test]
fn corrupt_bitmap_is_not_treated_as_complete() {
    let tmp = Scratch::new();
    let mut sink = transfer::SegmentSink::open(&tmp.0, transfer::BLOCK * 2).unwrap();
    sink.write(0, &vec![12; transfer::BLOCK as usize]).unwrap();
    sink.flush().unwrap();
    drop(sink);
    let path = tmp.0.join("ranges.bin");
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] |= 2;
    fs::write(path, bytes).unwrap();
    assert!(matches!(
        transfer::SegmentSink::open(&tmp.0, transfer::BLOCK * 2),
        Err(transfer::Error::NeedsRepair(_))
    ));
    assert_eq!(fs::read(tmp.0.join("file.part")).unwrap()[0], 12);
}

#[test]
fn invalid_legacy_queue_is_preserved_and_import_can_retry() {
    let tmp = Scratch::new();
    let path = tmp.0.join("queue.json");
    fs::write(&path, b"{").unwrap();
    assert!(Queue::open(&tmp.0).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{");
    write_json(
        &path,
        &json!({"settings":{"folder":tmp.0,"active":1,"connections":8},"jobs":[]}),
    )
    .unwrap();
    let queue = Queue::open(&tmp.0).unwrap();
    queue.configure(&tmp.0, 2, 32, false).unwrap();
    drop(queue);
    fs::write(&path, b"invalid stale queue").unwrap();
    let queue = Queue::open(&tmp.0).unwrap();
    assert_eq!(queue.snapshot().1.connections, 32);
    assert!(!queue.snapshot().1.watch_clipboard);
}

#[test]
fn transient_and_broken_sources_preserve_byte_identity() {
    for mode in [
        Mode::ResetOnce,
        Mode::LimitedOnce,
        Mode::BusyOnce,
        Mode::GzipRange,
        Mode::ShortRange,
        Mode::RangeIgnored,
        Mode::Changed,
    ] {
        let tmp = Scratch::new();
        let server = Server::new(mode, Duration::ZERO);
        let path = transfer::download(
            &server.url,
            &tmp.0,
            1,
            &AtomicBool::new(false),
            |_, _| {},
            |_| {},
        )
        .unwrap();
        assert_eq!(fs::read(path).unwrap(), *payload());
        let requests = server.requests.lock().unwrap();
        match mode {
            Mode::ResetOnce => assert!(
                requests
                    .iter()
                    .any(|(range, _)| range.is_some_and(|(s, _)| s == 131072))
            ),
            Mode::BusyOnce | Mode::LimitedOnce => assert_eq!(requests.len(), 2),
            _ => {
                assert!(requests.last().unwrap().0.is_none());
                assert_eq!(
                    requests.iter().filter(|(range, _)| range.is_none()).count(),
                    1
                );
            }
        }
    }
}

#[test]
fn permanent_errors_do_not_retry_or_disclose_query() {
    for mode in [
        Mode::Unauthorized,
        Mode::Forbidden,
        Mode::NotFound,
        Mode::RedirectLoop,
    ] {
        let tmp = Scratch::new();
        let server = Server::new(mode, Duration::ZERO);
        let err = transfer::download(
            &format!("{}/?secret=123", server.url),
            &tmp.0,
            1,
            &AtomicBool::new(false),
            |_, _| {},
            |_| {},
        )
        .unwrap_err();
        assert!(!err.to_string().contains("secret"));
        assert_eq!(
            server.requests.lock().unwrap().len(),
            if mode == Mode::RedirectLoop { 11 } else { 1 }
        );
    }
}

#[test]
fn stalled_probe_can_be_cancelled() {
    let tmp = Scratch::new();
    let server = Server::new(Mode::Stall, Duration::from_secs(5));
    let stop = AtomicBool::new(false);
    thread::scope(|s| {
        let task = s.spawn(|| transfer::download(&server.url, &tmp.0, 1, &stop, |_, _| {}, |_| {}));
        eventually(|| (!server.requests.lock().unwrap().is_empty()).then_some(()));
        let now = Instant::now();
        stop.store(true, std::sync::atomic::Ordering::Release);
        assert!(matches!(task.join().unwrap(), Err(transfer::Error::Paused)));
        assert!(now.elapsed() < Duration::from_secs(2));
    });
}

#[test]
fn reading_a_digest_can_be_cancelled_and_rejects_replaced_files() {
    use drift_engine::checksum::digest;
    use std::sync::atomic::Ordering::Relaxed;
    let tmp = Scratch::new();
    let path = tmp.0.join("file");
    let cancel = AtomicBool::new(false);
    fs::write(&path, b"abc").unwrap();
    assert_eq!(
        digest(&path, "sha256", &cancel, |_| {}).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let result = digest(&path, "sha256", &cancel, |_| cancel.store(true, Relaxed));
    assert!(matches!(result, Err(transfer::Error::Paused)));
    cancel.store(false, Relaxed);
    let result = digest(&path, "sha256", &cancel, |n| {
        if n != 0 {
            fs::rename(&path, tmp.0.join("old")).unwrap();
            fs::write(&path, b"xyz").unwrap();
        }
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"xyz");
    assert_eq!(fs::read(tmp.0.join("old")).unwrap(), b"abc");
    fs::hard_link(&path, tmp.0.join("alias")).unwrap();
    assert!(digest(&path, "sha256", &cancel, |_| {}).is_err());
}

#[test]
fn checksums_gate_publication_and_survive_reopen() {
    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    server.state.lock().unwrap().data = Arc::new(b"abc".to_vec());
    let add = |checksum: &str| {
        queue
            .enqueue(
                &server.url,
                &folder,
                true,
                crate::queue::JobOptions {
                    checksum: Some(checksum.to_string()),
                    name: Some("safe.bin".into()),
                    ..Default::default()
                },
            )
            .unwrap()
            .remove(0)
    };
    let ids = [add("crc32:00000000"), add("crc32:352441c2")];
    drop(queue);
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    queue.action(&ids[..1], Action::Resume).unwrap();
    let failed = wait(&queue, 0, Status::NeedsRepair);
    assert!(failed.error.contains("352441c2"));
    assert_eq!(fs::read(failed.stage().join("full")).unwrap(), b"abc");
    assert!(!folder.join("safe.bin").exists());
    queue.action(&ids[1..], Action::Resume).unwrap();
    verify(&wait(&queue, 1, Status::Completed), b"abc");
    assert_eq!(fs::read(folder.join("safe.bin")).unwrap(), b"abc");
}

#[test]
fn routing_and_schedule_commit_together() {
    let tmp = Scratch::new();
    let state = tmp.0.join("state");
    let media = tmp.0.join("Video");
    let q = Queue::open_idle(&state).unwrap();
    let config = json!({
        "queues":{"Media":{"active":1,"folder":media}},
        "categories":[{"name":"Movies","extensions":["mp4"],"queue":"Media"}],
        "schedules":{"once":{"trigger":{"once":"2020-01-01T00:00:00Z"},"action":"start_queue","queue":"Media"}}
    });
    q.automation(serde_json::from_value(config).unwrap())
        .unwrap();
    q.enqueue(
        "https://example.test/a.MP4\nhttps://example.test/b.txt",
        &tmp.0,
        true,
        Default::default(),
    )
    .unwrap();
    let jobs = q.snapshot().0;
    assert_eq!(jobs[0].queue(), "Media");
    assert_eq!(jobs[0].folder, media.canonicalize().unwrap());
    assert_eq!(jobs[1].queue(), "Main");
    assert!(q.tick().unwrap());
    drop(q);
    let q = Queue::open_idle(&state).unwrap();
    assert!(!q.tick().unwrap());
    let jobs = q.snapshot().0;
    assert_eq!(jobs[0].status, Status::Queued);
    assert_eq!(jobs[1].status, Status::Paused);
    assert!(q.automation(Default::default()).is_err());
}

#[test]
fn queue_cap_and_priority_are_respected() {
    let tmp = Scratch::new();
    let q = Queue::open_idle(&tmp.0.join("state")).unwrap();
    let s = Server::new(Mode::Ranges, Duration::from_millis(12));
    q.configure(&tmp.0, 2, 2, false).unwrap();
    q.automation(serde_json::from_value(json!({"queues":{"Media":{"active":1}}})).unwrap())
        .unwrap();
    for priority in [0, 9] {
        q.enqueue(
            &s.url,
            &tmp.0,
            false,
            crate::queue::JobOptions {
                queue: Some("Media".into()),
                priority,
                ..Default::default()
            },
        )
        .unwrap();
    }
    q.start();
    let jobs = q.snapshot().0;
    assert_eq!(jobs[0].status, Status::Queued);
    assert_eq!(jobs[1].status, Status::Downloading);
    verify(&wait(&q, 1, Status::Completed), &payload());
    verify(&wait(&q, 0, Status::Completed), &payload());
}

#[test]
fn scale_ten_thousand_paused_jobs() {
    let tmp = Scratch::new();
    let dir = tmp.0.join("state");
    let queue = Queue::open_idle(&dir).unwrap();
    let batch = crate::queue::batch::expand("https://example.test/[0001-10000].iso", None).unwrap();
    queue
        .enqueue(&batch.join("\n"), &tmp.0, true, Default::default())
        .unwrap();
    drop(queue);
    let queue = Queue::open_idle(&dir).unwrap();
    let jobs = queue.snapshot().0;
    assert_eq!(jobs.len(), 10000);
    assert_eq!(jobs[9999].name, "10000.iso");
    let ids = jobs.into_iter().map(|j| j.id).collect::<Vec<_>>();
    queue.action(&ids, Action::Remove).unwrap();
    drop(queue);
    assert!(Queue::open_idle(&dir).unwrap().snapshot().0.is_empty());
}

#[test]
fn engine_events_coalesce_and_async_replies_follow_commit() {
    let (_tmp, queue, folder) = setup();
    let (tx, rx) = std::sync::mpsc::channel();
    let events = queue.subscribe(move || {
        let _ = tx.send(());
    });
    let initial = events.borrow().clone();
    let invalid = queue.request_add(
        "file:///etc/passwd".into(),
        folder.clone(),
        true,
        Default::default(),
    );
    assert!(invalid.recv().unwrap().is_err());
    assert!(Arc::ptr_eq(&initial, &events.borrow()));
    let reply = queue.request_add(
        "https://example.test/a".into(),
        folder,
        true,
        Default::default(),
    );
    reply
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let paused = events.borrow().clone();
    assert!(initial.jobs.is_empty());
    assert_eq!(paused.jobs[0].status, Status::Paused);
    queue
        .request_action(vec![paused.jobs[0].id.clone()], Action::Remove)
        .recv()
        .unwrap()
        .unwrap();
    assert!(events.borrow().jobs.is_empty());
    assert_eq!(paused.jobs.len(), 1);
}

#[test]
fn collision_policy_never_uses_server_names_for_replacement() {
    use crate::queue::{Collision, JobOptions};
    let (_tmp, queue, folder) = setup();
    let target = folder.join("local.txt");
    fs::write(&target, b"original").unwrap();
    let replace = JobOptions {
        collision: Collision::Replace,
        ..Default::default()
    };
    assert!(
        queue
            .enqueue(
                "https://example.org/local.txt",
                &folder,
                true,
                replace.clone()
            )
            .is_err()
    );
    let stage = folder.join("partial");
    fs::create_dir(&stage).unwrap();
    let source = stage.join("full");
    fs::write(&source, b"new").unwrap();
    assert!(
        transfer::publish_with(&stage, &source, &folder, "local.txt", Collision::Skip)
            .unwrap()
            .is_none()
    );
    assert_eq!(fs::read(&target).unwrap(), b"original");
    assert!(
        transfer::publish_with(&stage, &source, &folder, "../local.txt", Collision::Replace)
            .is_err()
    );
    assert_eq!(
        transfer::publish_with(&stage, &source, &folder, "local.txt", Collision::Replace).unwrap(),
        Some(target.clone())
    );
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert_eq!(transfer::recover_published(&stage, &folder), Some(target));
}

#[test]
fn simultaneous_launch_uses_the_locked_profile_and_waits_for_desktop_startup() {
    let dir = Scratch::new();
    let queue = super::open_or_forward(&dir.0, None).unwrap().unwrap();
    let second = dir.0.clone();
    let child = thread::spawn(move || {
        super::open_or_forward(&second, Some("drift://add?url=https://example.org/report"))
    });
    thread::sleep(Duration::from_millis(160));
    let (tx, rx) = std::sync::mpsc::channel();
    let _server = drift_cli::Server::start_desktop(
        &dir.0,
        queue.clone(),
        || {},
        move |uri| {
            tx.send(drift_platform::parse_launch(uri.as_deref())?)
                .unwrap();
            Ok(())
        },
    )
    .unwrap();
    match child.join().unwrap() {
        None => (),
        Some(Ok(_)) => panic!("A second owner acquired the existing profile lock."),
        Some(Err(e)) => panic!("The second launch failed before acknowledgement. {e}"),
    }
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        drift_platform::Launch::Add {
            url: "https://example.org/report".into(),
            referer: None
        }
    );
    assert!(super::open_or_forward(&dir.0, None).is_none());
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        drift_platform::Launch::Focus
    );
    assert!(drift_cli::forward_launch(&dir.0, Some("drift://add?url=file:///secret")).is_err());
    assert!(rx.try_recv().is_err());
    assert!(queue.snapshot().0.is_empty());
}

#[test]
fn server_errors_exhaust_primary_before_a_verified_one_mib_mirror() {
    let (_tmp, queue, folder) = setup();
    let primary = Server::new(Mode::ServerError, Duration::ZERO);
    let mirror = Server::new(Mode::Ranges, Duration::ZERO);
    let body = Arc::new(vec![b'D'; 1 << 20]);
    mirror.state.lock().unwrap().data = body.clone();
    let mut options = crate::queue::JobOptions {
        mirrors: vec![mirror.url.clone()],
        name: Some("one-mib.bin".into()),
        ..Default::default()
    };
    assert!(
        queue
            .enqueue(&primary.url, &folder, false, options.clone())
            .is_err()
    );
    assert!(primary.requests.lock().unwrap().is_empty());
    options.checksum =
        Some("sha256:c1f20ec39340dba5ffe00453a443fcfc0cc7c913a9a2a187acc2aaadd7bb8f74".into());
    queue
        .enqueue(&primary.url, &folder, false, options.clone())
        .unwrap();
    verify(&wait(&queue, 0, Status::Completed), &body);
    assert_eq!(primary.requests.lock().unwrap().len(), 5);
    assert!(!mirror.requests.lock().unwrap().is_empty());
    mirror.state.lock().unwrap().data = Arc::new(vec![b'X'; 1 << 20]);
    options.name = Some("bad-copy.bin".into());
    queue
        .enqueue(&primary.url, &folder, false, options)
        .unwrap();
    let bad = wait(&queue, 1, Status::NeedsRepair);
    assert!(bad.stage().is_dir());
    assert!(!folder.join("bad-copy.bin").exists());
    assert_eq!(fs::read(folder.join("one-mib.bin")).unwrap(), *body);
}

#[test]
fn live_ranges_are_bounded_disjoint_and_cleared_on_finish() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::from_millis(35));
    let events = queue.subscribe(|| {});
    queue.add(&server.url, &folder).unwrap();
    let snapshot = eventually(|| {
        let event = events.borrow().clone();
        (event
            .segments
            .values()
            .any(|segments| segments.len() > 1 && segments.iter().any(|s| s.offset > s.start)))
        .then_some(event)
    });
    let job = &snapshot.jobs[0];
    let mut segments = snapshot.segments[&job.id].clone();
    assert!(segments.len() <= 4);
    segments.sort_by_key(|range| range.start);
    let mut prev = 0;
    for s in segments {
        assert!(
            prev <= s.start
                && s.start <= s.offset
                && s.offset <= s.end
                && s.end <= job.total.unwrap()
        );
        prev = s.end;
    }
    verify(&wait(&queue, 0, Status::Completed), &payload());
    assert!(events.borrow().segments.is_empty());
    assert!(!snapshot.segments.is_empty());
}

#[test]
fn ignored_ranges_report_a_persistent_single_stream_notice() {
    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    queue.add(&server.url, &folder).unwrap();
    let job = wait(&queue, 0, Status::Completed);
    verify(&job, &payload());
    assert!(job.range_notice().unwrap().contains("restarts from zero"));
    assert_eq!(server.requests.lock().unwrap().len(), 1);
    drop(queue);
    let reopened = Queue::open_idle(&tmp.0.join("state")).unwrap();
    assert_eq!(reopened.snapshot().0[0].range_notice(), job.range_notice());
}

#[test]
fn refreshed_query_and_queue_move_preserve_verified_staging() {
    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::from_millis(22));
    queue
        .automation(serde_json::from_value(json!({"queues":{"Archive":{"active":1}}})).unwrap())
        .unwrap();
    let old = format!("{}/file?token=old", server.url);
    let new = format!("{}/file?token=new", server.url);
    queue.add(&old, &folder).unwrap();
    let id = eventually(|| {
        let job = &queue.snapshot().0[0];
        (job.received > 512 * 1024).then(|| job.id.clone())
    });
    let change = |target: &str| {
        queue
            .request_move(id.clone(), target.into())
            .recv()
            .unwrap()
    };
    assert!(change("Archive").is_err());
    queue
        .action(std::slice::from_ref(&id), Action::Pause)
        .unwrap();
    let partial = wait(&queue, 0, Status::Paused);
    let manifest = partial.stage().join("manifest.json");
    let bitmap = partial.stage().join("ranges.bin");
    let original = fs::read(&manifest).unwrap();
    let saved = fs::read(&bitmap).unwrap();
    assert!(change("Unknown").is_err());
    change("Archive").unwrap();
    queue
        .request_speed(id.clone(), 512)
        .recv()
        .unwrap()
        .unwrap();
    let refresh = |url: &str| {
        queue
            .request_refresh(id.clone(), url.into())
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
    };
    server.requests.lock().unwrap().clear();
    assert!(refresh("https://example.org/file").is_err());
    assert!(refresh(&format!("{}/other", server.url)).is_err());
    assert!(server.requests.lock().unwrap().is_empty());
    server.state.lock().unwrap().etag = "\"b\"";
    assert!(refresh(&new).is_err());
    {
        let mut state = server.state.lock().unwrap();
        state.etag = "\"a\"";
        state.data = Arc::new(vec![1; 1024]);
    }
    assert!(refresh(&new).is_err());
    assert_eq!(fs::read(&manifest).unwrap(), original);
    assert_eq!(queue.snapshot().0[0].url, old);
    {
        let mut state = server.state.lock().unwrap();
        state.data = payload();
        state.delay = Duration::ZERO;
    }
    refresh(&new).unwrap();
    assert_eq!(fs::read(&bitmap).unwrap(), saved);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(&manifest).unwrap()).unwrap()["identity"]
            [0],
        new
    );
    drop(queue);
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    let job = queue.snapshot().0[0].clone();
    assert_eq!(job.url, new);
    assert_eq!(job.queue(), "Archive");
    assert_eq!(job.options.network.limit, 512 * 1024);
    assert_eq!(job.folder, partial.folder);
    assert_eq!(job.folder, folder.canonicalize().unwrap());
    assert_eq!(job.status, Status::Paused);
    queue.speed(Some(id.clone()), 0).unwrap();
    server.requests.lock().unwrap().clear();
    queue.action(&[id], Action::Resume).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &payload());
    let requests = server.requests.lock().unwrap();
    assert!(requests.iter().any(|(_, v)| v.is_some()));
    assert!(
        requests
            .iter()
            .filter(|(_, v)| v.is_some())
            .all(|(range, _)| range.is_some_and(|(start, _)| start > 0))
    );
}

#[test]
fn retry_deadline_and_budget_survive_restart_without_occupying_a_slot() {
    let (tmp, queue, folder) = setup();
    let busy = Server::new(Mode::ServerError, Duration::from_secs(3));
    let ready = Server::new(Mode::Ranges, Duration::ZERO);
    let body = Arc::new(vec![42; 32768]);
    ready.state.lock().unwrap().data = body.clone();
    let start = Instant::now();
    queue.add(&busy.url, &folder).unwrap();
    let retry = eventually(|| queue.snapshot().0[0].retry);
    assert_eq!((retry.source, retry.attempt), (0, 1));
    busy.state.lock().unwrap().delay = Duration::ZERO;
    drop(queue);
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    assert_eq!(queue.snapshot().0[0].retry, Some(retry));
    queue.add(&ready.url, &folder).unwrap();
    verify(&wait(&queue, 1, Status::Completed), &body);
    assert_eq!(busy.requests.lock().unwrap().len(), 1);
    assert!(wait(&queue, 0, Status::Failed).retry.is_none());
    assert!(start.elapsed() >= Duration::from_secs(3));
    assert_eq!(busy.requests.lock().unwrap().len(), 5);
}

#[test]
fn idle_reply_includes_pending_retries_and_only_requested_failures() {
    let (_tmp, queue, folder) = setup();
    let receive = |reply: crate::queue::Reply| reply.recv_timeout(Duration::from_secs(10)).unwrap();
    receive(queue.when_idle(&[])).unwrap();
    let server = Server::new(Mode::LimitedOnce, Duration::from_secs(3));
    queue.add(&server.url, &folder).unwrap();
    let job = eventually(|| {
        let job = queue.snapshot().0.remove(0);
        job.retry.map(|_| job.id)
    });
    let waiting = queue.when_idle(std::slice::from_ref(&job));
    assert!(matches!(
        waiting.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    queue.action(&[job], Action::Pause).unwrap();
    receive(waiting).unwrap();
    let failure = Server::new(Mode::NotFound, Duration::ZERO);
    queue.add(&failure.url, &folder).unwrap();
    let failed = wait(&queue, 1, Status::Failed);
    assert_eq!(receive(queue.when_idle(&[failed.id])), Err(failed.error));
    receive(queue.when_idle(&[])).unwrap();
}

#[test]
fn manual_pause_keeps_a_delayed_retry_stopped_and_cancel_clears_it() {
    let (tmp, queue, folder) = setup();
    let busy = Server::new(Mode::LimitedOnce, Duration::from_secs(1));
    queue.add(&busy.url, &folder).unwrap();
    let retry = eventually(|| queue.snapshot().0[0].retry);
    let id = queue.snapshot().0[0].id.clone();
    queue
        .action(std::slice::from_ref(&id), Action::Pause)
        .unwrap();
    drop(queue);
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    thread::sleep(Duration::from_millis(1200));
    let job = queue.snapshot().0[0].clone();
    assert_eq!(job.status, Status::Paused);
    assert_eq!(job.retry, Some(retry));
    queue.action(&[id], Action::Cancel).unwrap();
    assert!(queue.snapshot().0[0].retry.is_none());
    assert_eq!(busy.requests.lock().unwrap().len(), 1);
}

#[test]
fn five_rate_limited_jobs_hold_only_their_source_origin_across_restart() {
    let (tmp, queue, folder) = setup();
    let limited = Server::new(Mode::RateLimited, Duration::from_secs(4));
    let other = Server::new(Mode::Ignore, Duration::ZERO);
    let body = Arc::new(vec![13; 8192]);
    other.state.lock().unwrap().data = body.clone();
    let urls = (0..6)
        .map(|i| format!("{}/limited-{i}", limited.url))
        .collect::<Vec<_>>()
        .join("\n");
    queue.add(&urls, &folder).unwrap();
    eventually(|| {
        let records = queue.snapshot().0;
        records
            .iter()
            .take(5)
            .all(|j| j.retry.is_some_and(|retry| retry.rate_limited))
            .then_some(())
    });
    drop(queue);
    let queue = Queue::open(&tmp.0.join("state")).unwrap();
    queue.add(&other.url, &folder).unwrap();
    verify(&wait(&queue, 6, Status::Completed), &body);
    assert_eq!(limited.requests.lock().unwrap().len(), 5);
    assert!(queue.snapshot().0[5].retry.is_none());
    {
        let mut fixture = limited.state.lock().unwrap();
        fixture.mode = Mode::Ignore;
        fixture.delay = Duration::ZERO;
        fixture.data = body.clone();
    }
    for i in 0..6 {
        verify(&wait(&queue, i, Status::Completed), &body);
    }
    assert_eq!(limited.requests.lock().unwrap().len(), 11);
}

#[test]
fn compare_mirror_samples_before_fetch_and_preserve_selection() {
    let (tmp, queue, folder) = setup();
    let primary = Server::new(Mode::Ranges, Duration::from_millis(400));
    let malformed = Server::new(Mode::Broken, Duration::ZERO);
    let fast = Server::new(Mode::Ranges, Duration::ZERO);
    let body = Arc::new(vec![b'D'; 1 << 20]);
    for server in [&primary, &malformed, &fast] {
        server.state.lock().unwrap().data = body.clone();
    }
    let mut options = crate::queue::JobOptions {
        fastest_mirror: true,
        network: crate::queue::Network {
            referer: Some("https://private-fixture.test/source".into()),
            user_agent: Some("private-fixture-agent".into()),
            ..Default::default()
        },
        mirrors: vec![malformed.url.clone(), fast.url.clone()],
        name: Some("chosen.bin".into()),
        ..Default::default()
    };
    assert!(
        queue
            .enqueue(&primary.url, &folder, false, options.clone())
            .is_err()
    );
    assert!(primary.requests.lock().unwrap().is_empty());
    options.checksum =
        Some("sha256:c1f20ec39340dba5ffe00453a443fcfc0cc7c913a9a2a187acc2aaadd7bb8f74".into());
    queue
        .enqueue(&primary.url, &folder, false, options)
        .unwrap();
    let complete = wait(&queue, 0, Status::Completed);
    verify(&complete, &body);
    assert_eq!(complete.url, validate_url(&primary.url).unwrap().as_str());
    use std::sync::atomic::Ordering::Relaxed;
    assert!(primary.saw_private_header.load(Relaxed));
    assert!(!fast.saw_private_header.load(Relaxed));
    assert!(!malformed.saw_private_header.load(Relaxed));
    assert_eq!(complete.options.mirror_order, [2, 0, 1]);
    for server in [&primary, &malformed] {
        let requests = server.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, Some((0, 131071)));
    }
    assert!(fast.requests.lock().unwrap().len() > 1);
    drop(queue);
    let reopened = Queue::open(&tmp.0.join("state")).unwrap();
    let saved = reopened.snapshot().0.remove(0);
    assert_eq!(saved.transfer_address(), Some(fast.url.as_str()));
}

#[test]
fn pause_during_mirror_comparison_discards_samples_and_untrusted_order() {
    let (_tmp, queue, folder) = setup();
    let slow = Server::new(Mode::Stall, Duration::from_secs(4));
    let fast = Server::new(Mode::Ranges, Duration::ZERO);
    let mut options = crate::queue::JobOptions {
        fastest_mirror: true,
        mirror_order: vec![1, 0],
        mirrors: vec![fast.url.clone(); 8],
        checksum: Some(
            "sha256:c1f20ec39340dba5ffe00453a443fcfc0cc7c913a9a2a187acc2aaadd7bb8f74".into(),
        ),
        ..Default::default()
    };
    assert!(
        queue
            .enqueue(&slow.url, &folder, false, options.clone())
            .is_err()
    );
    options.mirrors.truncate(1);
    queue.enqueue(&slow.url, &folder, false, options).unwrap();
    eventually(|| (!slow.requests.lock().unwrap().is_empty()).then_some(()));
    let job = queue.snapshot().0.remove(0);
    queue.action(&[job.id], Action::Pause).unwrap();
    let paused = wait(&queue, 0, Status::Paused);
    assert!(paused.options.mirror_order.is_empty());
    assert_eq!(paused.received, 0);
    assert!(!paused.stage().exists());
}

#[test]
fn proxy_faults_keep_byte_identity_with_manual_and_pac_routes() {
    use drift_testkit::Transport::{HttpProxy, Socks5};
    for (transport, policy) in [
        (HttpProxy, false),
        (Socks5, false),
        (HttpProxy, true),
        (Socks5, true),
    ] {
        for mode in [
            Mode::Ranges,
            Mode::Ignore,
            Mode::Broken,
            Mode::ResetOnce,
            Mode::LimitedOnce,
            Mode::BusyOnce,
            Mode::GzipRange,
            Mode::ShortRange,
            Mode::RangeIgnored,
            Mode::Changed,
        ] {
            let tmp = Scratch::new();
            let server = Server::proxy(mode, transport);
            let addr = server.url.trim_start_matches("http://");
            let mut network = crate::queue::Network::default();
            if policy {
                let route = if transport == Socks5 {
                    "SOCKS5"
                } else {
                    "PROXY"
                };
                network.pac = Some(format!(
                    r#"function FindProxyForURL(url,host){{
                    if (dnsDomainIs(host, ".invalid")) return "{route} {addr}";
                    return "DIRECT";
                }}"#
                ));
            } else {
                let scheme = if transport == Socks5 {
                    "socks5h"
                } else {
                    "http"
                };
                network.proxy = Some(format!("{scheme}://{addr}"));
            }
            let path = transfer::download_with(
                "http://files.invalid/file",
                &tmp.0,
                1,
                &AtomicBool::new(false),
                |_, _| {},
                |_| {},
                &network,
            )
            .unwrap_or_else(|e| {
                panic!(
                    "SOCKS {} PAC {policy} mode {}: {e}",
                    transport == Socks5,
                    mode as u8
                )
            });
            assert_eq!(fs::read(path).unwrap(), *payload());
            assert!(!server.requests.lock().unwrap().is_empty());
        }
    }
}

#[test]
fn recurring_starts_only_publish_committed_resumes_and_disarm_on_edit() {
    use std::sync::mpsc::TryRecvError;
    let tmp = Scratch::new();
    let q = Queue::open_idle(&tmp.0.join("state")).unwrap();
    let config = json!({
        "queues":{"Media":{"active":1}},
        "categories":[{"name":"Movies","extensions":["mp4"],"queue":"Media"}],
        "schedules":{"Morning":{"trigger":{"every":1},"action":"start_queue","queue":"Media"}}
    });
    q.automation(serde_json::from_value(config).unwrap())
        .unwrap();
    let schedule = || q.snapshot().1.automation.schedules["Morning"].clone();
    let initial = schedule();
    let mut invalid = initial.clone();
    invalid.queue = None;
    assert!(q.watch_starts("Morning".into(), invalid).is_none());
    let rx = q.watch_starts("Morning".into(), initial.clone()).unwrap();
    let wait = || {
        let start = Instant::now();
        while !q.tick().unwrap() {
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(25));
        }
    };
    let skipped = q
        .enqueue(
            "https://example.org/skip.zip",
            &tmp.0,
            true,
            Default::default(),
        )
        .unwrap();
    wait();
    assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    for path in ["a.mp4", "b.mp4"] {
        let id = q
            .enqueue(
                &format!("https://example.org/{path}"),
                &tmp.0,
                true,
                Default::default(),
            )
            .unwrap();
        wait();
        assert_eq!(rx.try_recv().unwrap(), id);
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    }
    let mut jobs = q.snapshot().0;
    assert_eq!(
        jobs.iter().find(|job| job.id == skipped[0]).unwrap().status,
        Status::Paused
    );
    let mut config = q.snapshot().1.automation;
    let rule = config.schedules.get_mut("Morning").unwrap();
    rule.next = Some("2020-01-01T00:00:00Z".parse().unwrap());
    rule.max_late_seconds = Some(5);
    for job in &mut jobs {
        job.status = Status::Paused;
    }
    let mut started = vec![];
    config
        .evaluate_with_starts(
            &mut jobs,
            "2020-01-01T00:00:30Z".parse().unwrap(),
            |_, id| started.push(id.to_owned()),
        )
        .unwrap();
    assert!(started.is_empty() && jobs.iter().all(|j| j.status == Status::Paused));
    q.automation(config).unwrap();
    assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
    assert!(q.watch_starts("Morning".into(), initial).is_none());
    let replacement = q.watch_starts("Morning".into(), schedule()).unwrap();
    q.schedule("Morning".into(), None).unwrap();
    assert_eq!(replacement.try_recv(), Err(TryRecvError::Disconnected));
}
