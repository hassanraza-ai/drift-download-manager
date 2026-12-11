use drift_engine::EngineHandle;
use drift_ipc::desktop::{CommandReply, DesktopCommand, DesktopConnection, EngineUpdates};
use std::{
    sync::{
        Arc,
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
    time::Duration,
};

pub(crate) struct DesktopEngine {
    updates: EngineUpdates,
    commands: SyncSender<CommandRequest>,
}

struct CommandRequest {
    command: DesktopCommand,
    reply: SyncSender<Result<(), String>>,
}

impl DesktopEngine {
    pub(crate) fn connect(
        repaint: impl Fn() + Clone + Send + 'static,
    ) -> Result<Arc<dyn DesktopConnection>, String> {
        let directory = drift_store::data_dir();
        let engine = EngineHandle::open(&directory).map_err(|error| error.to_string())?;
        engine.on_update(repaint.clone());
        let updates = engine.subscribe();
        let (commands, inbox) = mpsc::sync_channel::<CommandRequest>(8);
        #[cfg(target_os = "linux")]
        let mut browser =
            match crate::browser::Bridge::start(&directory, engine.clone(), repaint.clone()) {
                Ok(bridge) => Some(bridge),
                Err(error) => {
                    eprintln!("Drift browser integration: {error}");
                    None
                }
            };
        thread::Builder::new()
            .name("drift-desktop-commands".into())
            .spawn(move || {
                while let Ok(request) = inbox.recv() {
                    let result = match request.command {
                        DesktopCommand::Configure(settings) => engine
                            .configure(settings)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::Add { links, folder } => engine
                            .add(&links, &folder)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::Act { ids, action } => engine
                            .action(&ids, action)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::Close => {
                            engine.begin_close();
                            #[cfg(target_os = "linux")]
                            drop(browser.take());
                            loop {
                                match engine.finish_close() {
                                    Ok(false) => thread::sleep(Duration::from_millis(50)),
                                    Ok(true) => break Ok(()),
                                    Err(error) => break Err(error.to_string()),
                                }
                            }
                        }
                    };
                    let _ = request.reply.send(result);
                    repaint();
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Arc::new(Self { updates, commands }))
    }
}

impl DesktopConnection for DesktopEngine {
    fn subscribe(&self) -> EngineUpdates {
        self.updates.clone()
    }

    fn submit(&self, command: DesktopCommand) -> Result<CommandReply, String> {
        let (reply, receiver) = mpsc::sync_channel(1);
        self.commands
            .try_send(CommandRequest { command, reply })
            .map_err(|error| match error {
                TrySendError::Full(_) => {
                    "Drift is processing other requests. Try again shortly.".to_owned()
                }
                TrySendError::Disconnected(_) => "Drift’s command service has stopped.".to_owned(),
            })?;
        Ok(receiver)
    }
}
