use crate::transfer::{self, Source};
pub use drift_core::*;
use std::{
    fs,
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

struct Worker {
    id: String,
    stop: Arc<AtomicBool>,
    sample: Instant,
    bytes: u64,
}

struct Inner {
    database: drift_store::Database,
    lock: File,
    state: State,
    workers: Vec<Worker>,
    save_error: String,
    closing: bool,
    idle: bool,
}

impl Inner {
    fn append(&mut self, first: usize) -> io::Result<()> {
        self.database.append(&self.state, first)
    }
    fn save_job(&self, id: &str) -> io::Result<()> {
        if let Some(j) = self.state.jobs.iter().find(|j| j.id == id) {
            self.database.update(j)?;
        }
        Ok(())
    }

    fn save(&mut self) -> io::Result<()> {
        self.database.save(&self.state)?;
        self.save_error.clear();
        Ok(())
    }
}

#[derive(Clone)]
pub struct Queue(Arc<Mutex<Inner>>);

impl Queue {
    pub fn open(directory: &Path) -> io::Result<Self> {
        let queue = Self::open_idle(directory)?;
        queue.start();
        Ok(queue)
    }

    pub fn start(&self) {
        self.0.lock().unwrap().idle = false;
        self.dispatch();
    }

    pub fn open_idle(directory: &Path) -> io::Result<Self> {
        let mut initialize = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            initialize.mode(0o700);
        }
        initialize.recursive(true).create(directory)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join("queue.lock"))?;
        lock.try_lock().map_err(|error| {
            io::Error::other(format!("Could not lock the download queue. {error}"))
        })?;

        let (mut database, mut state) = drift_store::Database::open(directory)?;
        let mut changed = false;
        let mut cleanup = Vec::new();
        for job in &mut state.jobs {
            if !matches!(job.status, Status::Completed | Status::Cancelled) {
                if let Some(path) = transfer::recover_published(&job.stage(), &job.folder) {
                    job.status = Status::Completed;
                    job.name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    job.path = path.to_string_lossy().into_owned();
                    job.total = Some(path.metadata()?.len());
                    job.received = job.total.unwrap_or_default();
                    job.error.clear();
                    changed = true;
                } else if job.status == Status::Cancelling {
                    job.status = Status::Cancelled;
                    job.received = 0;
                    job.error.clear();
                    changed = true;
                } else if matches!(job.status, Status::Downloading | Status::Pausing) {
                    job.status = Status::Paused;
                    changed = true;
                }
            }
            if matches!(job.status, Status::Completed | Status::Cancelled) {
                cleanup.push(job.stage());
            }
        }
        if changed {
            database.save(&state)?;
        }
        for stage in cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        let queue = Self(Arc::new(Mutex::new(Inner {
            database,
            lock,
            state,
            workers: Vec::new(),
            save_error: String::new(),
            closing: false,
            idle: true,
        })));
        Ok(queue)
    }

    pub fn snapshot(&self) -> (Vec<Job>, Settings, String) {
        let inner = self.0.lock().unwrap();
        let mut jobs = inner.state.jobs.clone();
        for worker in &inner.workers {
            if worker.sample.elapsed() > Duration::from_secs(2)
                && let Some(job) = jobs.iter_mut().find(|job| job.id == worker.id)
            {
                job.rate = 0.0;
            }
        }
        (jobs, inner.state.settings.clone(), inner.save_error.clone())
    }

    pub fn configure(
        &self,
        folder: &Path,
        active: usize,
        connections: usize,
        watch_clipboard: bool,
    ) -> io::Result<()> {
        if !(1..=5).contains(&active) || !(1..=32).contains(&connections) {
            return Err(io::Error::other(
                "Choose 1–5 simultaneous downloads and 1–32 connections.",
            ));
        }
        let folder = create_folder(folder)?;
        let mut inner = self.0.lock().unwrap();
        let previous = inner.state.settings.clone();
        inner.state.settings = Settings {
            folder,
            active,
            connections,
            watch_clipboard,
        };
        if let Err(error) = inner.save() {
            inner.state.settings = previous;
            return Err(error);
        }
        drop(inner);
        self.dispatch();
        Ok(())
    }

    pub fn add(&self, text: &str, folder: &Path) -> Result<(), Error> {
        self.enqueue(text, folder, false, JobOptions::default())
            .map(|_| ())
    }

    pub fn enqueue(
        &self,
        text: &str,
        folder: &Path,
        later: bool,
        mut options: JobOptions,
    ) -> Result<Vec<String>, Error> {
        drift_http::validate(&options.network)?;
        if let Some(checksum) = &options.checksum {
            crate::checksum::validate(checksum)?;
        }
        if options.connections.is_some_and(|n| !(1..=32).contains(&n)) {
            return Err(Error::Message("Choose 1–32 connections.".into()));
        }
        if let Some(name) = &mut options.name {
            *name = safe_name(name);
        }
        if !options.mirrors.is_empty() {
            if !options
                .checksum
                .as_ref()
                .is_some_and(|v| v.starts_with("sha256:"))
            {
                return Err(Error::Message(
                    "Mirrors require a trusted SHA-256 checksum.".into(),
                ));
            }
            for url in &options.mirrors {
                validate_url(url)?;
            }
        }
        let urls: Vec<_> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|link| transfer::validate_url(link).and_then(crate::video::normalize))
            .collect::<Result<_, _>>()?;
        if urls.is_empty() {
            return Err(Error::Message("Enter at least one URL.".into()));
        }
        if urls.len() > 1 && (options.name.is_some() || options.checksum.is_some()) {
            return Err(Error::Message(
                "Use a single URL for a custom filename or checksum.".into(),
            ));
        }
        self.add_jobs(
            urls,
            folder,
            if later {
                Status::Paused
            } else {
                Status::Queued
            },
            options,
        )
    }

    fn add_jobs(
        &self,
        urls: Vec<Url>,
        folder: &Path,
        status: Status,
        options: JobOptions,
    ) -> Result<Vec<String>, Error> {
        let folder = create_folder(folder)?;
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        let first = inner.state.jobs.len();
        inner.state.jobs.extend(urls.into_iter().map(|url| Job {
            options: options.clone(),
            id: Uuid::new_v4().simple().to_string(),
            name: if let Some(name) = &options.name {
                name.clone()
            } else if crate::video::youtube_host(&url) {
                "YouTube video".into()
            } else {
                transfer::filename(&url, None)
            },
            url: url.to_string(),
            folder: folder.clone(),
            status,
            received: 0,
            total: None,
            path: String::new(),
            error: String::new(),
            rate: 0.0,
        }));
        if let Err(error) = inner.append(first) {
            inner.state.jobs.truncate(first);
            return Err(error.into());
        }
        let ids = inner.state.jobs[first..]
            .iter()
            .map(|job| job.id.clone())
            .collect();
        drop(inner);
        self.dispatch();
        Ok(ids)
    }

    #[cfg(target_os = "linux")]
    pub fn reserve_browser_download(&self, url: Url) -> Result<String, Error> {
        let folder = self.0.lock().unwrap().state.settings.folder.clone();
        self.add_jobs(vec![url], &folder, Status::Paused, JobOptions::default())
            .map(|mut ids| ids.remove(0))
    }

    #[cfg(target_os = "linux")]
    pub fn add_browser_video(&self, url: Url) -> Result<(), Error> {
        let url = crate::video::youtube_url(&url)
            .ok_or_else(|| Error::Message("Expected a single YouTube video URL.".into()))?;
        crate::video::tool()?;
        let folder = self.0.lock().unwrap().state.settings.folder.clone();
        self.add_jobs(vec![url], &folder, Status::Queued, JobOptions::default())?;
        Ok(())
    }

    pub fn action(&self, ids: &[String], action: Action) -> io::Result<()> {
        let mut inner = self.0.lock().unwrap();
        let ids = ids.iter().collect::<std::collections::HashSet<_>>();
        let previous = inner.state.jobs.clone();
        let mut interrupted = Vec::new();
        let mut cleanup = Vec::new();
        inner.state.jobs.retain_mut(|job| {
            if !ids.contains(&job.id) {
                return true;
            }
            match action {
                Action::Pause if job.status == Status::Queued => job.status = Status::Paused,
                Action::Pause if job.status == Status::Downloading => {
                    job.status = Status::Pausing;
                    interrupted.push(job.id.clone());
                }
                Action::Resume
                    if matches!(
                        job.status,
                        Status::Paused | Status::Failed | Status::Cancelled
                    ) =>
                {
                    job.status = Status::Queued;
                    job.error.clear();
                }
                Action::Cancel if matches!(job.status, Status::Downloading | Status::Pausing) => {
                    job.status = Status::Cancelling;
                    interrupted.push(job.id.clone());
                }
                Action::Cancel
                    if matches!(
                        job.status,
                        Status::Queued | Status::Paused | Status::Failed | Status::NeedsRepair
                    ) =>
                {
                    job.status = Status::Cancelled;
                    job.received = 0;
                    job.error.clear();
                    cleanup.push(job.stage());
                }
                Action::Remove if !job.status.busy() => {
                    cleanup.push(job.stage());
                    return false;
                }
                _ => {}
            }
            true
        });
        if let Err(error) = inner.save() {
            inner.state.jobs = previous;
            return Err(error);
        }
        for worker in &inner.workers {
            if interrupted.contains(&worker.id) {
                worker.stop.store(true, Relaxed);
            }
        }
        for stage in cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        drop(inner);
        self.dispatch();
        Ok(())
    }

    fn dispatch(&self) {
        let mut inner = self.0.lock().unwrap();
        if inner.idle || inner.closing || !inner.save_error.is_empty() {
            return;
        }
        let mut slots = inner
            .state
            .settings
            .active
            .saturating_sub(inner.workers.len());
        let connections = inner.state.settings.connections;
        while slots > 0 {
            let Some(job) = inner
                .state
                .jobs
                .iter_mut()
                .find(|job| job.status == Status::Queued)
            else {
                break;
            };
            job.status = Status::Downloading;
            let job = job.clone();
            if let Err(error) = inner.database.update(&job) {
                inner
                    .state
                    .jobs
                    .iter_mut()
                    .find(|j| j.id == job.id)
                    .unwrap()
                    .status = Status::Queued;
                inner.save_error = format!("Could not save the queue. {error}");
                break;
            }
            let stop = Arc::new(AtomicBool::new(false));
            inner.workers.push(Worker {
                id: job.id.clone(),
                stop: Arc::clone(&stop),
                bytes: 0,
                sample: Instant::now(),
            });
            let queue = self.clone();
            let id = job.id.clone();
            if let Err(error) =
                thread::Builder::new()
                    .name("drift-download".into())
                    .spawn(move || {
                        queue.run(job, connections, stop);
                    })
            {
                inner.workers.retain(|worker| worker.id != id);
                if let Some(job) = inner.state.jobs.iter_mut().find(|job| job.id == id) {
                    job.status = Status::Failed;
                    job.error = format!("Could not start the transfer. {error}");
                }
                if let Err(error) = inner.save() {
                    inner.save_error = format!("Could not save the queue. {error}");
                    break;
                }
            }
            slots -= 1;
        }
    }

    fn run(&self, job: Job, connections: usize, stop: Arc<AtomicBool>) {
        let report = |name: &str, size, received| {
            let mut inner = self.0.lock().unwrap();
            if let Some(current) = inner
                .state
                .jobs
                .iter_mut()
                .find(|current| current.id == job.id)
            {
                current.name = job.options.name.clone().unwrap_or_else(|| name.to_owned());
                current.total = size;
                current.received = received;
                current.rate = 0.0;
            }
            if let Some(worker) = inner.workers.iter_mut().find(|worker| worker.id == job.id) {
                worker.sample = Instant::now();
                worker.bytes = 0;
            }
        };
        let advance = |bytes| {
            let mut inner = self.0.lock().unwrap();
            let worker = inner
                .workers
                .iter_mut()
                .find(|worker| worker.id == job.id)
                .unwrap();
            worker.bytes += bytes;
            let elapsed = worker.sample.elapsed();
            let rate = (elapsed >= Duration::from_millis(300)).then(|| {
                let rate = worker.bytes as f64 / elapsed.as_secs_f64();
                worker.sample = Instant::now();
                worker.bytes = 0;
                rate
            });
            let current = inner
                .state
                .jobs
                .iter_mut()
                .find(|current| current.id == job.id)
                .unwrap();
            current.received += bytes;
            if let Some(rate) = rate {
                current.rate = if current.rate == 0.0 {
                    rate
                } else {
                    current.rate * 0.4 + rate * 0.6
                };
            }
        };
        let stage = job.stage();
        let transfer_one = |address: &str| -> Result<PathBuf, Error> {
            let url = transfer::validate_url(address)?;
            let path = if let Some(url) = crate::video::youtube_url(&url) {
                crate::video::download(&url, &stage, &stop, report, advance)?
            } else {
                transfer::download_with(
                    address,
                    &stage,
                    job.options.connections.unwrap_or(connections),
                    &stop,
                    |source: &Source, bytes| report(&source.name, source.size, bytes),
                    advance,
                    &job.options.network,
                )?
            };
            if let Some(checksum) = &job.options.checksum {
                crate::checksum::verify(&path, checksum, &stop)?;
            }
            Ok(path)
        };
        let mut result = transfer_one(&job.url);
        for mirror in &job.options.mirrors {
            if stop.load(Relaxed) || !matches!(result, Err(Error::Transient(..))) {
                break;
            }
            result = transfer_one(mirror);
        }
        let mut inner = self.0.lock().unwrap();
        let mut clean = false;
        if let Some(current) = inner
            .state
            .jobs
            .iter_mut()
            .find(|current| current.id == job.id)
        {
            if current.status == Status::Cancelling {
                current.status = Status::Cancelled;
                current.received = 0;
                clean = true;
            } else if stop.load(Relaxed) || matches!(result, Err(Error::Paused)) {
                current.status = Status::Paused;
            } else {
                match result
                    .and_then(|file| transfer::publish(&stage, &file, &job.folder, &current.name))
                {
                    Ok(path) => {
                        current.status = Status::Completed;
                        current.total = Some(current.received);
                        current.name = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        current.path = path.to_string_lossy().into_owned();
                        clean = true;
                    }
                    Err(error) => {
                        current.status = if matches!(error, Error::NeedsRepair(_)) {
                            Status::NeedsRepair
                        } else {
                            Status::Failed
                        };
                        current.error = error.to_string();
                    }
                }
            }
            current.rate = 0.0;
        }
        inner.workers.retain(|worker| worker.id != job.id);
        if let Err(error) = inner.save_job(&job.id) {
            inner.save_error = format!("Could not save the queue. {error}");
        } else if clean {
            let _ = fs::remove_dir_all(stage);
        }
        drop(inner);
        self.dispatch();
    }

    pub fn begin_close(&self) {
        let mut inner = self.0.lock().unwrap();
        inner.closing = true;
        for job in &mut inner.state.jobs {
            if job.status == Status::Downloading {
                job.status = Status::Pausing;
            }
        }
        for worker in &inner.workers {
            worker.stop.store(true, Relaxed);
        }
    }

    pub fn finish_close(&self) -> io::Result<bool> {
        let mut inner = self.0.lock().unwrap();
        if !inner.workers.is_empty() {
            return Ok(false);
        }
        inner.save()?;
        for job in &inner.state.jobs {
            if matches!(job.status, Status::Completed | Status::Cancelled) {
                let _ = fs::remove_dir_all(job.stage());
            }
        }
        inner.lock.unlock()?;
        Ok(true)
    }
}

fn create_folder(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::other("Choose a download folder."));
    }
    let path = path
        .strip_prefix("~")
        .map_or_else(|_| path.to_path_buf(), |suffix| home().join(suffix));
    fs::create_dir_all(&path)?;
    path.canonicalize()
}
