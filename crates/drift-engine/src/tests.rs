use crate::{AddOptions, EngineHandle as Queue};
use drift_core::{Action, ConnectionLimits, Job, Settings, Status, validate_url};
use drift_http::filename;
use drift_store::{publish, read_queue_snapshot, write_json};
use drift_testkit::{Mode, Server, Source, payload};
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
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
    queue
        .configure(Settings {
            folder: folder.clone(),
            active: 1,
            connections: 4,
            connection_limits: ConnectionLimits::default(),
            proxy: Default::default(),
            bandwidth_limit: None,
            bandwidth_profiles: Vec::new(),
            collision_policy: Default::default(),
            categories: Vec::new(),
            schedules: Vec::new(),
            watch_clipboard: true,
            clipboard_rules: Default::default(),
            desktop_notifications: false,
            appearance: Default::default(),
            table_layouts: Default::default(),
        })
        .unwrap();
    (tmp, queue, folder)
}

fn verify(job: &Job, bytes: &[u8]) {
    assert_eq!(fs::read(&job.path).unwrap(), bytes);
    assert_eq!(job.received, bytes.len() as u64);
    assert_eq!(job.total, Some(bytes.len() as u64));
    assert!(!job.stage().exists());
}

#[test]
fn browser_handoff_can_finish_after_restart_and_repeat_its_acknowledgement() {
    let temporary = Scratch::new();
    let queue = Queue::open_portable(&temporary.0, false).unwrap();
    let address = validate_url("https://example.test/file.zip").unwrap();
    let accepted = queue.reserve_browser_download(address.clone()).unwrap();
    let discarded = queue.reserve_browser_download(address).unwrap();
    drop(queue);

    let reopened = Queue::open_portable(&temporary.0, false).unwrap();
    assert!(reopened.snapshot().0[0].error.contains("interrupted"));
    assert!(reopened.finish_browser_download(&discarded, false).unwrap());
    assert!(reopened.finish_browser_download(&discarded, false).unwrap());
    assert!(reopened.finish_browser_download(&accepted, true).unwrap());
    assert!(reopened.finish_browser_download(&accepted, true).unwrap());
    assert!(!reopened.finish_browser_download(&accepted, false).unwrap());
    let jobs = reopened.snapshot().0;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].status, Status::Queued);
    assert!(!jobs[0].browser_reserved);
    assert!(jobs[0].error.is_empty());
}

