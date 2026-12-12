pub mod queue_files;
mod schedules;
mod site;

use drift_core::{
    Action, Job, Status,
    batch::{self, Wildcard},
    checksum::Checksum,
    validate_download_url,
};
use drift_ipc::commands::{Command, Reply};
use std::{
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
};

pub const HELP: &str = "Usage: drift [--portable] [COMMAND]

  --portable stores the queue and default downloads next to the executable.
  add URL... [--folder DIR] [--queue NAME] [--later] [--checksum ALGORITHM:HEX] [--mirror URL]... [--video-height PIXELS]
  batch PATTERN [--from N] [--to N] [--padding N] [--folder DIR] [--queue NAME] [--later] [--dry-run]
  list [--status STATUS] [--queue NAME] [--json]
  show ID [--json]
  queue list | queue save NAME [--folder DIR] [--active N]
  category list | category save NAME --extensions CSV [--queue NAME] [--folder DIR]
  import FILE [--format auto|json|csv|html|text] [--folder DIR] [--later] [--dry-run]
  export FILE [--format auto|json|csv|html|text] [--status STATUS]
  webdav list URL [--files] | ftp list URL [--files]
  site start URL NEW_PROJECT_DIR [--levels N] [--max-pages N] [--max-mib N]
             [--path-prefix PREFIX] [--delay-ms MS] [--allow-local] [--record-warc] [--use-site-login]
             [--include REGEX]... [--exclude REGEX]... [--mime TYPE]...
  site resume PROJECT_DIR | site status PROJECT_DIR [--failures]
  site export PROJECT_DIR OUTPUT.zip | site export-warc PROJECT_DIR OUTPUT.warc
  site-login save SITE_URL USERNAME | site-login forget SITE_URL
  site-headers save SITE_URL | site-headers forget SITE_URL
  sftp inspect SFTP_URL | sftp trust SFTP_URL SHA256:FINGERPRINT
  pause|resume|remove ID...
  move QUEUE ID...
  speed ID KIB_PER_SECOND
  pause-all | resume-all
  save-recording <id>...
  priority low|normal|high ID...
  schedule list | schedule remove NAME
  schedule add NAME --in MINUTES [--every MINUTES] [--queue NAME|--job ID|--all] [--action start|pause]
  schedule add NAME --at HH:MM --timezone REGION/CITY [--days Mon,Wed] [--queue NAME|--job ID|--all] [--action start|pause]
  Either schedule form accepts --missed run|skip|within-hour and --after none|notify|close.
  serve [--port PORT] [--token-file PATH]
  update check | update download FILE | update verify FILE
  --help | --version
";

pub struct Failure {
    pub code: u8,
    message: String,
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Failure {
    pub fn usage(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            code: 5,
            message: message.into(),
        }
    }
}

