use crate::transfer::{self, Source};
use crate::video::stream::Capture;
pub use drift_core::*;
use std::{
    fs,
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

type ActiveRanges = Arc<std::sync::Mutex<Vec<transfer::RangeProgress>>>;
struct Worker {
    finish_recording: Arc<AtomicBool>,
    ranges: ActiveRanges,
    job_bps: Arc<AtomicU64>,
    pending: Arc<AtomicU64>,
    id: String,
    stop: Arc<AtomicBool>,
    sample: Instant,
    bytes: u64,
}

struct Completion {
    ids: std::collections::HashSet<String>,
    tx: mpsc::Sender<Result<(), String>>,
}

// Only the desktop subscribes. No program, permission or power action enters
// persisted automation settings or the CLI/API command stream.
struct StartWatch {
    name: String,
    rule: automation::Schedule,
    tx: mpsc::SyncSender<Vec<String>>,
}

struct Inner {
    start_watch: Option<StartWatch>,
    global_kib: Arc<AtomicU64>,
    tx: Sender,
    quit: bool,
    subscribers: Vec<Subscriber>,
    completions: Vec<Completion>,
    dirty: bool,
    progress_changed: bool,
    database: drift_store::Database,
    lock: File,
    state: State,
    workers: Vec<Worker>,
    save_error: String,
    retry_save_at: Option<Instant>,
    deferred_cleanup: std::collections::HashSet<String>,
    closing: bool,
    idle: bool,
    next_retry_ms: Option<i64>,
    last_queue: String,
    ages: std::collections::HashMap<String, u32>,
}

impl Inner {
    fn speed(&mut self, job: Option<String>, kib: u64) -> io::Result<()> {
        if kib > 1_048_576 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Limit must be 0–1048576 KiB/s.",
            ));
        }
        if let Some(id) = job {
            let record = self
                .state
                .jobs
                .iter_mut()
                .find(|job| job.id == id)
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Job not found."))?;
            if matches!(record.status, Status::Completed | Status::Skipped)
                || crate::video::youtube_host(&Url::parse(&record.url).map_err(io::Error::other)?)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "This job cannot be rate limited.",
                ));
            }
            let previous = std::mem::replace(&mut record.options.network.limit, kib * 1024);
            if let Err(e) = self.database.update(record) {
                record.options.network.limit = previous;
                return Err(e);
            }
            if let Some(worker) = self.workers.iter().find(|w| w.id == id) {
                worker.job_bps.store(kib * 1024, Relaxed);
            }
        } else {
            let old = std::mem::replace(&mut self.state.settings.automation.limits.global_kib, kib);
            if let Err(e) = self.save() {
                self.state.settings.automation.limits.global_kib = old;
                return Err(e);
            }
            self.global_kib.store(kib, Relaxed);
        }
        self.dirty = true;
        Ok(())
    }
    // Round robin across queues, then priority with one credit per skipped
    // dispatch. A newly added high priority job cannot starve an older one.
    fn candidate(&mut self) -> Option<usize> {
        let now = automation::now();
        let mut active = std::collections::HashMap::new();
        let mut limited = std::collections::HashMap::new();
        let origin = |job: &Job| {
            validate_url(job.transfer_address()?)
                .ok()
                .map(|url| url.origin())
        };
        for job in &self.state.jobs {
            // One vote per waiting job, independent of the number of ranges.
            // Rebuild from saved deadlines on startup and after pause/cancel.
            if job.status == Status::Queued
                && job.retry.is_some_and(|r| r.rate_limited && r.at > now)
                && let Some(key) = origin(job)
            {
                *limited.entry(key).or_insert(0_usize) += 1;
            }
            if matches!(
                job.status,
                Status::Downloading | Status::Pausing | Status::Cancelling
            ) {
                *active.entry(job.queue()).or_insert(0usize) += 1;
            }
        }
        limited.retain(|_, count| *count >= 5);
        let mut eligible = std::collections::BTreeMap::new();
        for (i, j) in self.state.jobs.iter().enumerate() {
            if j.status != Status::Queued {
                continue;
            }
            if let Some(retry) = j.retry
                && retry.at > now
            {
                let at = retry.at.as_millisecond();
                self.next_retry_ms =
                    Some(self.next_retry_ms.map_or(at, |previous| previous.min(at)));
                continue;
            }
            if !limited.is_empty() && origin(j).is_some_and(|key| limited.contains_key(&key)) {
                continue;
            }
            let name = j.queue();
            let rule = self.state.settings.automation.queues.get(name);
            if rule.is_some_and(|r| active.get(name).copied().unwrap_or(0) >= r.active) {
                continue;
            }
            let age = self.ages.entry(j.id.clone()).or_default();
            let score = if rule.is_some_and(|r| r.fifo) {
                0
            } else {
                *age + u32::from(j.options.priority) * 4
            };
            *age = age.saturating_add(1).min(1_000_000);
            let item = eligible.entry(name).or_insert((score, i));
            if score > item.0 {
                *item = (score, i)
            }
        }
        let (name, (_, index)) = eligible
            .iter()
            .find(|(q, _)| **q > self.last_queue.as_str())
            .or_else(|| eligible.first_key_value())?;
        self.last_queue = (*name).to_owned();
        self.ages.remove(&self.state.jobs[*index].id);
        Some(*index)
    }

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
        self.retry_save_at = None;
        if !self.deferred_cleanup.is_empty() {
            for job in &self.state.jobs {
                if self.deferred_cleanup.contains(&job.id)
                    && matches!(
                        job.status,
                        Status::Completed | Status::Skipped | Status::Cancelled
                    )
                {
                    let _ = fs::remove_dir_all(job.stage());
                }
            }
            self.deferred_cleanup.clear();
        }
        Ok(())
    }

    fn defer_save(&mut self, error: io::Error) {
        self.save_error = format!(
            "Could not save the queue. Check the profile drive. Retrying in 5 seconds. {error}"
        );
        self.retry_save_at = Some(Instant::now() + Duration::from_secs(5));
        self.dirty = true;
    }

    fn retry_save(&mut self, now: Instant) {
        if self.closing || !self.retry_save_at.is_some_and(|deadline| now >= deadline) {
            return;
        }
        // The in-memory status can be newer than SQLite after publication.
        // Commit that state before removing staging links or starting more work.
        match self.save() {
            Ok(()) => self.dispatch(),
            Err(error) => self.defer_save(error),
        }
    }
}

type Command = Box<dyn FnOnce(&mut Inner) + Send>;
type Sender = mpsc::Sender<Command>;

/// The command thread owns all queue state and its database connection.
struct Port {
    tx: Sender,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Port {
    fn drop(&mut self) {
        let _ = self.tx.send(Box::new(|engine| {
            engine.begin_close();
            engine.quit = true;
        }));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone)]
pub struct EngineHandle(Arc<Port>);
pub type Queue = EngineHandle;

pub struct EngineEvent {
    pub segments: std::collections::HashMap<String, Vec<transfer::RangeProgress>>,
    pub jobs: Vec<Job>,
    pub settings: Settings,
    pub error: String,
}

pub type Events = tokio::sync::watch::Receiver<Arc<EngineEvent>>;
type Subscriber = (
    tokio::sync::watch::Sender<Arc<EngineEvent>>,
    Box<dyn Fn() + Send>,
);

/// Compare only values controlled by the desktop settings form. Scheduler
/// clock ticks and other queue edits should never invalidate an open form.
#[derive(Clone, PartialEq, Eq)]
pub struct Preferences {
    pub folder: PathBuf,
    pub active: usize,
    pub connections: usize,
    pub watch_clipboard: bool,
    pub limits: automation::Limits,
    pub desktop: desktop::Desktop,
}
impl From<&Settings> for Preferences {
    fn from(s: &Settings) -> Self {
        Self {
            folder: s.folder.clone(),
            active: s.active,
            connections: s.connections,
            watch_clipboard: s.watch_clipboard,
            limits: s.automation.limits,
            desktop: s.desktop.clone(),
        }
    }
}

/// The desktop polls replies without blocking the event loop on SQLite or file I/O.
pub type Reply = mpsc::Receiver<Result<(), String>>;

fn call<T: Send + 'static>(tx: &Sender, f: impl FnOnce(&mut Inner) -> T + Send + 'static) -> T {
    let (out, input) = mpsc::sync_channel(1);
    tx.send(Box::new(move |inner| {
        let result = f(inner);
        inner.publish();
        let _ = out.send(result);
    }))
    .expect("engine command thread stopped");
    input.recv().expect("engine dropped a reply")
}

