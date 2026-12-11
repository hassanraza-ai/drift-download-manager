use drift_core::{Action, Error, Settings};
use drift_engine::EngineHandle;
use drift_ipc::desktop::{DesktopConnection, EngineUpdates};
use std::{io, path::Path, sync::Arc};

pub(crate) struct DesktopEngine {
    #[cfg(target_os = "linux")]
    browser: std::sync::Mutex<Option<crate::browser::Bridge>>,
    engine: EngineHandle,
}

impl DesktopEngine {
    pub(crate) fn connect(
        repaint: impl Fn() + Clone + Send + 'static,
    ) -> Result<Arc<dyn DesktopConnection>, String> {
        let directory = drift_store::data_dir();
        let engine = EngineHandle::open(&directory).map_err(|error| error.to_string())?;
        engine.on_update(repaint.clone());
        #[cfg(target_os = "linux")]
        let browser = match crate::browser::Bridge::start(&directory, engine.clone(), repaint) {
            Ok(bridge) => Some(bridge),
            Err(error) => {
                eprintln!("Drift browser integration: {error}");
                None
            }
        };
        Ok(Arc::new(Self {
            #[cfg(target_os = "linux")]
            browser: std::sync::Mutex::new(browser),
            engine,
        }))
    }
}

impl DesktopConnection for DesktopEngine {
    fn subscribe(&self) -> EngineUpdates {
        self.engine.subscribe()
    }

    fn configure(&self, settings: Settings) -> io::Result<()> {
        self.engine.configure(settings)
    }

    fn add(&self, links: &str, folder: &Path) -> Result<(), Error> {
        self.engine.add(links, folder)
    }

    fn action(&self, ids: &[String], action: Action) -> io::Result<()> {
        self.engine.action(ids, action)
    }

    fn begin_close(&self) {
        self.engine.begin_close();
        #[cfg(target_os = "linux")]
        {
            let bridge = self.browser.lock().unwrap().take();
            drop(bridge);
        }
    }

    fn finish_close(&self) -> io::Result<bool> {
        self.engine.finish_close()
    }
}
