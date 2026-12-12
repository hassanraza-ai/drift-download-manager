use crate::commands::{self, Profile};
use drift_cli::Failure;
use drift_core::{Action, EngineSnapshot, Job, Status};
use drift_engine::EngineHandle;
use drift_ipc::commands::{Command, MAX_MESSAGE, Reply};
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Method, Request, Response, StatusCode as Code,
    body::{Body as _, Bytes, Frame, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    net::TcpListener,
    sync::Semaphore,
    time::{sleep, timeout},
};
use uuid::Uuid;

type Body = UnsyncBoxBody<Bytes, Infallible>;
const REQUEST_TIME: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Options {
    port: u16,
    token_file: Option<PathBuf>,
}

impl Options {
    pub(crate) fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, Failure> {
        let usage = || Failure::usage("Use drift serve [--port PORT] [--token-file PATH].");
        let mut options = Self::default();
        let mut port_set = false;
        while let Some(flag) = args.next() {
            match flag.to_str() {
                Some("--port") if !port_set => {
                    options.port = args
                        .next()
                        .and_then(|value| value.to_str()?.parse().ok())
                        .ok_or_else(usage)?;
                    port_set = true;
                }
                Some("--token-file") if options.token_file.is_none() => {
                    options.token_file = Some(args.next().ok_or_else(usage)?.into());
                }
                _ => return Err(usage()),
            }
        }
        Ok(options)
    }
}

pub(crate) fn run(profile: Profile, options: Options) -> Result<(), Failure> {
    let failure = |error: io::Error| Failure::unavailable(error.to_string());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(4)
        .build()
        .map_err(failure)?;
    runtime.block_on(serve(profile, options)).map_err(failure)
}

async fn serve(profile: Profile, options: Options) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port)).await?;
    let address = listener.local_addr()?;
    let token_file = match options.token_file {
        Some(path) => std::path::absolute(path)?,
        None => {
            drift_store::prepare_stage(&profile.directory).map_err(io::Error::other)?;
            profile
                .directory
                .join(format!("api-{}.token", Uuid::new_v4().simple()))
        }
    };
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let token_file = TokenFile::create(token_file, &token)?;
    let engine = profile.open(true)?;
    #[cfg(any(unix, windows))]
    let command_server = match commands::Server::start(
        &profile.endpoint,
        engine.clone(),
        commands::ServerMode::Headless,
    ) {
        Ok(server) => Some(server),
        Err(error) => {
            eprintln!("Drift CLI integration: {error}");
            None
        }
    };
    let api = Arc::new(Api {
        engine: engine.clone(),
        authority: address.to_string(),
        localhost: format!("localhost:{}", address.port()),
        authorization: format!("Bearer {token}"),
        rate: Mutex::new((Instant::now(), 0)),
        subscriptions: Arc::new(Semaphore::new(8)),
    });
    println!(
        "{}",
        json!({"address": format!("http://{address}"), "token_file": token_file.0})
    );
    io::stdout().flush()?;

    let capacity = Arc::new(Semaphore::new(64));
    let stopping = tokio::signal::ctrl_c();
    tokio::pin!(stopping);
    let mut connections = tokio::task::JoinSet::new();
    let outcome = loop {
        tokio::select! {
            result = &mut stopping => break result,
            _ = connections.join_next(), if !connections.is_empty() => {}
            socket = listener.accept() => {
                let (socket, _) = match socket {
                    Ok(socket) => socket,
                    Err(error) => break Err(error),
                };
                let Ok(permit) = capacity.clone().try_acquire_owned() else {
                    continue;
                };
                let api = api.clone();
                connections.spawn(async move {
                    let _permit = permit;
                    let _ = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(REQUEST_TIME)
                        .max_buf_size(32 * 1024)
                        .serve_connection(TokioIo::new(socket), service_fn(move |request| {
                            let api = api.clone();
                            async move { Ok::<_, Infallible>(api.respond(request).await) }
                        }))
                        .await;
                });
            }
        }
    };
    connections.shutdown().await;
    #[cfg(any(unix, windows))]
    drop(command_server);
    engine.begin_close();
    while !engine.finish_close()? {
        sleep(Duration::from_millis(25)).await;
    }
    outcome
}

struct Api {
    engine: EngineHandle,
    authority: String,
    localhost: String,
    authorization: String,
    rate: Mutex<(Instant, u32)>,
    subscriptions: Arc<Semaphore>,
}

