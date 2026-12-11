use drift_core::schedule::ScheduleRequest;
use drift_core::{
    Action, CategoryRule, EngineSnapshot, Settings, batch::ProbeResult, checksum::Checksum,
};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc::Receiver},
};
use tokio::sync::{mpsc, watch};

pub type EngineUpdates = watch::Receiver<Arc<EngineSnapshot>>;
pub type CommandReply = Receiver<Result<(), String>>;
pub type BatchProbeUpdates = mpsc::UnboundedReceiver<(usize, ProbeResult)>;

pub fn batch_probe_channel() -> (
    mpsc::UnboundedSender<(usize, ProbeResult)>,
    BatchProbeUpdates,
) {
    mpsc::unbounded_channel()
}

pub enum DesktopCommand {
    Configure(Settings),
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
    },
    ProbeBatch {
        urls: Vec<String>,
        folder: Option<PathBuf>,
        queue: Option<String>,
        updates: mpsc::UnboundedSender<(usize, ProbeResult)>,
    },
    Act {
        ids: Vec<String>,
        action: Action,
    },
    Close,
}

pub trait DesktopConnection: Send + Sync {
    fn subscribe(&self) -> EngineUpdates;
    fn submit(&self, command: DesktopCommand) -> Result<CommandReply, String>;
}
