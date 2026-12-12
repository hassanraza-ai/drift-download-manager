use drift_core::deep_link::OpenRequest;
use drift_engine::{AddOptions, EngineHandle};
use drift_ipc::desktop::{
    CommandReply, DesktopCommand, DesktopConnection, EngineUpdates, SiteArchive, SiteEvent,
    SiteOperation,
};
use std::{
    sync::{
        Arc,
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
    time::Duration,
};

pub(crate) struct DesktopEngine {
    engine: EngineHandle,
    updates: EngineUpdates,
    commands: SyncSender<CommandRequest>,
    update_checks: crate::update::UpdateChecks,
    login_startup: bool,
}

struct CommandRequest {
    command: DesktopCommand,
    reply: SyncSender<Result<(), String>>,
}

impl DesktopEngine {
    pub(crate) fn connect(
        profile: crate::commands::Profile,
        repaint: impl Fn() + Clone + Send + 'static,
        request: OpenRequest,
    ) -> Result<Arc<dyn DesktopConnection>, String> {
        let engine = profile.open(true).map_err(|error| error.to_string())?;
        engine.on_update(repaint.clone());
        engine
            .request_open(request)
            .map_err(|error| error.to_string())?;
        let updates = engine.subscribe();
        let update_checks = crate::update::UpdateChecks::start(repaint.clone());
        let login_startup = crate::startup::supported(profile.portable);
        if let Err(error) = crate::notifications::start(&engine, profile.portable) {
            eprintln!("Drift desktop notifications: {error}");
        }
        #[cfg(any(unix, windows))]
        let mut command_server = match crate::commands::Server::start(
            &profile.endpoint,
            engine.clone(),
            if profile.portable {
                crate::commands::ServerMode::Portable
            } else {
                crate::commands::ServerMode::Desktop
            },
        ) {
            Ok(server) => Some(server),
            Err(error) => {
                eprintln!("Drift CLI integration: {error}");
                None
            }
        };
        let (commands, inbox) = mpsc::sync_channel::<CommandRequest>(8);
        #[cfg(unix)]
        let mut browser = if profile.portable {
            None
        } else {
            match crate::browser::Bridge::start(&profile.directory, engine.clone(), repaint.clone())
            {
                Ok(bridge) => Some(bridge),
                Err(error) => {
                    eprintln!("Drift browser integration: {error}");
                    None
                }
            }
        };
        let directory = profile.directory;
        let ui_engine = engine.clone();
        thread::Builder::new()
            .name("drift-desktop-commands".into())
            .spawn(move || {
                while let Ok(request) = inbox.recv() {
                    let result = match request.command {
                        DesktopCommand::Configure(settings) => engine
                            .configure(settings)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::SaveTableLayout { view, layout } => engine
                            .save_table_layout(view, layout)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::SetJobSpeed { id, kib_per_second } => engine
                            .set_job_speed(&id, kib_per_second)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::SaveSchedule(request) => engine
                            .save_schedule(request)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::RemoveSchedule(name) => engine
                            .remove_schedule(&name)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::SaveCategory(rule) => engine
                            .save_category(rule)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::SaveQueue {
                            name,
                            folder,
                            active,
                        } => engine
                            .save_queue(&name, folder.as_deref(), active)
                            .map(|_| ())
                            .map_err(|error| error.to_string()),
                        DesktopCommand::Add {
                            links,
                            folder,
                            queue,
                            mirrors,
                            checksum,
                            video_height,
                            later,
                        } => engine
                            .enqueue(
                                &links,
                                AddOptions {
                                    folder: folder.as_deref(),
                                    queue: queue.as_deref(),
                                    checksum,
                                    video_height,
                                    later,
                                    mirrors: &mirrors,
                                },
                            )
                            .map(|_| ())
                            .map_err(|error| error.to_string()),
                        DesktopCommand::PreviewQueueFile { path, format, urls } => {
                            let links = if path
                                .extension()
                                .and_then(std::ffi::OsStr::to_str)
                                .is_some_and(|extension| extension.eq_ignore_ascii_case("url"))
                                && format == drift_core::queue_file::Format::Auto
                            {
                                crate::shortcut::open(&path)
                                    .and_then(|open| match open {
                                        drift_core::deep_link::OpenRequest::Download(link) => {
                                            Ok(vec![link])
                                        }
                                        _ => Err(std::io::Error::other(
                                            "The file has no download link.",
                                        )),
                                    })
                                    .map_err(|error| error.to_string())
                            } else {
                                drift_cli::queue_files::load(&path, format)
                                    .map_err(|error| error.to_string())
                            };
                            links.and_then(|links| {
                                urls.send(links)
                                    .map_err(|_| "The file preview was closed.".to_owned())
                            })
                        }
                        DesktopCommand::ExportQueueFile {
                            path,
                            format,
                            status,
                            queue,
                        } => {
                            let mut jobs = engine.snapshot().0;
                            jobs.retain(|job| {
                                !job.browser_reserved
                                    && queue.as_ref().is_none_or(|id| job.queue_id == *id)
                            });
                            drift_cli::queue_files::export(&path, format, jobs, status)
                                .map_err(|error| error.to_string())
                        }
                        DesktopCommand::ProbeBatch {
                            urls,
                            folder,
                            queue,
                            updates,
                        } => engine.probe_batch(urls, folder, queue, updates),
                        DesktopCommand::CrawlSite {
                            directory,
                            operation,
                            stop,
                            updates,
                        } => {
                            let repaint = repaint.clone();
                            let on_error = updates.clone();
                            let task = thread::Builder::new()
                                .name("drift-site-crawl".into())
                                .spawn(move || {
                                    let progress = |report| {
                                        let _ = updates.send(SiteEvent::Progress(report));
                                        repaint();
                                    };
                                    let outcome = match operation {
                                        SiteOperation::Start(project) => drift_site::run_project(
                                            &directory,
                                            Some(project),
                                            &stop,
                                            progress,
                                        ),
                                        SiteOperation::Resume => drift_site::run_project(
                                            &directory, None, &stop, progress,
                                        ),
                                        SiteOperation::Status => drift_site::status(&directory),
                                        SiteOperation::Export {
                                            destination,
                                            format,
                                        } => {
                                            let result = match format {
                                                SiteArchive::Zip => drift_site::export_zip(
                                                    &directory,
                                                    &destination,
                                                    &stop,
                                                ),
                                                SiteArchive::Warc => drift_site::export_warc(
                                                    &directory,
                                                    &destination,
                                                    &stop,
                                                ),
                                            };
                                            let event = match result {
                                                Ok(()) => SiteEvent::Exported(destination),
                                                Err(error) => {
                                                    SiteEvent::Finished(Err(error.to_string()))
                                                }
                                            };
                                            let _ = updates.send(event);
                                            repaint();
                                            return;
                                        }
                                    };
                                    let _ = updates.send(SiteEvent::Finished(
                                        outcome.map_err(|error| error.to_string()),
                                    ));
                                    repaint();
                                });
                            if let Err(error) = task {
                                let _ = on_error.send(SiteEvent::Finished(Err(error.to_string())));
                            }
                            Ok(())
                        }
                        DesktopCommand::RefreshAddress { id, address } => engine
                            .refresh_address(&id, &address)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::VerifyCompleted {
                            id,
                            expected,
                            stop,
                            result,
                        } => {
                            let engine = engine.clone();
                            let repaint = repaint.clone();
                            thread::Builder::new()
                                .name("drift-checksum".into())
                                .spawn(move || {
                                    let checked = engine
                                        .verify_completed(&id, &expected, &stop)
                                        .map_err(|error| error.to_string());
                                    let _ = result.send(checked);
                                    repaint();
                                })
                                .map(|_| ())
                                .map_err(|error| error.to_string())
                        }
                        DesktopCommand::InspectSftpHost {
                            address,
                            fingerprint,
                            updates,
                        } => {
                            let repaint = repaint.clone();
                            let on_error = updates.clone();
                            let directory = directory.clone();
                            if let Err(error) = thread::Builder::new()
                                .name("drift-sftp-host".into())
                                .spawn(move || {
                                    let result = drift_engine::inspect_sftp_host(
                                        &directory,
                                        &address,
                                        fingerprint.as_deref(),
                                    )
                                    .map_err(|error| error.to_string());
                                    let _ = updates.send(result);
                                    repaint();
                                })
                            {
                                let _ = on_error.send(Err(error.to_string()));
                            }
                            Ok(())
                        }
                        DesktopCommand::SaveSiteLogin {
                            address,
                            username,
                            password,
                        } => drift_http::credentials::save(&address, &username, &password)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::ForgetSiteLogin(address) => {
                            drift_http::credentials::remove(&address)
                                .map_err(|error| error.to_string())
                        }
                        DesktopCommand::SetSiteHeaders { address, headers } => engine
                            .configure_site_headers(
                                &address,
                                headers.as_deref().map(String::as_str),
                            )
                            .map_err(|error| error.to_string()),
                        DesktopCommand::BrowseResources { address, updates } => {
                            engine.browse_resources(address, updates);
                            Ok(())
                        }
                        DesktopCommand::Act { ids, action } => engine
                            .action(&ids, action)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::MoveToQueue { ids, queue } => engine
                            .move_to_queue(&ids, &queue)
                            .map_err(|error| error.to_string()),
                        DesktopCommand::Close => {
                            engine.begin_close();
                            #[cfg(any(unix, windows))]
                            drop(command_server.take());
                            #[cfg(unix)]
                            drop(browser.take());
                            loop {
                                match engine.finish_close() {
                                    Ok(false) => thread::sleep(Duration::from_millis(50)),
                                    Ok(true) => break Ok(()),
                                    Err(error) => break Err(error.to_string()),
                                }
                            }
                        }
                        DesktopCommand::LoginStartup { enabled, status } => {
                            let result = if login_startup {
                                enabled
                                    .map_or(Ok(()), crate::startup::set)
                                    .and_then(|()| crate::startup::enabled())
                                    .map_err(|error| error.to_string())
                            } else {
                                Err("Login startup is unavailable for this desktop profile.".into())
                            };
                            let _ = status.send(result);
                            Ok(())
                        }
                    };
                    let _ = request.reply.send(result);
                    repaint();
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Arc::new(Self {
            engine: ui_engine,
            updates,
            commands,
            update_checks,
            login_startup,
        }))
    }
}

impl DesktopConnection for DesktopEngine {
    fn subscribe(&self) -> EngineUpdates {
        self.updates.clone()
    }

    fn take_completion(&self) -> Option<drift_core::schedule::CompletionNotice> {
        self.engine.take_completion()
    }

    fn take_open_request(&self, can_open_dialog: bool) -> Option<OpenRequest> {
        self.engine.take_open_request(can_open_dialog)
    }

    fn update_status(&self) -> drift_ipc::desktop::UpdateStatus {
        self.update_checks.status()
    }

    fn check_for_update(&self) {
        self.update_checks.check();
    }

    fn download_update(&self, file: std::path::PathBuf) -> Result<(), String> {
        self.update_checks.download(file)
    }

    fn supports_login_startup(&self) -> bool {
        self.login_startup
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
