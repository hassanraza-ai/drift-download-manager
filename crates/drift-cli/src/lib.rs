//! File I/O for import/export stays in the invoking process. The desktop only
//! handles typed queue operations over a private local socket.
mod api;
mod lists;
pub use lists::import as import_links;
mod preferences;
mod socket;
use drift_engine::queue::{self, Action, Job, JobOptions, Queue, Status};
use serde::{Deserialize, Serialize};
use serde_json::json;
pub use socket::{Server, forward_launch};
use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
};

pub const HELP: &str = r#"Usage: drift [--portable] [COMMAND] [--json]
  add URL... [--queue NAME] [--category NAME] [--priority 0-10] [--folder DIR] [--later] [--name NAME] [--connections N]
      [--collision number|skip|replace] [--checksum sha256:HEX] [--mirror URL]... [--fastest-mirror] [--limit-kib N]
      [--stream] [--keep-tracks] [--mime TYPE] [--description TEXT] [--max-height N] [--record-seconds N [--record-kib N]]
      [--pac FILE | --proxy URL] [--proxy-login NAME] [--no-proxy LIST] [--referer URL] [--user-agent UA]
      [--header 'Accept: TYPE'] [--header 'Accept-Language: LANG'] [--login NAME]
  /d URL [/p DIR] [/f NAME] [/a | /q] [/n]    /a and /q save paused, /n is accepted
      [--ftp-active] [--ftp-ascii] [--ssh-user USER --ssh-host-key SHA256:BASE64|known_hosts [--ssh-login NAME]]
      [--connect-timeout SECONDS] [--stall-timeout SECONDS]
  batch PATTERN [--from N --to N] [--dry-run]
  login set NAME HTTPS_ORIGIN --stdin | login forget NAME
  login form NAME HTTPS_ACTION --stdin
  login set-sftp NAME SFTP_ORIGIN USER SHA256:BASE64 --stdin | login forget-sftp NAME
  dav COLLECTION_URL [--login NAME] [--json]
  ssh-check SFTP_FILE_URL [--trust SHA256:BASE64]
  ftp-list DIRECTORY_URL [--ftp-active] [--json]
  grab PROJECT.toml|PROJECT.json [--start|--resume] [--json]
  settings show | settings apply FILE     Read or patch local preferences as JSON
  settings choices                         List languages, shortcuts and history columns
  automation list | automation apply FILE
  schedule list | schedule add NAME FILE | schedule remove NAME
  speed --global RATE | speed --job ID RATE    RATE is 0, KiB/s or MiB/s
  serve [--port 0] [--token-file PATH]    Start the loopback API
  web-init                               Create private web enrollment files
  serve --remote --tls-cert FILE --tls-key FILE [--web-host NAME] [--web-port 0]
  list [--queue NAME] [--status STATUS] | show ID | status
  video-helper status|enable|disable   Use yt-dlp only for permitted videos under site terms
  inspect-stream URL [--login PROFILE] [--json]
  pause|resume|cancel|remove|finish-recording ID... | pause-all [--queue NAME] | resume-all [--queue NAME]
  import FILE [--format auto|json|csv|text|html|idm] [--dry-run] [--later]
  export FILE [--format json|csv|text|html] [--status STATUS] [--include-private-urls]
  diagnostics preview | save FILE | clear
  update check | apply [SIGNED_MANIFEST EXECUTABLE] | rollback   Linux portable builds
  browser-capture status|enable|disable   Automatic handoff for all browsers in this profile
  startup status|enable|disable   Manage start at login for this user
  --open [DRIFT_URI]   Show the desktop and review a deep link
  --review-file PATH   Review a single HTTP(S) shortcut or text file
  --help | --version
Without the desktop, add and resume run in the foreground. Use --later to save paused jobs.
Export and --dry-run remove queries and fragments by default. Use --include-private-urls for a private copy."#;