#[test]
fn portable_queue_follows_its_data_folder_and_keeps_checkpoints() {
    let temporary = Scratch::new();
    let original = temporary.0.join("original").join("data");
    let queue = Queue::open_portable(&original, false).unwrap();
    let url = "https://example.test/archive.zip";
    queue
        .enqueue(
            url,
            AddOptions {
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let job = queue.snapshot().0.remove(0);
    let size = drift_store::BLOCK_SIZE;
    drift_store::prepare_stage(&job.stage()).unwrap();
    let file = drift_store::SparseFile::open(
        &job.stage(),
        (
            url.to_owned(),
            size,
            drift_core::Validator("etag".into(), "\"original\"".into()),
        ),
    )
    .unwrap();
    file.sink(0..size)
        .unwrap()
        .write(&vec![42; size as usize])
        .unwrap();
    file.checkpoint().unwrap();
    drop(file);
    drop(queue);

    let moved = temporary.0.join("moved");
    fs::rename(original.parent().unwrap(), &moved).unwrap();
    let data = moved.join("data");
    let queue = Queue::open_portable(&data, false).unwrap();
    let (jobs, settings, _) = queue.snapshot();
    let job = &jobs[0];
    assert_eq!(
        settings.folder,
        data.canonicalize().unwrap().join("Downloads")
    );
    assert_eq!(job.folder, settings.folder);
    assert_eq!(
        drift_store::SparseFile::checkpointed_progress(&job.stage()).unwrap(),
        (size, size)
    );
}

#[test]
fn download_notifications_follow_the_persisted_result_and_user_setting() {
    let (temporary, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    let mut notices = queue.subscribe_desktop_notices();
    let url = format!("{}/sample.bin", server.url);
    queue.add(&url, &folder).unwrap();
    wait(&queue, 0, Status::Completed);
    assert!(matches!(
        notices.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    let (_, mut settings, _) = queue.snapshot();
    settings.desktop_notifications = true;
    queue.configure(settings).unwrap();
    queue.add(&url, &folder).unwrap();
    let job = wait(&queue, 1, Status::Completed);
    let notice = notices.try_recv().unwrap();
    assert_eq!(notice.title, "Download complete");
    assert_eq!(notice.message, job.name);
    assert_eq!(
        read_queue_snapshot(&temporary.0.join("state"))
            .unwrap()
            .jobs[1]
            .status,
        Status::Completed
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
fn batch_head_preview_reports_size_and_collision_without_queuing_jobs() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use tokio::sync::mpsc;

    let (_tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.proxy = drift_core::proxy::ProxySettings::Direct;
    queue.configure(settings).unwrap();
    fs::write(folder.join("renamed.zip"), b"original").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            let response = match line.as_str() {
                "HEAD /file HTTP/1.1\r\n" => {
                    "HTTP/1.1 200 OK\r\nContent-Length: 1234\r\nContent-Disposition: attachment; filename=renamed.zip\r\nConnection: close\r\n\r\n"
                }
                "HEAD /missing HTTP/1.1\r\n" => {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 99\r\nConnection: close\r\n\r\n"
                }
                line => panic!("Unexpected request {line:?}"),
            };
            while line != "\r\n" {
                line.clear();
                assert_ne!(stream.read_line(&mut line).unwrap(), 0);
            }
            stream.get_mut().write_all(response.as_bytes()).unwrap();
        }
    });
    let (updates, mut results) = mpsc::unbounded_channel();
    queue
        .probe_batch(
            vec![
                format!("http://{address}/file"),
                format!("http://{address}/missing"),
            ],
            None,
            None,
            updates,
        )
        .unwrap();
    let mut rows = Vec::new();
    for _ in 0..2 {
        rows.push(eventually(|| results.try_recv().ok()));
    }
    rows.sort_unstable_by_key(|(index, _)| *index);
    assert_eq!(rows[0].1.status, Some(200));
    assert_eq!(rows[0].1.size, Some(1234));
    assert!(rows[0].1.conflict);
    assert_eq!(rows[1].1.status, Some(404));
    assert_eq!(rows[1].1.size, None);
    assert!(!rows[1].1.conflict);
    assert!(queue.snapshot().0.is_empty());
    server.join().unwrap();
}

#[test]
fn hls_vod_selects_a_variant_and_assembles_byte_ranges_in_order() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let (_tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.proxy = drift_core::proxy::ProxySettings::Direct;
    queue.configure(settings).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let master = b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=128000,RESOLUTION=640x360\nvod.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=256000,RESOLUTION=1920x1080\nhigh.m3u8\n";
        let vod = b"#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n#EXT-X-BYTERANGE:4@0\nfile.ts\n#EXTINF:2,\n#EXT-X-BYTERANGE:4\nfile.ts\n#EXT-X-ENDLIST\n";
        for index in 0..4 {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut request = String::new();
            loop {
                let start = request.len();
                assert_ne!(stream.read_line(&mut request).unwrap(), 0);
                if &request[start..] == "\r\n" {
                    break;
                }
            }
            let (status, header, body): (_, _, &[u8]) = match index {
                0 => {
                    assert!(request.starts_with("GET /media.m3u8 "));
                    ("200 OK", "", master)
                }
                1 => {
                    assert!(request.starts_with("GET /vod.m3u8 "));
                    ("200 OK", "", vod)
                }
                2 => {
                    assert!(
                        request
                            .to_ascii_lowercase()
                            .contains("range: bytes=0-3\r\n")
                    );
                    (
                        "206 Partial Content",
                        "Content-Range: bytes 0-3/8\r\n",
                        b"abcd",
                    )
                }
                _ => {
                    assert!(
                        request
                            .to_ascii_lowercase()
                            .contains("range: bytes=4-7\r\n")
                    );
                    (
                        "206 Partial Content",
                        "Content-Range: bytes 4-7/8\r\n",
                        b"efgh",
                    )
                }
            };
            write!(
                stream.get_mut(),
                "HTTP/1.1 {status}\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.get_mut().write_all(body).unwrap();
        }
    });
    queue
        .enqueue(
            &format!("http://{address}/media.m3u8"),
            AddOptions {
                folder: Some(&folder),
                video_height: Some(720),
                ..AddOptions::default()
            },
        )
        .unwrap();
    let job = wait(&queue, 0, Status::Completed);
    assert_eq!(job.name, "media.ts");
    verify(&job, b"abcdefgh");
    server.join().unwrap();
}

#[test]
fn hls_aes128_uses_the_sequence_iv_and_fetches_each_key_once() {
    use aws_lc_rs::{
        cipher::{AES_128, EncryptionContext, PaddedBlockEncryptingKey, UnboundCipherKey},
        iv::FixedLength,
    };
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let (_tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.proxy = drift_core::proxy::ProxySettings::Direct;
    queue.configure(settings).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let key = [23; 16];
    let encrypt = |data: &[u8], sequence: u128| {
        let mut bytes = data.to_vec();
        let encrypt =
            PaddedBlockEncryptingKey::cbc_pkcs7(UnboundCipherKey::new(&AES_128, &key).unwrap())
                .unwrap();
        encrypt
            .less_safe_encrypt(
                &mut bytes,
                EncryptionContext::Iv128(FixedLength::from(&sequence.to_be_bytes())),
            )
            .unwrap();
        bytes
    };
    let first = encrypt(b"first segment", 7);
    let second = encrypt(b"second segment", 8);
    let server = thread::spawn(move || {
        let manifest = b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:2,\none.ts\n#EXTINF:2,\ntwo.ts\n#EXT-X-ENDLIST\n";
        for (path, body) in [
            ("secure.m3u8", manifest.as_slice()),
            ("key.bin", key.as_slice()),
            ("one.ts", first.as_slice()),
            ("two.ts", second.as_slice()),
        ] {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).unwrap();
            assert!(line.starts_with(&format!("GET /{path} ")));
            while line != "\r\n" {
                line.clear();
                assert_ne!(stream.read_line(&mut line).unwrap(), 0);
            }
            write!(
                stream.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.get_mut().write_all(body).unwrap();
        }
    });
    queue
        .add(&format!("http://{address}/secure.m3u8"), &folder)
        .unwrap();
    verify(
        &wait(&queue, 0, Status::Completed),
        b"first segmentsecond segment",
    );
    server.join().unwrap();
}

#[test]
fn a_full_batch_of_ten_thousand_jobs_survives_reopen() {
    use drift_core::batch::{self, Wildcard};

    let scratch = Scratch::new();
    let directory = scratch.0.join("state");
    let folder = scratch.0.join("downloads");
    let urls = batch::expand(
        "https://example.test/file[00001-10000].zip",
        Wildcard {
            from: 0,
            to: 0,
            padding: 0,
        },
    )
    .unwrap();
    let queue = Queue::open_idle(&directory).unwrap();
    let ids = queue
        .enqueue(
            &urls.join("\n"),
            AddOptions {
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    assert_eq!(ids.len(), batch::MAX_BATCH_URLS);
    drop(queue);
    let reopened = Queue::open_idle(&directory).unwrap();
    let jobs = reopened.snapshot().0;
    assert_eq!(jobs.len(), urls.len());
    assert!(jobs.iter().zip(&urls).zip(&ids).all(|((job, url), id)| {
        job.status == Status::Paused && job.url == *url && job.id == *id
    }));
}

#[test]
fn anonymous_ftp_downloads_use_binary_mode_and_confirm_completion() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let (_tmp, queue, folder) = setup();
    let (_, mut settings, _) = queue.snapshot();
    settings.proxy = drift_core::proxy::ProxySettings::Direct;
    queue.configure(settings).unwrap();
    let payload = b"binary\x00data\r\nfor download";
    for (index, (passive_fallback, completion)) in [(false, 226), (true, 226), (false, 550)]
        .into_iter()
        .enumerate()
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!(
            "ftp://{}/archive%20copy.bin",
            listener.local_addr().unwrap()
        );
        let server = thread::spawn(move || {
            let (mut control, _) = listener.accept().unwrap();
            control
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            control.write_all(b"220 ready\r\n").unwrap();
            let mut input = BufReader::new(control.try_clone().unwrap());
            let mut data = None;
            let mut command = String::new();
            while input.read_line(&mut command).unwrap() != 0 {
                let response = match command.trim_end() {
                    "USER anonymous" => "331 password needed".into(),
                    "PASS anonymous@" => "230 logged in".into(),
                    "TYPE I" => "200 binary mode".into(),
                    "SIZE archive copy.bin" => format!("213 {}", payload.len()),
                    "MDTM archive copy.bin" => "502 not available".into(),
                    "EPSV" if passive_fallback => "500 use PASV".into(),
                    "EPSV" | "PASV" => {
                        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                        let port = listener.local_addr().unwrap().port();
                        data = Some(listener);
                        if command.starts_with("EPSV") {
                            format!("229 Entering Extended Passive Mode (|||{port}|)")
                        } else {
                            format!(
                                "227 Entering Passive Mode (192,0,2,1,{},{})",
                                port / 256,
                                port % 256
                            )
                        }
                    }
                    "RETR archive copy.bin" => {
                        control
                            .write_all(b"150 opening data connection\r\n")
                            .unwrap();
                        let (mut stream, _) = data.take().unwrap().accept().unwrap();
                        stream.write_all(payload).unwrap();
                        drop(stream);
                        format!("{completion} transfer result")
                    }
                    _ => panic!("Unexpected FTP command {command:?}"),
                };
                write!(control, "{response}\r\n").unwrap();
                command.clear();
            }
        });
        queue.add(&address, &folder).unwrap();
        if completion == 226 {
            verify(&wait(&queue, index, Status::Completed), payload);
        } else {
            let job = wait(&queue, index, Status::Failed);
            assert!(
                job.error
                    .contains("FTP transfer completion returned status 550")
            );
            assert!(job.path.is_empty());
        }
        server.join().unwrap();
    }
}

#[test]
fn ftp_resume_reopens_saved_blocks_and_checks_server_offsets() {
    use drift_store::BLOCK_SIZE;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    let block = BLOCK_SIZE as usize;
    let prefix = block * 2 + 31;
    for ignores_offset in [false, true] {
        let (tmp, queue, folder) = setup();
        let (_, mut settings, _) = queue.snapshot();
        settings.proxy = drift_core::proxy::ProxySettings::Direct;
        queue.configure(settings).unwrap();
        let payload: Arc<Vec<_>> = Arc::new(
            (0..block * 4 + 421)
                .map(|index| (index / block) as u8 ^ drift_testkit::payload_byte(index))
                .collect(),
        );
        let expected = Arc::clone(&payload);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("ftp://{}/file.bin", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let mut transfers = Vec::new();
            let attempts = if ignores_offset { 3 } else { 2 };
            for attempt in 0..attempts {
                let (mut control, _) = listener.accept().unwrap();
                control
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                control.write_all(b"220 ready\r\n").unwrap();
                let mut input = BufReader::new(control.try_clone().unwrap());
                let mut data = None;
                let mut command = String::new();
                let mut offset = 0;
                while input.read_line(&mut command).unwrap() != 0 {
                    let response = match command.trim_end() {
                        "USER anonymous" => "230 logged in".into(),
                        "TYPE I" => "200 binary mode".into(),
                        "SIZE file.bin" => format!("213 {}", payload.len()),
                        "MDTM file.bin" => "213 20260102030405".into(),
                        "EPSV" => {
                            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                            let port = listener.local_addr().unwrap().port();
                            data = Some(listener);
                            format!("229 Entering Extended Passive Mode (|||{port}|)")
                        }
                        command if command.starts_with("REST ") => {
                            offset = command[5..].parse().unwrap();
                            "350 offset accepted".into()
                        }
                        "RETR file.bin" => {
                            transfers.push(offset);
                            control
                                .write_all(b"150 opening data connection\r\n")
                                .unwrap();
                            let (mut stream, _) = data.take().unwrap().accept().unwrap();
                            if attempt == 0 {
                                stream.write_all(&payload[..prefix]).unwrap();
                                stream
                                    .set_read_timeout(Some(Duration::from_secs(5)))
                                    .unwrap();
                                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                                break;
                            }
                            if attempt == 1 && ignores_offset {
                                let _ = stream.write_all(&payload);
                                break;
                            }
                            stream.write_all(&payload[offset..]).unwrap();
                            drop(stream);
                            "226 transfer complete".into()
                        }
                        _ => panic!("Unexpected FTP command {command:?}"),
                    };
                    write!(control, "{response}\r\n").unwrap();
                    command.clear();
                }
            }
            transfers
        });
        queue.add(&address, &folder).unwrap();
        let job = eventually(|| {
            let job = queue.snapshot().0[0].clone();
            (job.received >= prefix as u64).then_some(job)
        });
        queue
            .action(std::slice::from_ref(&job.id), Action::Pause)
            .unwrap();
        wait(&queue, 0, Status::Paused);
        queue.begin_close();
        assert!(queue.finish_close().unwrap());
        drop(queue);

        let queue = Queue::open(&tmp.0.join("state")).unwrap();
        assert_eq!(queue.snapshot().0[0].received, BLOCK_SIZE * 2);
        queue.action(&[job.id], Action::Resume).unwrap();
        verify(&wait(&queue, 0, Status::Completed), &expected);
        let offsets = server.join().unwrap();
        assert_eq!(&offsets[..2], [0, block * 2]);
        if ignores_offset {
            assert_eq!(offsets[2..], [0]);
        }
    }
}

#[test]
fn an_existing_file_can_be_skipped_and_then_replaced() {
    use drift_core::CollisionPolicy;

    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    let replacement = b"new file contents";
    server.state.lock().unwrap().data = Arc::new(replacement.to_vec());
    let existing = folder.join("sample.bin");
    fs::write(&existing, b"old file contents").unwrap();
    let (_, mut settings, _) = queue.snapshot();
    settings.collision_policy = CollisionPolicy::Skip;
    queue.configure(settings.clone()).unwrap();
    queue.add(&server.url, &folder).unwrap();
    let skipped = wait(&queue, 0, Status::Skipped);
    assert!(skipped.path.is_empty());
    assert!(!skipped.stage().exists());
    assert_eq!(fs::read(&existing).unwrap(), b"old file contents");
    let saved = read_queue_snapshot(&tmp.0.join("state")).unwrap();
    assert_eq!(saved.jobs[0].status, Status::Skipped);
    assert_eq!(saved.settings.collision_policy, CollisionPolicy::Skip);

    settings.collision_policy = CollisionPolicy::Overwrite;
    queue.configure(settings).unwrap();
    queue.action(&[skipped.id], Action::Resume).unwrap();
    let finished = wait(&queue, 0, Status::Completed);
    assert_eq!(
        PathBuf::from(&finished.path),
        existing.canonicalize().unwrap()
    );
    verify(&finished, replacement);
    assert!(!folder.join("sample (1).bin").exists());
}

#[test]
fn redirect_loops_fail_without_publishing_and_the_queue_advances() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::ZERO);
    queue
        .add(
            &format!("{}/loop\n{}/file", server.url, server.url),
            &folder,
        )
        .unwrap();

    let failed = wait(&queue, 0, Status::Failed);
    assert!(failed.error.contains("redirected too many times"));
    assert!(failed.path.is_empty());
    verify(&wait(&queue, 1, Status::Completed), &payload());
}

#[test]
fn changed_validator_and_size_after_probe_publish_only_the_replacement() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::ChangeOnFirstSegment, Duration::ZERO);
    queue.add(&server.url, &folder).unwrap();

    verify(&wait(&queue, 0, Status::Completed), b"The replacement file");
    let requests = server.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .any(|(_, validator)| validator.as_deref() == Some("\"a\""))
    );
    assert_eq!(
        requests.iter().filter(|(range, _)| range.is_none()).count(),
        1
    );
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
    queue
        .configure(Settings {
            folder: folder.clone(),
            active: 1,
            connections: 1,
            connection_limits: ConnectionLimits::default(),
            proxy: Default::default(),
            bandwidth_limit: None,
            bandwidth_profiles: Vec::new(),
            collision_policy: Default::default(),
            categories: Vec::new(),
            schedules: Vec::new(),
            watch_clipboard: true,
            clipboard_rules: Default::default(),
            desktop_notifications: false,
            appearance: Default::default(),
            table_layouts: Default::default(),
        })
        .unwrap();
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
    publish(
        &stage,
        &stage.join("full"),
        &folder,
        "example.bin",
        Default::default(),
    )
    .unwrap();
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
        persisted.settings.connection_limits,
        ConnectionLimits::default()
    );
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