pub fn run(
    directory: &Path,
    args: impl IntoIterator<Item = OsString>,
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
) -> Result<(), Failure> {
    let mut args = args.into_iter();
    let Some(command) = args.next() else {
        return Err(Failure::usage(HELP));
    };
    match command.to_str() {
        Some("list" | "show") => display(directory, command == "show", args),
        Some("queue") => queues(directory, args, execute),
        Some("category") => categories(directory, args, execute),
        Some("schedule") => schedules::run(directory, args, execute),
        Some("site") => site::run(args),
        Some("sftp") => sftp_host(args, execute),
        Some("site-login") => site_login(args),
        Some("site-headers") => site_headers(args, execute),
        Some("webdav" | "ftp") => {
            let usage = || {
                Failure::usage(format!(
                    "Use drift {} list URL [--files].",
                    command.to_string_lossy()
                ))
            };
            let action = args.next();
            if action.as_deref().and_then(std::ffi::OsStr::to_str) != Some("list") {
                return Err(usage());
            }
            let address = utf8(required(&mut args, "URL")?, "URL")?;
            let files = match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
                None => false,
                Some("--files") if args.next().is_none() => true,
                _ => return Err(usage()),
            };
            let request = if command == "ftp" {
                Command::ListFtp { address }
            } else {
                Command::ListWebDav { address }
            };
            let reply = execute(request)?;
            if let Some(message) = reply.error {
                return Err(Failure {
                    code: reply.code,
                    message,
                });
            }
            for entry in reply.resources {
                if files {
                    if !entry.collection {
                        println!("{}", entry.url);
                    }
                } else {
                    let info = if entry.collection {
                        "Directory".into()
                    } else {
                        entry
                            .size
                            .map_or_else(|| "Unknown size".into(), |size| format!("{size} B"))
                    };
                    println!("{}\t{info}\t{}", entry.name, entry.url);
                }
            }
            Ok(())
        }
        Some("import" | "export") => {
            queue_files::run(directory, command == "import", args, execute)
        }
        Some("add" | "batch") => {
            let batch = command == "batch";
            let arguments = download_args(args, batch)?;
            let links = if batch {
                batch::expand(&arguments.links[0], arguments.wildcard)
                    .map_err(|error| Failure::usage(error.to_string()))?
            } else {
                arguments.links
            };
            if arguments.dry_run {
                for link in links {
                    println!("{link}");
                }
                return Ok(());
            }
            apply(
                execute,
                Command::Add {
                    links,
                    folder: arguments.folder,
                    queue: arguments.queue,
                    mirrors: arguments.mirrors,
                    later: arguments.later,
                    checksum: arguments.checksum.map(|checksum| checksum.to_string()),
                    video_height: arguments.video_height,
                },
            )
        }
        Some("priority") => {
            let name = utf8(required(&mut args, "priority")?, "priority")?;
            let priority = drift_core::Priority::VALUES
                .into_iter()
                .find(|priority| priority.label().eq_ignore_ascii_case(&name))
                .ok_or_else(|| Failure::usage("Choose low, normal, or high priority."))?;
            let ids = args
                .map(|id| utf8(id, "job ID"))
                .collect::<Result<Vec<_>, _>>()?;
            if ids.is_empty() {
                return Err(Failure::usage("Supply one or more job IDs."));
            }
            apply(
                execute,
                Command::Act {
                    ids,
                    action: Action::SetPriority(priority),
                    all: false,
                },
            )
        }
        Some("move") => {
            let queue = utf8(required(&mut args, "queue name")?, "queue name")?;
            let ids = args
                .map(|id| utf8(id, "download ID"))
                .collect::<Result<Vec<_>, _>>()?;
            if ids.is_empty() {
                return Err(Failure::usage("Use drift move QUEUE ID..."));
            }
            apply(execute, Command::MoveToQueue { ids, queue })
        }
        Some("speed") => {
            let id = utf8(required(&mut args, "download ID")?, "download ID")?;
            let kib_per_second = number(&mut args, "speed in KiB/s")?;
            if kib_per_second > drift_core::bandwidth::MAX_KIB || args.next().is_some() {
                return Err(Failure::usage("Use drift speed ID KIB_PER_SECOND."));
            }
            apply(execute, Command::SetJobSpeed { id, kib_per_second })
        }
        Some("pause" | "resume" | "remove" | "pause-all" | "resume-all" | "save-recording") => {
            let all = command == "pause-all" || command == "resume-all";
            let action = match command.to_str() {
                Some("pause" | "pause-all") => Action::Pause,
                Some("resume" | "resume-all") => Action::Resume,
                Some("save-recording") => Action::SaveRecording,
                _ => Action::Remove,
            };
            let ids = args
                .map(|id| utf8(id, "job ID"))
                .collect::<Result<Vec<_>, _>>()?;
            if all != ids.is_empty() {
                return Err(Failure::usage(if all {
                    "This command takes no job IDs."
                } else {
                    "Supply one or more job IDs."
                }));
            }
            apply(execute, Command::Act { ids, action, all })
        }
        _ => Err(Failure::usage(HELP)),
    }
}

fn sftp_host(
    mut args: impl Iterator<Item = OsString>,
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
) -> Result<(), Failure> {
    let operation = utf8(required(&mut args, "operation")?, "operation")?;
    let address = utf8(required(&mut args, "SFTP URL")?, "SFTP URL")?;
    let fingerprint = match operation.as_str() {
        "inspect" => None,
        "trust" => Some(utf8(
            required(&mut args, "verified fingerprint")?,
            "verified fingerprint",
        )?),
        _ => {
            return Err(Failure::usage(
                "Use drift sftp inspect or drift sftp trust.",
            ));
        }
    };
    if args.next().is_some() {
        return Err(Failure::usage(
            "Use drift sftp inspect SFTP_URL or drift sftp trust SFTP_URL SHA256:FINGERPRINT.",
        ));
    }
    let reply = execute(Command::InspectSftpHost {
        address,
        fingerprint,
    })?;
    if let Some(message) = reply.error {
        return Err(Failure {
            code: reply.code,
            message,
        });
    }
    if let Some(value) = reply.fingerprint {
        println!("{value}");
    }
    Ok(())
}