#[derive(Serialize, Deserialize)]
enum Command {
    Launch(Option<String>),
    VideoHelper(Option<bool>),
    Preferences(Option<preferences::Fields>),
    Automation(Option<Box<queue::automation::Automation>>),
    Schedule(String, Option<Box<queue::automation::Schedule>>),
    Speed(Option<String>, u64),
    Add {
        urls: Vec<String>,
        folder: Option<PathBuf>,
        later: bool,
        options: Box<JobOptions>,
    },
    List {
        queue_name: Option<String>,
        status: Option<String>,
        id: Option<String>,
    },
    QueueAction {
        name: Option<String>,
        start: bool,
    },
    Change {
        verb: String,
        ids: Vec<String>,
    },
}
#[derive(Default, Serialize, Deserialize)]
struct Reply {
    video_helper: Option<bool>,
    preferences: Option<preferences::Fields>,
    automation: Option<queue::automation::Automation>,
    jobs: Vec<Job>,
    ids: Vec<String>,
    error: Option<(u8, String)>,
}
type Failure = (u8, String);
type Result<T> = std::result::Result<T, Failure>;
fn usage(s: impl ToString) -> Failure {
    (2, s.to_string())
}
fn unavailable(s: impl ToString) -> Failure {
    (5, s.to_string())
}
fn execute(queue: &Queue, cmd: Command) -> Result<Reply> {
    let mut reply = Reply::default();
    match cmd {
        Command::Launch(_) => return Err(unavailable("The foreground CLI has no desktop window.")),
        Command::Preferences(patch) => {
            reply.preferences = Some(preferences::execute(queue, patch)?)
        }
        Command::VideoHelper(next) => {
            reply.video_helper = Some(queue.video_helper(next).map_err(change_error)?);
        }
        Command::Speed(job, kib) => {
            queue.speed(job, kib).map_err(change_error)?;
        }
        Command::Schedule(name, rule) => {
            queue
                .schedule(name, rule.map(|r| *r))
                .map_err(change_error)?;
            reply.automation = Some(queue.snapshot().1.automation);
        }
        Command::Automation(next) => {
            if let Some(next) = next {
                queue.automation(*next).map_err(usage)?;
            }
            reply.automation = Some(queue.snapshot().1.automation);
        }
        Command::Add {
            urls,
            folder,
            later,
            options,
        } => {
            let folder = folder.unwrap_or_else(|| queue.snapshot().1.folder);
            if urls.len() > 10000 || urls.iter().any(|s| s.contains(['\n', '\r'])) {
                return Err(usage("Invalid URL list"));
            }
            reply.ids = queue
                .enqueue(&urls.join("\n"), &folder, later, *options)
                .map_err(usage)?;
        }
        Command::List {
            status,
            id,
            queue_name,
        } => {
            reply.jobs = queue
                .snapshot()
                .0
                .into_iter()
                .filter(|j| {
                    status
                        .as_ref()
                        .is_none_or(|s| s.eq_ignore_ascii_case(j.status.label()))
                        && queue_name.as_ref().is_none_or(|name| j.queue() == name)
                        && id.as_ref().is_none_or(|v| *v == j.id)
                })
                .collect();
            if id.is_some() && reply.jobs.is_empty() {
                return Err((3, "Job not found".into()));
            }
        }
        Command::QueueAction { name, start } => {
            reply.ids = queue.change_queue(name, start).map_err(change_error)?;
        }
        Command::Change { verb, ids } => {
            if verb == "pause-all" || verb == "resume-all" {
                // Older clients used Change with an empty list for global actions.
                if !ids.is_empty() {
                    return Err(usage("Bulk actions do not accept job IDs"));
                }
                reply.ids = queue
                    .change_queue(None, verb == "resume-all")
                    .map_err(change_error)?;
                return Ok(reply);
            }
            let jobs = queue.snapshot().0;
            if ids.is_empty() {
                return Err(usage("Specify at least one job ID"));
            } else if ids.iter().any(|id| !jobs.iter().any(|j| j.id == *id)) {
                return Err((3, "Job not found".into()));
            }
            let action = match verb.as_str() {
                "pause" => Action::Pause,
                "resume" => Action::Resume,
                "remove" => Action::Remove,
                "cancel" => Action::Cancel,
                "finish-recording" => Action::FinishRecording,
                _ => return Err(usage("Unknown command")),
            };
            if jobs
                .iter()
                .filter(|j| ids.contains(&j.id))
                .any(|j| match action {
                    Action::FinishRecording => {
                        j.status != Status::Downloading
                            || !j.options.stream
                            || j.options.record_seconds.is_none()
                    }
                    Action::Remove => j.status.busy(),
                    Action::Resume if j.status == Status::Queued && j.retry.is_some() => false,
                    Action::Resume => !matches!(
                        j.status,
                        Status::Paused | Status::Failed | Status::Cancelled | Status::Unmerged
                    ),
                    Action::Pause => !matches!(j.status, Status::Queued | Status::Downloading),
                    Action::Cancel => matches!(
                        j.status,
                        Status::Completed
                            | Status::Unmerged
                            | Status::Skipped
                            | Status::Cancelled
                            | Status::Cancelling
                    ),
                })
            {
                return Err((4, "Action conflicts with current job status".into()));
            }
            queue.action(&ids, action).map_err(unavailable)?;
            reply.ids = ids;
        }
    }
    Ok(reply)
}

