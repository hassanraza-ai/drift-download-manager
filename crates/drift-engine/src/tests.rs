use crate::EngineHandle as Queue;
use drift_core::{Action, Job, Status, validate_url};
use drift_http::filename;
use drift_store::{publish, read_queue_snapshot, write_json};
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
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

fn payload() -> Arc<Vec<u8>> {
    static DATA: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
    DATA.get_or_init(|| {
        Arc::new(
            (0..6 * 1024 * 1024 + 71usize)
                .map(|index| ((index ^ (index >> 7)).wrapping_mul(131) & 0xff) as u8)
                .collect(),
        )
    })
    .clone()
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ranges,
    Ignore,
    Broken,
    Unknown,
    Truncated,
}

#[derive(Clone)]
struct Source {
    data: Arc<Vec<u8>>,
    mode: Mode,
    etag: &'static str,
    delay: Duration,
}

type Requests = Arc<Mutex<Vec<(Option<(usize, usize)>, Option<String>)>>>;

struct Server {
    url: String,
    state: Arc<Mutex<Source>>,
    requests: Requests,
    stop: Arc<AtomicBool>,
    listener: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn new(mode: Mode, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(Mutex::new(Source {
            data: payload(),
            mode,
            etag: "\"a\"",
            delay,
        }));
        let requests = Requests::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (state_clone, requests_clone, stop_clone) =
            (state.clone(), requests.clone(), stop.clone());
        let listener = thread::spawn(move || {
            while !stop_clone.load(Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = state_clone.clone();
                        let requests = requests_clone.clone();
                        thread::spawn(move || {
                            let _ = respond(stream, &state, &requests);
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        });
        Self {
            url,
            state,
            stop,
            requests,
            listener: Some(listener),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        self.listener.take().unwrap().join().unwrap();
    }
}

fn respond(
    mut stream: TcpStream,
    state: &Mutex<Source>,
    requests: &Requests,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut reader = BufReader::new(&stream);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut range: Option<(usize, usize)> = None;
    let mut validator = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("if-range") {
                validator = Some(value.trim().to_owned());
            } else if key.eq_ignore_ascii_case("range") {
                range = value
                    .trim()
                    .strip_prefix("bytes=")
                    .and_then(|range| range.split_once('-'))
                    .and_then(|(start, end)| Some((start.parse().ok()?, end.parse().ok()?)));
            }
        }
    }
    requests.lock().unwrap().push((range, validator.clone()));
    if first.contains(" /redirect ") || first.contains(" /unsupported ") {
        let target = if first.contains(" /redirect ") {
            "/file"
        } else {
            "ftp://example.test/file"
        };
        return write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    let source = state.lock().unwrap().clone();
    let allowed = matches!(source.mode, Mode::Ranges | Mode::Broken)
        && validator
            .as_deref()
            .is_none_or(|value| value == source.etag);
    let mut body = source.data.as_slice();
    if let Some((start, mut end)) = range.filter(|_| allowed) {
        if source.mode == Mode::Broken && end > start {
            end -= 1;
        }
        if end >= body.len() {
            return write!(
                stream,
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\n",
            body.len()
        )?;
        body = &body[start..=end];
    } else {
        write!(stream, "HTTP/1.1 200 OK\r\n")?;
    }
    if source.mode != Mode::Unknown {
        write!(stream, "Content-Length: {}\r\n", body.len())?;
    }
    write!(
        stream,
        "Connection: close\r\nETag: {}\r\nContent-Disposition: attachment; filename=\"sample.bin\"\r\n\r\n",
        source.etag
    )?;
    if source.mode == Mode::Truncated {
        body = &body[..1234];
    }
    for chunk in body.chunks(64 * 1024) {
        stream.write_all(chunk)?;
        if body.len() > 1 {
            thread::sleep(source.delay);
        }
    }
    Ok(())
}

fn eventually<T>(condition: impl Fn() -> Option<T>) -> T {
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
    queue.action(&[id.clone()], Action::Pause).unwrap();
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
    queue.action(&[id.clone()], Action::Pause).unwrap();
    wait(&queue, 0, Status::Paused);
    let replacement: Arc<Vec<u8>> = Arc::new(payload().iter().map(|byte| byte ^ 0xff).collect());
    *server.state.lock().unwrap() = Source {
        data: replacement.clone(),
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
fn legacy_import_recovers_a_published_file_and_only_runs_once() {
    let tmp = Scratch::new();
    let state = tmp.0.join("state");
    let folder = tmp.0.join("Downloads");
    fs::create_dir(&state).unwrap();
    fs::create_dir(&folder).unwrap();
    let queue_path = state.join("queue.json");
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
    let legacy_bytes = fs::read(&queue_path).unwrap();
    let queue = Queue::open(&state).unwrap();
    verify(&wait(&queue, 0, Status::Completed), b"complete");
    let persisted = read_queue_snapshot(&state).unwrap();
    assert_eq!(persisted.jobs[0].status, Status::Completed);
    assert_eq!(persisted.settings.folder, folder);
    assert!(persisted.settings.watch_clipboard);
    assert_eq!(
        fs::read(state.join("queue.json.bak")).unwrap(),
        legacy_bytes
    );
    assert_eq!(fs::read(&queue_path).unwrap(), legacy_bytes);
    assert!(Queue::open(&state).is_err());

    queue.action(&[id], Action::Remove).unwrap();
    queue.begin_close();
    assert!(queue.finish_close().unwrap());
    drop(queue);
    let queue = Queue::open(&state).unwrap();
    assert!(queue.snapshot().0.is_empty());
    assert!(folder.join("example.bin").is_file());
    assert_eq!(
        fs::read(state.join("queue.json.bak")).unwrap(),
        legacy_bytes
    );
}

#[test]
fn resumes_data_written_by_the_python_release() {
    let tmp = Scratch::new();
    let folder = tmp.0.join("Downloads");
    fs::create_dir(tmp.0.join("state")).unwrap();
    fs::create_dir(&folder).unwrap();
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
fn broken_legacy_queue_can_be_retried_after_repair() {
    let state = Scratch::new();
    let path = state.0.join("queue.json");
    fs::write(&path, b"invalid JSON").unwrap();
    assert!(Queue::open(&state.0).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"invalid JSON");
    assert!(!state.0.join("queue.json.bak").exists());

    write_json(
        &path,
        &json!({
            "settings": { "folder": state.0, "active": 3, "connections": 6 },
            "jobs": [],
        }),
    )
    .unwrap();
    let queue = Queue::open(&state.0).unwrap();
    assert_eq!(queue.snapshot().1.active, 3);
    assert!(state.0.join("queue.json.bak").is_file());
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
    let mut headers = ureq::http::HeaderMap::new();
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

#[cfg(unix)]
#[test]
fn resumes_byte_identically_after_sigkill() {
    use std::process::{Child, Command};

    struct TransferProcess(Child);
    impl Drop for TransferProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let tmp = Scratch::new();
    let state = tmp.0.join("state");
    let folder = tmp.0.join("Downloads");
    let server = Server::new(Mode::Ranges, Duration::from_millis(160));
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "tests::crash_fixture_process"])
        .env("DRIFT_CRASH_TEST_STATE", &state)
        .env("DRIFT_CRASH_TEST_FOLDER", &folder)
        .env("DRIFT_CRASH_TEST_URL", &server.url)
        .spawn()
        .unwrap();
    let mut process = TransferProcess(child);
    let id = eventually(|| {
        let snapshot = read_queue_snapshot(&state).ok()?;
        let job = snapshot.jobs.first()?;
        job.stage()
            .join("ranges.bin")
            .is_file()
            .then(|| job.id.clone())
    });
    process.0.kill().unwrap();
    let status = process.0.wait().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(status.signal(), Some(9));

    server.state.lock().unwrap().delay = Duration::ZERO;
    server.requests.lock().unwrap().clear();
    let queue = Queue::open(&state).unwrap();
    assert_eq!(queue.snapshot().0[0].status, Status::Paused);
    queue.action(&[id], Action::Resume).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &payload());

    let validated_bytes: usize = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(range, validator)| {
            validator.as_ref()?;
            range.map(|(start, end)| end - start + 1)
        })
        .sum();
    assert!(validated_bytes > 0 && validated_bytes < payload().len());
}

#[cfg(unix)]
#[test]
#[ignore = "run in a subprocess by resumes_byte_identically_after_sigkill"]
fn crash_fixture_process() {
    let state = std::env::var_os("DRIFT_CRASH_TEST_STATE").unwrap();
    let folder = std::env::var_os("DRIFT_CRASH_TEST_FOLDER").unwrap();
    let url = std::env::var("DRIFT_CRASH_TEST_URL").unwrap();
    let queue = Queue::open(PathBuf::from(state).as_path()).unwrap();
    let folder = PathBuf::from(folder);
    queue.configure(&folder, 1, 4, false).unwrap();
    queue.add(&url, &folder).unwrap();
    thread::sleep(Duration::from_secs(30));
}