fn site_login(mut args: impl Iterator<Item = OsString>) -> Result<(), Failure> {
    let operation = utf8(required(&mut args, "operation")?, "operation")?;
    let address = utf8(required(&mut args, "site URL")?, "site URL")?;
    let result = match operation.as_str() {
        "save" => {
            let username = utf8(required(&mut args, "username")?, "username")?;
            if args.next().is_some() {
                return Err(Failure::usage(
                    "Use drift site-login save SITE_URL USERNAME.",
                ));
            }
            let password =
                zeroize::Zeroizing::new(rpassword::prompt_password("Site password: ").map_err(
                    |_| Failure::unavailable("Could not read a password from the terminal."),
                )?);
            drift_http::credentials::save(&address, &username, &password)
        }
        "forget" if args.next().is_none() => drift_http::credentials::remove(&address),
        _ => {
            return Err(Failure::usage(
                "Use drift site-login save or drift site-login forget.",
            ));
        }
    };
    result.map_err(|error| Failure::unavailable(error.to_string()))
}

fn site_headers(
    mut args: impl Iterator<Item = OsString>,
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
) -> Result<(), Failure> {
    let operation = utf8(required(&mut args, "operation")?, "operation")?;
    let address = utf8(required(&mut args, "site URL")?, "site URL")?;
    let usage = || {
        Failure::usage(
            "Use drift site-headers save SITE_URL or drift site-headers forget SITE_URL.",
        )
    };
    if args.next().is_some() {
        return Err(usage());
    }
    let headers = match operation.as_str() {
        "save" => {
            drift_http::profiles::origin(&address)
                .map_err(|error| Failure::usage(error.to_string()))?;
            eprintln!("Enter one header per line. Submit an empty line to save.");
            let mut headers = zeroize::Zeroizing::new(String::new());
            loop {
                let line =
                    zeroize::Zeroizing::new(rpassword::prompt_password("Header: ").map_err(
                        |_| Failure::unavailable("Could not read headers from the terminal."),
                    )?);
                if line.is_empty() {
                    break;
                }
                if headers.len().saturating_add(line.len()).saturating_add(1) > 2048 {
                    return Err(Failure::usage(
                        "Saved request headers are limited to 2 KiB.",
                    ));
                }
                headers.push_str(&line);
                headers.push('\n');
            }
            Some(headers)
        }
        "forget" => None,
        _ => return Err(usage()),
    };
    let reply = execute(Command::SetSiteHeaders { address, headers })?;
    match reply.error {
        Some(message) => Err(Failure {
            code: reply.code,
            message,
        }),
        None => Ok(()),
    }
}

fn apply(
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
    command: Command,
) -> Result<(), Failure> {
    let reply = execute(command)?;
    if let Some(error) = reply.error {
        return Err(Failure {
            code: reply.code,
            message: error,
        });
    }
    for id in reply.ids {
        println!("{id}");
    }
    Ok(())
}

struct DownloadArgs {
    links: Vec<String>,
    folder: Option<PathBuf>,
    queue: Option<String>,
    checksum: Option<Checksum>,
    video_height: Option<u16>,
    mirrors: Vec<String>,
    wildcard: Wildcard,
    later: bool,
    dry_run: bool,
}

