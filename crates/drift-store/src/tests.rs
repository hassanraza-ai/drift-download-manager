use crate::{DB_NAME, Error, ImportOutcome, JobStatus, Store};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    path::Path,
    sync::Barrier,
    thread,
};

const FIRST: &str = "e69ac80ec02e4021b8a43d87f3a01298";
const SECOND: &str = "11a2b80ec02e4021b8a43d87f3a01298";
const THIRD: &str = "3aa2b80ec02e4021b8a43d87f3a01298";

fn settings(folder: &Path) -> Value {
    json!({ "folder": folder, "active": 2, "connections": 4 })
}

fn job(id: &str, folder: &Path, status: &str) -> Value {
    json!({
        "id": id,
        "url": "https://downloads.example.test/package",
        "folder": folder,
        "name": "package.bin",
        "status": status,
        "received": 0,
        "total": null
    })
}

fn write_queue(profile: &Path, settings: Value, jobs: &[Value]) -> Vec<u8> {
    let bytes = serde_json::to_vec_pretty(&json!({"settings": settings, "jobs": jobs})).unwrap();
    fs::write(profile.join("queue.json"), &bytes).unwrap();
    bytes
}

#[test]
fn initialises_versioned_wal_database_and_reopens_without_queue() {
    let profile = tempfile::tempdir().unwrap();
    let mut store = Store::open(profile.path()).unwrap();
    let pragma = |name| {
        store
            .connection
            .pragma_query_value(None, name, |row| row.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(pragma("user_version"), 1);
    assert_eq!(pragma("foreign_keys"), 1);
    assert_eq!(pragma("synchronous"), 1);
    let journal: String = store
        .connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(journal, "wal");
    assert_eq!(
        store.import_legacy_queue().unwrap(),
        ImportOutcome::NoLegacyQueue
    );
    assert!(store.jobs().unwrap().is_empty());
    assert!(store.legacy_settings().unwrap().is_none());
    assert!(!profile.path().join("queue.json.bak").exists());
    drop(store);

    let mut store = Store::open(profile.path()).unwrap();
    write_queue(profile.path(), settings(profile.path()), &[]);
    assert_eq!(
        store.import_legacy_queue().unwrap(),
        ImportOutcome::Imported { jobs: 0 }
    );
    assert!(store.legacy_settings().unwrap().is_some());
}

#[test]
fn imports_python_queue_without_touching_payload_or_publish_marker() {
    let profile = tempfile::tempdir().unwrap();
    let folder = profile.path().join("downloads");
    let stage = folder.join(format!(".drift-{FIRST}.partial"));
    fs::create_dir_all(&stage).unwrap();
    let part = stage.join("part-0");
    let parts = stage.join("parts.json");
    let publish = stage.join("publish.json");
    let completed_file = folder.join("archive.bin");
    let part_bytes = b"unverified payload";
    let parts_bytes =
        br#"{"identity":["https://downloads.example.test/package",65536,["ETag","\"a\""]],"count":3}"#;
    let publish_bytes = br#"{"name":"package.bin","staged":"full"}"#;
    fs::write(&part, part_bytes).unwrap();
    fs::write(&parts, parts_bytes).unwrap();
    fs::write(&publish, publish_bytes).unwrap();
    fs::write(&completed_file, b"user file").unwrap();

    let mut interrupted = job(FIRST, &folder, "Downloading");
    interrupted["rate"] = json!(41.5);
    interrupted["received"] = json!(part_bytes.len());
    interrupted["total"] = json!(65536);
    interrupted["error"] = json!("Previous interruption");
    let mut completed = job(SECOND, &folder, "Completed");
    completed["received"] = json!(9);
    completed["total"] = json!(9);
    completed["name"] = json!("archive.bin");
    completed["path"] = json!(completed_file);
    let paused = job(THIRD, &folder, "Pausing");
    let mut store = Store::open(profile.path()).unwrap();
    let queue = write_queue(
        profile.path(),
        settings(&folder),
        &[interrupted, completed, paused],
    );
    assert_eq!(
        store.import_legacy_queue().unwrap(),
        ImportOutcome::Imported { jobs: 3 }
    );
    let snapshot = store.jobs().unwrap();
    assert_eq!(
        snapshot
            .iter()
            .map(|job| job.id.as_str())
            .collect::<Vec<_>>(),
        [FIRST, SECOND, THIRD]
    );
    assert_eq!(snapshot[0].status, JobStatus::NeedsRepair);
    assert_eq!(snapshot[0].legacy_status, Some(JobStatus::Downloading));
    assert_eq!(snapshot[0].legacy_stage.as_deref(), Some(stage.as_path()));
    assert_eq!(snapshot[0].received, part_bytes.len() as u64);
    assert_eq!(snapshot[0].total, Some(65536));
    assert_eq!(snapshot[0].error, "Previous interruption");
    assert_eq!(snapshot[1].status, JobStatus::Completed);
    assert_eq!(Path::new(&snapshot[1].path), completed_file);
    assert_eq!(snapshot[2].status, JobStatus::Paused);
    assert_eq!(snapshot[2].legacy_status, Some(JobStatus::Pausing));
    let imported_settings = store.legacy_settings().unwrap().unwrap();
    assert!(imported_settings.watch_clipboard);
    assert_eq!(imported_settings.folder, folder);
    assert_eq!(
        (imported_settings.active, imported_settings.connections),
        (2, 4)
    );

    assert_eq!(fs::read(part).unwrap(), part_bytes);
    assert_eq!(fs::read(parts).unwrap(), parts_bytes);
    assert_eq!(fs::read(publish).unwrap(), publish_bytes);
    assert_eq!(fs::read(completed_file).unwrap(), b"user file");
    assert_eq!(fs::read(profile.path().join("queue.json")).unwrap(), queue);
    assert_eq!(
        fs::read(profile.path().join("queue.json.bak")).unwrap(),
        queue
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [DB_NAME, "queue.json.bak"] {
            let mode = fs::metadata(profile.path().join(file))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    drop(store);
    let mut store = Store::open(profile.path()).unwrap();
    fs::write(profile.path().join("queue.json"), b"new legacy state").unwrap();
    assert_eq!(
        store.import_legacy_queue().unwrap(),
        ImportOutcome::AlreadyImported
    );
    assert_eq!(store.jobs().unwrap(), snapshot);
    assert_eq!(
        fs::read(profile.path().join("queue.json.bak")).unwrap(),
        queue
    );
}

#[test]
fn failed_import_leaves_queue_and_no_partial_database_rows() {
    let profile = tempfile::tempdir().unwrap();
    let source = profile.path().join("queue.json");
    let backup = profile.path().join("queue.json.bak");
    fs::write(&source, b"malformed queue").unwrap();
    let mut store = Store::open(profile.path()).unwrap();
    assert!(matches!(
        store.import_legacy_queue(),
        Err(Error::InvalidLegacyJson { .. })
    ));
    assert_eq!(fs::read(&source).unwrap(), b"malformed queue");
    assert!(!backup.exists());

    let good = job(FIRST, profile.path(), "Queued");
    let bad = job("invalid-id", profile.path(), "Paused");
    let original = write_queue(
        profile.path(),
        settings(profile.path()),
        &[good.clone(), bad],
    );
    assert!(matches!(
        store.import_legacy_queue(),
        Err(Error::InvalidLegacyJob { position: 2 })
    ));
    assert!(store.jobs().unwrap().is_empty());
    assert!(store.legacy_settings().unwrap().is_none());
    assert_eq!(fs::read(&source).unwrap(), original);
    assert!(!backup.exists());

    let duplicate = write_queue(
        profile.path(),
        settings(profile.path()),
        &[good.clone(), good.clone()],
    );
    assert!(store.import_legacy_queue().is_err());
    assert!(store.jobs().unwrap().is_empty());
    assert!(store.legacy_settings().unwrap().is_none());
    assert_eq!(fs::read(&source).unwrap(), duplicate);
    assert!(!backup.exists());

    let mut modern = settings(profile.path());
    modern["watch_clipboard"] = json!(false);
    write_queue(profile.path(), modern, &[good]);
    assert_eq!(
        store.import_legacy_queue().unwrap(),
        ImportOutcome::Imported { jobs: 1 }
    );
    assert!(!store.legacy_settings().unwrap().unwrap().watch_clipboard);
}

#[test]
fn retains_missing_partial_reference_and_finishes_unstarted_cancellation() {
    let profile = tempfile::tempdir().unwrap();
    let mut missing = job(FIRST, profile.path(), "Queued");
    missing["received"] = json!(5);
    let cancelling = job(SECOND, profile.path(), "Cancelling");
    let mut store = Store::open(profile.path()).unwrap();
    write_queue(
        profile.path(),
        settings(profile.path()),
        &[missing, cancelling],
    );
    store.import_legacy_queue().unwrap();
    let jobs = store.jobs().unwrap();
    let stage = profile.path().join(format!(".drift-{FIRST}.partial"));
    assert_eq!(jobs[0].status, JobStatus::NeedsRepair);
    assert_eq!(jobs[0].legacy_stage.as_deref(), Some(stage.as_path()));
    assert!(!stage.exists());
    assert_eq!(jobs[1].status, JobStatus::Cancelled);
    assert_eq!(jobs[1].legacy_status, Some(JobStatus::Cancelling));
}

#[test]
fn refuses_active_legacy_queue_until_lock_is_released() {
    let profile = tempfile::tempdir().unwrap();
    let mut store = Store::open(profile.path()).unwrap();
    write_queue(profile.path(), settings(profile.path()), &[]);
    let legacy_lock = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .open(profile.path().join("queue.lock"))
        .unwrap();
    legacy_lock.try_lock().unwrap();

    assert!(matches!(
        store.import_legacy_queue(),
        Err(Error::LegacyInUse)
    ));
    assert!(store.legacy_settings().unwrap().is_none());
    assert!(!profile.path().join("queue.json.bak").exists());
    drop(legacy_lock);
    assert_eq!(
        store.import_legacy_queue().unwrap(),
        ImportOutcome::Imported { jobs: 0 }
    );
}

#[test]
fn refuses_to_replace_backup_and_can_resume_after_backup_is_written() {
    let profile = tempfile::tempdir().unwrap();
    let source = write_queue(profile.path(), settings(profile.path()), &[]);
    let backup = profile.path().join("queue.json.bak");
    fs::write(&backup, b"different backup").unwrap();
    let mut store = Store::open(profile.path()).unwrap();

    assert!(matches!(
        store.import_legacy_queue(),
        Err(Error::BackupConflict)
    ));
    assert!(store.legacy_settings().unwrap().is_none());
    assert_eq!(fs::read(&backup).unwrap(), b"different backup");
    assert_eq!(fs::read(profile.path().join("queue.json")).unwrap(), source);

    fs::write(&backup, &source).unwrap();
    assert_eq!(
        store.import_legacy_queue().unwrap(),
        ImportOutcome::Imported { jobs: 0 }
    );
    assert_eq!(fs::read(&backup).unwrap(), source);
}

#[test]
fn refusing_import_into_populated_store_preserves_existing_settings() {
    let profile = tempfile::tempdir().unwrap();
    let mut store = Store::open(profile.path()).unwrap();
    let source = write_queue(profile.path(), settings(profile.path()), &[]);
    store
        .connection
        .execute(
            "INSERT INTO settings (key, value) VALUES ('existing', 'yes')",
            [],
        )
        .unwrap();
    assert!(matches!(
        store.import_legacy_queue(),
        Err(Error::StoreAlreadyPopulated)
    ));
    assert_eq!(fs::read(profile.path().join("queue.json")).unwrap(), source);
    assert!(!profile.path().join("queue.json.bak").exists());
    let existing: String = store
        .connection
        .query_row(
            "SELECT value FROM settings WHERE key = 'existing'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(existing, "yes");
}

#[test]
fn concurrent_importers_share_one_commit() {
    let profile = tempfile::tempdir().unwrap();
    let mut first = Store::open(profile.path()).unwrap();
    let mut second = Store::open(profile.path()).unwrap();
    let source = write_queue(
        profile.path(),
        settings(profile.path()),
        &[job(FIRST, profile.path(), "Queued")],
    );
    let barrier = Barrier::new(2);
    let (first_result, second_result) = thread::scope(|scope| {
        let other = scope.spawn(|| {
            barrier.wait();
            second.import_legacy_queue().unwrap()
        });
        barrier.wait();
        (first.import_legacy_queue().unwrap(), other.join().unwrap())
    });
    let results = [first_result, second_result];
    assert!(results.contains(&ImportOutcome::Imported { jobs: 1 }));
    assert!(results.contains(&ImportOutcome::AlreadyImported));
    assert_eq!(first.jobs().unwrap().len(), 1);
    assert_eq!(
        fs::read(profile.path().join("queue.json.bak")).unwrap(),
        source
    );
}

#[test]
fn future_database_version_is_preserved() {
    let profile = tempfile::tempdir().unwrap();
    let db = profile.path().join(DB_NAME);
    Connection::open(&db)
        .unwrap()
        .pragma_update(None, "user_version", 2)
        .unwrap();
    let before = fs::read(&db).unwrap();
    assert!(matches!(
        Store::open(profile.path()),
        Err(Error::UnsupportedSchema(2))
    ));
    assert_eq!(fs::read(&db).unwrap(), before);
}
