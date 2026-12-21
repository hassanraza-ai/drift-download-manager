use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "drift-payload-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => panic!("could not create payload test directory: {error}"),
            }
        }
    }

    fn job(&self) -> PathBuf {
        self.0.join("job")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn identity(total: usize) -> Identity {
    Identity {
        generation: [0x12; 32],
        total: total as u64,
    }
}

#[test]
fn persists_complete_blocks_and_replays_uncommitted_writes() {
    let scratch = Scratch::new();
    let job = scratch.job();
    let source = identity(BLOCK_SIZE * 2 + 7);
    let mut sink = SegmentSink::create(&job, source).unwrap();
    assert_eq!(sink.block_count(), 3);
    sink.write_block(1, &vec![0x22; BLOCK_SIZE]).unwrap();
    assert_eq!(sink.committed_len(), 0);
    sink.checkpoint().unwrap();
    assert_eq!(sink.committed_len(), BLOCK_SIZE as u64);
    sink.write_block(0, &vec![0x33; BLOCK_SIZE]).unwrap();
    sink.write_block(2, b"discard").unwrap();
    assert!(matches!(
        sink.write_block(0, &vec![1; BLOCK_SIZE]),
        Err(Error::BlockAlreadyWritten)
    ));
    drop(sink);

    let mut sink = SegmentSink::open(&job, source).unwrap();
    assert!(sink.is_committed(1).unwrap());
    assert!(!sink.is_committed(0).unwrap());
    assert!(!sink.is_committed(2).unwrap());
    assert!(matches!(
        sink.write_block(1, &vec![1; BLOCK_SIZE]),
        Err(Error::BlockAlreadyWritten)
    ));
    sink.write_block(2, b"new end").unwrap();
    sink.checkpoint().unwrap();
    assert_eq!(sink.committed_len(), (BLOCK_SIZE + 7) as u64);
    sink.write_block(0, &vec![0x11; BLOCK_SIZE]).unwrap();
    sink.checkpoint().unwrap();
    assert_eq!(sink.committed_len(), source.total);

    let bytes = fs::read(job.join(PAYLOAD)).unwrap();
    assert_eq!(&bytes[..BLOCK_SIZE], vec![0x11; BLOCK_SIZE]);
    assert_eq!(&bytes[BLOCK_SIZE..2 * BLOCK_SIZE], vec![0x22; BLOCK_SIZE]);
    assert_eq!(&bytes[2 * BLOCK_SIZE..], b"new end");
}

#[test]
fn rejects_out_of_bounds_writes_and_inexact_block_lengths() {
    let scratch = Scratch::new();
    let mut sink = SegmentSink::create(&scratch.job(), identity(BLOCK_SIZE + 1)).unwrap();
    assert!(matches!(
        sink.write_block(0, b""),
        Err(Error::IncorrectBlockLength)
    ));
    assert!(matches!(
        sink.write_block(1, b"ab"),
        Err(Error::IncorrectBlockLength)
    ));
    assert!(matches!(
        sink.write_block(2, b""),
        Err(Error::BlockOutOfRange)
    ));
    assert!(matches!(
        sink.write_block(u64::MAX, b""),
        Err(Error::BlockOutOfRange)
    ));
    assert_eq!(sink.committed_len(), 0);
    sink.write_block(1, b"a").unwrap();
    sink.checkpoint().unwrap();
    assert_eq!(sink.committed_len(), 1);
}

#[test]
fn keeps_empty_payloads_and_rejects_sizes_above_the_bitmap_limit() {
    let scratch = Scratch::new();
    let source = identity(0);
    let job = scratch.job();
    let mut sink = SegmentSink::create(&job, source).unwrap();
    assert_eq!(sink.block_count(), 0);
    assert!(matches!(
        sink.write_block(0, b""),
        Err(Error::BlockOutOfRange)
    ));
    sink.checkpoint().unwrap();
    drop(sink);
    assert_eq!(SegmentSink::open(&job, source).unwrap().committed_len(), 0);

    let oversized = scratch.0.join("oversized");
    assert!(matches!(
        SegmentSink::create(
            &oversized,
            Identity {
                generation: [1; 32],
                total: u64::MAX,
            }
        ),
        Err(Error::SizeLimit)
    ));
    assert!(!oversized.exists());
}

#[test]
fn prevents_concurrent_open_and_rejects_generation_or_payload_mismatch() {
    let scratch = Scratch::new();
    let job = scratch.job();
    let source = identity(2);
    let mut sink = SegmentSink::create(&job, source).unwrap();
    assert!(matches!(SegmentSink::open(&job, source), Err(Error::InUse)));
    sink.write_block(0, b"ab").unwrap();
    sink.checkpoint().unwrap();
    drop(sink);

    let changed = Identity {
        generation: [2; 32],
        ..source
    };
    assert!(matches!(
        SegmentSink::open(&job, changed),
        Err(Error::IdentityMismatch)
    ));
    assert!(matches!(
        SegmentSink::open(&job, identity(4)),
        Err(Error::IdentityMismatch)
    ));
    assert_eq!(fs::read(job.join(PAYLOAD)).unwrap(), b"ab");
    open_existing(&job.join(PAYLOAD))
        .unwrap()
        .set_len(1)
        .unwrap();
    assert!(matches!(
        SegmentSink::open(&job, source),
        Err(Error::PayloadLengthMismatch)
    ));
    assert_eq!(fs::read(job.join(PAYLOAD)).unwrap(), b"a");
}

#[test]
fn invalid_checkpoint_retains_payload_and_never_turns_bits_into_progress() {
    let scratch = Scratch::new();
    let job = scratch.job();
    let source = identity(3);
    let mut sink = SegmentSink::create(&job, source).unwrap();
    sink.write_block(0, b"abc").unwrap();
    sink.checkpoint().unwrap();
    drop(sink);

    let path = job.join(CHECKPOINT);
    let mut bitmap = fs::read(&path).unwrap();
    fs::write(&path, &bitmap[..HEADER_SIZE]).unwrap();
    assert!(matches!(
        SegmentSink::open(&job, source),
        Err(Error::InvalidCheckpoint)
    ));
    bitmap[HEADER_SIZE] = 0b10;
    fs::write(&path, &bitmap).unwrap();
    assert!(matches!(
        SegmentSink::open(&job, source),
        Err(Error::InvalidCheckpoint)
    ));

    // The bit is outside the payload even with a matching checksum.
    let header = encode_header(source);
    bitmap[HEADER_SIZE + 1..].copy_from_slice(&checksum(&header, &[0b10]));
    fs::write(&path, &bitmap).unwrap();
    assert!(matches!(
        SegmentSink::open(&job, source),
        Err(Error::InvalidCheckpoint)
    ));
    assert_eq!(fs::read(job.join(PAYLOAD)).unwrap(), b"abc");
}

#[test]
fn failed_checkpoint_leaves_existing_snapshot_readable() {
    let scratch = Scratch::new();
    let job = scratch.job();
    let source = identity(BLOCK_SIZE + 3);
    let mut sink = SegmentSink::create(&job, source).unwrap();
    sink.write_block(0, &vec![0x11; BLOCK_SIZE]).unwrap();
    sink.checkpoint().unwrap();
    sink.write_block(1, b"old").unwrap();

    let staging = job.join(STAGING);
    fs::create_dir(&staging).unwrap();
    assert!(matches!(sink.checkpoint(), Err(Error::Io(_))));
    assert_eq!(sink.committed_len(), BLOCK_SIZE as u64);
    drop(sink);

    let mut sink = SegmentSink::open(&job, source).unwrap();
    assert!(sink.is_committed(0).unwrap());
    assert!(!sink.is_committed(1).unwrap());
    sink.write_block(1, b"new").unwrap();
    fs::remove_dir(staging).unwrap();
    sink.checkpoint().unwrap();
    assert_eq!(sink.committed_len(), source.total);
    assert_eq!(&fs::read(job.join(PAYLOAD)).unwrap()[BLOCK_SIZE..], b"new");
}

#[cfg(unix)]
#[test]
fn resumes_byte_identically_after_killing_the_writer() {
    use std::{
        os::unix::process::ExitStatusExt,
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    struct KillOnDrop(Option<Child>);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(child) = &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    let scratch = Scratch::new();
    let job = scratch.job();
    let source = identity(BLOCK_SIZE + 3);
    let mut worker = KillOnDrop(Some(
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "tests::abrupt_stop_worker"])
            .env("DRIFT_PAYLOAD_CRASH_TEST_JOB", &job)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    ));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !job.join("ready-to-kill").exists() {
        assert!(
            worker.0.as_mut().unwrap().try_wait().unwrap().is_none(),
            "writer exited early"
        );
        assert!(
            Instant::now() < deadline,
            "writer did not reach its checkpoint"
        );
        thread::sleep(Duration::from_millis(10));
    }
    worker.0.as_mut().unwrap().kill().unwrap();
    assert_eq!(worker.0.take().unwrap().wait().unwrap().signal(), Some(9));

    let mut sink = SegmentSink::open(&job, source).unwrap();
    assert_eq!(sink.committed_len(), BLOCK_SIZE as u64);
    assert!(!sink.is_committed(1).unwrap());
    sink.write_block(1, b"end").unwrap();
    sink.checkpoint().unwrap();
    let mut expected = vec![0x11; BLOCK_SIZE];
    expected.extend_from_slice(b"end");
    assert_eq!(fs::read(job.join(PAYLOAD)).unwrap(), expected);
}

#[cfg(unix)]
#[test]
#[ignore = "launch only as the crash test child"]
fn abrupt_stop_worker() {
    let Some(job) = std::env::var_os("DRIFT_PAYLOAD_CRASH_TEST_JOB").map(PathBuf::from) else {
        return;
    };
    let mut sink = SegmentSink::create(&job, identity(BLOCK_SIZE + 3)).unwrap();
    sink.write_block(0, &vec![0x11; BLOCK_SIZE]).unwrap();
    sink.checkpoint().unwrap();
    sink.write_block(1, b"old").unwrap();
    fs::write(job.join("ready-to-kill"), []).unwrap();
    loop {
        std::thread::park();
    }
}
