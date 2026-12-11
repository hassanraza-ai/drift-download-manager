use drift_core::{Action, EngineSnapshot, Error, Settings};
use std::{io, path::Path, sync::Arc};
use tokio::sync::watch;

pub type EngineUpdates = watch::Receiver<Arc<EngineSnapshot>>;

pub trait DesktopConnection: Send + Sync {
    fn subscribe(&self) -> EngineUpdates;
    fn configure(&self, settings: Settings) -> io::Result<()>;
    fn add(&self, links: &str, folder: &Path) -> Result<(), Error>;
    fn action(&self, ids: &[String], action: Action) -> io::Result<()>;
    fn begin_close(&self);
    fn finish_close(&self) -> io::Result<bool>;
}