struct TransferProcess(std::process::Child);

impl TransferProcess {
    fn kill(&mut self) {
        self.0.kill().unwrap();
        let status = self.0.wait().unwrap();
        assert!(!status.success());
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(9));
        }
    }
}

impl Drop for TransferProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn fixture_process(
    state: &std::path::Path,
    folder: &std::path::Path,
    url: &str,
) -> TransferProcess {
    let process = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "tests::crash_fixture_process"])
        .env("DRIFT_CRASH_TEST_STATE", state)
        .env("DRIFT_CRASH_TEST_FOLDER", folder)
        .env("DRIFT_CRASH_TEST_URL", url)
        .spawn()
        .unwrap();
    TransferProcess(process)
}

#[test]
fn resumes_byte_identically_after_forced_termination() {
    let tmp = Scratch::new();
    let state = tmp.0.join("state");
    let folder = tmp.0.join("Downloads");
    let server = Server::new(Mode::Ranges, Duration::from_millis(160));
    let mut process = fixture_process(&state, &folder, &server.url);
    let id = eventually(|| {
        let snapshot = read_queue_snapshot(&state).ok()?;
        let job = snapshot.jobs.first()?;
        job.stage()
            .join("ranges.bin")
            .is_file()
            .then(|| job.id.clone())
    });
    process.kill();

    server.state.lock().unwrap().delay = Duration::ZERO;
    server.requests.lock().unwrap().clear();
    let queue = Queue::open(&state).unwrap();
    let recovered = &queue.snapshot().0[0];
    assert_eq!(recovered.status, Status::Paused);
    assert_eq!(recovered.total, Some(payload().len() as u64));
    assert!(recovered.received > 0 && recovered.received < payload().len() as u64);
    assert_eq!(
        read_queue_snapshot(&state).unwrap().jobs[0].received,
        recovered.received
    );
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

#[test]
#[ignore = "run in a subprocess by resumes_byte_identically_after_forced_termination"]
fn crash_fixture_process() {
    let state = std::env::var_os("DRIFT_CRASH_TEST_STATE").unwrap();
    let folder = std::env::var_os("DRIFT_CRASH_TEST_FOLDER").unwrap();
    let url = std::env::var("DRIFT_CRASH_TEST_URL").unwrap();
    let queue = Queue::open(PathBuf::from(state).as_path()).unwrap();
    let folder = PathBuf::from(folder);
    let jobs = queue.snapshot().0;
    if let Some(job) = jobs.first() {
        queue
            .action(std::slice::from_ref(&job.id), Action::Resume)
            .unwrap();
    } else {
        queue
            .configure(Settings {
                folder: folder.clone(),
                active: 1,
                connections: 4,
                connection_limits: ConnectionLimits::default(),
                proxy: Default::default(),
                bandwidth_limit: None,
                bandwidth_profiles: Vec::new(),
                collision_policy: Default::default(),
                categories: Vec::new(),
                schedules: Vec::new(),
                watch_clipboard: false,
                clipboard_rules: Default::default(),
                desktop_notifications: false,
                appearance: Default::default(),
                table_layouts: Default::default(),
            })
            .unwrap();
        queue.add(&url, &folder).unwrap();
    }
    thread::sleep(Duration::from_secs(30));
}

#[test]
fn retries_a_reset_range_and_publishes_only_matching_bytes() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::ResetOnce, Duration::from_millis(2));
    queue.add(&server.url, &folder).unwrap();

    verify(&wait(&queue, 0, Status::Completed), &payload());
    let requests = server.requests.lock().unwrap();
    let ranges = requests
        .iter()
        .filter_map(|(range, validator)| validator.as_ref().and(*range))
        .collect::<Vec<_>>();
    assert!(ranges.len() >= 4, "{ranges:?}");
    assert!(
        ranges.iter().enumerate().any(|(index, (start, end))| {
            ranges[index + 1..]
                .iter()
                .any(|(other_start, other_end)| end == other_end && other_start >= start)
        }),
        "{ranges:?}"
    );
}

#[test]
fn retries_a_throttled_probe_and_rejects_auth_prompt() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(
        Mode::StatusOnce(http::StatusCode::TOO_MANY_REQUESTS, Some("0")),
        Duration::ZERO,
    );
    queue.add(&server.url, &folder).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &payload());
    let requests = server.requests.lock().unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|(range, _)| *range == Some((0, 0)))
            .count(),
        2
    );
    drop(requests);

    server.state.lock().unwrap().mode = Mode::Status(http::StatusCode::UNAUTHORIZED, None);
    queue.add(&server.url, &folder).unwrap();
    assert!(wait(&queue, 1, Status::Failed).error.contains("HTTP 401"));
}

