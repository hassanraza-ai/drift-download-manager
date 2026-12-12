mod batch_probe;
mod checksum;
mod ftp;
pub use ftp::browse::list_blocking as list_ftp_directory;
mod portable;
mod schedules;
mod segments;
mod sftp;
pub use sftp::inspect_host as inspect_sftp_host;
mod site_headers;
mod transfer;

use drift_core::{
    Action, CancellationToken, CategoryRule, DownloadQueue, EngineSnapshot, Error, FtpScheme, Job,
    MAIN_QUEUE_ID, MAX_CONNECTIONS_PER_FILE, Settings, SourceInfo, Status, clipboard_default,
    validate_download_url, validate_url,
};
use drift_core::{checksum::Checksum, deep_link::OpenRequest, youtube};
use drift_http::{HttpClient, filename};
use drift_media as video;
use drift_store::{
    Publication, QueueState, QueueStore, SparseFile, home, prepare_publication, recover_published,
};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, watch};

#[derive(Clone)]
pub struct DesktopNotice {
    pub title: &'static str,
    pub message: String,
}
use url::Url;
use uuid::Uuid;

struct Worker {
    id: String,
    queue_id: String,
    stop: CancellationToken,
    save_recording: CancellationToken,
    sample: Instant,
    bytes: u64,
}

struct Inner {
    store: QueueStore,
    lock: Option<File>,
    state: QueueState,
    workers: Vec<Worker>,
    open_requests: VecDeque<OpenRequest>,
    scheduled_runs: Vec<schedules::ScheduledRun>,
    completions: VecDeque<drift_core::schedule::CompletionNotice>,
    save_error: String,
    storage_error: Option<String>,
    updates: watch::Sender<Arc<EngineSnapshot>>,
    desktop_notices: broadcast::Sender<DesktopNotice>,
    progress_pending: bool,
    closing: bool,
    dispatch_enabled: bool,
    priority_overtakes: u8,
}

impl Inner {
    fn save(&mut self) -> io::Result<()> {
        self.store.save(&self.state)?;
        self.save_error.clear();
        self.publish();
        Ok(())
    }

    fn publish(&mut self) {
        self.progress_pending = false;
        self.updates.send_replace(Arc::new(EngineSnapshot {
            queues: self.state.queues.clone(),
            jobs: self.state.jobs.clone(),
            settings: self.state.settings.clone(),
            save_error: self.save_error.clone(),
            storage_error: self.storage_error.clone(),
        }));
    }

    fn pause_for_storage(&mut self) {
        let message = Error::DiskFull.to_string();
        for job in &mut self.state.jobs {
            job.status = match job.status {
                Status::Queued => Status::Paused,
                Status::Downloading | Status::Pausing => Status::Pausing,
                _ => continue,
            };
            job.error.clone_from(&message);
        }
        for worker in &self.workers {
            worker.stop.cancel();
        }
        self.storage_error = Some(message);
    }

    fn flush_progress(&mut self) {
        for worker in &self.workers {
            if worker.sample.elapsed() > Duration::from_secs(2)
                && let Some(job) = self.state.jobs.iter_mut().find(|job| job.id == worker.id)
                && job.rate != 0.0
            {
                job.rate = 0.0;
                self.progress_pending = true;
            }
        }
        if self.progress_pending {
            self.publish();
        }
    }
}

#[derive(Default)]
pub struct AddOptions<'a> {
    pub folder: Option<&'a Path>,
    pub queue: Option<&'a str>,
    pub checksum: Option<Checksum>,
    pub video_height: Option<u16>,
    pub later: bool,
    pub mirrors: &'a [String],
}

#[derive(Clone)]
pub struct EngineHandle(Arc<Mutex<Inner>>, Arc<HttpRuntime>);

struct HttpRuntime {
    client: HttpClient,
    site_headers: Mutex<site_headers::SiteHeaders>,
    state_directory: PathBuf,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for HttpRuntime {
    fn drop(&mut self) {
        // A transfer task can own the last handle. Tokio must never block
        // inside that task while shutting down its own runtime.
        self.runtime.take().unwrap().shutdown_background();
    }
}

impl EngineHandle {
    pub fn configure_site_headers(
        &self,
        address: &str,
        headers: Option<&str>,
    ) -> drift_core::Result<()> {
        let mut profiles = self.1.site_headers.lock().unwrap();
        if self.0.lock().unwrap().closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        match headers {
            Some(headers) => profiles.save(&self.1.client, address, headers),
            None => profiles.remove(&self.1.client, address),
        }
    }

    pub fn browse_resources(
        &self,
        address: String,
        mut updates: tokio::sync::oneshot::Sender<Result<Vec<drift_core::WebDavResource>, String>>,
    ) {
        let runtime = self.1.clone();
        let proxy = self.0.lock().unwrap().state.settings.proxy.clone();
        self.1.runtime.as_ref().unwrap().spawn(async move {
            let stop = CancellationToken::new();
            let listing = async {
                if Url::parse(address.trim()).is_ok_and(|url| FtpScheme::from_url(&url).is_some()) {
                    ftp::browse::list(&runtime.client, &address, &proxy, &stop).await
                } else {
                    drift_http::webdav::list(&runtime.client, &address, &stop).await
                }
            };
            tokio::select! {
                _ = updates.closed() => {},
                result = listing => {
                    let _ = updates.send(result.map_err(|error| error.to_string()));
                },
            }
        });
    }

    pub fn open(directory: &Path) -> io::Result<Self> {
        Self::open_with_dispatch(directory, true, false)
    }