fn download_args(
    mut args: impl Iterator<Item = OsString>,
    batch: bool,
) -> Result<DownloadArgs, Failure> {
    let mut parsed = DownloadArgs {
        links: Vec::new(),
        folder: None,
        queue: None,
        checksum: None,
        video_height: None,
        mirrors: Vec::new(),
        wildcard: Wildcard {
            from: 1,
            to: 10,
            padding: 0,
        },
        later: false,
        dry_run: false,
    };
    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("--folder") => {
                parsed.folder = Some(PathBuf::from(required(&mut args, "--folder")?))
            }
            Some("--queue") => {
                parsed.queue = Some(utf8(required(&mut args, "--queue")?, "queue name")?)
            }
            Some("--later") => parsed.later = true,
            Some("--dry-run") if batch => parsed.dry_run = true,
            Some("--mirror") if !batch => {
                let mirror = utf8(required(&mut args, "--mirror")?, "mirror URL")?;
                parsed.mirrors.push(mirror);
            }
            Some("--checksum") if !batch => {
                let value = utf8(required(&mut args, "--checksum")?, "checksum")?;
                parsed.checksum = Some(
                    value
                        .parse()
                        .map_err(|error: drift_core::Error| Failure::usage(error.to_string()))?,
                );
            }
            Some("--video-height") if !batch => {
                let value = utf8(required(&mut args, "--video-height")?, "video height")?;
                parsed.video_height = Some(
                    value
                        .parse::<u16>()
                        .ok()
                        .and_then(|height| drift_core::media::video_height(height).ok())
                        .ok_or_else(|| {
                            Failure::usage("Choose a video height from 144 to 4320 pixels.")
                        })?
                        .get(),
                );
            }
            Some("--from") if batch => parsed.wildcard.from = number(&mut args, "--from")?,
            Some("--to") if batch => parsed.wildcard.to = number(&mut args, "--to")?,
            Some("--padding") if batch => parsed.wildcard.padding = number(&mut args, "--padding")?,
            Some(flag) if flag.starts_with('-') => {
                return Err(Failure::usage(format!("Unknown option {flag}.")));
            }
            _ => parsed.links.push(utf8(argument, "download URL")?),
        }
    }
    if (batch && parsed.links.len() != 1) || parsed.links.is_empty() {
        return Err(Failure::usage(if batch {
            "Supply one batch pattern."
        } else {
            "Supply one or more download URLs."
        }));
    }
    if parsed.checksum.is_some() && parsed.links.len() != 1 {
        return Err(Failure::usage("A checksum applies to one download."));
    }
    if !batch {
        for link in &parsed.links {
            if link.contains(['\n', '\r']) {
                return Err(Failure::usage(
                    "Pass each download URL as a separate argument.",
                ));
            }
            validate_download_url(link).map_err(|error| Failure::usage(error.to_string()))?;
        }
    }
    Ok(parsed)
}

fn required(args: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<OsString, Failure> {
    args.next()
        .ok_or_else(|| Failure::usage(format!("{flag} needs a value.")))
}

fn number<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = OsString>,
    flag: &str,
) -> Result<T, Failure> {
    utf8(required(args, flag)?, flag)?
        .parse()
        .map_err(|_| Failure::usage(format!("{flag} needs a number.")))
}

fn utf8(value: OsString, name: &str) -> Result<String, Failure> {
    value
        .into_string()
        .map_err(|_| Failure::usage(format!("Invalid UTF-8 in {name}.")))
}

fn display(
    directory: &Path,
    show: bool,
    mut args: impl Iterator<Item = OsString>,
) -> Result<(), Failure> {
    let mut id = None;
    let mut status = None;
    let mut queue = None;
    let mut json = false;
    while let Some(argument) = args.next() {
        match argument.to_str() {
            Some("--json") => json = true,
            Some("--queue") if !show => {
                queue = Some(utf8(required(&mut args, "--queue")?, "queue name")?)
            }
            Some("--status") if !show => {
                let status_name = utf8(required(&mut args, "--status")?, "status")?;
                status = Some(parse_status(&status_name)?);
            }
            Some(value) if show && !value.starts_with('-') && id.is_none() => {
                id = Some(value.to_owned())
            }
            _ => {
                return Err(Failure::usage(if show {
                    "Usage: drift show ID [--json]"
                } else {
                    "Usage: drift list [--status STATUS] [--json]"
                }));
            }
        }
    }
    if show && id.is_none() {
        return Err(Failure::usage("Supply a job ID."));
    }

    let snapshot = drift_store::read_queue_snapshot(directory);
    let jobs = match snapshot {
        Ok(state) => {
            let queue_id = queue
                .as_deref()
                .map(|name| {
                    state
                        .queues
                        .iter()
                        .find(|queue| queue.id == name || queue.name.eq_ignore_ascii_case(name))
                        .map(|queue| queue.id.as_str())
                        .ok_or_else(|| Failure {
                            code: 3,
                            message: "Download queue not found.".into(),
                        })
                })
                .transpose()?;
            state
                .jobs
                .into_iter()
                .filter(|job| {
                    id.as_ref().is_none_or(|id| job.id == *id)
                        && status.is_none_or(|status| job.status == status)
                        && queue_id.is_none_or(|id| job.queue_id == id)
                })
                .collect::<Vec<_>>()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(Failure::unavailable(error.to_string())),
    };
    if show && jobs.is_empty() {
        return Err(Failure {
            code: 3,
            message: "Download not found.".into(),
        });
    }
    if json {
        let jobs: Vec<_> = jobs.into_iter().map(redact).collect();
        let json = serde_json::to_string_pretty(&serde_json::json!({ "version": 1, "jobs": jobs }))
            .map_err(|error| Failure::unavailable(error.to_string()))?;
        println!("{json}");
    } else {
        for job in jobs {
            println!("{}  {:<11}  {}", job.id, job.status.label(), job.name);
        }
    }
    Ok(())
}

fn redact(mut job: Job) -> Job {
    let strip = |address: &str| {
        validate_download_url(address).map_or_else(
            |_| String::new(),
            |mut url| {
                if let Some(canonical) = drift_core::youtube::youtube_url(&url) {
                    return canonical.to_string();
                }
                url.set_query(None);
                url.set_fragment(None);
                url.to_string()
            },
        )
    };
    job.url = strip(&job.url);
    job.mirrors = job.mirrors.iter().map(|mirror| strip(mirror)).collect();
    job
}

fn queues(
    directory: &Path,
    mut args: impl Iterator<Item = OsString>,
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
) -> Result<(), Failure> {
    match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("list") if args.next().is_none() => {
            let queues = match drift_store::read_queue_snapshot(directory) {
                Ok(state) => state.queues,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    vec![drift_core::DownloadQueue::main()]
                }
                Err(error) => return Err(Failure::unavailable(error.to_string())),
            };
            for queue in queues {
                let folder = queue.folder.as_deref().map_or_else(
                    || "default folder".into(),
                    |path| path.display().to_string(),
                );
                let active = queue
                    .active
                    .map_or_else(|| "global limit".into(), |count| format!("{count} active"));
                println!("{}  {}  {}  {}", queue.id, queue.name, active, folder);
            }
            Ok(())
        }
        Some("save") => {
            let name = utf8(required(&mut args, "queue name")?, "queue name")?;
            let mut folder = None;
            let mut active = None;
            while let Some(argument) = args.next() {
                match argument.to_str() {
                    Some("--folder") => {
                        folder = Some(PathBuf::from(required(&mut args, "--folder")?))
                    }
                    Some("--active") => active = Some(number(&mut args, "--active")?),
                    _ => {
                        return Err(Failure::usage(
                            "Use --folder or --active after the queue name.",
                        ));
                    }
                }
            }
            apply(
                execute,
                Command::SaveQueue {
                    name,
                    folder,
                    active,
                },
            )
        }
        _ => Err(Failure::usage(
            "Usage: drift queue list | drift queue save NAME [--folder DIR] [--active N]",
        )),
    }
}