fn send(cmd: Command) -> Result<Reply> {
    drift_engine::startup::mark("command");
    let dir = queue::data_dir();
    if let Some(mut reply) = socket::forward(&dir, &cmd).map_err(unavailable)? {
        if let Some(error) = reply.error.take() {
            return Err(error);
        }
        return Ok(reply);
    }
    let run = matches!(
        &cmd,
        Command::Add { later: false, .. } | Command::QueueAction { start: true, .. }
    ) || matches!(&cmd,Command::Change{verb,..} if verb.starts_with("resume"));
    drift_engine::startup::mark("ipc");
    let queue = Queue::open_idle(&dir).map_err(unavailable)?;
    drift_engine::startup::mark("queue");
    let reply = execute(&queue, cmd)?;
    drift_engine::startup::mark("execute");
    if run && !reply.ids.is_empty() {
        queue.start();
        let _server = Server::start(&dir, queue.clone(), || {}).map_err(unavailable)?;
        queue
            .when_idle(&reply.ids)
            .recv()
            .map_err(unavailable)?
            .map_err(unavailable)?;
    }
    Ok(reply)
}

fn change_error(error: std::io::Error) -> Failure {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::AlreadyExists => (4, error.to_string()),
        ErrorKind::NotFound => (3, error.to_string()),
        ErrorKind::InvalidInput => usage(error),
        _ => unavailable(error),
    }
}

fn rate(text: &str) -> Result<u64> {
    let lower = text.to_ascii_lowercase();
    let unit = lower.strip_suffix("/s").unwrap_or(&lower);
    let (n, factor) = if let Some(n) = unit.strip_suffix("mib") {
        (n, 1024)
    } else {
        (unit.strip_suffix("kib").unwrap_or(unit), 1)
    };
    n.parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(factor))
        .filter(|v| *v <= 1_048_576)
        .ok_or_else(|| usage("Use 0, a KiB/s integer, or a rate like 500KiB or 2MiB."))
}