    pub fn open_idle(directory: &Path) -> io::Result<Self> {
        Self::open_with_dispatch(directory, false, false)
    }

    pub fn open_portable(directory: &Path, dispatch_enabled: bool) -> io::Result<Self> {
        Self::open_with_dispatch(directory, dispatch_enabled, true)
    }

    fn open_with_dispatch(
        directory: &Path,
        dispatch_enabled: bool,
        portable: bool,
    ) -> io::Result<Self> {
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

        let defaults = Settings {
            folder: if portable {
                directory.canonicalize()?.join("Downloads")
            } else {
                home().join("Downloads")
            },
            active: 2,
            connections: 4,
            connection_limits: Default::default(),
            proxy: Default::default(),
            bandwidth_limit: None,
            bandwidth_profiles: Vec::new(),
            collision_policy: Default::default(),
            categories: Vec::new(),
            schedules: Vec::new(),
            watch_clipboard: !portable && clipboard_default(),
            clipboard_rules: Default::default(),
            desktop_notifications: false,
            appearance: Default::default(),
            table_layouts: Default::default(),
        };
        let (mut store, mut state) = QueueStore::open(directory, defaults)?;
        if portable {
            portable::relocate(directory, &mut store, &mut state)?;
        }

        let mut changed = false;
        let mut cleanup = Vec::new();
        for job in &mut state.jobs {
            if job.browser_reserved && job.status == Status::Paused && job.error.is_empty() {
                job.error =
                    "Browser handoff was interrupted. Check the browser download before resuming."
                        .into();
                changed = true;
            }
            if !matches!(
                job.status,
                Status::Completed | Status::Cancelled | Status::Skipped
            ) {
                if let Some(path) = recover_published(&job.stage(), &job.folder) {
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
                    job.checksum_actual = job
                        .checksum_expected
                        .as_deref()
                        .and_then(|value| value.parse::<Checksum>().ok())
                        .map(|checksum| checksum.expected().to_owned());
                    changed = true;
                } else if job.status == Status::Cancelling {
                    job.status = Status::Cancelled;
                    job.received = 0;
                    job.error.clear();
                    changed = true;
                } else if matches!(job.status, Status::Downloading | Status::Pausing) {
                    job.status = Status::Paused;
                    if validate_url(&job.url).is_ok_and(|url| video::hls::is_playlist(&url)) {
                        job.received =
                            video::hls::checkpointed_bytes(&job.stage()).unwrap_or_default();
                    } else if validate_url(&job.url).is_ok_and(|url| video::dash::is_manifest(&url))
                    {
                        job.received = video::dash::checkpointed_bytes(&job.stage());
                    } else {
                        match SparseFile::checkpointed_progress(&job.stage()) {
                            Ok((received, total)) => {
                                job.received = received;
                                job.total = Some(total);
                            }
                            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                            Err(_) => {
                                job.received = 0;
                                job.error = "Could not read the download checkpoint. Resume to download the unverified bytes again.".into();
                            }
                        }
                    }
                    changed = true;
                }
            }
            if matches!(
                job.status,
                Status::Completed | Status::Cancelled | Status::Skipped
            ) {
                cleanup.push(job.stage());
            }
        }
        if changed {
            store.save(&state)?;
        }
        for stage in cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        let client = HttpClient::new(
            state.settings.connection_limits,
            &state.settings.proxy,
            state
                .settings
                .bandwidth_at(drift_core::schedule::unix_seconds()),
        )
        .map_err(io::Error::other)?;
        let site_headers = site_headers::SiteHeaders::open(directory)?;
        site_headers.apply(&client);
        let http = Arc::new(HttpRuntime {
            state_directory: directory.to_path_buf(),
            client,
            site_headers: Mutex::new(site_headers),
            runtime: Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(
                        std::thread::available_parallelism().map_or(1, |cores| cores.get().min(8)),
                    )
                    .max_blocking_threads(8)
                    .enable_all()
                    .build()?,
            ),
        });
        let (updates, _) = watch::channel(Arc::new(EngineSnapshot {
            queues: state.queues.clone(),
            jobs: state.jobs.clone(),
            settings: state.settings.clone(),
            save_error: String::new(),
            storage_error: None,
        }));
        let queue = Self(
            Arc::new(Mutex::new(Inner {
                store,
                lock: Some(lock),
                state,
                workers: Vec::new(),
                open_requests: VecDeque::new(),
                scheduled_runs: Vec::new(),
                completions: VecDeque::new(),
                save_error: String::new(),
                storage_error: None,
                updates,
                desktop_notices: broadcast::channel(32).0,
                progress_pending: false,
                closing: false,
                dispatch_enabled,
                priority_overtakes: 0,
            })),
            http,
        );
        if dispatch_enabled {
            queue.run_schedules(drift_core::schedule::unix_seconds());
            queue.start_progress_updates();
            queue.start_scheduler();
            queue.dispatch();
        }
        Ok(queue)
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<EngineSnapshot>> {
        self.0.lock().unwrap().updates.subscribe()
    }

    pub fn subscribe_desktop_notices(&self) -> broadcast::Receiver<DesktopNotice> {
        self.0.lock().unwrap().desktop_notices.subscribe()
    }

    pub fn on_update(&self, notify: impl Fn() + Send + 'static) {
        let mut updates = self.subscribe();
        self.1.runtime.as_ref().unwrap().spawn(async move {
            while updates.changed().await.is_ok() {
                notify();
            }
        });
    }