impl EngineHandle {
    fn call<T: Send + 'static>(&self, f: impl FnOnce(&mut Inner) -> T + Send + 'static) -> T {
        call(&self.0.tx, f)
    }

    pub fn subscribe(&self, repaint: impl Fn() + Send + 'static) -> Events {
        self.call(move |inner| {
            let (tx, rx) = tokio::sync::watch::channel(inner.event());
            inner.subscribers.push((tx, Box::new(repaint)));
            rx
        })
    }

    /// Wait for the entire foreground queue, including persisted retries.
    /// Report errors only for the requested jobs or a queue-wide save error.
    /// This does not subscribe a desktop or turn on scheduled actions.
    pub fn when_idle(&self, ids: &[String]) -> Reply {
        let (tx, rx) = mpsc::channel();
        let ids = ids.iter().cloned().collect();
        self.call(move |inner| {
            inner.completions.push(Completion { ids, tx });
            // Check in the same command in case work finished before registration.
            inner.notify_idle();
        });
        rx
    }

    pub fn start(&self) {
        self.call(|inner| {
            crate::startup::mark("start");
            inner.idle = false;
            inner.dispatch()
        })
    }

    pub fn active_transfers(&self) -> Vec<(u64, Option<u64>, u64)> {
        self.call(|inner| {
            if inner.sample() {
                inner.progress_changed = true;
            }
            inner
                .state
                .jobs
                .iter()
                .filter(|job| job.status == Status::Downloading)
                .map(|job| (job.received, job.total, job.rate as u64))
                .collect()
        })
    }

    pub fn snapshot(&self) -> (Vec<Job>, Settings, String) {
        self.call(|inner| {
            if inner.sample() {
                inner.progress_changed = true;
            }
            inner.snapshot()
        })
    }
    pub fn video_helper(&self, enabled: Option<bool>) -> io::Result<bool> {
        self.call(move |inner| {
            let old = inner.state.settings.desktop.video_helper;
            if let Some(next) = enabled
                && next != old
            {
                inner.state.settings.desktop.video_helper = next;
                if let Err(error) = inner.save() {
                    inner.state.settings.desktop.video_helper = old;
                    return Err(error);
                }
            }
            Ok(inner.state.settings.desktop.video_helper)
        })
    }

    pub fn automation(&self, config: automation::Automation) -> io::Result<()> {
        self.call(move |inner| inner.automation(config, false))
    }

    pub fn request_automation(
        &self,
        original: automation::Automation,
        updated: automation::Automation,
    ) -> Reply {
        self.post(move |inner| {
            if !inner.state.settings.automation.same_rules(&original) {
                return Err(
                    "Rules changed while you were editing. Reopen the editor before saving.".into(),
                );
            }
            inner.automation(updated, true).map_err(|e| e.to_string())
        })
    }
    /// Edit a single rule without advancing unrelated interval or catch-up anchors.
    pub fn schedule(
        &self,
        name: String,
        replacement: Option<automation::Schedule>,
    ) -> io::Result<()> {
        self.call(move |inner| {
            let previous = inner.state.settings.automation.schedules.clone();
            let config = &mut inner.state.settings.automation;
            if let Some(rule) = replacement {
                if config.schedules.contains_key(&name) {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "Schedule already exists.",
                    ));
                }
                let mut draft = automation::Automation {
                    queues: config.queues.clone(),
                    ..Default::default()
                };
                draft.schedules.insert(name, rule);
                draft
                    .initialize(automation::now())
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
                config.schedules.extend(draft.schedules);
            } else if config.schedules.remove(&name).is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Schedule not found.",
                ));
            }
            if let Err(e) = inner.save() {
                inner.state.settings.automation.schedules = previous;
                return Err(e);
            }
            inner.check_watch();
            inner.dirty = true;
            Ok(())
        })
    }

    pub fn speed(&self, job: Option<String>, kib: u64) -> io::Result<()> {
        self.call(move |inner| inner.speed(job, kib))
    }

    pub fn request_speed(&self, id: String, kib: u64) -> Reply {
        self.post(move |inner| inner.speed(Some(id), kib).map_err(|e| e.to_string()))
    }

    pub fn request_http_settings(
        &self,
        id: String,
        priority: u8,
        connections: Option<usize>,
        mut network: Network,
    ) -> Reply {
        self.post(move |inner| {
            let job = inner
                .state
                .jobs
                .iter_mut()
                .find(|j| j.id == id)
                .ok_or("Download no longer exists.")?;
            if inner.closing || !can_edit_http(job) {
                return Err("Pause a direct HTTP download before editing its connections.".into());
            }
            if priority > 10 || connections.is_some_and(|n| !(1..=32).contains(&n)) {
                return Err("Choose priority 0–10 and 1–32 connections or the default.".into());
            }
            // A live speed edit made while the dialog was open has its own command.
            network.limit = job.options.network.limit;
            drift_http::validate(&network).map_err(|e| e.to_string())?;
            let mut updated = job.clone();
            updated.options.connections = connections;
            updated.options.priority = priority;
            updated.options.network = network;
            let url = validate_url(&job.url).map_err(|e| e.to_string())?;
            validate_access(&url, &updated.options).map_err(|e| e.to_string())?;
            inner.database.update(&updated).map_err(|e| e.to_string())?;
            *job = updated;
            inner.dirty = true;
            Ok(())
        })
    }

    pub fn request_refresh(&self, id: String, address: String) -> Reply {
        let (send, reply) = mpsc::channel();
        let queue = self.clone();
        // Keyring access and HTTP probing must not block the command thread.
        let _ = thread::Builder::new()
            .name("drift-refresh".into())
            .spawn(move || {
                let result = (|| -> Result<(), String> {
                    let original = queue
                        .call(move |inner| inner.state.jobs.iter().find(|j| j.id == id).cloned())
                        .ok_or("Download no longer exists.")?;
                    let proof = transfer::Refresh::probe(&original, address.trim())
                        .map_err(|e| e.to_string())?;
                    queue.call(move |inner| {
                        let job = inner
                            .state
                            .jobs
                            .iter_mut()
                            .find(|j| j.id == original.id)
                            .ok_or("Download no longer exists.")?;
                        if inner.closing
                            || job.status != original.status
                            || job.url != original.url
                            || job.received != original.received
                            || job.storage_paused
                        {
                            return Err(
                                "The download changed while checking the link. Try again.".into()
                            );
                        }
                        proof
                            .apply(job, &inner.database)
                            .map_err(|e| e.to_string())?;
                        inner.dirty = true;
                        Ok(())
                    })
                })();
                drop(queue);
                let _ = send.send(result);
            });
        reply
    }

    pub fn request_move(&self, id: String, queue: String) -> Reply {
        self.post(move |inner| {
            if queue != "Main" && !inner.state.settings.automation.queues.contains_key(&queue) {
                return Err("That queue no longer exists.".into());
            }
            let job = inner
                .state
                .jobs
                .iter_mut()
                .find(|j| j.id == id)
                .ok_or("Download no longer exists.")?;
            if job.status.busy() || job.awaiting_browser() || job.storage_paused {
                return Err("Pause the transfer before changing its queue.".into());
            }
            let mut updated = job.clone();
            updated.options.queue = Some(queue);
            updated.options.explicit_folder = true;
            inner.database.update(&updated).map_err(|e| e.to_string())?;
            *job = updated;
            inner.dirty = true;
            Ok(())
        })
    }

    /// Bind an in-memory listener to the exact recurring start the user reviewed.
    /// Replacement, edits, removal or a backed-up receiver close the channel.
    pub fn watch_starts(
        &self,
        name: String,
        rule: automation::Schedule,
    ) -> Option<mpsc::Receiver<Vec<String>>> {
        self.call(move |inner| {
            if !rule.recurring_start()
                || inner.state.settings.automation.schedules.get(&name) != Some(&rule)
            {
                return None;
            }
            let (tx, rx) = mpsc::sync_channel(8);
            inner.start_watch = Some(StartWatch { name, rule, tx });
            Some(rx)
        })
    }
    pub fn tick(&self) -> io::Result<bool> {
        self.call(Inner::tick)
    }
    pub fn configure(
        &self,
        folder: &Path,
        active: usize,
        connections: usize,
        watch: bool,
    ) -> io::Result<()> {
        let folder = folder.to_owned();
        self.call(move |inner| inner.configure(&folder, active, connections, watch, None))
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
        options: JobOptions,
    ) -> Result<Vec<String>, Error> {
        let (text, folder) = (text.to_owned(), folder.to_owned());
        self.call(move |inner| inner.enqueue(&text, &folder, later, options))
    }
    pub fn reserve_browser_download(&self, url: Url) -> Result<String, Error> {
        self.reserve_browser_item(url, None)
    }
    pub fn reserve_browser_item(
        &self,
        url: Url,
        mime_type: Option<String>,
    ) -> Result<String, Error> {
        self.call(move |inner| inner.reserve_browser_download(url, mime_type))
    }
    pub fn finish_browser_download(&self, id: String, start: bool) -> io::Result<bool> {
        self.call(move |inner| inner.finish_browser_download(id, start))
    }
    pub fn add_browser_video(&self, url: Url) -> Result<(), Error> {
        self.call(move |inner| inner.add_browser_video(url))
    }
    pub fn action(&self, ids: &[String], action: Action) -> io::Result<()> {
        let ids = ids.to_vec();
        self.call(move |inner| inner.action(&ids, action))
    }
    pub fn begin_close(&self) {
        self.call(Inner::begin_close)
    }
    pub fn finish_close(&self) -> io::Result<bool> {
        self.call(Inner::finish_close)
    }

    fn post(&self, f: impl FnOnce(&mut Inner) -> Result<(), String> + Send + 'static) -> Reply {
        let (tx, rx) = mpsc::channel();
        let _ = self.0.tx.send(Box::new(move |inner| {
            let result = f(inner);
            inner.publish();
            let _ = tx.send(result);
        }));
        rx
    }
    pub fn request_add(
        &self,
        text: String,
        folder: PathBuf,
        later: bool,
        options: JobOptions,
    ) -> Reply {
        self.post(move |inner| {
            inner
                .enqueue(&text, &folder, later, options)
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }
    pub fn request_rename(&self, id: String, name: String) -> Reply {
        self.post(move |inner| {
            if name.is_empty() || safe_name(&name) != name {
                return Err("Choose a valid filename without path separators.".into());
            }
            let job = inner
                .state
                .jobs
                .iter_mut()
                .find(|j| j.id == id)
                .ok_or("Download no longer exists.")?;
            if !matches!(
                job.status,
                Status::Paused | Status::Failed | Status::Cancelled
            ) || job.awaiting_browser()
            {
                return Err(
                    "Pause the download first. Completed files can be renamed in their folder."
                        .into(),
                );
            }
            let mut updated = job.clone();
            updated.name = name.clone();
            updated.options.name = Some(name);
            // An earlier overwrite decision never applies to a renamed destination.
            if updated.options.collision == Collision::Replace {
                updated.options.collision = Collision::Number;
            }
            inner.database.update(&updated).map_err(|e| e.to_string())?;
            *job = updated;
            inner.dirty = true;
            Ok(())
        })
    }
    pub fn change_queue(&self, name: Option<String>, start: bool) -> io::Result<Vec<String>> {
        self.call(move |inner| inner.change_queue(name.as_deref(), start))
    }

    pub fn request_queue(&self, name: Option<String>, start: bool) -> Reply {
        self.post(move |inner| {
            inner
                .change_queue(name.as_deref(), start)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
    }

    pub fn request_action(&self, ids: Vec<String>, action: Action) -> Reply {
        self.post(move |inner| inner.action(&ids, action).map_err(|e| e.to_string()))
    }
    /// Update only this filter so an unrelated settings change is preserved.
    pub fn ignore_clipboard_site(&self, host: String) -> Reply {
        self.post(move |inner| {
            if host.is_empty() || host.contains(',') || host.chars().any(char::is_whitespace) {
                return Err("Choose a single site name.".into());
            }
            let mut rules = inner.state.settings.desktop.clipboard.clone();
            if !rules.excluded_sites.is_empty() {
                rules.excluded_sites.push_str(", ");
            }
            rules.excluded_sites.push_str(&host);
            rules.validate()?;
            let previous = std::mem::replace(&mut inner.state.settings.desktop.clipboard, rules);
            if let Err(error) = inner.save() {
                inner.state.settings.desktop.clipboard = previous;
                return Err(error.to_string());
            }
            inner.dirty = true;
            Ok(())
        })
    }
    /// Apply local edits on the command thread so concurrent changes cannot
    /// slip between reading the profile and saving a partial update. Return
    /// the committed preferences without copying the job history.
    pub fn preferences(
        &self,
        edit: impl FnOnce(&mut Settings) -> io::Result<bool> + Send + 'static,
    ) -> io::Result<Settings> {
        self.call(move |inner| {
            let mut draft = inner.state.settings.clone();
            if edit(&mut draft)? {
                inner.configure(
                    &draft.folder,
                    draft.active,
                    draft.connections,
                    draft.watch_clipboard,
                    Some((draft.automation.limits, draft.desktop)),
                )?;
            }
            Ok(inner.state.settings.clone())
        })
    }

    pub fn save_draft(&self, original: Preferences, edited: Preferences) -> Reply {
        self.post(move |inner| {
            if Preferences::from(&inner.state.settings) != original {
                return Err("Settings changed elsewhere. Reopen Settings before saving.".into());
            }
            inner
                .configure(
                    &edited.folder,
                    edited.active,
                    edited.connections,
                    edited.watch_clipboard,
                    Some((edited.limits, edited.desktop)),
                )
                .map_err(|e| e.to_string())
        })
    }
    pub fn request_settings(
        &self,
        folder: PathBuf,
        active: usize,
        connections: usize,
        watch: bool,
        limits: automation::Limits,
        desktop: desktop::Desktop,
    ) -> Reply {
        self.post(move |inner| {
            inner
                .configure(&folder, active, connections, watch, Some((limits, desktop)))
                .map_err(|e| e.to_string())
        })
    }
    pub fn open(directory: &Path) -> io::Result<Self> {
        let queue = Self::open_idle(directory)?;
        queue.start();
        Ok(queue)
    }

    pub fn open_idle(directory: &Path) -> io::Result<Self> {
        portable::check(directory)?;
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
            io::Error::new(
                io::Error::from(error).kind(),
                "Could not lock the download queue.",
            )
        })?;

        crate::startup::mark("lock");
        let (mut database, mut state) = drift_store::Database::open(directory)?;
        crate::startup::mark("load");
        let mut changed = portable::relocate(&mut state)?;
        let mut cleanup = Vec::new();
        for job in &mut state.jobs {
            if !matches!(
                job.status,
                Status::Skipped | Status::Completed | Status::Cancelled
            ) {
                if let Some(path) = transfer::recover_published(&job.stage(), &job.folder) {
                    job.status = Status::Completed;
                    job.completed_at = Some(automation::now());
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
                    job.options.mirror_order.clear();
                    job.retry = None;
                    job.received = 0;
                    job.error.clear();
                    changed = true;
                } else if matches!(job.status, Status::Downloading | Status::Pausing) {
                    job.status = Status::Paused;
                    changed = true;
                }
            }
            if matches!(
                job.status,
                Status::Skipped | Status::Completed | Status::Cancelled
            ) {
                changed |= job.retry.take().is_some();
                cleanup.push(job.stage());
            }
        }
        crate::startup::mark("reconcile");
        if changed {
            database.save(&state)?;
        }
        crate::startup::mark("save");
        for stage in cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        let (tx, rx) = mpsc::channel();
        let mut inner = Inner {
            start_watch: None,
            global_kib: Arc::new(AtomicU64::new(state.settings.automation.limits.global_kib)),
            database,
            lock,
            state,
            tx: tx.clone(),
            workers: Vec::new(),
            save_error: String::new(),
            retry_save_at: None,
            deferred_cleanup: Default::default(),
            closing: false,
            idle: true,
            next_retry_ms: None,
            last_queue: String::new(),
            ages: Default::default(),
            quit: false,
            subscribers: Vec::new(),
            completions: Vec::new(),
            dirty: false,
            progress_changed: false,
        };
        let worker = thread::Builder::new()
            .name("drift-engine".into())
            .spawn(move || inner.serve(rx))?;
        Ok(Self(Arc::new(Port {
            tx,
            worker: Some(worker),
        })))
    }
}

impl Inner {
    fn serve(&mut self, rx: mpsc::Receiver<Command>) {
        let mut next = Instant::now();
        let mut schedule = next;
        let mut space_check = next + Duration::from_secs(30);
        loop {
            let now = Instant::now();
            if now >= next {
                next = now + Duration::from_millis(100);
                self.retry_save(now);
                if self.sample() || self.progress_changed {
                    self.progress_changed = false;
                    self.dirty = true;
                }
                if self
                    .next_retry_ms
                    .is_some_and(|due| automation::now().as_millisecond() >= due)
                {
                    self.dispatch();
                }
                if now >= space_check && !self.idle {
                    space_check = now + Duration::from_secs(30);
                    self.retry_storage(|path| {
                        fs2::available_space(path).is_ok_and(|n| n >= 16 * 1024 * 1024)
                    });
                }
                if now >= schedule && !self.subscribers.is_empty() {
                    schedule = now + Duration::from_secs(1);
                    if let Err(e) = self.expire_browser(automation::now().as_second()) {
                        self.save_error = e.to_string();
                        self.dirty = true;
                    }
                    if let Err(e) = self.tick() {
                        self.save_error = e.to_string();
                        self.dirty = true;
                    }
                }
                self.publish();
            }
            if self.quit && self.workers.is_empty() {
                break;
            }
            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(f) => f(self),
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn event(&self) -> Arc<EngineEvent> {
        let (jobs, settings, error) = self.snapshot();
        Arc::new(EngineEvent {
            segments: self
                .workers
                .iter()
                .filter_map(|worker| {
                    let ranges = worker.ranges.lock().ok()?;
                    (!ranges.is_empty()).then(|| (worker.id.clone(), ranges.clone()))
                })
                .collect(),
            jobs,
            settings,
            error,
        })
    }
    fn notify_idle(&mut self) {
        if self.completions.is_empty()
            || (self.save_error.is_empty()
                && (!self.workers.is_empty()
                    || self.state.jobs.iter().any(|job| job.status.busy())))
        {
            return;
        }
        for request in self.completions.drain(..) {
            let result = if !self.save_error.is_empty() {
                Err(self.save_error.clone())
            } else if let Some(job) = self.state.jobs.iter().find(|job| {
                (job.storage_paused || matches!(job.status, Status::Failed | Status::NeedsRepair))
                    && request.ids.contains(&job.id)
            }) {
                Err(job.error.clone())
            } else {
                Ok(())
            };
            let _ = request.tx.send(result);
        }
    }

    fn publish(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        self.notify_idle();
        self.subscribers.retain(|(tx, _)| !tx.is_closed());
        if !self.subscribers.is_empty() {
            let event = self.event();
            for (tx, wake) in &self.subscribers {
                tx.send_replace(event.clone());
                wake();
            }
        }
    }

    fn sample(&mut self) -> bool {
        let mut changed = false;
        for w in &mut self.workers {
            let bytes = w.pending.swap(0, Relaxed);
            let elapsed = w.sample.elapsed();
            if bytes == 0 && elapsed < Duration::from_millis(300) {
                continue;
            }
            let Some(job) = self.state.jobs.iter_mut().find(|j| j.id == w.id) else {
                continue;
            };
            if bytes > 0 {
                w.bytes += bytes;
                job.received += bytes;
                changed = true;
            }
            if elapsed >= Duration::from_millis(300) && w.bytes > 0 {
                let rate = w.bytes as f64 / elapsed.as_secs_f64();
                job.rate = if job.rate == 0.0 {
                    rate
                } else {
                    job.rate * 0.4 + rate * 0.6
                };
                w.sample = Instant::now();
                w.bytes = 0;
                changed = true;
            } else if elapsed > Duration::from_secs(2) && job.rate != 0.0 {
                job.rate = 0.0;
                changed = true;
            }
        }
        changed
    }
    fn snapshot(&self) -> (Vec<Job>, Settings, String) {
        let mut jobs = self.state.jobs.clone();
        for worker in &self.workers {
            if worker.sample.elapsed() > Duration::from_secs(2)
                && let Some(job) = jobs.iter_mut().find(|job| job.id == worker.id)
            {
                job.rate = 0.0;
            }
        }
        (jobs, self.state.settings.clone(), self.save_error.clone())
    }

    fn automation(&mut self, mut config: automation::Automation, preserve: bool) -> io::Result<()> {
        portable::routes(&config)?;
        config
            .initialize_edit(
                automation::now(),
                preserve.then_some(&self.state.settings.automation),
            )
            .map_err(io::Error::other)?;
        if self.state.jobs.iter().any(|j| {
            !config.has_queue(j.queue())
                && !matches!(
                    j.status,
                    Status::Skipped | Status::Completed | Status::Cancelled
                )
        }) {
            return Err(io::Error::other("A queue still has unfinished jobs."));
        }
        if self.state.jobs.iter().any(|job| {
            matches!(
                job.status,
                Status::Downloading | Status::Pausing | Status::Cancelling
            ) && self.state.settings.automation.queue_limit(job.queue())
                != config.queue_limit(job.queue())
        }) {
            return Err(io::Error::other(
                "Pause jobs in the queue before changing its combined speed.",
            ));
        }
        if (config.limits != self.state.settings.automation.limits
            || config.rate_profiles != self.state.settings.automation.rate_profiles)
            && !self.workers.is_empty()
        {
            return Err(io::Error::other(
                "Pause active jobs before changing shared connection or speed limits.",
            ));
        }
        let previous = std::mem::replace(&mut self.state.settings.automation, config);
        if let Err(e) = self.save() {
            self.state.settings.automation = previous;
            return Err(e);
        }
        self.check_watch();
        self.dirty = true;
        self.dispatch();
        Ok(())
    }

    fn check_watch(&mut self) {
        if let Some(watch) = &self.start_watch
            && self.state.settings.automation.schedules.get(&watch.name) != Some(&watch.rule)
        {
            self.start_watch = None;
        }
    }

    fn tick(&mut self) -> io::Result<bool> {
        if self.closing {
            return Ok(false);
        }
        let now = automation::now();
        if !self
            .state
            .settings
            .automation
            .schedules
            .values()
            .any(|s| !s.disabled && s.next.is_some_and(|t| t <= now))
        {
            return Ok(false);
        }
        let mut state = self.state.clone();
        let mut started = Vec::new();
        state
            .settings
            .automation
            .evaluate_with_starts(&mut state.jobs, now, |name, id| {
                if self.start_watch.as_ref().is_some_and(|w| w.name == name) {
                    started.push(id.to_owned());
                }
            })
            .map_err(io::Error::other)?;
        self.database.save(&state)?;
        self.state = state;
        if let Some(watch) = &mut self.start_watch {
            let schedule = &self.state.settings.automation.schedules[&watch.name];
            watch.rule.next = schedule.next;
            if !schedule.recurring_start()
                || (!started.is_empty() && watch.tx.try_send(started).is_err())
            {
                self.start_watch = None;
            }
        }
        for w in &self.workers {
            if self
                .state
                .jobs
                .iter()
                .any(|j| j.id == w.id && j.status == Status::Pausing)
            {
                w.stop.store(true, Relaxed)
            }
        }
        self.dispatch();
        Ok(true)
    }

    fn configure(
        &mut self,
        folder: &Path,
        active: usize,
        connections: usize,
        watch_clipboard: bool,
        preferences: Option<(automation::Limits, desktop::Desktop)>,
    ) -> io::Result<()> {
        if !(1..=MAX_ACTIVE_JOBS).contains(&active) || !(1..=32).contains(&connections) {
            return Err(io::Error::other(
                "Choose 1–50 simultaneous downloads and 1–32 connections.",
            ));
        }
        let mut automation = self.state.settings.automation.clone();
        let mut desktop = self.state.settings.desktop.clone();
        if let Some((limits, prefs)) = preferences {
            if !(100..=200).contains(&prefs.zoom) {
                return Err(io::Error::other("Use a scale of 100–200%."));
            }
            prefs.clipboard.validate().map_err(io::Error::other)?;
            desktop = prefs;
            limits.validate().map_err(io::Error::other)?;
            if (automation::Limits {
                global_kib: limits.global_kib,
                ..automation.limits
            }) != limits
                && !self.workers.is_empty()
            {
                return Err(io::Error::other(
                    "Pause active jobs before changing shared limits.",
                ));
            }
            automation.limits = limits;
        }
        let folder = create_folder(folder)?;
        let previous = self.state.settings.clone();
        self.state.settings = Settings {
            portable_root: previous.portable_root.clone(),
            desktop,
            automation,
            folder,
            active,
            connections,
            watch_clipboard,
        };
        if let Err(error) = self.save() {
            self.state.settings = previous;
            return Err(error);
        }
        self.dispatch();
        Ok(())
    }

    fn enqueue(
        &mut self,
        text: &str,
        folder: &Path,
        later: bool,
        mut options: JobOptions,
    ) -> Result<Vec<String>, Error> {
        if options.description.chars().count() > 256
            || options.description.contains(char::is_control)
        {
            return Err(Error::Message(
                "Use a single-line description up to 256 characters.".into(),
            ));
        }
        if options.keep_tracks && (!options.stream || options.checksum.is_some()) {
            return Err(Error::Message(
                "Separate tracks require a stream without a merged checksum.".into(),
            ));
        }
        drift_http::validate(&options.network)?;
        if options
            .record_seconds
            .is_some_and(|v| !(1..=7200).contains(&v))
        {
            return Err(Error::Message(
                "Choose a live recording duration of 1–7200 seconds.".into(),
            ));
        }
        if options
            .record_kib
            .is_some_and(|v| options.record_seconds.is_none() || !(1..=4_194_304).contains(&v))
        {
            return Err(Error::Message(
                "Use a recording size of 1–4194304 KiB with a live recording duration.".into(),
            ));
        }
        if let Some(checksum) = &options.checksum {
            crate::checksum::validate(checksum)?;
        }
        if options.connections.is_some_and(|n| !(1..=32).contains(&n)) {
            return Err(Error::Message("Choose 1–32 connections.".into()));
        }
        if options.collision == Collision::Replace
            && options
                .name
                .as_ref()
                .is_none_or(|name| name.is_empty() || safe_name(name) != *name)
        {
            return Err(Error::Message(
                "Replace requires an explicit, valid filename for one download.".into(),
            ));
        }
        if let Some(name) = &mut options.name {
            *name = safe_name(name);
        }
        // Only the worker can set the saved order after measuring a job.
        options.mirror_order.clear();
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
            .map(|link| {
                let url = transfer::transfer_url(link)?;
                validate_access(&url, &options)?;
                if matches!(url.scheme(), "http" | "https") {
                    crate::video::normalize(url)
                } else {
                    Ok(url)
                }
            })
            .collect::<Result<_, _>>()?;
        if urls.is_empty() {
            return Err(Error::Message("Enter at least one URL.".into()));
        }
        if urls.len() > 1 && (options.name.is_some() || options.checksum.is_some()) {
            return Err(Error::Message(
                "Use a single URL for a custom filename or checksum.".into(),
            ));
        }
        if options.fastest_mirror
            && (urls.len() != 1
                || options.stream
                || !(1..=7).contains(&options.mirrors.len())
                || !matches!(urls[0].scheme(), "https" | "http")
                || crate::video::youtube_host(&urls[0])
                || options
                    .mirrors
                    .iter()
                    .any(|s| validate_url(s).is_ok_and(|u| crate::video::youtube_host(&u))))
        {
            return Err(Error::Message(
                "Speed comparison requires one direct HTTP(S) file and 1–7 mirrors.".into(),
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
            false,
        )
    }

    fn require_video_helper(&self) -> Result<(), Error> {
        if self.state.settings.desktop.video_helper {
            Ok(())
        } else {
            Err(Error::Message("External video helper is off. Enable it in Settings or run drift video-helper enable. Only save videos you have permission to download under the site's terms.".into()))
        }
    }

    fn add_jobs(
        &mut self,
        urls: Vec<Url>,
        folder: &Path,
        status: Status,
        options: JobOptions,
        browser: bool,
    ) -> Result<Vec<String>, Error> {
        if !options.stream && urls.iter().any(crate::video::youtube_host) {
            self.require_video_helper()?;
        }
        let folder = create_folder(folder)?;
        if self.closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        let config = &self.state.settings.automation;
        if options.priority > 10 || options.queue.as_ref().is_some_and(|q| !config.has_queue(q)) {
            return Err(Error::Message(
                "Unknown queue or priority outside 0–10.".into(),
            ));
        }
        let mut new_jobs = Vec::with_capacity(urls.len());
        let mut folders = std::collections::HashMap::new();
        for url in urls {
            let mut options = options.clone();
            let filename = options
                .name
                .clone()
                .unwrap_or_else(|| transfer::filename(&url, None));
            let (queue, category, target) = config.route(&filename, &options)?;
            let folder = if let Some(target) = target {
                if !folders.contains_key(target) {
                    folders.insert(target.clone(), create_folder(target)?);
                }
                folders[target].clone()
            } else {
                folder.clone()
            };
            options.queue = Some(queue);
            options.category = category.map(|c| c.name.clone());
            new_jobs.push(Job {
                added_at: Some(automation::now()),
                completed_at: None,
                retry: None,
                single_stream: false,
                handoff: browser.then(|| Handoff::Waiting(automation::now().as_second() + 120)),
                storage_paused: false,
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
                error: if browser {
                    "Waiting for the browser to finish the handoff.".into()
                } else {
                    String::new()
                },
                rate: 0.0,
            });
        }
        let first = self.state.jobs.len();
        self.state.jobs.extend(new_jobs);
        if let Err(error) = self.append(first) {
            self.state.jobs.truncate(first);
            return Err(error.into());
        }
        let ids = self.state.jobs[first..]
            .iter()
            .map(|job| job.id.clone())
            .collect();
        self.dispatch();
        Ok(ids)
    }

    fn reserve_browser_download(
        &mut self,
        url: Url,
        mime_type: Option<String>,
    ) -> Result<String, Error> {
        let folder = self.state.settings.folder.clone();
        self.add_jobs(
            vec![url],
            &folder,
            Status::Paused,
            JobOptions {
                mime_type,
                ..Default::default()
            },
            true,
        )
        .map(|mut ids| ids.remove(0))
    }

    fn finish_browser_download(&mut self, id: String, start: bool) -> io::Result<bool> {
        if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Ok(false);
        }
        let Some(job) = self.state.jobs.iter().find(|j| j.id == id) else {
            return Ok(!start);
        };
        // A repeated acknowledgement is harmless, including after a restart.
        // Never resume or remove an unrelated job, or override a user's action.
        if !job.awaiting_browser() || job.status != Status::Paused {
            return Ok(start && job.handoff == Some(Handoff::Accepted));
        }
        if self.closing {
            return Ok(false);
        }
        self.action(
            &[id],
            if start {
                Action::Resume
            } else {
                Action::Remove
            },
        )?;
        Ok(true)
    }

    fn expire_browser(&mut self, now: i64) -> io::Result<()> {
        for job in &mut self.state.jobs {
            if matches!(job.handoff,Some(Handoff::Waiting(until)) if now>=until) {
                let mut review = job.clone();
                review.handoff = Some(Handoff::Review);
                review.error = "Browser confirmation was interrupted. Check the browser copy before resuming or removing this entry.".into();
                self.database.update(&review)?;
                *job = review;
                self.dirty = true;
            }
        }
        Ok(())
    }

    fn add_browser_video(&mut self, url: Url) -> Result<(), Error> {
        let url = crate::video::youtube_url(&url)
            .ok_or_else(|| Error::Message("Expected a single YouTube video URL.".into()))?;
        self.require_video_helper()?;
        crate::video::tool()?;
        let folder = self.state.settings.folder.clone();
        self.add_jobs(
            vec![url],
            &folder,
            Status::Queued,
            JobOptions::default(),
            false,
        )?;
        Ok(())
    }

    // Resolve membership inside the command so a concurrent move cannot
    // apply a group action to a job that has already left this queue.
    fn change_queue(&mut self, name: Option<&str>, start: bool) -> io::Result<Vec<String>> {
        if name.is_some_and(|q| !self.state.settings.automation.has_queue(q)) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "Queue not found."));
        }
        let ids = self
            .state
            .jobs
            .iter()
            .filter(|job| name.is_none_or(|q| q == job.queue()))
            .filter(|job| {
                if start {
                    !job.awaiting_browser()
                        && !job.storage_paused
                        && (job.status == Status::Paused
                            || (job.status == Status::Queued && job.retry.is_some()))
                } else {
                    matches!(job.status, Status::Queued | Status::Downloading) || job.storage_paused
                }
            })
            .map(|job| job.id.clone())
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            self.action(&ids, if start { Action::Resume } else { Action::Pause })?;
        }
        Ok(ids)
    }

    fn action(&mut self, ids: &[String], action: Action) -> io::Result<()> {
        let ids = ids.iter().collect::<std::collections::HashSet<_>>();
        if matches!(action, Action::FinishRecording) {
            // Separate from pause/cancel so the muxer can finish normally.
            let mut signals = Vec::new();
            for id in ids {
                let active = self.state.jobs.iter().any(|job| {
                    &job.id == id
                        && job.status == Status::Downloading
                        && job.options.stream
                        && job.options.record_seconds.is_some()
                });
                let worker = self
                    .workers
                    .iter()
                    .find(|w| &w.id == id && active)
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "Select a running live recording.",
                        )
                    })?;
                signals.push(&worker.finish_recording);
            }
            for signal in signals {
                signal.store(true, Relaxed);
            }
            return Ok(());
        }
        let previous = self.state.jobs.clone();
        let mut interrupted = Vec::new();
        let mut cleanup = Vec::new();
        self.state.jobs.retain_mut(|job| {
            if !ids.contains(&job.id) {
                return true;
            }
            if job.awaiting_browser() {
                match action {
                    Action::Resume => job.handoff = Some(Handoff::Accepted),
                    Action::Cancel => job.handoff = None,
                    _ => (),
                }
            }
            if job.storage_paused && !matches!(action, Action::Remove) {
                job.storage_paused = false;
                job.error.clear();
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
                        Status::Paused | Status::Failed | Status::Cancelled | Status::Unmerged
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
                    job.options.mirror_order.clear();
                    job.retry = None;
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
        if let Err(error) = self.save() {
            self.state.jobs = previous;
            return Err(error);
        }
        for id in &ids {
            self.ages.remove(*id);
        }
        for worker in &self.workers {
            if interrupted.contains(&worker.id) {
                worker.stop.store(true, Relaxed);
            }
        }
        for stage in cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        self.dispatch();
        Ok(())
    }

    fn pause_storage(&mut self) {
        for job in &mut self.state.jobs {
            job.status = match job.status {
                Status::Downloading => Status::Pausing,
                Status::Queued => Status::Paused,
                _ => continue,
            };
            job.storage_paused = true;
            job.error = Error::NoSpace.to_string();
            job.rate = 0.0;
        }
        for worker in &self.workers {
            worker.stop.store(true, Relaxed);
        }
        if let Err(e) = self.save() {
            self.defer_save(e);
        }
        self.dirty = true;
    }

    fn retry_storage(&mut self, available: impl Fn(&Path) -> bool) {
        if self.closing || !self.workers.is_empty() {
            return;
        }
        let mut folders = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for job in self.state.jobs.iter().filter(|j| j.storage_paused) {
            if folders.insert(&job.folder) && !available(&job.folder) {
                return;
            }
            if job.status == Status::Paused {
                ids.push(job.id.clone());
            }
        }
        if !ids.is_empty()
            && let Err(e) = self.action(&ids, Action::Resume)
        {
            self.defer_save(e);
            self.dirty = true;
        }
    }

    fn dispatch(&mut self) {
        self.next_retry_ms = None;
        self.dirty = true;
        if self.idle || self.closing || !self.save_error.is_empty() {
            return;
        }
        let mut slots = self
            .state
            .settings
            .active
            .saturating_sub(self.workers.len());
        let connections = self.state.settings.connections;
        self.global_kib
            .store(self.state.settings.automation.limits.global_kib, Relaxed);
        while slots > 0 {
            let Some(index) = self.candidate() else {
                break;
            };
            crate::startup::mark("candidate");
            let job = &mut self.state.jobs[index];
            job.status = Status::Downloading;
            let mut job = job.clone();
            job.options.network.rate_profiles =
                self.state.settings.automation.rate_profiles.clone();
            job.options.network.limits = self.state.settings.automation.limits;
            if let Err(error) = self.database.update(&job) {
                self.state
                    .jobs
                    .iter_mut()
                    .find(|j| j.id == job.id)
                    .unwrap()
                    .status = Status::Queued;
                self.defer_save(error);
                break;
            }
            crate::startup::mark("dispatch");
            let stop = Arc::new(AtomicBool::new(false));
            let pending = Arc::new(AtomicU64::new(0));
            let job_bps = Arc::new(AtomicU64::new(job.options.network.limit));
            let cap = self.state.settings.automation.queue_limit(job.queue());
            job.options.network.live = Some(LiveRates {
                queue: (cap > 0).then(|| (job.queue().to_owned(), cap)),
                global_kib: self.global_kib.clone(),
                job_bps: job_bps.clone(),
            });
            let ranges = ActiveRanges::default();
            let finish_recording = Arc::new(AtomicBool::new(false));
            self.workers.push(Worker {
                finish_recording: finish_recording.clone(),
                ranges: ranges.clone(),
                job_bps,
                pending: pending.clone(),
                id: job.id.clone(),
                stop: Arc::clone(&stop),
                bytes: 0,
                sample: Instant::now(),
            });
            let tx = self.tx.clone();
            let id = job.id.clone();
            if let Err(error) =
                thread::Builder::new()
                    .name("drift-download".into())
                    .spawn(move || {
                        let backup = (tx.clone(), job.clone(), stop.clone());
                        if std::panic::catch_unwind(move || {
                            Self::run(
                                tx,
                                job,
                                connections,
                                stop,
                                pending,
                                ranges,
                                finish_recording,
                            )
                        })
                        .is_err()
                        {
                            let (tx, job, stop) = backup;
                            let _ = tx.send(Box::new(move |inner| {
                                let stage = job.stage();
                                inner.finish(
                                job,
                                stage,
                                stop,
                                Err(Error::NeedsRepair(
                                    "Transfer worker stopped unexpectedly. Partial files retained."
                                        .into(),
                                )),
                            );
                                inner.publish();
                            }));
                        }
                    })
            {
                self.workers.retain(|worker| worker.id != id);
                if let Some(job) = self.state.jobs.iter_mut().find(|job| job.id == id) {
                    job.status = Status::Failed;
                    job.error = format!("Could not start the transfer. {error}");
                }
                if let Err(error) = self.save() {
                    self.defer_save(error);
                    break;
                }
            }
            slots -= 1;
        }
    }

    fn run(
        tx: Sender,
        job: Job,
        connections: usize,
        stop: Arc<AtomicBool>,
        pending: Arc<AtomicU64>,
        ranges: ActiveRanges,
        finish_recording: Arc<AtomicBool>,
    ) {
        let mut job = job;
        let ranking = if job.options.fastest_mirror
            && job.options.mirror_order.is_empty()
            && job.retry.is_none()
        {
            crate::mirrors::rank(&job, connections, &stop).and_then(|order| {
                job.options.mirror_order.clone_from(&order);
                let id = job.id.clone();
                call(&tx, move |inner| {
                    let current = inner
                        .state
                        .jobs
                        .iter_mut()
                        .find(|j| j.id == id && j.status == Status::Downloading)
                        .ok_or(Error::Paused)?;
                    current.options.mirror_order = order;
                    if let Err(error) = inner.database.update(current) {
                        current.options.mirror_order.clear();
                        return Err(error.into());
                    }
                    Ok(())
                })
            })
        } else {
            Ok(())
        };
        let progress = |name: &str, size, received, single_stream| {
            let name = job.options.name.clone().unwrap_or_else(|| name.to_owned());
            let id = job.id.clone();
            call(&tx, move |inner| {
                if let Some(current) = inner.state.jobs.iter_mut().find(|j| j.id == id) {
                    current.single_stream = single_stream;
                    current.name = name;
                    current.total = size;
                    current.received = received;
                    current.rate = 0.0;
                }
                if let Some(w) = inner.workers.iter_mut().find(|w| w.id == id) {
                    w.pending.store(0, Relaxed);
                    w.sample = Instant::now();
                    w.bytes = 0;
                }
                inner.dirty = true;
            });
        };
        let report = |name: &str, size, received| progress(name, size, received, false);
        let advance = |bytes| {
            pending.fetch_add(bytes, Relaxed);
        };
        let stage = job.stage();
        let transfer_one = |address: &str| -> Result<Capture, Error> {
            let url = transfer::transfer_url(address)?;
            let path = if !matches!(url.scheme(), "http" | "https") {
                drift_ftp::download(
                    &url,
                    &stage,
                    &job.options,
                    &stop,
                    |name, size, received| {
                        progress(name, size, received, job.options.network.ftp_ascii)
                    },
                    advance,
                )?
            } else if job.options.stream {
                match crate::video::stream::capture(
                    url,
                    &stage,
                    &job.options,
                    &stop,
                    &finish_recording,
                    report,
                    advance,
                )? {
                    Capture::File(path) => path,
                    separate => return Ok(separate),
                }
            } else if let Some(url) = crate::video::youtube_url(&url) {
                // Also cover old profiles, mirrors and jobs queued before a
                // change of preference. Do not launch a helper until enabled.
                call(&tx, |inner| inner.require_video_helper())?;
                crate::video::download(&url, &stage, &stop, report, advance)?
            } else {
                let mut network = job.options.network.clone();
                if address != job.url && validate_url(&job.url)?.origin() != url.origin() {
                    network.login = None;
                    network.referer = None;
                    network.user_agent = None;
                    network.accept = None;
                    network.accept_language = None;
                }
                transfer::download_once(
                    address,
                    &stage,
                    job.options.connections.unwrap_or(connections),
                    &stop,
                    |source: &Source, bytes| {
                        progress(&source.name, source.size, bytes, source.single_stream())
                    },
                    &transfer::Observer {
                        bytes: &advance,
                        last_failure: &|url| {
                            let origin = url.origin().ascii_serialization();
                            call(&tx, move |inner| {
                                inner
                                    .database
                                    .split_failure_age(&origin, automation::now().as_millisecond())
                                    .unwrap_or_default()
                            })
                        },
                        split_failed: &|url| {
                            let origin = url.origin().ascii_serialization();
                            // Hints affect speculative connections only. A failed
                            // cache write must never invalidate downloaded bytes.
                            let _ = tx.send(Box::new(move |inner| {
                                let _ = inner.database.note_split_failure(
                                    &origin,
                                    automation::now().as_millisecond(),
                                );
                            }));
                        },
                        segments: &|current| {
                            if let Ok(mut snapshot) = ranges.lock() {
                                *snapshot = current;
                            }
                        },
                    },
                    &network,
                )?
            };
            if let Some(checksum) = &job.options.checksum {
                crate::checksum::verify(&path, checksum, &stop)?;
            }
            Ok(Capture::File(path))
        };
        let result = ranking
            .and_then(|()| {
                job.transfer_address()
                    .ok_or_else(|| Error::Message("The saved retry source is unavailable.".into()))
            })
            .and_then(transfer_one);
        let _ = tx.send(Box::new(move |inner| {
            inner.finish(job, stage, stop, result);
            inner.publish();
        }));
    }

    fn retry_for(job: &Job, error: &Error) -> Option<Retry> {
        let Error::Transient(reason, _) = error else {
            return None;
        };
        if job.options.stream {
            return None;
        }
        let (source, attempt) = job.retry.map_or((0, 0), |r| (r.source, r.attempt));
        let address = job.transfer_address()?;
        let now = automation::now();
        if validate_url(address).is_ok()
            && let Some(wait) = transfer::retry_delay(error, attempt)
        {
            return Some(Retry {
                at: now.checked_add(wait).ok()?,
                source,
                attempt: attempt + 1,
                rate_limited: reason == "HTTP 429",
            });
        }
        (source < job.options.mirrors.len()).then(|| Retry {
            at: now,
            source: source + 1,
            attempt: 0,
            rate_limited: false,
        })
    }

    fn finish(
        &mut self,
        job: Job,
        stage: PathBuf,
        stop: Arc<AtomicBool>,
        result: Result<Capture, Error>,
    ) {
        self.sample();
        let mut clean = false;
        let mut full = false;
        let retry = result
            .as_ref()
            .err()
            .and_then(|error| Self::retry_for(&job, error));
        if let Some(current) = self
            .state
            .jobs
            .iter_mut()
            .find(|current| current.id == job.id)
        {
            if current.status == Status::Cancelling {
                current.status = Status::Cancelled;
                current.options.mirror_order.clear();
                current.retry = None;
                current.received = 0;
                clean = true;
            } else if stop.load(Relaxed) || matches!(result, Err(Error::Paused)) {
                current.status = Status::Paused;
            } else {
                current.retry = retry;
                current.options.keep_tracks = false;
                match result.and_then(|capture| {
                    let Capture::File(file) = capture else {
                        return Ok(Some(capture));
                    };
                    transfer::publish_with(
                        &stage,
                        &file,
                        &job.folder,
                        &current.name,
                        job.options.collision,
                    )
                    .map(|path| path.map(Capture::File))
                }) {
                    Ok(None) => {
                        current.status = Status::Skipped;
                        current.error = "Kept the existing file.".into();
                        clean = true;
                    }
                    Ok(Some(Capture::Separate {
                        video,
                        audio,
                        bytes,
                    })) => {
                        current.status = Status::Unmerged;
                        current.completed_at = Some(automation::now());
                        current.received = bytes;
                        current.total = Some(bytes);
                        current.path = video.to_string_lossy().into_owned();
                        current.name = video
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        current.error = format!(
                            "Audio saved as {}. Install FFmpeg and ffprobe, then resume to merge the saved tracks.",
                            audio.file_name().unwrap_or_default().to_string_lossy()
                        );
                    }
                    Ok(Some(Capture::File(path))) => {
                        current.status = Status::Completed;
                        current.completed_at = Some(automation::now());
                        current.total = Some(current.received);
                        current.name = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        current.path = path.to_string_lossy().into_owned();
                        clean = true;
                    }
                    Err(Error::Transient(..)) if retry.is_some() => {
                        current.status = Status::Queued;
                    }
                    Err(Error::NoSpace) => {
                        current.status = Status::Paused;
                        current.error = Error::NoSpace.to_string();
                        current.storage_paused = true;
                        full = true;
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
        self.workers.retain(|worker| worker.id != job.id);
        if full {
            self.pause_storage();
        } else if let Err(error) = self.save_job(&job.id) {
            if clean {
                self.deferred_cleanup.insert(job.id.clone());
            }
            self.defer_save(error);
        } else if clean {
            let _ = fs::remove_dir_all(stage);
        }
        self.dispatch();
    }

    fn begin_close(&mut self) {
        self.closing = true;
        self.dirty = true;
        for job in &mut self.state.jobs {
            if job.status == Status::Downloading {
                job.status = Status::Pausing;
            }
        }
        for worker in &self.workers {
            worker.stop.store(true, Relaxed);
        }
    }

    fn finish_close(&mut self) -> io::Result<bool> {
        if !self.workers.is_empty() {
            return Ok(false);
        }
        self.save()?;
        for job in &self.state.jobs {
            if matches!(
                job.status,
                Status::Skipped | Status::Completed | Status::Cancelled
            ) {
                let _ = fs::remove_dir_all(job.stage());
            }
        }
        self.lock.unlock()?;
        Ok(true)
    }
}

pub fn can_edit_http(job: &Job) -> bool {
    matches!(
        job.status,
        Status::Paused | Status::Failed | Status::Cancelled
    ) && !job.awaiting_browser()
        && !job.storage_paused
        && !job.options.stream
        && validate_url(&job.url).is_ok_and(|url| !crate::video::youtube_host(&url))
}

fn validate_access(url: &Url, options: &JobOptions) -> Result<(), Error> {
    drift_ftp::validate(url, options)?;
    if (options.network.proxy.is_some() || options.network.pac.is_some())
        && crate::video::youtube_host(url)
    {
        return Err(Error::Message(
            "This external video tool cannot use Drift proxy settings.".into(),
        ));
    }
    if options.network.login.is_some()
        && (url.scheme() != "https"
            || !options.mirrors.is_empty()
            || crate::video::youtube_host(url))
    {
        return Err(Error::Message(
            "A site login requires direct HTTPS links without mirrors or external video tools."
                .into(),
        ));
    }
    Ok(())
}

fn create_folder(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::other("Choose a download folder."));
    }
    let path = path
        .strip_prefix("~")
        .map_or_else(|_| path.to_path_buf(), |suffix| home().join(suffix));
    portable::check(&path)?;
    fs::create_dir_all(&path)?;
    path.canonicalize()
}

#[test]
fn disk_pause_survives_restart_and_preserves_manual_pauses() {
    let dir = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    queue
        .add("https://example.org/a\nhttps://example.org/b", &dir)
        .unwrap();
    queue
        .enqueue("https://example.org/paused", &dir, true, Default::default())
        .unwrap();
    queue.call(|inner| {
        let job = inner.state.jobs[0].clone();
        let error: Error = io::Error::from(io::ErrorKind::StorageFull).into();
        inner.finish(
            job.clone(),
            job.stage(),
            Arc::new(AtomicBool::new(false)),
            Err(error),
        );
    });
    drop(queue);
    let queue = Queue::open_idle(&dir).unwrap();
    queue.call(|inner| inner.retry_storage(|_| false));
    let jobs = queue.snapshot().0;
    assert!(jobs.iter().all(|j| j.status == Status::Paused));
    assert!(jobs[0].storage_paused && jobs[1].storage_paused && !jobs[2].storage_paused);
    queue.call(|inner| inner.retry_storage(|_| true));
    let jobs = queue.snapshot().0;
    assert!(
        jobs[..2]
            .iter()
            .all(|j| j.status == Status::Queued && !j.storage_paused)
    );
    assert_eq!(jobs[2].status, Status::Paused);
    drop(queue);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn browser_acknowledgements_survive_restart_and_do_not_override_user_actions() {
    let dir = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    let folder = dir.clone();
    queue.call(move |inner| inner.state.settings.folder = folder);
    let reserve = |name: &str| {
        queue
            .reserve_browser_download(Url::parse(&format!("https://example.org/{name}")).unwrap())
            .unwrap()
    };
    let first = reserve("start");
    let second = reserve("discard");
    let third = reserve("cancel");
    let unrelated = queue
        .enqueue("https://example.org/other", &dir, true, Default::default())
        .unwrap()
        .remove(0);
    drop(queue);

    let queue = Queue::open_idle(&dir).unwrap();
    queue.call(|inner| inner.expire_browser(i64::MAX)).unwrap();
    assert!(
        queue
            .snapshot()
            .0
            .iter()
            .filter(|j| j.awaiting_browser())
            .all(|j| j.handoff == Some(Handoff::Review)
                && j.status == Status::Paused
                && j.error.contains("interrupted"))
    );
    assert!(
        !queue
            .finish_browser_download(unrelated.clone(), false)
            .unwrap()
    );
    assert!(
        !queue
            .finish_browser_download(unrelated.clone(), true)
            .unwrap()
    );
    queue
        .action(std::slice::from_ref(&third), Action::Cancel)
        .unwrap();
    assert!(!queue.finish_browser_download(third.clone(), true).unwrap());
    assert!(
        queue
            .finish_browser_download(second.clone(), false)
            .unwrap()
    );
    assert!(queue.finish_browser_download(first.clone(), true).unwrap());
    assert_eq!(
        queue
            .snapshot()
            .0
            .iter()
            .filter(|j| j.status == Status::Queued)
            .count(),
        1
    );
    queue
        .action(std::slice::from_ref(&first), Action::Pause)
        .unwrap();
    drop(queue);

    let queue = Queue::open_idle(&dir).unwrap();
    assert!(queue.finish_browser_download(second, false).unwrap());
    assert!(queue.finish_browser_download(first.clone(), true).unwrap());
    assert!(!queue.finish_browser_download(first.clone(), false).unwrap());
    let jobs = queue.snapshot().0;
    assert_eq!(jobs.len(), 3);
    assert!(jobs.iter().any(|j| j.id == first
        && j.status == Status::Paused
        && j.handoff == Some(Handoff::Accepted)));
    assert!(
        jobs.iter()
            .any(|j| j.id == third && j.status == Status::Cancelled)
    );
    assert!(
        jobs.iter()
            .any(|j| j.id == unrelated && j.status == Status::Paused)
    );
    drop(queue);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn settings_limits_commit_atomically_and_keep_existing_queue_rules() {
    let dir = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    let mut rules = automation::Automation::default();
    rules.queues.insert(
        "Demo".into(),
        automation::QueueRule {
            active: 1,
            fifo: true,
            limit_kib: 1024,
            folder: None,
        },
    );
    queue.automation(rules).unwrap();
    let expected = automation::Limits {
        global_connections: 8,
        host_connections: 3,
        global_kib: 2048,
        host_kib: 1000,
    };
    queue
        .request_settings(
            dir.clone(),
            2,
            4,
            false,
            expected,
            desktop::Desktop {
                zoom: 125,
                ..Default::default()
            },
        )
        .recv()
        .unwrap()
        .unwrap();
    let invalid = automation::Limits {
        global_connections: 0,
        ..expected
    };
    assert!(
        queue
            .request_settings(dir.clone(), 1, 3, true, invalid, Default::default())
            .recv()
            .unwrap()
            .is_err()
    );
    drop(queue);
    let queue = Queue::open_idle(&dir).unwrap();
    let settings = queue.snapshot().1;
    assert_eq!(settings.desktop.zoom, 125);
    assert_eq!(settings.automation.queue_limit("Demo"), 1024);
    assert_eq!(settings.automation.limits, expected);
    assert_eq!(
        (
            settings.active,
            settings.connections,
            settings.watch_clipboard
        ),
        (2, 4, false)
    );
    drop(queue);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn rename_persists_and_cannot_transfer_overwrite_consent_or_escape_the_folder() {
    let dir = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    let id = queue
        .enqueue(
            "https://example.org/test",
            &dir,
            true,
            JobOptions {
                collision: Collision::Replace,
                name: Some("test".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .remove(0);
    let rename = |name: &str| {
        queue
            .request_rename(id.clone(), name.to_owned())
            .recv()
            .unwrap()
    };
    for invalid in ["", "..", "../alias", "nested/file", "nested\\file"] {
        assert!(rename(invalid).is_err(), "{invalid}");
    }
    rename("chapter one.pdf").unwrap();
    let busy = queue
        .enqueue("https://example.org/busy", &dir, false, Default::default())
        .unwrap()
        .remove(0);
    assert!(
        queue
            .request_rename(busy, "new".into())
            .recv()
            .unwrap()
            .is_err()
    );
    drop(queue);
    let queue = Queue::open_idle(&dir).unwrap();
    let job = queue.snapshot().0.into_iter().find(|j| j.id == id).unwrap();
    assert_eq!(job.name, "chapter one.pdf");
    assert_eq!(job.options.name.as_deref(), Some("chapter one.pdf"));
    assert_eq!(job.options.collision, Collision::Number);
    drop(queue);
    fs::remove_dir_all(dir).unwrap();
}
