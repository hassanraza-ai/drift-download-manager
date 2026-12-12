use drift_core::schedule::{CompletionNotice, ScheduleRequest};
use drift_core::{
    Action, CategoryRule, EngineSnapshot, Settings, Status, WebDavResource,
    batch::ProbeResult,
    checksum::Checksum,
    deep_link::OpenRequest,
    queue_file::Format,
    site::{Project, Report},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{Receiver, Sender},
    },
};
pub use tokio::sync::oneshot::error::TryRecvError as WebDavReceiveError;
use tokio::sync::{mpsc, oneshot, watch};

pub type EngineUpdates = watch::Receiver<Arc<EngineSnapshot>>;
pub type CommandReply = Receiver<Result<(), String>>;
pub type BatchProbeUpdates = mpsc::UnboundedReceiver<(usize, ProbeResult)>;
pub type WebDavResult = Result<Vec<WebDavResource>, String>;
pub type WebDavUpdates = oneshot::Receiver<WebDavResult>;

#[derive(Clone)]
pub enum UpdateStatus {
    Disabled,
    Idle,
    Checking,
    Available { version: String, notes: String },
    Downloading,
    Downloaded { version: String, file: PathBuf },
    Current,
    Unavailable(String),
}

pub fn webdav_channel() -> (oneshot::Sender<WebDavResult>, WebDavUpdates) {
    oneshot::channel()
}

pub fn batch_probe_channel() -> (
    mpsc::UnboundedSender<(usize, ProbeResult)>,
    BatchProbeUpdates,
) {
    mpsc::unbounded_channel()
}

pub enum SiteOperation {
    Start(Project),
    Resume,
    Status,
    Export {
        destination: PathBuf,
        format: SiteArchive,
    },
}

pub enum SiteArchive {
    Zip,
    Warc,
}

pub enum SiteEvent {
    Progress(Report),
    Exported(PathBuf),
    Finished(Result<Report, String>),
}

pub enum DesktopCommand {
    Configure(Settings),
    SaveTableLayout {
        view: String,
        layout: drift_core::table::Layout,
    },
    SaveSchedule(ScheduleRequest),
    RemoveSchedule(String),
    SaveCategory(CategoryRule),
    SaveQueue {
        name: String,
        folder: Option<PathBuf>,
        active: Option<usize>,
    },
    Add {
        links: String,
        folder: Option<PathBuf>,
        queue: Option<String>,
        mirrors: Vec<String>,
        checksum: Option<Checksum>,
        video_height: Option<u16>,
        later: bool,
    },
    PreviewQueueFile {
        path: PathBuf,
        format: Format,
        urls: Sender<Vec<String>>,
    },
    ExportQueueFile {
        path: PathBuf,
        format: Format,
        status: Option<Status>,
        queue: Option<String>,
    },
    ProbeBatch {
        urls: Vec<String>,
        folder: Option<PathBuf>,
        queue: Option<String>,
        updates: mpsc::UnboundedSender<(usize, ProbeResult)>,
    },
    CrawlSite {
        directory: PathBuf,
        operation: SiteOperation,
        stop: drift_core::CancellationToken,
        updates: Sender<SiteEvent>,
    },
    RefreshAddress {
        id: String,
        address: String,
    },
    VerifyCompleted {
        id: String,
        expected: Checksum,
        stop: drift_core::CancellationToken,
        result: Sender<Result<String, String>>,
    },
    InspectSftpHost {
        address: String,
        fingerprint: Option<String>,
        updates: Sender<Result<String, String>>,
    },
    SaveSiteLogin {
        address: String,
        username: String,
        password: zeroize::Zeroizing<String>,
    },
    ForgetSiteLogin(String),
    SetSiteHeaders {
        address: String,
        headers: Option<zeroize::Zeroizing<String>>,
    },
    BrowseResources {
        address: String,
        updates: oneshot::Sender<WebDavResult>,
    },
    Act {
        ids: Vec<String>,
        action: Action,
    },
    MoveToQueue {
        ids: Vec<String>,
        queue: String,
    },
    SetJobSpeed {
        id: String,
        kib_per_second: u64,
    },
    Close,
    LoginStartup {
        enabled: Option<bool>,
        status: Sender<Result<bool, String>>,
    },
}

pub trait DesktopConnection: Send + Sync {
    fn subscribe(&self) -> EngineUpdates;
    fn take_completion(&self) -> Option<CompletionNotice>;
    fn take_open_request(&self, can_open_dialog: bool) -> Option<OpenRequest>;
    fn update_status(&self) -> UpdateStatus;
    fn check_for_update(&self);
    fn download_update(&self, file: PathBuf) -> Result<(), String>;
    fn supports_login_startup(&self) -> bool;
    fn submit(&self, command: DesktopCommand) -> Result<CommandReply, String>;
}