    pub fn request_open(&self, request: OpenRequest) -> Result<(), Error> {
        let request = request.validate()?;
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        if !inner.open_requests.contains(&request) {
            if request == OpenRequest::Activate {
                inner.open_requests.push_front(request);
            } else {
                if inner.open_requests.len() >= 8 {
                    return Err(Error::Message(
                        "Review the pending links in Drift first.".into(),
                    ));
                }
                inner.open_requests.push_back(request);
            }
        }
        inner.updates.send_modify(|_| {});
        Ok(())
    }

    pub fn take_open_request(&self, can_open_dialog: bool) -> Option<OpenRequest> {
        let mut inner = self.0.lock().unwrap();
        if can_open_dialog || inner.open_requests.front() == Some(&OpenRequest::Activate) {
            inner.open_requests.pop_front()
        } else {
            None
        }
    }

    pub fn snapshot(&self) -> (Vec<Job>, Settings, String) {
        let inner = self.0.lock().unwrap();
        (
            inner.state.jobs.clone(),
            inner.state.settings.clone(),
            inner.save_error.clone(),
        )
    }

    pub fn verify_completed(
        &self,
        id: &str,
        expected: &Checksum,
        stop: &CancellationToken,
    ) -> Result<String, Error> {
        let path = {
            let inner = self.0.lock().unwrap();
            inner
                .state
                .jobs
                .iter()
                .find(|job| job.id == id && job.status == Status::Completed && !job.path.is_empty())
                .map(|job| PathBuf::from(&job.path))
                .ok_or_else(|| Error::Message("Choose a completed download to verify.".into()))?
        };
        checksum::verify(&path, expected, stop)
    }