#[test]
fn pause_interrupts_an_idle_response_body() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::from_secs(6));
    queue.add(&server.url, &folder).unwrap();
    let id = eventually(|| {
        let segment_requested = server
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(_, if_range)| if_range.is_some());
        segment_requested.then(|| queue.snapshot().0[0].id.clone())
    });

    let started = Instant::now();
    queue.action(&[id], Action::Pause).unwrap();
    assert_eq!(wait(&queue, 0, Status::Paused).received, 0);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn encoded_ranges_fall_back_to_an_identity_response() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::EncodedRanges, Duration::ZERO);
    queue.add(&server.url, &folder).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &payload());
    assert!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(range, _)| range.is_none())
    );
}

#[test]
fn subscribers_receive_queue_changes_and_live_progress() {
    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ranges, Duration::from_millis(40));
    let updates = queue.subscribe();
    assert!(updates.borrow().jobs.is_empty());

    queue.add(&server.url, &folder).unwrap();
    let id = eventually(|| {
        let update = updates.borrow();
        let job = update.jobs.first()?;
        (job.status == Status::Downloading && job.received > 0).then(|| job.id.clone())
    });
    queue.action(&[id], Action::Pause).unwrap();
    eventually(|| {
        let update = updates.borrow();
        (update.jobs[0].status == Status::Paused).then_some(())
    });
    assert!(updates.borrow().jobs[0].received < payload().len() as u64);
}

#[test]
#[ignore = "rate-limited loopback benchmark"]
fn segmented_http_throughput() {
    use std::io::{Read, Seek, SeekFrom};

    let size_mib: usize = std::env::var("DRIFT_BENCH_MIB").map_or(32, |value| {
        value.parse().expect("DRIFT_BENCH_MIB must be a number")
    });
    let delay_ms: u64 = std::env::var("DRIFT_BENCH_CHUNK_DELAY_MS").map_or(5, |value| {
        value
            .parse()
            .expect("DRIFT_BENCH_CHUNK_DELAY_MS must be a number")
    });
    assert!((32..=4096).contains(&size_mib));
    let size = size_mib * 1024 * 1024;
    let mut sample = [0; 4096];

    let counts =
        std::env::var("DRIFT_BENCH_CONNECTION_COUNTS").unwrap_or_else(|_| "1,2,4,8,16".into());
    let minimum = std::env::var("DRIFT_BENCH_MIN_MBPS").ok().map(|value| {
        let minimum = value
            .parse::<f64>()
            .expect("DRIFT_BENCH_MIN_MBPS must be a number");
        assert!(minimum.is_finite() && minimum > 0.0);
        minimum
    });
    for connections in counts.split(',') {
        let connections = connections
            .trim()
            .parse::<usize>()
            .expect("Connection count must be a number");
        let (_tmp, queue, folder) = setup();
        queue
            .configure(Settings {
                folder: folder.clone(),
                active: 1,
                connections,
                connection_limits: ConnectionLimits {
                    global: connections,
                    per_host: connections,
                },
                proxy: Default::default(),
                bandwidth_limit: None,
                bandwidth_profiles: Vec::new(),
                collision_policy: Default::default(),
                categories: Vec::new(),
                schedules: Vec::new(),
                watch_clipboard: false,
                clipboard_rules: Default::default(),
                desktop_notifications: false,
                appearance: Default::default(),
                table_layouts: Default::default(),
            })
            .unwrap();
        let server = Server::new(Mode::Generated(size), Duration::from_millis(delay_ms));

        let started = Instant::now();
        queue.add(&server.url, &folder).unwrap();
        let deadline = started + Duration::from_secs(1800);
        let job = loop {
            let update = queue.snapshot();
            let job = &update.0[0];
            assert_ne!(job.status, Status::Failed, "{}", job.error);
            if job.status == Status::Completed {
                break job.clone();
            }
            assert!(Instant::now() < deadline, "benchmark transfer timed out");
            thread::sleep(Duration::from_millis(25));
        };
        let seconds = started.elapsed().as_secs_f64();
        let megabits_per_second = (size as f64 * 8.0 / 1_000_000.0) / seconds;
        assert_eq!(job.total, Some(size as u64));
        assert_eq!(job.received, size as u64);

        let mut output = fs::File::open(&job.path).unwrap();
        assert_eq!(output.metadata().unwrap().len(), size as u64);
        for offset in [0, size / 3, size - sample.len()] {
            output.seek(SeekFrom::Start(offset as u64)).unwrap();
            output.read_exact(&mut sample).unwrap();
            assert!(
                sample
                    .iter()
                    .enumerate()
                    .all(|(index, byte)| { *byte == drift_testkit::payload_byte(offset + index) })
            );
        }
        println!(
            "{connections:>2} requested connections, {size_mib} MiB, {seconds:.2} s, {megabits_per_second:.1} Mbps"
        );
        if let Some(minimum) = minimum {
            assert!(
                megabits_per_second >= minimum,
                "Expected at least {minimum} Mbps"
            );
        }
        // Close the output before the temporary directory is cleaned up on Windows.
        drop(output);
        queue.begin_close();
        assert!(queue.finish_close().unwrap());
    }
}

#[test]
fn active_jobs_follow_global_and_per_host_connection_limits() {
    let (tmp, queue, folder) = setup();
    let mut settings = Settings {
        folder: folder.clone(),
        active: 2,
        connections: 4,
        connection_limits: ConnectionLimits {
            global: 1,
            per_host: 1,
        },
        proxy: Default::default(),
        bandwidth_limit: None,
        bandwidth_profiles: Vec::new(),
        collision_policy: Default::default(),
        categories: Vec::new(),
        schedules: Vec::new(),
        watch_clipboard: false,
        clipboard_rules: Default::default(),
        desktop_notifications: false,
        appearance: Default::default(),
        table_layouts: Default::default(),
    };
    queue.configure(settings.clone()).unwrap();
    let first = Server::new(Mode::Ranges, Duration::from_secs(6));
    let second = Server::new(Mode::Ranges, Duration::from_secs(6));
    queue
        .add(&format!("{}\n{}", first.url, second.url), &folder)
        .unwrap();
    let segment_requests = |server: &Server| {
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, validator)| validator.is_some())
            .count()
    };
    let requested = || segment_requests(&first) + segment_requests(&second);

    eventually(|| (requested() > 0).then_some(()));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(requested(), 1);

    settings.connection_limits.global = 2;
    queue.configure(settings.clone()).unwrap();
    eventually(|| (requested() >= 2).then_some(()));
    assert_eq!(segment_requests(&first), 1);
    assert_eq!(segment_requests(&second), 1);

    settings.connection_limits = ConnectionLimits {
        global: 4,
        per_host: 2,
    };
    queue.configure(settings.clone()).unwrap();
    eventually(|| (requested() >= 4).then_some(()));
    assert_eq!(segment_requests(&first), 2);
    assert_eq!(segment_requests(&second), 2);

    let ids = queue
        .snapshot()
        .0
        .into_iter()
        .map(|job| job.id)
        .collect::<Vec<_>>();
    queue.action(&ids, Action::Cancel).unwrap();
    wait(&queue, 0, Status::Cancelled);
    wait(&queue, 1, Status::Cancelled);
    queue.begin_close();
    assert!(queue.finish_close().unwrap());
    drop(queue);
    let reopened = Queue::open(&tmp.0.join("state")).unwrap();
    assert_eq!(
        reopened.snapshot().1.connection_limits,
        settings.connection_limits
    );
}

