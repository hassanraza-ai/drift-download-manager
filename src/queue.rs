use crate::transfer::{self, Error, Source};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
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

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Status {
    Queued,
    Downloading,
    Pausing,
    Paused,
    Cancelling,
    Cancelled,
    Failed,
    Completed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Downloading => "Downloading",
            Self::Pausing => "Pausing",
            Self::Paused => "Paused",
            Self::Cancelling => "Cancelling",
            Self::Cancelled => "Cancelled",
            Self::Failed => "Failed",
            Self::Completed => "Completed",
        }
    }

    pub fn busy(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Downloading | Self::Pausing | Self::Cancelling
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Settings {
    pub folder: PathBuf,
    pub active: usize,
    pub connections: usize,
    #[serde(default = "clipboard_default")]
    pub watch_clipboard: bool,
}

fn clipboard_default() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Job {
    pub id: String,
    pub url: String,
    pub folder: PathBuf,
    pub name: String,
    pub status: Status,
    pub received: u64,
    pub total: Option<u64>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub error: String,
    #[serde(skip)]
    pub rate: f64,
}

impl Job {
    pub fn stage(&self) -> PathBuf {
        self.folder.join(format!(".drift-{}.partial", self.id))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct State {
    settings: Settings,
    jobs: Vec<Job>,
}

struct Worker {
    id: String,
    stop: Arc<AtomicBool>,
    sample: Instant,
    bytes: u64,
}

struct Inner {
    location: PathBuf,
    lock: File,
    state: State,
    workers: Vec<Worker>,
    save_error: String,
    closing: bool,
}

impl Inner {
    fn save(&mut self) -> io::Result<()> {
        transfer::write_json(&self.location, &self.state)?;
        self.save_error.clear();
        Ok(())
    }
}

#[derive(Clone)]
pub struct Queue(Arc<Mutex<Inner>>);

#[derive(Clone, Copy)]
pub enum Action {
    Pause,
    Resume,
    Cancel,
    Remove,
}

pub fn home() -> PathBuf {
    #[cfg(target_os = "windows")]
    let value = env::var_os("USERPROFILE");
    #[cfg(not(target_os = "windows"))]
    let value = env::var_os("HOME");
    value.map_or_else(|| PathBuf::from("."), PathBuf::from)
}

pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base =
        env::var_os("LOCALAPPDATA").map_or_else(|| home().join("AppData/Local"), PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = home().join("Library/Application Support");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base =
        env::var_os("XDG_DATA_HOME").map_or_else(|| home().join(".local/share"), PathBuf::from);
    base.join("Drift")
}

impl Queue {
    pub fn open(directory: &Path) -> io::Result<Self> {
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

        let location = directory.join("queue.json");
        let mut state: State = match transfer::read_json(&location) {
            Ok(state) => state,
            Err(error) if error.kind() == io::ErrorKind::NotFound => State {
                settings: Settings {
                    folder: home().join("Downloads"),
                    active: 2,
                    connections: 4,
                    watch_clipboard: clipboard_default(),
                },
                jobs: Vec::new(),
            },
            Err(error) => {
                return Err(io::Error::other(format!(
                    "Could not read the saved download queue. {error}"
                )));
            }
        };
        if !(1..=5).contains(&state.settings.active)
            || !(1..=8).contains(&state.settings.connections)
            || state.jobs.iter().any(|job| {
                !job.folder.is_absolute() || Uuid::parse_str(&job.id).is_err() || job.id.len() != 32
            })
        {
            return Err(io::Error::other(
                "The saved download queue has invalid settings or entries.",
            ));
        }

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
            transfer::write_json(&location, &state)?;
        }
        for stage in cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        let queue = Self(Arc::new(Mutex::new(Inner {
            location,
            lock,
            state,
            workers: Vec::new(),
            save_error: String::new(),
            closing: false,
        })));
        queue.dispatch();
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
        if !(1..=5).contains(&active) || !(1..=8).contains(&connections) {
            return Err(io::Error::other(
                "Choose 1–5 simultaneous downloads and 1–8 connections.",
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
        let urls: Vec<_> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|link| transfer::validate_url(link).and_then(crate::video::normalize))
            .collect::<Result<_, _>>()?;
        if urls.is_empty() {
            return Err(Error::Message("Enter at least one URL.".into()));
        }
        self.add_jobs(urls, folder, Status::Queued)?;
        Ok(())
    }

    fn add_jobs(
        &self,
        urls: Vec<Url>,
        folder: &Path,
        status: Status,
    ) -> Result<Vec<String>, Error> {
        let folder = create_folder(folder)?;
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        let first = inner.state.jobs.len();
        inner.state.jobs.extend(urls.into_iter().map(|url| Job {
            id: Uuid::new_v4().simple().to_string(),
            name: if crate::video::youtube_host(&url) {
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
        if let Err(error) = inner.save() {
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
        self.add_jobs(vec![url], &folder, Status::Paused)
            .map(|mut ids| ids.remove(0))
    }

    #[cfg(target_os = "linux")]
    pub fn add_browser_video(&self, url: Url) -> Result<(), Error> {
        let url = crate::video::youtube_url(&url)
            .ok_or_else(|| Error::Message("Expected a single YouTube video URL.".into()))?;
        crate::video::tool()?;
        let folder = self.0.lock().unwrap().state.settings.folder.clone();
        self.add_jobs(vec![url], &folder, Status::Queued)?;
        Ok(())
    }

    pub fn action(&self, ids: &[String], action: Action) -> io::Result<()> {
        let mut inner = self.0.lock().unwrap();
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
                    if matches!(job.status, Status::Queued | Status::Paused | Status::Failed) =>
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
        if inner.closing || !inner.save_error.is_empty() {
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
                current.name = name.to_owned();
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
        let result = transfer::validate_url(&job.url).and_then(|url| {
            if let Some(url) = crate::video::youtube_url(&url) {
                crate::video::download(&url, &stage, &stop, report, advance)
            } else {
                transfer::download(
                    &job.url,
                    &stage,
                    connections,
                    &stop,
                    |source: &Source, bytes| report(&source.name, source.size, bytes),
                    advance,
                )
            }
        });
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
                        current.status = Status::Failed;
                        current.error = error.to_string();
                    }
                }
            }
            current.rate = 0.0;
        }
        inner.workers.retain(|worker| worker.id != job.id);
        if let Err(error) = inner.save() {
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