    fn start_progress_updates(&self) {
        let inner = Arc::downgrade(&self.0);
        self.1.runtime.as_ref().unwrap().spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(100));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let Some(inner) = inner.upgrade() else { break };
                inner.lock().unwrap().flush_progress();
            }
        });
    }

    pub fn configure(&self, mut settings: Settings) -> io::Result<()> {
        if !(1..=5).contains(&settings.active)
            || !(1..=MAX_CONNECTIONS_PER_FILE).contains(&settings.connections)
        {
            return Err(io::Error::other(format!(
                "Choose 1–5 simultaneous downloads and 1–{MAX_CONNECTIONS_PER_FILE} connections per file."
            )));
        }
        if !settings.connection_limits.is_valid() {
            return Err(io::Error::other(
                "Choose valid global and per-host connection limits.",
            ));
        }
        settings.proxy.validate().map_err(io::Error::other)?;
        settings
            .clipboard_rules
            .validate()
            .map_err(io::Error::other)?;
        if settings.bandwidth_profiles.len() > drift_core::bandwidth::MAX_PROFILES {
            return Err(io::Error::other("Use at most twenty bandwidth profiles."));
        }
        for profile in &settings.bandwidth_profiles {
            profile.validate().map_err(io::Error::other)?;
        }
        settings.folder = create_folder(&settings.folder)?;
        let limits = settings.connection_limits;
        let bandwidth_limit = settings.bandwidth_at(drift_core::schedule::unix_seconds());
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        let replacement = (settings.proxy != inner.state.settings.proxy)
            .then(|| HttpClient::build_client(&settings.proxy))
            .transpose()
            .map_err(io::Error::other)?;
        settings
            .categories
            .clone_from(&inner.state.settings.categories);
        settings
            .schedules
            .clone_from(&inner.state.settings.schedules);
        settings
            .table_layouts
            .clone_from(&inner.state.settings.table_layouts);
        let previous = std::mem::replace(&mut inner.state.settings, settings);
        if let Err(error) = inner.save() {
            inner.state.settings = previous;
            return Err(error);
        }
        self.1.client.set_connection_limits(limits);
        self.1.client.set_bandwidth_limit(bandwidth_limit);
        if let Some(client) = replacement {
            self.1.client.replace_client(client);
        }
        drop(inner);
        self.dispatch();
        Ok(())
    }

    pub fn save_table_layout(
        &self,
        view: String,
        layout: drift_core::table::Layout,
    ) -> io::Result<()> {
        if view.is_empty()
            || view.len() > 96
            || view.chars().any(char::is_control)
            || !layout.valid()
        {
            return Err(io::Error::other("The download table layout is invalid."));
        }
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        let layouts = &mut inner.state.settings.table_layouts;
        let previous = if layout == drift_core::table::Layout::default() {
            layouts.remove(&view)
        } else {
            layouts.insert(view.clone(), layout)
        };
        if let Err(error) = inner.save() {
            if let Some(previous) = previous {
                inner.state.settings.table_layouts.insert(view, previous);
            } else {
                inner.state.settings.table_layouts.remove(&view);
            }
            return Err(error);
        }
        Ok(())
    }

    pub fn add(&self, text: &str, folder: &Path) -> Result<(), Error> {
        self.add_with_checksum(text, folder, None)
    }

    pub fn add_with_checksum(
        &self,
        text: &str,
        folder: &Path,
        checksum: Option<Checksum>,
    ) -> Result<(), Error> {
        self.enqueue(
            text,
            AddOptions {
                folder: Some(folder),
                checksum,
                ..AddOptions::default()
            },
        )?;
        Ok(())
    }

    pub fn enqueue(&self, text: &str, options: AddOptions<'_>) -> Result<Vec<String>, Error> {
        self.enqueue_urls(text, options, false)
    }

    fn enqueue_urls(
        &self,
        text: &str,
        options: AddOptions<'_>,
        browser_reserved: bool,
    ) -> Result<Vec<String>, Error> {
        let AddOptions {
            folder,
            queue,
            checksum,
            video_height,
            later,
            mirrors,
        } = options;
        let urls: Vec<_> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|link| validate_download_url(link).and_then(youtube::normalize))
            .collect::<Result<_, _>>()?;
        if urls.is_empty() {
            return Err(Error::Message("Enter at least one URL.".into()));
        }
        if checksum.is_some() && urls.len() != 1 {
            return Err(Error::Message("A checksum applies to one download.".into()));
        }
        let video_height = video_height
            .map(drift_core::media::video_height)
            .transpose()?;
        if video_height.is_some() && !urls.iter().any(drift_core::media::is_manifest) {
            return Err(Error::Message(
                "Video resolution applies to HLS or DASH manifests.".into(),
            ));
        }
        let mirrors = validate_mirrors(&urls, checksum.as_ref(), mirrors)?;
        let status = if later {
            Status::Paused
        } else {
            Status::Queued
        };
        let (settings, queues) = {
            let inner = self.0.lock().unwrap();
            (inner.state.settings.clone(), inner.state.queues.clone())
        };
        let requested_queue = queue.map(|name| find_queue(&queues, name)).transpose()?;
        let mut destinations = HashMap::new();
        let mut jobs = Vec::with_capacity(urls.len());
        for url in urls {
            let filename = filename(&url, None);
            let (queue, category, destination) =
                download_destination(&settings, &queues, requested_queue, folder, &filename)?;
            let folder = match destinations.get(destination) {
                Some(folder) => PathBuf::clone(folder),
                None => {
                    let folder = create_folder(destination)?;
                    destinations.insert(destination, folder.clone());
                    folder
                }
            };
            jobs.push(Job {
                id: Uuid::new_v4().simple().to_string(),
                name: if youtube::youtube_host(&url) {
                    "YouTube video".into()
                } else {
                    filename
                },
                url: url.to_string(),
                mirrors: mirrors.clone(),
                folder,
                queue_id: queue.id.clone(),
                priority: Default::default(),
                category: category
                    .map_or_else(drift_core::other_category, |rule| rule.name.clone()),
                browser_reserved,
                recording: false,
                status,
                received: 0,
                total: None,
                path: String::new(),
                error: String::new(),
                checksum_expected: checksum.as_ref().map(ToString::to_string),
                checksum_actual: None,
                video_height: video_height.filter(|_| drift_core::media::is_manifest(&url)),
                speed_kib: None,
                rate: 0.0,
            });
        }
        self.add_jobs(jobs)
    }

    fn add_jobs(&self, jobs: Vec<Job>) -> Result<Vec<String>, Error> {
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        let first = inner.state.jobs.len();
        inner.state.jobs.extend(jobs);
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

    pub fn save_queue(
        &self,
        name: &str,
        folder: Option<&Path>,
        active: Option<usize>,
    ) -> io::Result<DownloadQueue> {
        let name = name.trim();
        if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
            return Err(io::Error::other(
                "Use a queue name between 1 and 80 bytes without control characters.",
            ));
        }
        if active.is_some_and(|count| !(1..=5).contains(&count)) {
            return Err(io::Error::other(
                "Choose 1–5 simultaneous downloads per queue.",
            ));
        }
        let folder = folder.map(create_folder).transpose()?;
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        let previous = inner.state.queues.clone();
        let queue = match inner
            .state
            .queues
            .iter_mut()
            .find(|queue| queue.name.eq_ignore_ascii_case(name))
        {
            Some(queue) => {
                queue.folder = folder;
                queue.active = active;
                queue.clone()
            }
            None => {
                let queue = DownloadQueue {
                    id: Uuid::new_v4().simple().to_string(),
                    name: name.to_owned(),
                    folder,
                    active,
                };
                inner.state.queues.push(queue.clone());
                queue
            }
        };
        if let Err(error) = inner.save() {
            inner.state.queues = previous;
            return Err(error);
        }
        drop(inner);
        self.dispatch();
        Ok(queue)
    }

    pub fn save_category(&self, mut rule: CategoryRule) -> io::Result<()> {
        rule.name = rule.name.trim().to_owned();
        if rule.name.is_empty()
            || rule.name.len() > 80
            || rule.name.chars().any(char::is_control)
            || rule.name.eq_ignore_ascii_case("Other")
        {
            return Err(io::Error::other(
                "Choose a category name other than Other, with 1–80 bytes.",
            ));
        }
        for extension in &mut rule.extensions {
            *extension = extension
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase();
        }
        rule.extensions.sort();
        rule.extensions.dedup();
        if rule.extensions.is_empty()
            || rule.extensions.iter().any(|value| {
                value.is_empty()
                    || value.len() > 24
                    || !value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        {
            return Err(io::Error::other(
                "Enter one or more file extensions, such as mp4 or zip.",
            ));
        }
        rule.folder = rule.folder.as_deref().map(create_folder).transpose()?;
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        let queue = inner
            .state
            .queues
            .iter()
            .find(|queue| queue.id == rule.queue_id)
            .or_else(|| {
                inner
                    .state
                    .queues
                    .iter()
                    .find(|queue| queue.name.eq_ignore_ascii_case(&rule.queue_id))
            })
            .ok_or_else(|| io::Error::other("Download queue not found."))?;
        rule.queue_id = queue.id.clone();
        let rules = &mut inner.state.settings.categories;
        let previous = rules.clone();
        match rules
            .iter_mut()
            .find(|existing| existing.name.eq_ignore_ascii_case(&rule.name))
        {
            Some(existing) => *existing = rule,
            None => rules.push(rule),
        }
        if let Err(error) = inner.save() {
            inner.state.settings.categories = previous;
            return Err(error);
        }
        Ok(())
    }

    pub fn reserve_browser_download(&self, url: Url) -> Result<String, Error> {
        self.enqueue_urls(
            url.as_str(),
            AddOptions {
                later: true,
                ..AddOptions::default()
            },
            true,
        )
        .map(|mut ids| ids.remove(0))
    }

    pub fn add_browser_video(&self, url: Url) -> Result<(), Error> {
        let url = youtube::youtube_url(&url)
            .ok_or_else(|| Error::Message("Expected a single YouTube video URL.".into()))?;
        video::tool()?;
        self.enqueue(url.as_str(), AddOptions::default())?;
        Ok(())
    }

    pub fn refresh_address(&self, id: &str, new_address: &str) -> Result<(), Error> {
        let new_url = validate_url(new_address)?;
        let existing = {
            let inner = self.0.lock().unwrap();
            inner
                .state
                .jobs
                .iter()
                .find(|job| job.id == id && job.can_refresh_address())
                .cloned()
                .ok_or_else(|| Error::Message("Select a paused or failed file download.".into()))?
        };
        let mut replacement = existing.clone();
        replacement.url = new_url.to_string();
        if !replacement.can_refresh_address() {
            return Err(Error::Message(
                "Enter a replacement link to the same file.".into(),
            ));
        }
        let runtime =
            self.1.runtime.as_ref().ok_or_else(|| {
                Error::Message("Open Drift to verify a replacement address.".into())
            })?;
        let source = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(20),
                transfer::replacement_source(
                    &self.1.client,
                    new_url.clone(),
                    &CancellationToken::new(),
                ),
            )
            .await
            .map_err(|_| Error::Transient("The replacement address timed out.".into()))?
        })?;
        if existing
            .total
            .is_some_and(|expected| source.size != Some(expected))
        {
            return Err(Error::Message(
                "The replacement file size differs from the saved size.".into(),
            ));
        }
        let mut inner = self.0.lock().unwrap();
        let index = (!inner.closing)
            .then(|| {
                inner.state.jobs.iter().position(|job| {
                    job.id == id
                        && job.url == existing.url
                        && job.status == existing.status
                        && job.can_refresh_address()
                        && !inner.workers.iter().any(|worker| worker.id == id)
                })
            })
            .flatten()
            .ok_or_else(|| {
                Error::Message(
                    "The download changed while checking its replacement address.".into(),
                )
            })?;
        replacement.received = SparseFile::refresh_address(&replacement.stage(), &source)?;
        replacement.total = source.size;
        replacement.status = Status::Paused;
        replacement.error.clear();
        inner.state.jobs[index] = replacement;
        if let Err(error) = inner.save() {
            inner.state.jobs[index] = existing;
            return Err(error.into());
        }
        Ok(())
    }

    pub fn action(&self, ids: &[String], action: Action) -> io::Result<()> {
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        if matches!(action, Action::SaveRecording) {
            let mut saving = false;
            for worker in &inner.workers {
                if ids.contains(&worker.id)
                    && inner.state.jobs.iter().any(|job| {
                        job.id == worker.id && job.status == Status::Downloading && job.recording
                    })
                {
                    worker.save_recording.cancel();
                    saving = true;
                }
            }
            return if saving {
                Ok(())
            } else {
                Err(io::Error::other(
                    "Select an active recording with saved segments.",
                ))
            };
        }
        let previous = inner.state.jobs.clone();
        let mut interrupted = Vec::new();
        let mut resuming = false;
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
                        Status::Paused | Status::Failed | Status::Cancelled | Status::Skipped
                    ) =>
                {
                    job.status = Status::Queued;
                    job.browser_reserved = false;
                    job.error.clear();
                    job.checksum_actual = None;
                    resuming = true;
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
                    job.checksum_actual = None;
                }
                Action::SetPriority(priority) => job.priority = priority,
                Action::Remove if !job.status.busy() => {
                    cleanup.push(job.stage());
                    return false;
                }
                _ => {}
            }
            true
        });
        let storage_error = if resuming {
            inner.storage_error.take()
        } else {
            None
        };
        if let Err(error) = inner.save() {
            inner.state.jobs = previous;
            if resuming {
                inner.storage_error = storage_error;
            }
            return Err(error);
        }
        for worker in &inner.workers {
            if interrupted.contains(&worker.id) {
                worker.stop.cancel();
            }
        }
        for stage in cleanup {
            let _ = fs::remove_dir_all(stage);
        }
        drop(inner);
        self.dispatch();
        Ok(())
    }

    pub fn finish_browser_download(&self, id: &str, start: bool) -> io::Result<bool> {
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        let Some(index) = inner.state.jobs.iter().position(|job| job.id == id) else {
            // A repeated discard succeeds after the original entry is removed.
            return Ok(!start);
        };
        let job = &inner.state.jobs[index];
        if !job.browser_reserved {
            // Finish can be retried after an acknowledgement is lost.
            return Ok(start);
        }
        if job.status != Status::Paused {
            return Ok(false);
        }
        if start {
            let previous = job.clone();
            let job = &mut inner.state.jobs[index];
            job.status = Status::Queued;
            job.browser_reserved = false;
            job.error.clear();
            if let Err(error) = inner.save() {
                inner.state.jobs[index] = previous;
                return Err(error);
            }
            drop(inner);
            self.dispatch();
        } else {
            let previous = inner.state.jobs.remove(index);
            if let Err(error) = inner.save() {
                inner.state.jobs.insert(index, previous);
                return Err(error);
            }
        }
        Ok(true)
    }

    pub fn move_to_queue(&self, ids: &[String], destination: &str) -> Result<(), Error> {
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        let queue_id = find_queue(&inner.state.queues, destination)?.id.clone();
        let ids: std::collections::HashSet<_> = ids.iter().map(String::as_str).collect();
        let selected: Vec<_> = inner
            .state
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| ids.contains(job.id.as_str()))
            .map(|(index, job)| (index, job.queue_id.clone()))
            .collect();
        if selected.is_empty() || selected.len() != ids.len() {
            return Err(Error::Message(
                "One or more downloads could not be found.".into(),
            ));
        }
        if selected.iter().any(|(index, _)| {
            let job = &inner.state.jobs[*index];
            job.browser_reserved
                || matches!(
                    job.status,
                    Status::Downloading | Status::Pausing | Status::Cancelling
                )
        }) {
            return Err(Error::Message(
                "Pause active downloads before moving them to a different queue.".into(),
            ));
        }
        for (index, _) in &selected {
            inner.state.jobs[*index].queue_id.clone_from(&queue_id);
        }
        if let Err(error) = inner.save() {
            for (index, previous) in selected {
                inner.state.jobs[index].queue_id = previous;
            }
            return Err(error.into());
        }
        drop(inner);
        self.dispatch();
        Ok(())
    }

    pub fn set_job_speed(&self, id: &str, kib_per_second: u64) -> Result<(), Error> {
        if kib_per_second > drift_core::bandwidth::MAX_KIB {
            return Err(Error::Message(format!(
                "Enter a speed between 0 and {} KiB/s.",
                drift_core::bandwidth::MAX_KIB
            )));
        }
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(Error::Message("Drift is closing.".into()));
        }
        let index = inner
            .state
            .jobs
            .iter()
            .position(|job| job.id == id && !job.browser_reserved)
            .ok_or_else(|| Error::Message("The download could not be found.".into()))?;
        if !inner.state.jobs[index].can_change_speed() {
            return Err(Error::Message(
                "Pause the download before changing its speed limit.".into(),
            ));
        }
        let previous = inner.state.jobs[index].speed_kib;
        inner.state.jobs[index].speed_kib = std::num::NonZeroU64::new(kib_per_second);
        if let Err(error) = inner.save() {
            inner.state.jobs[index].speed_kib = previous;
            return Err(error.into());
        }
        Ok(())
    }

    fn dispatch(&self) {
        let mut inner = self.0.lock().unwrap();
        if inner.closing
            || !inner.dispatch_enabled
            || !inner.save_error.is_empty()
            || inner.storage_error.is_some()
        {
            return;
        }
        let mut slots = inner
            .state
            .settings
            .active
            .saturating_sub(inner.workers.len());
        let connections = inner.state.settings.connections;
        while slots > 0 {
            let mut eligible = inner.state.jobs.iter().enumerate().filter(|(_, job)| {
                if job.status != Status::Queued {
                    return false;
                }
                let limit = inner
                    .state
                    .queues
                    .iter()
                    .find(|queue| queue.id == job.queue_id)
                    .and_then(|queue| queue.active);
                limit.is_none_or(|limit| {
                    inner
                        .workers
                        .iter()
                        .filter(|worker| worker.queue_id == job.queue_id)
                        .count()
                        < limit
                })
            });
            let Some((oldest, first)) = eligible.next() else {
                break;
            };
            let mut index = oldest;
            if inner.priority_overtakes < 3 {
                let mut priority = first.priority;
                for (candidate, job) in eligible {
                    if job.priority > priority {
                        index = candidate;
                        priority = job.priority;
                    }
                }
            }
            let job = &mut inner.state.jobs[index];
            job.status = Status::Downloading;
            let job = job.clone();
            if let Err(error) = inner.save() {
                if let Some(job) = inner.state.jobs.iter_mut().find(|item| item.id == job.id) {
                    job.status = Status::Queued;
                }
                inner.save_error = format!("Could not save the queue. {error}");
                inner.publish();
                break;
            }
            // Three priority overtakes are followed by a turn for the oldest eligible job.
            if index == oldest {
                inner.priority_overtakes = 0;
            } else {
                inner.priority_overtakes += 1;
            }
            let stop = CancellationToken::new();
            let save_recording = CancellationToken::new();
            inner.workers.push(Worker {
                id: job.id.clone(),
                queue_id: job.queue_id.clone(),
                stop: stop.clone(),
                save_recording: save_recording.clone(),
                bytes: 0,
                sample: Instant::now(),
            });
            let queue = self.clone();
            self.1.runtime.as_ref().unwrap().spawn(queue.run(
                job,
                connections,
                stop,
                save_recording,
            ));
            slots -= 1;
        }
    }

    async fn run(
        self,
        job: Job,
        connections: usize,
        stop: CancellationToken,
        save_recording: CancellationToken,
    ) {
        let bytes_per_second = job
            .speed_kib
            .and_then(|speed| speed.get().checked_mul(1024))
            .and_then(std::num::NonZeroU64::new);
        let client = self.1.client.for_download(bytes_per_second);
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
            inner.progress_pending = true;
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
            inner.progress_pending = true;
        };
        let stage = job.stage();
        let result = match validate_download_url(&job.url) {
            Ok(url) => {
                if let Some(scheme) = FtpScheme::from_url(&url) {
                    let proxy = self.0.lock().unwrap().state.settings.proxy.clone();
                    ftp::download(
                        &client,
                        &url,
                        &stage,
                        &proxy,
                        &stop,
                        (report, advance),
                        scheme,
                    )
                    .await
                } else if url.scheme() == "sftp" {
                    let manual_proxy = matches!(
                        self.0.lock().unwrap().state.settings.proxy,
                        drift_core::proxy::ProxySettings::Manual { .. }
                    );
                    if manual_proxy {
                        Err(Error::Message(
                            "Select Direct in proxy settings to use this SFTP server.".into(),
                        ))
                    } else {
                        sftp::download(
                            &client,
                            &self.1.state_directory,
                            &url,
                            &stage,
                            &stop,
                            (report, advance),
                        )
                        .await
                    }
                } else if let Some(url) = youtube::youtube_url(&url) {
                    tokio::task::block_in_place(|| {
                        video::download(&url, &stage, &stop, bytes_per_second, report, advance)
                    })
                } else if video::hls::is_playlist(&url) {
                    let ready = || {
                        let mut inner = self.0.lock().unwrap();
                        if let Some(current) =
                            inner.state.jobs.iter_mut().find(|item| item.id == job.id)
                            && !current.recording
                        {
                            current.recording = true;
                            inner.publish();
                        }
                    };
                    let control = video::hls::LiveControl {
                        save: &save_recording,
                        ready: &ready,
                    };
                    video::hls::download(
                        &client,
                        &url,
                        &stage,
                        &stop,
                        video::hls::Selection {
                            live: control,
                            video_height: job.video_height,
                        },
                        report,
                        advance,
                    )
                    .await
                } else if video::dash::is_manifest(&url) {
                    video::dash::download(
                        &client,
                        &url,
                        &stage,
                        &stop,
                        job.video_height,
                        report,
                        advance,
                    )
                    .await
                } else {
                    let download = |source| {
                        transfer::download(
                            &client,
                            source,
                            &stage,
                            connections,
                            &stop,
                            |source: &SourceInfo, bytes| report(&source.name, source.size, bytes),
                            advance,
                        )
                    };
                    let mut result = download(job.url.as_str()).await;
                    for mirror in &job.mirrors {
                        if !result.as_ref().err().is_some_and(can_try_mirror) {
                            break;
                        }
                        result = download(mirror.as_str()).await;
                    }
                    result
                }
            }
            Err(error) => Err(error),
        };
        let (result, actual_checksum) = match (result, job.checksum_expected.as_deref()) {
            (Ok(path), Some(expected)) => {
                let stop = stop.clone();
                let expected = expected.to_owned();
                match tokio::task::spawn_blocking(move || {
                    let checksum: Checksum = expected.parse()?;
                    let actual = checksum::verify(&path, &checksum, &stop)?;
                    let result = if actual == checksum.expected() {
                        Ok(path)
                    } else {
                        Err(checksum::mismatch(&checksum, &actual))
                    };
                    Ok::<_, Error>((result, Some(actual)))
                })
                .await
                {
                    Ok(Ok(verification)) => verification,
                    Ok(Err(error)) => (Err(error), None),
                    Err(error) => (
                        Err(Error::Message(format!(
                            "Could not verify the download. {error}"
                        ))),
                        None,
                    ),
                }
            }
            (result, None) => (result, None),
            (Err(error), Some(_)) => (Err(error), None),
        };
        let result = match result {
            Ok(file) => {
                let stop = stop.clone();
                match tokio::task::spawn_blocking(move || {
                    Ok((prepare_publication(&file, &stop)?, file))
                })
                .await
                {
                    Ok(result) => result,
                    Err(_) => Err(Error::Message(
                        "Could not prepare the finished download.".into(),
                    )),
                }
            }
            Err(error) => Err(error),
        };
        self.finish_transfer(&job, &stop, result, actual_checksum);
    }

    fn finish_transfer(
        &self,
        job: &Job,
        stop: &CancellationToken,
        result: Result<(Publication, PathBuf), Error>,
        actual_checksum: Option<String>,
    ) {
        let stage = job.stage();
        let mut inner = self.0.lock().unwrap();
        let mut clean = false;
        let mut disk_full = false;
        let mut notice = None;
        let notifications_enabled = inner.state.settings.desktop_notifications
            && inner.desktop_notices.receiver_count() > 0;
        let collision_policy = inner.state.settings.collision_policy;
        if let Some(current) = inner
            .state
            .jobs
            .iter_mut()
            .find(|current| current.id == job.id)
        {
            disk_full = matches!(result, Err(Error::DiskFull));
            if current.status == Status::Cancelling {
                current.status = Status::Cancelled;
                current.received = 0;
                clean = true;
            } else if disk_full {
                current.status = Status::Paused;
                current.error = Error::DiskFull.to_string();
            } else if stop.is_cancelled() || matches!(result, Err(Error::Paused)) {
                current.status = Status::Paused;
            } else {
                current.checksum_actual = actual_checksum;
                match result.and_then(|(publication, file)| {
                    publication.publish(&stage, &file, &job.folder, &current.name, collision_policy)
                }) {
                    Ok(Some(path)) => {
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
                    Ok(None) => {
                        current.status = Status::Skipped;
                        current.total = Some(current.received);
                        current.error = "A file with this name already exists.".into();
                        clean = true;
                    }
                    Err(Error::DiskFull) => {
                        current.status = Status::Paused;
                        current.error = Error::DiskFull.to_string();
                        disk_full = true;
                    }
                    Err(error) => {
                        current.status = Status::Failed;
                        current.error = error.to_string();
                    }
                }
            }
            current.rate = 0.0;
            current.recording = false;
            if notifications_enabled {
                let title = match current.status {
                    Status::Completed => Some("Download complete"),
                    Status::Failed => Some("Download failed"),
                    _ => None,
                };
                notice = title.map(|title| DesktopNotice {
                    title,
                    message: current.name.clone(),
                });
            }
        }
        inner.workers.retain(|worker| worker.id != job.id);
        if disk_full {
            inner.pause_for_storage();
        }
        if let Err(error) = inner.save() {
            inner.save_error = format!("Could not save the queue. {error}");
            inner.publish();
        } else {
            if let Some(notice) = notice {
                let _ = inner.desktop_notices.send(notice);
            }
            if clean {
                let _ = fs::remove_dir_all(stage);
            }
        }
        drop(inner);
        self.dispatch();
    }

    pub fn begin_close(&self) {
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return;
        }
        inner.closing = true;
        for job in &mut inner.state.jobs {
            if job.status == Status::Downloading {
                job.status = Status::Pausing;
            }
        }
        for worker in &inner.workers {
            worker.stop.cancel();
        }
        inner.publish();
    }

    pub fn finish_close(&self) -> io::Result<bool> {
        let _profile_updates = self.1.site_headers.lock().unwrap();
        let mut inner = self.0.lock().unwrap();
        if inner.lock.is_none() {
            return Ok(true);
        }
        if !inner.closing || !inner.workers.is_empty() {
            return Ok(false);
        }
        inner.save()?;
        for job in &inner.state.jobs {
            if matches!(
                job.status,
                Status::Completed | Status::Cancelled | Status::Skipped
            ) {
                let _ = fs::remove_dir_all(job.stage());
            }
        }
        inner.lock.as_ref().unwrap().unlock()?;
        inner.lock.take();
        Ok(true)
    }
}