#[test]
fn idle_connection_splits_an_in_flight_range_at_a_block_boundary() {
    let (_tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.connections = 2;
    queue.configure(settings).unwrap();
    let server = Server::new(Mode::SlowFirstRange, Duration::from_millis(210));
    queue.add(&server.url, &folder).unwrap();

    verify(&wait(&queue, 0, Status::Completed), &payload());
    let requests = server.requests.lock().unwrap();
    let ranges = requests
        .iter()
        .filter_map(|(range, validator)| validator.as_ref().and(*range))
        .collect::<Vec<_>>();
    let total_blocks = (payload().len() as u64).div_ceil(drift_store::BLOCK_SIZE);
    let first_end = (total_blocks / 2 * drift_store::BLOCK_SIZE - 1) as usize;
    assert!(ranges.contains(&(0, first_end)), "{ranges:?}");
    let right_piece = ranges
        .iter()
        .find(|(start, end)| *start > 0 && *end == first_end)
        .expect("an existing connection should split the unfinished range");
    let midpoint = right_piece.0;
    assert!(
        midpoint.is_multiple_of(drift_store::BLOCK_SIZE as usize),
        "{ranges:?}"
    );
    assert!(
        ranges
            .iter()
            .any(|(start, end)| *start > 0 && *end + 1 == midpoint),
        "{ranges:?}"
    );
}

#[test]
fn a_closed_engine_handle_cannot_change_the_reopened_queue() {
    let (tmp, queue, _) = setup();
    let mut settings = queue.snapshot().1;
    queue.begin_close();
    assert!(queue.finish_close().unwrap());
    assert!(queue.finish_close().unwrap());

    let reopened = Queue::open(&tmp.0.join("state")).unwrap();
    settings.active = 3;
    assert!(queue.configure(settings).is_err());
    assert!(queue.action(&[], Action::Resume).is_err());
    assert_eq!(reopened.snapshot().1.active, 1);
}

#[test]
#[ignore = "writes and hashes a 4 GiB file by default"]
fn large_file_survives_three_process_kills() {
    use aws_lc_rs::digest::{Context, SHA256};
    use std::io::{BufReader, Read};

    let mib: usize = std::env::var("DRIFT_CRASH_TRANSFER_MIB").map_or(4096, |value| {
        value
            .parse()
            .expect("DRIFT_CRASH_TRANSFER_MIB must be a number")
    });
    assert!((64..=4096).contains(&mib));
    let size = mib * 1024 * 1024;
    let delay_ms = if mib < 512 { 250 } else { 20 };

    let tmp = Scratch::new();
    let state = tmp.0.join("state");
    let folder = tmp.0.join("Downloads");
    let server = Server::new(Mode::Generated(size), Duration::from_millis(delay_ms));
    let mut checkpoint = 0;
    for _ in 0..3 {
        let mut process = fixture_process(&state, &folder, &server.url);
        let advanced = eventually(|| {
            let snapshot = read_queue_snapshot(&state).ok()?;
            let job = snapshot.jobs.first()?;
            let (written, _) = drift_store::SparseFile::checkpointed_progress(&job.stage()).ok()?;
            (written > checkpoint && written < size as u64).then_some(written)
        });
        process.kill();
        let recovery_started = Instant::now();
        let queue = Queue::open(&state).unwrap();
        let job = &queue.snapshot().0[0];
        assert_eq!(job.status, Status::Paused);
        assert!(job.received >= advanced);
        assert_eq!(job.total, Some(size as u64));
        assert!(recovery_started.elapsed() < Duration::from_secs(2));
        checkpoint = job.received;
    }
    println!("Recovered {checkpoint} checkpointed bytes after three process kills");

    server.state.lock().unwrap().delay = Duration::ZERO;
    server.requests.lock().unwrap().clear();
    let queue = Queue::open(&state).unwrap();
    let id = queue.snapshot().0[0].id.clone();
    queue.action(&[id], Action::Resume).unwrap();

    let deadline = Instant::now() + Duration::from_secs(1500);
    let job = loop {
        let jobs = queue.snapshot().0;
        let job = &jobs[0];
        assert_ne!(job.status, Status::Failed, "{}", job.error);
        if job.status == Status::Completed {
            break jobs.into_iter().next().unwrap();
        }
        assert!(Instant::now() < deadline, "large transfer timed out");
        thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(job.received, size as u64);
    assert!(!job.stage().exists());
    let mut requested_ranges: Vec<_> = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(range, validator)| validator.as_ref().and(*range))
        .collect();
    requested_ranges.sort_unstable();
    let mut end_of_last_range = 0;
    let mut validated_bytes = 0;
    for (start, end) in requested_ranges {
        let exclusive_end = end + 1;
        validated_bytes += exclusive_end.saturating_sub(start.max(end_of_last_range));
        end_of_last_range = end_of_last_range.max(exclusive_end);
    }
    assert_eq!(validated_bytes as u64 + checkpoint, size as u64);

    let mut output = BufReader::new(fs::File::open(&job.path).unwrap());
    assert_eq!(output.get_ref().metadata().unwrap().len(), size as u64);
    let mut actual_hash = Context::new(&SHA256);
    let mut expected_hash = Context::new(&SHA256);
    let mut actual = vec![0; 1024 * 1024];
    let mut expected = vec![0; actual.len()];
    for offset in (0..size).step_by(actual.len()) {
        output.read_exact(&mut actual).unwrap();
        for (index, byte) in expected.iter_mut().enumerate() {
            *byte = drift_testkit::payload_byte(offset + index);
        }
        actual_hash.update(&actual);
        expected_hash.update(&expected);
    }
    assert_eq!(
        actual_hash.finish().as_ref(),
        expected_hash.finish().as_ref()
    );
    println!("Verified SHA-256 for {mib} MiB");
}

#[test]
fn verifies_supported_checksums_before_publishing() {
    use drift_core::{CancellationToken, checksum::Checksum};

    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    server.state.lock().unwrap().data = Arc::new(b"hello".to_vec());

    let expected_hashes = [
        "md5:5d41402abc4b2a76b9719d911017c592",
        "sha1:aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d",
        "sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        "crc32:3610A686",
    ];
    for (index, value) in expected_hashes.into_iter().enumerate() {
        queue
            .add_with_checksum(&server.url, &folder, Some(value.parse().unwrap()))
            .unwrap();
        let job = wait(&queue, index, Status::Completed);
        verify(&job, b"hello");
        let checksum: Checksum = value.parse().unwrap();
        assert_eq!(
            queue
                .verify_completed(&job.id, &checksum, &CancellationToken::new())
                .unwrap(),
            checksum.expected(),
        );
        fs::write(&job.path, b"changed").unwrap();
        assert_ne!(
            queue
                .verify_completed(&job.id, &checksum, &CancellationToken::new())
                .unwrap(),
            checksum.expected(),
        );
        assert_eq!(
            job.checksum_actual.as_deref(),
            Some(
                value
                    .split_once(':')
                    .unwrap()
                    .1
                    .to_ascii_lowercase()
                    .as_str()
            )
        );
    }
}

#[test]
fn checksum_mismatch_keeps_staged_bytes_and_records_both_values() {
    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    server.state.lock().unwrap().data = Arc::new(b"hello".to_vec());
    let invalid = "crc32:00000000";
    queue
        .add_with_checksum(&server.url, &folder, Some(invalid.parse().unwrap()))
        .unwrap();

    let failed = wait(&queue, 0, Status::Failed);
    assert!(failed.path.is_empty());
    assert!(failed.error.contains(invalid) && failed.error.contains("3610a686"));
    assert_eq!(fs::read(failed.stage().join("full")).unwrap(), b"hello");
    assert!(!folder.join("sample.bin").exists());
    let saved = read_queue_snapshot(&tmp.0.join("state")).unwrap();
    assert_eq!(saved.jobs[0].checksum_expected.as_deref(), Some(invalid));
    assert_eq!(saved.jobs[0].checksum_actual.as_deref(), Some("3610a686"));
}

#[test]
fn manual_http_proxy_and_bypass_route_downloads_separately() {
    use drift_core::proxy::ProxySettings;
    let (tmp, queue, _) = setup();
    let proxy = Server::new(Mode::Ignore, Duration::ZERO);
    proxy.state.lock().unwrap().data = Arc::new(b"proxied data".to_vec());
    let direct = Server::new(Mode::Ignore, Duration::ZERO);
    direct.state.lock().unwrap().data = Arc::new(b"direct data".to_vec());
    let mut settings = queue.snapshot().1;

    settings.proxy = ProxySettings::Manual {
        address: proxy.url.clone(),
        bypass: "127.0.0.1".into(),
    };
    queue.configure(settings.clone()).unwrap();
    queue
        .add("http://does-not-exist.invalid/file", &settings.folder)
        .unwrap();
    queue.add(&direct.url, &settings.folder).unwrap();
    verify(&wait(&queue, 0, Status::Completed), b"proxied data");
    verify(&wait(&queue, 1, Status::Completed), b"direct data");

    let mut erroneous = settings.clone();
    erroneous.proxy = ProxySettings::Manual {
        address: "http://user:secret@127.0.0.1:8080".into(),
        bypass: String::new(),
    };
    assert!(queue.configure(erroneous).is_err());
    assert_eq!(
        read_queue_snapshot(&tmp.0.join("state"))
            .unwrap()
            .settings
            .proxy,
        settings.proxy
    );
}

#[test]
fn socks5_proxy_can_resolve_the_download_host() {
    use drift_core::proxy::ProxySettings;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };
    let (_tmp, queue, _) = setup();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let proxy = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        connection
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let mut header = [0; 2];
        connection.read_exact(&mut header).unwrap();
        assert_eq!(header[0], 5);
        let mut methods = vec![0; usize::from(header[1])];
        connection.read_exact(&mut methods).unwrap();
        assert!(methods.contains(&0));
        connection.write_all(&[5, 0]).unwrap();

        let mut request_header = [0; 5];
        connection.read_exact(&mut request_header).unwrap();
        assert_eq!(request_header[..4], [5, 1, 0, 3]);
        let mut destination = vec![0; usize::from(request_header[4])];
        connection.read_exact(&mut destination).unwrap();
        assert_eq!(destination, b"download.test");
        connection.read_exact(&mut header).unwrap();
        assert_eq!(u16::from_be_bytes(header), 80);
        connection
            .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
            .unwrap();

        let mut reader = BufReader::new(&connection);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "GET /file HTTP/1.1\r\n");
        while line != "\r\n" {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        }
        connection
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nsocks data",
            )
            .unwrap();
    });
    let mut settings = queue.snapshot().1;
    settings.proxy = ProxySettings::Manual {
        address: format!("socks5h://127.0.0.1:{proxy_port}"),
        bypass: String::new(),
    };
    queue.configure(settings.clone()).unwrap();
    queue
        .add("http://download.test/file", &settings.folder)
        .unwrap();
    verify(&wait(&queue, 0, Status::Completed), b"socks data");
    proxy.join().unwrap();
}