impl Api {
    async fn respond(&self, request: Request<Incoming>) -> Response<Body> {
        let headers = request.headers();
        let host = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok());
        if !matches!(host, Some(host) if host == self.authority || host == self.localhost)
            || headers.contains_key(header::ORIGIN)
            || request.uri().authority().is_some()
        {
            return error(
                Code::FORBIDDEN,
                "Use the local API address without a browser origin.",
            );
        }
        if !headers.get(header::AUTHORIZATION).is_some_and(|value| {
            value.as_bytes().len() == self.authorization.len()
                && value
                    .as_bytes()
                    .iter()
                    .zip(self.authorization.bytes())
                    .fold(0, |difference, (&left, right)| difference | (left ^ right))
                    == 0
        }) {
            let mut response = error(Code::UNAUTHORIZED, "A bearer token is required.");
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, "Bearer".parse().unwrap());
            return response;
        }
        {
            let mut rate = self.rate.lock().unwrap();
            if rate.0.elapsed() >= Duration::from_secs(1) {
                *rate = (Instant::now(), 0);
            }
            if rate.1 >= 100 {
                return error(Code::TOO_MANY_REQUESTS, "Rate limit exceeded.");
            }
            rate.1 += 1;
        }
        if request.body().size_hint().lower() > MAX_MESSAGE as u64 {
            return error(Code::PAYLOAD_TOO_LARGE, "Requests are limited to 1 MiB.");
        }
        if request.method() == Method::POST && request.uri().path() == "/v1/jobs" {
            return self.add(request).await;
        }
        if request.body().size_hint().exact() != Some(0) {
            return error(
                Code::BAD_REQUEST,
                "This endpoint does not accept a request body.",
            );
        }
        match (request.method(), request.uri().path()) {
            (&Method::GET, "/v1/events") => self.events(),
            (&Method::GET, path) => self.read(path),
            (&Method::POST | &Method::DELETE, path) => {
                let Some((id, action)) = job_route(request.method(), path) else {
                    return error(Code::NOT_FOUND, "Endpoint not found.");
                };
                self.command(
                    Command::Act {
                        ids: vec![id.to_owned()],
                        action,
                        all: false,
                    },
                    Code::OK,
                )
                .await
            }
            _ => error(Code::NOT_FOUND, "Endpoint not found."),
        }
    }

    fn read(&self, path: &str) -> Response<Body> {
        let receiver = self.engine.subscribe();
        let snapshot = receiver.borrow().clone();
        let value = match path {
            "/v1/health" => {
                json!({"ok": snapshot.storage_error.is_none() && snapshot.save_error.is_empty(), "version": env!("CARGO_PKG_VERSION")})
            }
            "/v1/jobs" => json!({"jobs": job_list(&snapshot)}),
            "/v1/queues" => json!({"queues": snapshot.queues}),
            "/v1/schedules" => json!({"schedules": snapshot.settings.schedules}),
            "/v1/settings" => json!({"settings": snapshot.settings}),
            "/v1/stats" => {
                let active = snapshot
                    .jobs
                    .iter()
                    .filter(|job| job.status == Status::Downloading);
                json!({"downloads": snapshot.jobs.len(), "active": active.clone().count(),
                    "bytes_per_second": active.map(|job| job.rate).sum::<f64>()})
            }
            _ => {
                let Some(job) = path.strip_prefix("/v1/jobs/").and_then(|id| {
                    snapshot
                        .jobs
                        .iter()
                        .find(|job| job.id == id && !job.browser_reserved)
                }) else {
                    return error(Code::NOT_FOUND, "Endpoint or download not found.");
                };
                json!({"job": job_json(job)})
            }
        };
        json_response(Code::OK, value)
    }

    async fn add(&self, request: Request<Incoming>) -> Response<Body> {
        if request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            != Some("application/json")
        {
            return error(
                Code::UNSUPPORTED_MEDIA_TYPE,
                "Use application/json for a new download.",
            );
        }
        let collected = timeout(
            REQUEST_TIME,
            Limited::new(request.into_body(), MAX_MESSAGE).collect(),
        )
        .await;
        let bytes = match collected {
            Ok(Ok(body)) => body.to_bytes(),
            Ok(Err(failure)) if failure.is::<http_body_util::LengthLimitError>() => {
                return error(Code::PAYLOAD_TOO_LARGE, "Requests are limited to 1 MiB.");
            }
            Ok(Err(_)) => return error(Code::BAD_REQUEST, "Could not read the request."),
            Err(_) => return error(Code::REQUEST_TIMEOUT, "The request took too long."),
        };
        let Ok(add) = serde_json::from_slice::<Add>(&bytes) else {
            return error(Code::BAD_REQUEST, "Invalid download payload.");
        };
        self.command(
            Command::Add {
                links: add.links,
                folder: None,
                queue: add.queue,
                mirrors: add.mirrors,
                later: add.later,
                checksum: add.checksum,
                video_height: add.video_height,
            },
            Code::CREATED,
        )
        .await
    }

    async fn command(&self, command: Command, success: Code) -> Response<Body> {
        let engine = self.engine.clone();
        match tokio::task::spawn_blocking(move || commands::execute(&engine, command)).await {
            Ok(Reply {
                error: None, ids, ..
            }) => json_response(success, json!({"ids": ids})),
            Ok(Reply {
                error: Some(message),
                code,
                ..
            }) => {
                let status = match code {
                    2 => Code::BAD_REQUEST,
                    3 => Code::NOT_FOUND,
                    _ => Code::CONFLICT,
                };
                error(status, &message)
            }
            Err(_) => error(Code::INTERNAL_SERVER_ERROR, "The download command failed."),
        }
    }

    fn events(&self) -> Response<Body> {
        let Ok(permit) = self.subscriptions.clone().try_acquire_owned() else {
            return error(Code::TOO_MANY_REQUESTS, "Too many active event streams.");
        };
        let stream = futures_util::stream::unfold(
            (self.engine.subscribe(), true, permit),
            |(mut receiver, first, permit)| async move {
                let event = if first {
                    true
                } else {
                    match timeout(Duration::from_secs(15), receiver.changed()).await {
                        Ok(Ok(())) => true,
                        Err(_) => false,
                        Ok(Err(_)) => return None,
                    }
                };
                let data = if event {
                    let snapshot = receiver.borrow_and_update().clone();
                    format!(
                        "event: jobs\ndata: {{\"schema\":1,\"jobs\":{}}}\n\n",
                        Value::Array(job_list(&snapshot))
                    )
                } else {
                    ": keep-alive\n\n".to_owned()
                };
                Some((
                    Ok::<_, Infallible>(Frame::data(Bytes::from(data))),
                    (receiver, false, permit),
                ))
            },
        );
        response(
            Code::OK,
            "text/event-stream",
            StreamBody::new(stream).boxed_unsync(),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    links: Vec<String>,
    queue: Option<String>,
    #[serde(default)]
    mirrors: Vec<String>,
    #[serde(default)]
    later: bool,
    checksum: Option<String>,
    video_height: Option<u16>,
}

fn job_route<'a>(method: &Method, path: &'a str) -> Option<(&'a str, Action)> {
    let job = path.strip_prefix("/v1/jobs/")?;
    match (method, job.split_once('/')) {
        (&Method::DELETE, None) => Some((job, Action::Remove)),
        (&Method::POST, Some((id, "pause"))) => Some((id, Action::Pause)),
        (&Method::POST, Some((id, "resume" | "retry"))) => Some((id, Action::Resume)),
        _ => None,
    }
}