fn categories(
    directory: &Path,
    mut args: impl Iterator<Item = OsString>,
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
) -> Result<(), Failure> {
    match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("list") if args.next().is_none() => {
            let settings = match drift_store::read_settings(directory) {
                Ok(settings) => settings,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(Failure::unavailable(error.to_string())),
            };
            for rule in settings.categories {
                println!(
                    "{}  {}  {}",
                    rule.name,
                    rule.queue_id,
                    rule.extensions.join(", ")
                );
            }
            Ok(())
        }
        Some("save") => {
            let name = utf8(required(&mut args, "category name")?, "category name")?;
            let mut rule = drift_core::CategoryRule {
                name,
                extensions: Vec::new(),
                queue_id: drift_core::main_queue_id(),
                folder: None,
            };
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--folder") => {
                        rule.folder = Some(PathBuf::from(required(&mut args, "--folder")?))
                    }
                    Some("--queue") => {
                        rule.queue_id = utf8(required(&mut args, "--queue")?, "queue name")?
                    }
                    Some("--extensions") => {
                        let input = utf8(required(&mut args, "--extensions")?, "file extensions")?;
                        rule.extensions = input.split(',').map(str::to_owned).collect();
                    }
                    _ => {
                        return Err(Failure::usage(
                            "Use --extensions, --queue, or --folder after the category name.",
                        ));
                    }
                }
            }
            if rule.extensions.is_empty() {
                return Err(Failure::usage("Supply file extensions with --extensions."));
            }
            apply(execute, Command::SaveCategory { rule })
        }
        _ => Err(Failure::usage(
            "Usage: drift category list | drift category save NAME --extensions CSV [--queue NAME] [--folder DIR]",
        )),
    }
}

fn parse_status(input: &str) -> Result<Status, Failure> {
    const STATUSES: [Status; 9] = [
        Status::Queued,
        Status::Downloading,
        Status::Pausing,
        Status::Paused,
        Status::Cancelling,
        Status::Cancelled,
        Status::Skipped,
        Status::Failed,
        Status::Completed,
    ];
    STATUSES
        .into_iter()
        .find(|status| status.label().eq_ignore_ascii_case(input))
        .ok_or_else(|| Failure::usage(format!("Unknown download status {input}.")))
}