fn manage(args: &[String]) -> Result<()> {
    let json = args.last().is_some_and(|s| s == "--json");
    let parts = &args[1..args.len() - usize::from(json)];
    if args[0] == "speed" {
        let (id, value) = match parts {
            [key, n] if key == "--global" => (None, rate(n)?),
            [key, id, n] if key == "--job" => (Some(id.clone()), rate(n)?),
            _ => return Err(usage("Use speed --global RATE or speed --job ID RATE")),
        };
        send(Command::Speed(id.clone(), value))?;
        if json {
            println!("{}", json!({"schema":1,"job":id,"limit_kib":value}))
        } else if value == 0 {
            println!("Limit removed")
        } else {
            println!("{value} KiB/s")
        }
    } else {
        let cmd = match parts {
            [op] if op == "list" => Command::Automation(None),
            [op, name, path] if op == "add" => {
                use std::io::Read;
                let mut data = Vec::new();
                std::fs::File::open(path)
                    .map_err(usage)?
                    .take(65537)
                    .read_to_end(&mut data)
                    .map_err(usage)?;
                if data.len() > 65536 {
                    return Err(usage("Schedule exceeds 64 KiB."));
                }
                Command::Schedule(
                    name.clone(),
                    Some(Box::new(serde_json::from_slice(&data).map_err(usage)?)),
                )
            }
            [op, name] if op == "remove" => Command::Schedule(name.clone(), None),
            _ => {
                return Err(usage(
                    "Use schedule list, schedule add NAME FILE or schedule remove NAME",
                ));
            }
        };
        let schedules = send(cmd)?
            .automation
            .ok_or_else(|| unavailable("No schedule response."))?
            .schedules;
        if json {
            println!("{}", json!({"schema":1,"schedules":schedules}))
        } else {
            println!(
                "{}",
                serde_json::to_string_pretty(&schedules).map_err(usage)?
            )
        }
    }
    Ok(())
}

// Job arguments are persisted. Credentials belong in a named keyring profile.
fn public_header(network: &mut queue::Network, field: &str) -> Result<()> {
    let (key, value) = field
        .split_once(':')
        .ok_or_else(|| usage("Expected a header name and value"))?;
    let slot = match key.to_ascii_lowercase().as_str() {
        "accept" => &mut network.accept,
        "accept-language" => &mut network.accept_language,
        "referer" => &mut network.referer,
        "user-agent" => &mut network.user_agent,
        _ => {
            return Err(usage(
                "Use Accept, Accept-Language, Referer or User-Agent. For credentials use --login.",
            ));
        }
    };
    if slot.is_some() || value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(usage("Duplicate or invalid HTTP header"));
    }
    *slot = Some(value.trim().to_owned());
    Ok(())
}