fn job_list(snapshot: &EngineSnapshot) -> Vec<Value> {
    snapshot
        .jobs
        .iter()
        .filter(|job| !job.browser_reserved)
        .map(job_json)
        .collect()
}

fn job_json(job: &Job) -> Value {
    json!({"id": job.id, "name": job.name, "queue_id": job.queue_id, "status": job.status,
        "received": job.received, "total": job.total, "bytes_per_second": job.rate})
}

fn error(status: Code, message: &str) -> Response<Body> {
    json_response(status, json!({"error": message}))
}

fn json_response(status: Code, mut value: Value) -> Response<Body> {
    value["schema"] = json!(1);
    response(
        status,
        "application/json",
        Full::new(Bytes::from(value.to_string())).boxed_unsync(),
    )
}

fn response(status: Code, content_type: &'static str, body: Body) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store")
        .header("x-content-type-options", "nosniff")
        .body(body)
        .expect("valid response headers")
}

struct TokenFile(PathBuf);

impl TokenFile {
    fn create(path: PathBuf, token: &str) -> io::Result<Self> {
        let mut file = create_private(&path)?;
        let private = Self(path);
        let result = check_privacy(&file)
            .and_then(|()| writeln!(file, "{token}"))
            .and_then(|()| file.sync_all());
        drop(file);
        result?;
        Ok(private)
    }
}

impl Drop for TokenFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

#[cfg(unix)]
fn check_privacy(file: &File) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    if file.metadata()?.mode() & 0o077 == 0 {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Choose a token location that supports private file permissions.",
    ))
}

#[cfg(windows)]
fn create_private(path: &Path) -> io::Result<File> {
    commands::create_private_file(path)
}

#[cfg(windows)]
fn check_privacy(file: &File) -> io::Result<()> {
    use std::{os::windows::io::AsRawHandle, ptr::null_mut};
    use windows_sys::Win32::{
        Storage::FileSystem::GetVolumeInformationByHandleW,
        System::SystemServices::FILE_PERSISTENT_ACLS,
    };

    let mut flags = 0;
    let result = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    if flags & FILE_PERSISTENT_ACLS != 0 {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Choose a token location that supports private file permissions.",
    ))
}

#[cfg(not(any(unix, windows)))]
fn create_private(_: &Path) -> io::Result<File> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(not(any(unix, windows)))]
fn check_privacy(_: &File) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(test)]
mod tests;