#[test]
fn simultaneous_downloads_share_the_total_bandwidth_limit() {
    use std::num::NonZeroU64;

    let (_tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.active = 2;
    settings.bandwidth_limit = NonZeroU64::new(256 * 1024);
    queue.configure(settings).unwrap();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    let bytes = Arc::new(vec![104; 128 * 1024]);
    server.state.lock().unwrap().data = bytes.clone();

    let started = Instant::now();
    queue
        .add(&format!("{0}/one\n{0}/two", server.url), &folder)
        .unwrap();
    verify(&wait(&queue, 0, Status::Completed), &bytes);
    verify(&wait(&queue, 1, Status::Completed), &bytes);
    assert!(started.elapsed() >= Duration::from_millis(900));
}

#[test]
fn per_download_limit_persists_and_throttles_only_its_job() {
    let (tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.active = 2;
    queue.configure(settings).unwrap();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    let bytes = Arc::new(vec![104; 128 * 1024]);
    server.state.lock().unwrap().data = bytes.clone();
    let ids = queue
        .enqueue(
            &format!("{0}/limited\n{0}/free", server.url),
            AddOptions {
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    queue.set_job_speed(&ids[0], 64).unwrap();
    assert_eq!(
        read_queue_snapshot(&tmp.0.join("state")).unwrap().jobs[0]
            .speed_kib
            .unwrap()
            .get(),
        64
    );

    let started = Instant::now();
    queue.action(&ids, Action::Resume).unwrap();
    verify(&wait(&queue, 1, Status::Completed), &bytes);
    assert_ne!(queue.snapshot().0[0].status, Status::Completed);
    verify(&wait(&queue, 0, Status::Completed), &bytes);
    assert!(started.elapsed() >= Duration::from_millis(1_700));
}

#[test]
fn table_layout_survives_configuration_and_reopening() {
    use drift_core::table::{Column, Layout};

    let (tmp, queue, _) = setup();
    let mut layout = Layout::default();
    layout.columns.swap(0, 1);
    layout.sort_by(Column::Size);
    let view = "completed/main";
    queue.save_table_layout(view.into(), layout).unwrap();

    let mut settings = queue.snapshot().1;
    settings.table_layouts.clear();
    queue.configure(settings).unwrap();
    assert_eq!(queue.snapshot().1.table_layouts.get(view), Some(&layout));

    queue.begin_close();
    assert!(queue.finish_close().unwrap());
    drop(queue);
    let reopened = Queue::open(&tmp.0.join("state")).unwrap();
    assert_eq!(reopened.snapshot().1.table_layouts.get(view), Some(&layout));
    reopened
        .save_table_layout(view.into(), Layout::default())
        .unwrap();
    assert!(reopened.snapshot().1.table_layouts.is_empty());
}

#[test]
fn queue_limits_leave_room_for_other_queues_and_survive_reopen() {
    let (tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.active = 2;
    queue.configure(settings).unwrap();
    let archives = folder.join("Archives");
    let named = queue
        .save_queue("Archives", Some(&archives), Some(1))
        .unwrap();
    assert_eq!(
        queue
            .save_queue("archives", Some(&archives), Some(1))
            .unwrap()
            .id,
        named.id
    );

    let server = Server::new(Mode::Ignore, Duration::from_millis(20));
    let ids = queue
        .enqueue(
            &format!("{0}/one\n{0}/two", server.url),
            AddOptions {
                queue: Some("Archives"),
                ..AddOptions::default()
            },
        )
        .unwrap();
    queue.add(&format!("{}/main", server.url), &folder).unwrap();

    let initial = queue.snapshot().0;
    assert_eq!(initial[0].status, Status::Downloading);
    assert_eq!(initial[1].status, Status::Queued);
    assert_eq!(initial[2].status, Status::Downloading);
    assert_eq!(initial[0].folder, archives.canonicalize().unwrap());
    assert_eq!(initial[1].queue_id, named.id);
    assert_eq!(initial[2].queue_id, drift_core::MAIN_QUEUE_ID);

    queue.action(&ids, Action::Pause).unwrap();
    let paused = wait(&queue, 0, Status::Paused);
    wait(&queue, 1, Status::Paused);
    assert!(
        queue
            .move_to_queue(&[ids[0].clone(), "missing".into()], "main")
            .is_err()
    );
    assert_eq!(queue.snapshot().0[0].queue_id, named.id);
    queue
        .move_to_queue(std::slice::from_ref(&ids[0]), "main")
        .unwrap();
    wait(&queue, 2, Status::Completed);
    queue.begin_close();
    assert!(queue.finish_close().unwrap());
    drop(queue);

    let reopened = Queue::open(&tmp.0.join("state")).unwrap();
    let updates = reopened.subscribe();
    assert!(updates.borrow().queues.contains(&named));
    let jobs = reopened.snapshot().0;
    assert_eq!(jobs[0].queue_id, drift_core::MAIN_QUEUE_ID);
    assert_eq!(jobs[0].stage(), paused.stage());
    assert_eq!(jobs[1].queue_id, named.id);
}

#[test]
fn switches_to_a_mirror_after_transient_errors_and_verifies_the_file() {
    let (tmp, queue, folder) = setup();
    let primary = Server::new(
        Mode::Status(http::StatusCode::SERVICE_UNAVAILABLE, Some("0")),
        Duration::ZERO,
    );
    let mirror = Server::new(Mode::Ignore, Duration::ZERO);
    mirror.state.lock().unwrap().data = Arc::new(b"hello".to_vec());
    let mirrors = [mirror.url.clone(), primary.url.clone(), mirror.url.clone()];
    assert!(
        queue
            .enqueue(
                &primary.url,
                AddOptions {
                    folder: Some(&folder),
                    mirrors: &mirrors,
                    ..AddOptions::default()
                },
            )
            .is_err()
    );

    queue
        .enqueue(
            &primary.url,
            AddOptions {
                folder: Some(&folder),
                checksum: Some("crc32:3610a686".parse().unwrap()),
                mirrors: &mirrors,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let job = wait(&queue, 0, Status::Completed);
    verify(&job, b"hello");
    assert_eq!(job.url, format!("{}/", primary.url));
    assert_eq!(job.checksum_actual.as_deref(), Some("3610a686"));
    assert_eq!(primary.requests.lock().unwrap().len(), 4);
    assert_eq!(mirror.requests.lock().unwrap().len(), 1);
    let saved = read_queue_snapshot(&tmp.0.join("state")).unwrap();
    assert_eq!(saved.jobs[0].mirrors, [format!("{}/", mirror.url)]);
}

#[cfg(target_os = "linux")]
#[test]
fn full_download_disk_pauses_active_and_waiting_jobs() {
    let (_tmp, queue, folder) = setup();
    let transfer = Server::new(Mode::Ranges, Duration::from_millis(90));
    let failing = Server::new(Mode::Ignore, Duration::ZERO);
    failing.state.lock().unwrap().data = Arc::new(b"overflow".to_vec());

    queue.add(&transfer.url, &folder).unwrap();
    eventually(|| {
        let jobs = queue.snapshot().0;
        (jobs[0].received > 128 * 1024).then_some(())
    });
    let failed_ids = queue
        .enqueue(
            &failing.url,
            AddOptions {
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let failed_stage = queue.snapshot().0[1].stage();
    fs::create_dir(&failed_stage).unwrap();
    // The kernel returns ENOSPC for every write to this character device.
    let limited_file = failed_stage.join("full");
    std::os::unix::fs::symlink("/dev/full", &limited_file).unwrap();
    queue.action(&failed_ids, Action::Resume).unwrap();
    queue
        .add(&format!("{}/pending", failing.url), &folder)
        .unwrap();
    let mut settings = queue.snapshot().1;
    settings.active = 2;
    queue.configure(settings).unwrap();

    let paused = wait(&queue, 0, Status::Paused);
    assert!(paused.stage().join("file.part").is_file());
    wait(&queue, 1, Status::Paused);
    wait(&queue, 2, Status::Paused);
    let updates = queue.subscribe();
    assert!(
        updates
            .borrow()
            .storage_error
            .as_deref()
            .unwrap()
            .contains("disk is full")
    );
    assert_eq!(failing.requests.lock().unwrap().len(), 1);

    fs::remove_file(limited_file).unwrap();
    transfer.state.lock().unwrap().delay = Duration::ZERO;
    let ids = queue
        .snapshot()
        .0
        .into_iter()
        .map(|job| job.id)
        .collect::<Vec<_>>();
    queue.action(&ids, Action::Resume).unwrap();
    verify(&wait(&queue, 0, Status::Completed), &payload());
    verify(&wait(&queue, 1, Status::Completed), b"overflow");
    verify(&wait(&queue, 2, Status::Completed), b"overflow");
    assert!(updates.borrow().storage_error.is_none());
}

#[test]
fn priorities_allow_overtakes_and_give_the_oldest_job_a_turn() {
    use drift_core::Priority;
    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::from_secs(6));
    let ids = queue
        .enqueue(
            &format!("{0}/old\n{0}/a\n{0}/b\n{0}/c\n{0}/d", server.url),
            AddOptions {
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    queue
        .action(&ids[..1], Action::SetPriority(Priority::Low))
        .unwrap();
    queue
        .action(&ids[1..], Action::SetPriority(Priority::High))
        .unwrap();
    let saved = read_queue_snapshot(&tmp.0.join("state")).unwrap();
    assert_eq!(saved.jobs[0].priority, Priority::Low);
    assert!(
        saved.jobs[1..]
            .iter()
            .all(|job| job.priority == Priority::High)
    );

    queue.action(&ids, Action::Resume).unwrap();
    for index in [1, 2, 3, 0, 4] {
        wait(&queue, index, Status::Downloading);
        assert_eq!(
            queue
                .snapshot()
                .0
                .iter()
                .filter(|job| job.status == Status::Downloading)
                .count(),
            1
        );
        queue.action(&ids[index..=index], Action::Cancel).unwrap();
        wait(&queue, index, Status::Cancelled);
    }
}

#[test]
fn categories_route_mixed_batches_and_respect_an_explicit_folder() {
    use drift_core::CategoryRule;
    let (tmp, queue, folder) = setup();
    let target = queue.save_queue("Media", None, None).unwrap();
    let videos = folder.join("Video");
    let overrides = folder.join("Overrides");
    queue
        .save_category(CategoryRule {
            name: "Video".into(),
            extensions: vec![".MP4".into(), "mkv".into()],
            queue_id: target.id.clone(),
            folder: Some(videos.clone()),
        })
        .unwrap();
    queue
        .save_category(CategoryRule {
            name: "Clips".into(),
            extensions: vec!["mp4".into()],
            queue_id: drift_core::main_queue_id(),
            folder: None,
        })
        .unwrap();

    let settings = queue.snapshot().1;
    queue
        .configure(Settings {
            categories: Vec::new(),
            schedules: Vec::new(),
            ..settings.clone()
        })
        .unwrap();
    let input = "https://example.test/movie.MP4?size=5\nhttps://example.test/archive.zip";
    queue
        .enqueue(
            input,
            AddOptions {
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    queue
        .enqueue(
            "https://example.test/second.mkv",
            AddOptions {
                folder: Some(&overrides),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    let saved = read_queue_snapshot(&tmp.0.join("state")).unwrap();
    let jobs = saved.jobs;
    assert_eq!(saved.settings.categories.len(), 2);
    assert_eq!(jobs[0].queue_id, target.id);
    assert_eq!(jobs[0].category, "Video");
    assert_eq!(jobs[0].folder, videos.canonicalize().unwrap());
    assert_eq!(jobs[1].queue_id, drift_core::MAIN_QUEUE_ID);
    assert_eq!(jobs[1].category, "Other");
    assert_eq!(jobs[1].folder, folder.canonicalize().unwrap());
    assert_eq!(jobs[2].category, "Video");
    assert_eq!(jobs[2].folder, overrides.canonicalize().unwrap());
}

#[test]
fn schedules_persist_their_next_run_and_skip_browser_reservations() {
    use drift_core::schedule::{ScheduleAction, ScheduleRequest, ScheduleTarget};

    let (tmp, queue, folder) = setup();
    let named = queue.save_queue("Scheduled files", None, Some(1)).unwrap();
    let server = Server::new(Mode::Ignore, Duration::from_secs(6));
    queue
        .enqueue(
            &server.url,
            AddOptions {
                queue: Some(&named.id),
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    queue
        .enqueue_urls(
            &format!("{}/reserved", server.url),
            AddOptions {
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
            true,
        )
        .unwrap();
    for (name, delay, interval, action, target) in [
        (
            "Start",
            10,
            Some(5),
            ScheduleAction::Start,
            ScheduleTarget::Queue,
        ),
        (
            "Pause",
            11,
            None,
            ScheduleAction::Pause,
            ScheduleTarget::AllQueues,
        ),
    ] {
        queue
            .save_schedule(ScheduleRequest {
                name: name.into(),
                queue: named.id.clone(),
                target,
                action,
                delay_minutes: delay,
                interval_minutes: interval,
                calendar: None,
                on_missed: Default::default(),
                after: Default::default(),
            })
            .unwrap();
    }

    let directory = tmp.0.join("state");
    let deadlines = read_queue_snapshot(&directory).unwrap().settings.schedules;
    let first = deadlines[0].next_run.unwrap();
    let pause = deadlines[1].next_run.unwrap();
    queue.run_schedules(first - 1);
    assert_eq!(queue.snapshot().0[0].status, Status::Paused);
    queue.run_schedules(first);
    wait(&queue, 0, Status::Downloading);
    assert_eq!(queue.snapshot().0[1].status, Status::Paused);
    queue.run_schedules(pause);
    wait(&queue, 0, Status::Paused);
    queue.run_schedules(pause);
    let schedules = read_queue_snapshot(&directory).unwrap().settings.schedules;
    assert_eq!(schedules[0].next_run, Some(first + 300));
    assert_eq!(schedules[1].next_run, None);
    assert!(queue.snapshot().0[1].browser_reserved);

    queue.begin_close();
    assert!(queue.finish_close().unwrap());
    drop(queue);
    let reopened = Queue::open(&directory).unwrap();
    assert_eq!(reopened.snapshot().1.schedules, schedules);
    reopened.remove_schedule("pause").unwrap();
    assert_eq!(reopened.snapshot().1.schedules.len(), 1);
    assert!(reopened.snapshot().0[1].browser_reserved);
}

#[test]
fn single_download_schedule_follows_the_download_to_its_new_queue() {
    use drift_core::schedule::{CompletionAction, ScheduleAction, ScheduleRequest, ScheduleTarget};

    let (_tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    let ids = queue
        .enqueue(
            &format!("{0}/one\n{0}/two", server.url),
            AddOptions {
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    queue
        .save_schedule(ScheduleRequest {
            name: "Nightly file".into(),
            queue: drift_core::main_queue_id(),
            target: ScheduleTarget::Job(ids[0].clone()),
            action: ScheduleAction::Start,
            delay_minutes: 10,
            interval_minutes: None,
            calendar: None,
            on_missed: Default::default(),
            after: CompletionAction::Notify,
        })
        .unwrap();
    let later = queue.save_queue("Later", None, Some(1)).unwrap();
    queue.move_to_queue(&ids[..1], &later.id).unwrap();

    let schedule = queue.snapshot().1.schedules.remove(0);
    assert_eq!(schedule.target, ScheduleTarget::Job(ids[0].clone()));
    queue.run_schedules(schedule.next_run.unwrap());
    wait(&queue, 0, Status::Completed);
    assert_eq!(queue.snapshot().0[1].status, Status::Paused);
    queue.run_schedules(schedule.next_run.unwrap());
    assert_eq!(queue.take_completion().unwrap().succeeded, 1);
}

#[test]
fn calendar_schedules_round_trip_and_advance_from_a_missed_run() {
    use drift_core::schedule::{CalendarSchedule, ScheduleAction, ScheduleRequest};

    let (tmp, queue, _) = setup();
    let calendar = CalendarSchedule {
        time: "08:30".into(),
        timezone: "Asia/Karachi".into(),
        weekdays: "Mon, Wed, Fri".into(),
    };
    queue
        .save_schedule(ScheduleRequest {
            name: "Weekdays".into(),
            queue: drift_core::main_queue_id(),
            target: Default::default(),
            action: ScheduleAction::Pause,
            delay_minutes: 0,
            interval_minutes: None,
            calendar: Some(calendar.clone()),
            on_missed: Default::default(),
            after: Default::default(),
        })
        .unwrap();
    let directory = tmp.0.join("state");
    let saved = read_queue_snapshot(&directory).unwrap();
    let schedule = &saved.settings.schedules[0];
    assert_eq!(schedule.calendar.as_ref(), Some(&calendar));
    let original = schedule.next_run.unwrap();
    assert!(schedule.next_label(original).contains("08:30"));
    let wake = original + 15 * 60;
    queue.run_schedules(wake);
    let next = read_queue_snapshot(&directory).unwrap().settings.schedules[0].next_run;
    assert_eq!(next, Some(calendar.next_after(wake).unwrap()));
    assert!(next.unwrap() > wake);
}

#[test]
fn missed_run_policy_checks_the_latest_elapsed_occurrence() {
    use drift_core::schedule::{MissedPolicy, ScheduleAction, ScheduleRequest};

    let (tmp, queue, folder) = setup();
    let server = Server::new(Mode::Ignore, Duration::ZERO);
    queue
        .enqueue(
            &server.url,
            AddOptions {
                folder: Some(&folder),
                later: true,
                ..AddOptions::default()
            },
        )
        .unwrap();
    queue
        .save_schedule(ScheduleRequest {
            name: "Start".into(),
            queue: drift_core::main_queue_id(),
            target: Default::default(),
            action: ScheduleAction::Start,
            delay_minutes: 1,
            interval_minutes: Some(5),
            calendar: None,
            on_missed: MissedPolicy::Skip,
            after: Default::default(),
        })
        .unwrap();
    let directory = tmp.0.join("state");
    let read_schedule = || {
        read_queue_snapshot(&directory)
            .unwrap()
            .settings
            .schedules
            .remove(0)
    };
    let first = read_schedule().next_run.unwrap();
    queue.run_schedules(first + 6);
    assert_eq!(queue.snapshot().0[0].status, Status::Paused);
    assert_eq!(read_schedule().next_run, Some(first + 300));

    queue.run_schedules(first + 901);
    verify(&wait(&queue, 0, Status::Completed), &payload());
    assert_eq!(read_schedule().next_run, Some(first + 1200));
}

#[test]
fn dash_static_manifest_queues_inherited_timeline_segments() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let (_tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.proxy = drift_core::proxy::ProxySettings::Direct;
    queue.configure(settings).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let manifest = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static">
      <BaseURL>media/</BaseURL>
      <Period duration="PT3S">
        <AdaptationSet mimeType="video/mp4">
          <SegmentTemplate timescale="10" startNumber="3" presentationTimeOffset="90"
                           initialization="$RepresentationID$/init.mp4"
                           media="$RepresentationID$/$Number%02d$-$Time$.m4s">
            <SegmentTimeline><S t="90" d="10" r="-1"/></SegmentTimeline>
          </SegmentTemplate>
          <Representation id="low" bandwidth="1000" height="480"/>
          <Representation id="high" bandwidth="2000" height="1080"/>
        </AdaptationSet>
      </Period>
    </MPD>"#;
    let server = thread::spawn(move || {
        for (path, body) in [
            ("/title.mpd", manifest.as_slice()),
            ("/media/low/init.mp4", b"init"),
            ("/media/low/03-90.m4s", b"first"),
            ("/media/low/04-100.m4s", b"second"),
            ("/media/low/05-110.m4s", b"third"),
        ] {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut request = String::new();
            stream.read_line(&mut request).unwrap();
            assert_eq!(request, format!("GET {path} HTTP/1.1\r\n"));
            loop {
                request.clear();
                assert_ne!(stream.read_line(&mut request).unwrap(), 0);
                if request == "\r\n" {
                    break;
                }
            }
            write!(
                stream.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.get_mut().write_all(body).unwrap();
        }
    });
    queue
        .enqueue(
            &format!("http://{address}/title.mpd"),
            AddOptions {
                folder: Some(&folder),
                video_height: Some(720),
                ..AddOptions::default()
            },
        )
        .unwrap();
    let job = wait(&queue, 0, Status::Completed);
    assert_eq!(job.name, "title.mp4");
    assert_eq!(job.video_height.map(std::num::NonZeroU16::get), Some(720));
    verify(&job, b"initfirstsecondthird");
    server.join().unwrap();
}

#[test]
fn hls_live_appends_each_new_sequence_once_and_finishes_at_endlist() {
    run_live_fixture(false);
}

#[test]
fn hls_save_recording_publishes_the_completed_prefix() {
    run_live_fixture(true);
}

fn run_live_fixture(save: bool) {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let (_tmp, queue, folder) = setup();
    let mut settings = queue.snapshot().1;
    settings.proxy = drift_core::proxy::ProxySettings::Direct;
    queue.configure(settings).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let first =
            b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:19\n#EXTINF:1,\nfirst.ts\n";
        let next = b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:19\n#EXTINF:1,\nfirst.ts\n#EXTINF:1,\nnext.ts\n#EXT-X-ENDLIST\n";
        let responses = [
            ("/live.m3u8", first.as_slice()),
            ("/first.ts", b"first"),
            ("/live.m3u8", next.as_slice()),
            ("/next.ts", b"second"),
        ];
        for (path, body) in responses.into_iter().take(if save { 2 } else { 4 }) {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            let mut request = String::new();
            stream.read_line(&mut request).unwrap();
            assert_eq!(request, format!("GET {path} HTTP/1.1\r\n"));
            loop {
                request.clear();
                assert_ne!(stream.read_line(&mut request).unwrap(), 0);
                if request == "\r\n" {
                    break;
                }
            }
            write!(
                stream.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.get_mut().write_all(body).unwrap();
        }
    });
    queue
        .add(&format!("http://{address}/live.m3u8"), &folder)
        .unwrap();
    if save {
        let id = eventually(|| {
            let job = &queue.snapshot().0[0];
            job.recording.then(|| job.id.clone())
        });
        queue.action(&[id], Action::SaveRecording).unwrap();
    }
    let job = wait(&queue, 0, Status::Completed);
    assert_eq!(job.name, "live.ts");
    assert!(!job.recording);
    verify(&job, if save { b"first" } else { b"firstsecond" });
    server.join().unwrap();
}

#[test]
fn scheduled_queue_completion_closes_only_after_success() {
    use drift_core::schedule::{CompletionAction, ScheduleAction, ScheduleRequest};

    for (mode, status, action) in [
        (Mode::Ranges, Status::Completed, CompletionAction::Close),
        (
            Mode::Status(http::StatusCode::FORBIDDEN, None),
            Status::Failed,
            CompletionAction::Notify,
        ),
    ] {
        let (temp, queue, folder) = setup();
        let server = Server::new(mode, Duration::ZERO);
        queue
            .enqueue(
                &server.url,
                AddOptions {
                    folder: Some(&folder),
                    later: true,
                    ..AddOptions::default()
                },
            )
            .unwrap();
        queue
            .save_schedule(ScheduleRequest {
                name: "Overnight".into(),
                queue: drift_core::main_queue_id(),
                target: Default::default(),
                action: ScheduleAction::Start,
                after: CompletionAction::Close,
                delay_minutes: 1,
                interval_minutes: None,
                calendar: None,
                on_missed: Default::default(),
            })
            .unwrap();
        let saved = read_queue_snapshot(&temp.0.join("state")).unwrap();
        let deadline = saved.settings.schedules[0].next_run.unwrap();
        queue.run_schedules(deadline);
        wait(&queue, 0, status);
        queue.run_schedules(deadline + 1);

        let completion = queue.take_completion().unwrap();
        assert_eq!(completion.action, action);
        assert_eq!(completion.schedule, "Overnight");
        assert_eq!(
            completion.succeeded,
            usize::from(status == Status::Completed)
        );
        assert_eq!(
            completion.unsuccessful,
            usize::from(status == Status::Failed)
        );
        queue.run_schedules(deadline + 3);
        assert!(queue.take_completion().is_none());
    }
}