fn validate_mirrors(
    urls: &[Url],
    checksum: Option<&Checksum>,
    mirrors: &[String],
) -> Result<Vec<String>, Error> {
    if mirrors.is_empty() {
        return Ok(Vec::new());
    }
    if urls.len() != 1
        || checksum.is_none()
        || FtpScheme::from_url(&urls[0]).is_some()
        || urls[0].scheme() == "sftp"
        || video::hls::is_playlist(&urls[0])
        || video::dash::is_manifest(&urls[0])
        || youtube::youtube_host(&urls[0])
    {
        return Err(Error::Message(
            "Mirrors require one direct download URL and its expected checksum.".into(),
        ));
    }
    if mirrors.len() > 16 {
        return Err(Error::Message("Use at most 16 mirror URLs.".into()));
    }
    let mut sources = Vec::with_capacity(mirrors.len());
    for mirror in mirrors {
        let url = validate_url(mirror)?;
        if youtube::youtube_host(&url)
            || video::hls::is_playlist(&url)
            || video::dash::is_manifest(&url)
        {
            return Err(Error::Message(
                "A mirror must be a direct download URL.".into(),
            ));
        }
        let address = url.to_string();
        if url != urls[0] && !sources.contains(&address) {
            sources.push(address);
        }
    }
    Ok(sources)
}