pub fn run(args: Vec<String>) -> Result<()> {
    if args.first().is_some_and(|s| s == "ssh-check") {
        let (file, trust) = match &args[1..] {
            [file] => (file, None),
            [file, flag, pin] if flag == "--trust" => (file, Some(pin)),
            _ => return Err(usage("Use ssh-check SFTP_FILE_URL [--trust SHA256:BASE64]")),
        };
        let endpoint = drift_engine::hosts::Endpoint::parse(file).map_err(usage)?;
        let review = endpoint.check().map_err(unavailable)?;
        println!("{} {}", endpoint.label(), review.fingerprint());
        if let Some(pin) = trust {
            if *pin != review.fingerprint() {
                return Err(unavailable("Fingerprint mismatch. No key was saved."));
            }
            review.remember().map_err(unavailable)?;
            println!("Verified and saved in Drift known_hosts.");
        } else if review.known() {
            println!("Matches Drift known_hosts.");
        } else {
            println!("Unknown host. Verify the fingerprint separately before using --trust.");
        }
        return Ok(());
    }
    if args == ["web-init"] {
        return api::enroll();
    }
    if args.first().is_some_and(|s| s == "serve") {
        return api::serve(&args[1..]);
    }
    if args
        .first()
        .is_some_and(|s| matches!(s.as_str(), "speed" | "schedule"))
    {
        return manage(&args);
    }
    if args.first().is_some_and(|s| s == "login") {
        use drift_engine::auth;
        use std::io::IsTerminal;
        match &args[1..] {
            [op, name, origin, flag]
                if matches!(op.as_str(), "set" | "form") && flag == "--stdin" =>
            {
                let url = queue::validate_url(origin).map_err(usage)?;
                if std::io::stdin().is_terminal() {
                    return Err(usage(
                        "Pipe login JSON from a secret manager. Interactive input would echo the secret.",
                    ));
                }
                if op == "form" {
                    auth::sign_in(name, &url, std::io::stdin().lock()).map_err(unavailable)?;
                } else {
                    auth::save(name, &url, std::io::stdin().lock()).map_err(unavailable)?;
                }
            }
            [op, name, origin, user, pin, flag] if op == "set-sftp" && flag == "--stdin" => {
                if std::io::stdin().is_terminal() {
                    return Err(usage("Pipe an SFTP password from a secret manager."));
                }
                auth::ssh::save(name, origin, user, pin, std::io::stdin().lock())
                    .map_err(unavailable)?;
            }
            [op, name] if op == "forget-sftp" => auth::ssh::forget(name).map_err(unavailable)?,
            [op, name] if op == "forget" => auth::forget(name).map_err(unavailable)?,
            _ => {
                return Err(usage(
                    "Use login set NAME HTTPS_ORIGIN --stdin or login forget NAME",
                ));
            }
        }
        return Ok(());
    }
    if args
        .first()
        .is_some_and(|s| matches!(s.as_str(), "dav" | "ftp-list"))
    {
        let ftp = args[0] == "ftp-list";
        let json = args.last().is_some_and(|s| s == "--json");
        let (url, login, active) = match &args[1..args.len() - usize::from(json)] {
            [url] => (url, None, false),
            [url, flag] if ftp && flag == "--ftp-active" => (url, None, true),
            [url, flag, name] if !ftp && flag == "--login" => (url, Some(name.clone()), false),
            _ if ftp => return Err(usage("Use ftp-list DIRECTORY_URL [--ftp-active] [--json]")),
            _ => return Err(usage("Use dav COLLECTION_URL [--login NAME] [--json]")),
        };
        let entries = if ftp {
            drift_engine::listing::list_with_mode(url, active)
        } else {
            drift_engine::dav::list(url, login)
        }
        .map_err(unavailable)?;
        if json {
            println!("{}", serde_json::to_string(&entries).map_err(unavailable)?);
        } else {
            for item in entries {
                println!("{}", item.url);
            }
        }
        return Ok(());
    }
    if args.first().is_some_and(|s| s == "grab") {
        use drift_grabber::OpenMode;
        let help = "Use grab PROJECT.toml|PROJECT.json [--start|--resume] [--json]";
        let path = Path::new(args.get(1).ok_or_else(|| usage(help))?);
        let mut mode = OpenMode::StartOrResume;
        let mut json = false;
        for flag in &args[2..] {
            match flag.as_str() {
                "--json" if !json => json = true,
                "--start" if mode == OpenMode::StartOrResume => mode = OpenMode::Start,
                "--resume" if mode == OpenMode::StartOrResume => mode = OpenMode::Resume,
                _ => return Err(usage(help)),
            }
        }
        let text = std::fs::read_to_string(path).map_err(usage)?;
        let project = if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        {
            // A parser excerpt can include a private seed URL.
            toml::from_str(&text).map_err(|error| {
                let line = error
                    .span()
                    .and_then(|span| text.get(..span.start))
                    .map_or(1, |prefix| {
                        prefix.bytes().filter(|b| *b == b'\n').count() + 1
                    });
                usage(format!(
                    "Invalid TOML project near line {line}. Check field names and types."
                ))
            })?
        } else {
            serde_json::from_str(&text).map_err(|error| {
                usage(format!(
                    "Invalid JSON project near line {}. Check field names and types.",
                    error.line()
                ))
            })?
        };
        let result = drift_grabber::run_with_mode(
            &project,
            mode,
            &std::sync::atomic::AtomicBool::new(false),
            |progress| {
                if !json {
                    eprint!(
                        "\rSaved {}  Pending {}  Failed {}  Skipped {}  Bytes {}    ",
                        progress.done,
                        progress.pending,
                        progress.failed,
                        progress.skipped,
                        progress.bytes
                    );
                }
            },
        )
        .map_err(unavailable)?;
        if json {
            let mut value = serde_json::to_value(&result).map_err(unavailable)?;
            value["schema"] = json!(1);
            println!("{value}");
        } else {
            eprintln!();
        }
        if result.failed > 0 {
            return Err(unavailable(
                "Some pages failed. Review report.json and run again to retry.",
            ));
        }
        return Ok(());
    }
    let mut args = args.into_iter();
    let mut verb = args.next().ok_or_else(|| usage(HELP))?;
    if verb.eq_ignore_ascii_case("/d") {
        verb = "/d".into();
    }
    let mut items = Vec::new();
    let (mut folder, mut status, mut format, mut from, mut to) = (None, None, None, None, None);
    let (mut later, mut dry, mut json) = (false, false, false);
    let mut private_urls = false;
    let mut options = JobOptions::default();
    while let Some(mut arg) = args.next() {
        if verb == "/d" && arg.starts_with('/') {
            arg.make_ascii_lowercase();
        }
        let mut next = || {
            args.next()
                .ok_or_else(|| usage(format!("Missing value for {arg}")))
        };
        match arg.as_str() {
            "--json" => json = true,
            "--later" => later = true,
            "/a" | "/q" if verb == "/d" => later = true,
            "--header" if matches!(verb.as_str(), "add" | "/d" | "batch" | "import") => {
                public_header(&mut options.network, &next()?)?
            }
            "--dry-run" => dry = true,
            "--include-private-urls" => private_urls = true,
            "--status" => status = Some(next()?),
            "--format" => format = Some(next()?),
            "--from" => from = Some(next()?),
            "--to" => to = Some(next()?),
            "--folder" => folder = Some(std::path::absolute(next()?).map_err(usage)?),
            "/p" if verb == "/d" => folder = Some(std::path::absolute(next()?).map_err(usage)?),
            "--collision" => {
                options.collision = match next()?.as_str() {
                    "skip" => queue::Collision::Skip,
                    "number" => queue::Collision::Number,
                    "replace" => queue::Collision::Replace,
                    _ => return Err(usage("Choose number, skip or replace")),
                }
            }
            "--name" => options.name = Some(next()?),
            "/f" if verb == "/d" => options.name = Some(next()?),
            "--connections" => options.connections = Some(next()?.parse().map_err(usage)?),
            "--checksum" => options.checksum = Some(next()?.to_ascii_lowercase()),
            "--queue" => options.queue = Some(next()?),
            "--description" => options.description = next()?.trim().to_owned(),
            "--mime" => options.mime_type = Some(next()?.to_ascii_lowercase()),
            "--category" => options.category = Some(next()?),
            "--priority" => options.priority = next()?.parse().map_err(usage)?,
            "--stream" => options.stream = true,
            "--keep-tracks" => {
                options.stream = true;
                options.keep_tracks = true;
            }
            "--record-kib" => options.record_kib = Some(next()?.parse().map_err(usage)?),
            "--record-seconds" => {
                options.stream = true;
                options.record_seconds = Some(next()?.parse().map_err(usage)?);
            }
            "--max-height" => {
                options.stream = true;
                options.max_height = Some(next()?.parse().map_err(usage)?);
            }
            "--login" => options.network.login = Some(next()?),
            "--ftp-active" => options.network.ftp_active = true,
            "--ftp-ascii" => options.network.ftp_ascii = true,
            "--ssh-login" => options.network.ssh_login = Some(next()?),
            "--ssh-user" => options.network.ssh_user = Some(next()?),
            "--ssh-host-key" => options.network.ssh_host_key = Some(next()?),
            "--proxy-login" => options.network.proxy_login = Some(next()?),
            "--pac" => {
                use std::io::Read;
                if options.network.pac.is_some() {
                    return Err(usage("Use one PAC file per job."));
                }
                let path = next()?;
                let max = drift_engine::pac::MAX_BYTES;
                let meta = std::fs::metadata(&path).map_err(usage)?;
                if !meta.is_file() || meta.len() > max as u64 {
                    return Err(usage("Use a local PAC file up to 16 KiB."));
                }
                let mut policy = String::new();
                std::fs::File::open(path)
                    .map_err(usage)?
                    .take(max as u64 + 1)
                    .read_to_string(&mut policy)
                    .map_err(usage)?;
                drift_engine::pac::validate(&policy).map_err(usage)?;
                options.network.pac = Some(policy);
            }
            "--proxy" => options.network.proxy = Some(next()?),
            "--no-proxy" => options.network.no_proxy = Some(next()?),
            "--referer" => public_header(&mut options.network, &format!("Referer: {}", next()?))?,
            "--user-agent" => {
                public_header(&mut options.network, &format!("User-Agent: {}", next()?))?
            }
            "--limit-kib" => {
                options.network.limit = next()?
                    .parse::<u64>()
                    .map_err(usage)?
                    .checked_mul(1024)
                    .ok_or_else(|| usage("Rate exceeds limit"))?
            }
            "--connect-timeout" => {
                options.network.connect_seconds = Some(next()?.parse().map_err(usage)?)
            }
            "--stall-timeout" => {
                options.network.stall_seconds = Some(next()?.parse().map_err(usage)?)
            }
            "--mirror" => options.mirrors.push(next()?),
            "--fastest-mirror" => options.fastest_mirror = true,
            "/n" if verb == "/d" => (),
            s if s.starts_with('-') => return Err(usage(format!("Unknown option {s}"))),
            _ => items.push(arg),
        }
    }
    let one = || {
        if items.len() == 1 {
            Ok(items[0].clone())
        } else {
            Err(usage("Expected one argument"))
        }
    };
    if dry && !matches!(verb.as_str(), "import" | "batch" | "add" | "/d") {
        return Err(usage("Dry run requires add, import or batch"));
    }
    if private_urls && !(dry || verb == "export") {
        return Err(usage("Private URLs require export or --dry-run"));
    }
    let visible = |s: &str| {
        if private_urls {
            s.to_owned()
        } else {
            s.split(['?', '#']).next().unwrap_or_default().to_owned()
        }
    };
    let mut export = None;
    options.explicit_folder = folder.is_some();
    let cmd = match verb.as_str() {
        "inspect-stream" => {
            let choices = drift_engine::video::stream::inspect(
                &one()?,
                &options.network,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .map_err(unavailable)?;
            if json {
                println!(
                    "{}",
                    json!({"schema":1,"format":choices.format,"live_playlist":choices.live,"heights":choices.heights})
                );
            } else {
                println!(
                    "{}{}",
                    choices.format,
                    if choices.live && choices.format == "DASH" {
                        " live manifest"
                    } else if choices.live {
                        " live media playlist"
                    } else {
                        ""
                    }
                );
                if choices.heights.is_empty() {
                    println!("No alternative heights advertised.");
                }
                for height in choices.heights {
                    println!("{height}p");
                }
            }
            return Ok(());
        }
        "settings" if items == ["choices"] => {
            println!("{}", preferences::choices());
            return Ok(());
        }
        "settings" => preferences::parse(&items)?,
        "video-helper" => Command::VideoHelper(match items.as_slice() {
            [op] if op == "status" => None,
            [op] if op == "enable" => Some(true),
            [op] if op == "disable" => Some(false),
            _ => return Err(usage("Use video-helper status, enable or disable.")),
        }),
        "automation" => {
            let config = match items.as_slice() {
                [op] if op == "list" => None,
                [op, file] if op == "apply" => Some(Box::new(
                    serde_json::from_slice(&std::fs::read(file).map_err(usage)?).map_err(usage)?,
                )),
                _ => return Err(usage("Use automation list or automation apply FILE")),
            };
            Command::Automation(config)
        }
        "add" | "/d" | "batch" | "import" => {
            let urls = match verb.as_str() {
                "batch" => queue::batch::expand(&one()?, from.as_deref().zip(to.as_deref()))
                    .map_err(usage)?,
                "import" => lists::import(Path::new(&one()?), format.as_deref()).map_err(usage)?,
                _ => items,
            };
            if verb == "/d" && urls.len() != 1 {
                return Err(usage("Use /d with one URL"));
            }
            drift_engine::validate_network(&options.network).map_err(usage)?;
            if urls.is_empty() {
                return Err(usage("No URLs"));
            }
            for s in &urls {
                queue::transfer_url(s).map_err(usage)?;
            }
            if dry {
                let urls = urls.iter().map(|url| visible(url)).collect::<Vec<_>>();
                if json {
                    println!("{}", json!({"schema":1,"urls":urls}))
                } else {
                    println!("{}", urls.join("\n"))
                }
                return Ok(());
            }
            if options.network.ssh_host_key.as_deref() == Some("known_hosts") {
                let endpoint =
                    drift_engine::hosts::Endpoint::batch(urls.iter().map(String::as_str))
                        .map_err(usage)?;
                let pin = endpoint
                    .saved()
                    .map_err(unavailable)?
                    .ok_or_else(|| usage("Unknown SFTP host. Check the server using ssh-check."))?;
                options.network.ssh_host_key = Some(pin);
            }
            Command::Add {
                urls,
                folder,
                later,
                options: Box::new(options),
            }
        }
        "list" | "status" | "show" | "export" => {
            if verb == "export" {
                export = Some(PathBuf::from(one()?));
            }
            let id = if verb == "show" { Some(one()?) } else { None };
            Command::List {
                status,
                id,
                queue_name: options.queue,
            }
        }
        "pause-all" | "resume-all" => {
            if !items.is_empty() || status.is_some() || options.category.is_some() {
                return Err(usage(
                    "Use pause-all or resume-all with optional --queue NAME",
                ));
            }
            Command::QueueAction {
                name: options.queue,
                start: verb == "resume-all",
            }
        }
        "finish-recording" | "pause" | "resume" | "cancel" | "remove" => Command::Change {
            verb: verb.clone(),
            ids: items,
        },
        _ => return Err(usage(HELP)),
    };
    let mut reply = send(cmd)?;
    if let Some(enabled) = reply.video_helper {
        if json {
            println!("{}", json!({"schema":1, "video_helper":enabled}));
        } else if enabled {
            println!(
                "External video helper enabled. Only download videos you have permission to save under the site's terms."
            );
        } else {
            println!("External video helper disabled.");
        }
        return Ok(());
    }
    if let Some(fields) = reply.preferences {
        println!("{}", serde_json::to_string_pretty(&fields).map_err(usage)?);
        return Ok(());
    }
    if let Some(config) = reply.automation {
        println!("{}", serde_json::to_string_pretty(&config).map_err(usage)?);
        return Ok(());
    }
    if let Some(path) = export {
        queue::portable::check(&path).map_err(usage)?;
        let urls = reply
            .jobs
            .iter()
            .map(|j| visible(&j.url))
            .collect::<Vec<_>>();
        if reply.jobs.iter().zip(&urls).any(|(j, url)| &j.url != url) {
            eprintln!("Queries and fragments omitted. Some links may need refreshing.");
        }
        let data = lists::encode(&path, format.as_deref(), &urls).map_err(usage)?;
        let mut opts = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .create_new(true)
            .write(true)
            .open(path)
            .map_err(|e| (4, e.to_string()))?;
        file.write_all(&data)
            .and_then(|_| file.sync_all())
            .map_err(unavailable)?;
        if json {
            println!("{}", json!({"schema":1,"count":urls.len()}))
        }
    } else if json {
        for job in &mut reply.jobs {
            job.url = visible(&job.url);
            job.options.mirrors.clear();
            job.options.network = Default::default();
        }
        println!("{}", json!({"schema":1,"jobs":reply.jobs,"ids":reply.ids}))
    } else if verb == "status" {
        println!(
            "{} jobs, {} active",
            reply.jobs.len(),
            reply.jobs.iter().filter(|j| j.status.busy()).count()
        );
    } else {
        for j in reply.jobs {
            println!("{}\t{}\t{}\t{}", j.id, j.status.label(), j.received, j.name);
            if j.status == Status::Unmerged {
                eprintln!("{}  {}", j.id, j.error);
            }
            if let Some(message) = j.retry_notice() {
                eprintln!("{}  {message}", j.id);
            }
            if let Some(message) = j.range_notice() {
                eprintln!("{}  {message}", j.id);
            }
        }
        for id in reply.ids {
            println!("{id}")
        }
    }
    Ok(())
}
