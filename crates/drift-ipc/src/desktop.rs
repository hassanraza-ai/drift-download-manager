use drift_core::{Action, EngineSnapshot, Settings, checksum::Checksum};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc::Receiver},
};
use tokio::sync::watch;

pub type EngineUpdates = watch::Receiver<Arc<EngineSnapshot>>;
pub type CommandReply = Receiver<Result<(), String>>;

pub enum DesktopCommand {
    Configure(Settings),
    SaveQueue {
        name: String,
        folder: Option<PathBuf>,
        active: Option<usize>,
    },
    Add {
        links: String,
        folder: PathBuf,
        queue: Option<String>,
        mirrors: Vec<String>,
        checksum: Option<Checksum>,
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