fn can_try_mirror(error: &Error) -> bool {
    matches!(
        error,
        Error::Transient(_) | Error::HttpStatus(403 | 404 | 408 | 410 | 425 | 429 | 500..=599)
    )
}

fn find_queue<'a>(queues: &'a [DownloadQueue], name: &str) -> Result<&'a DownloadQueue, Error> {
    queues
        .iter()
        .find(|queue| queue.id == name)
        .or_else(|| {
            queues
                .iter()
                .find(|queue| queue.name.eq_ignore_ascii_case(name))
        })
        .ok_or_else(|| Error::Message("Download queue not found.".into()))
}

fn download_destination<'a>(
    settings: &'a Settings,
    queues: &'a [DownloadQueue],
    requested_queue: Option<&'a DownloadQueue>,
    folder: Option<&'a Path>,
    name: &str,
) -> Result<(&'a DownloadQueue, Option<&'a CategoryRule>, &'a Path), Error> {
    let category = settings.categories.iter().find(|rule| {
        requested_queue.is_none_or(|queue| queue.id == rule.queue_id) && rule.matches_filename(name)
    });
    let queue = match (requested_queue, category) {
        (Some(queue), _) => queue,
        (None, Some(rule)) => find_queue(queues, &rule.queue_id)?,
        (None, None) => find_queue(queues, MAIN_QUEUE_ID)?,
    };
    let path = folder
        .or_else(|| category.and_then(|rule| rule.folder.as_deref()))
        .or(queue.folder.as_deref())
        .unwrap_or(&settings.folder);
    Ok((queue, category, path))
}

fn expand_home(path: &Path) -> PathBuf {
    path.strip_prefix("~")
        .map_or_else(|_| path.to_owned(), |suffix| home().join(suffix))
}

fn create_folder(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::other("Choose a download folder."));
    }
    let path = expand_home(path);
    fs::create_dir_all(&path)?;
    path.canonicalize()
}

#[cfg(test)]
mod tests;
