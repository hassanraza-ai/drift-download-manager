//! Explicit foreground API. All routes require a per-process bearer token.
//! No browser access, arbitrary output paths, shell commands or remote listener.
mod projects;
mod web;
use super::{Command, Job, Queue, Server, Status, execute, queue, unavailable, usage};
use futures_util::stream;
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Frame, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    convert::Infallible,
    fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::{sync::Semaphore, time::timeout};
use uuid::Uuid;
pub(super) use web::enroll;

type Body = UnsyncBoxBody<Bytes, Infallible>;
type Reply = Response<Body>;
const LIMIT: usize = 1 << 20;

struct Token {
    path: PathBuf,
    value: String,
}
impl Token {
    fn issue(path: PathBuf) -> io::Result<Self> {
        queue::portable::check(&path)?;
        let mut file = drift_ipc::local::private_file(&path)?;
        let value = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        file.write_all(value.as_bytes())?;
        file.sync_all()?;
        Ok(Self { path, value })
    }
}
impl Drop for Token {
    fn drop(&mut self) {
        use std::io::Read;
        let mut bytes = Vec::new();
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() == 64)
            && fs::File::open(&self.path)
                .and_then(|f| f.take(65).read_to_end(&mut bytes))
                .is_ok()
            && bytes == self.value.as_bytes()
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
struct State {
    auth: String,
    host: String,
    queue: Queue,
    events: queue::Events,
    requests: Mutex<VecDeque<Instant>>,
    probes: Arc<Semaphore>,
    projects: projects::Projects,
}
impl State {
    fn allowed(&self) -> bool {
        let mut times = self.requests.lock().unwrap();
        let now = Instant::now();
        while times
            .front()
            .is_some_and(|v| now.duration_since(*v) >= Duration::from_secs(1))
        {
            times.pop_front();
        }
        if times.len() >= 100 {
            return false;
        }
        times.push_back(now);
        true
    }
}

pub(super) fn serve(args: &[String]) -> super::Result<()> {
    let dir = queue::data_dir();
    let mut port = None;
    let mut path = None;
    let mut web = web::Options::default();
    let mut flags = args.iter();
    while let Some(flag) = flags.next() {
        let mut value = || {
            flags
                .next()
                .ok_or_else(|| usage("Missing argument to serve."))
        };
        match flag.as_str() {
            "--port" if port.is_none() => port = Some(value()?.parse::<u16>().map_err(usage)?),
            "--token-file" if path.is_none() => {
                path = Some(std::path::absolute(value()?).map_err(usage)?)
            }
            "--remote" if !web.enabled => web.enabled = true,
            "--tls-cert" if web.cert.is_none() => web.cert = Some(value()?.into()),
            "--tls-key" if web.key.is_none() => web.key = Some(value()?.into()),
            "--web-host" if web.host.is_none() => web.host = Some(value()?.clone()),
            "--web-port" if web.port.is_none() => web.port = Some(value()?.parse().map_err(usage)?),
            _ => {
                return Err(usage(
                    "Unknown or duplicate serve option. See drift --help.",
                ));
            }
        }
    }
    let web = web.open(&dir)?;
    let queue = Queue::open_idle(&dir).map_err(unavailable)?;
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port.unwrap_or(0)))
        .map_err(unavailable)?;
    listener.set_nonblocking(true).map_err(unavailable)?;
    let host = listener.local_addr().map_err(unavailable)?.to_string();
    let token = Token::issue(
        path.unwrap_or_else(|| dir.join(format!("api-{}.token", Uuid::new_v4().simple()))),
    )
    .map_err(unavailable)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(unavailable)?;
    let local = Server::start(&dir, queue.clone(), || {}).map_err(unavailable)?;
    let state = Arc::new(State {
        auth: format!("Bearer {}", token.value),
        host: host.clone(),
        queue: queue.clone(),
        events: queue.subscribe(|| {}),
        requests: Default::default(),
        probes: Arc::new(Semaphore::new(2)),
        projects: Default::default(),
    });
    queue.start();
    let mut config =
        json!({"schema":1,"endpoint":format!("http://{host}/v1"),"token_file":token.path});
    if let Some(server) = &web {
        config["web"] = json!(server.origin());
    }
    println!("{config}");
    io::stdout().flush().map_err(unavailable)?;
    let result = runtime.block_on(async {
        if let Some(web) = web {
            tokio::select! {
                result = listen(listener, state.clone()) => result,
                result = web.listen(state) => result,
            }
        } else {
            listen(listener, state).await
        }
    });
    drop(runtime);
    drop(local);
    drop(token);
    queue.begin_close();
    while !queue.finish_close().map_err(unavailable)? {
        std::thread::sleep(Duration::from_millis(40));
    }
    result.map_err(unavailable)
}

async fn listen(listener: std::net::TcpListener, state: Arc<State>) -> io::Result<()> {
    let listener = tokio::net::TcpListener::from_std(listener)?;
    let slots = Arc::new(Semaphore::new(32));
    let stop = tokio::signal::ctrl_c();
    tokio::pin!(stop);
    loop {
        tokio::select! {
            result=&mut stop=>return result,
            incoming=listener.accept()=>{
                let (socket,peer)=incoming?;
                if !peer.ip().is_loopback(){continue;}
                let Ok(slot)=slots.clone().try_acquire_owned() else{continue};
                let state=state.clone();
                tokio::spawn(async move{
                    let _slot=slot;
                    let service=service_fn(move|request|{
                        let state=state.clone();
                        async move{Ok::<_,Infallible>(handle(state,request).await)}
                    });
                    let _=http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(5)).max_buf_size(32768).keep_alive(false)
                        .serve_connection(TokioIo::new(socket),service).await;
                });
            }
        }
    }
}
fn response(code: u16, content: &'static str, body: Body) -> Reply {
    Response::builder()
        .status(code)
        .header("content-type", content)
        .header("cache-control", "no-store")
        .header("x-content-type-options", "nosniff")
        .body(body)
        .unwrap()
}
fn reply(code: u16, data: Value) -> Reply {
    response(
        code,
        "application/json",
        Full::new(Bytes::from(data.to_string())).boxed_unsync(),
    )
}
fn error(code: u16) -> Reply {
    let status = StatusCode::from_u16(code).unwrap();
    reply(
        code,
        json!({"schema":1,"error":status.canonical_reason().unwrap_or("Error")}),
    )
}
fn public(job: &Job) -> Value {
    json!({"id":job.id,"name":job.name,"status":job.status.label(),"queue":job.queue(),"single_stream":job.single_stream,"retry":job.retry,"received":job.received,"total":job.total,"bytes_per_second":job.rate,"limit_kib":job.options.network.limit/1024})
}
fn stats(jobs: &[Job]) -> Value {
    json!({"schema":1,"jobs":jobs.len(),"completed":jobs.iter().filter(|j|j.status==Status::Completed).count(),
        "active":jobs.iter().filter(|j|j.status==Status::Downloading).map(public).collect::<Vec<_>>()})
}
fn subscribe(events: queue::Events) -> Reply {
    let updates = stream::unfold((events, true), |(mut events, first)| async move {
        if !first {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if matches!(
                timeout(Duration::from_secs(15), events.changed()).await,
                Ok(Err(_))
            ) {
                return None;
            }
        }
        let body = stats(&events.borrow_and_update().jobs);
        let frame = Frame::data(Bytes::from(format!("event: progress\ndata: {body}\n\n")));
        Some((Ok::<_, Infallible>(frame), (events, false)))
    });
    response(
        200,
        "text/event-stream",
        StreamBody::new(updates).boxed_unsync(),
    )
}

async fn handle(state: Arc<State>, request: Request<Incoming>) -> Reply {
    if !state.allowed() {
        return error(429);
    }
    let h = request.headers();
    if request.uri().authority().is_some()
        || request.uri().query().is_some()
        || h.get_all("host").iter().count() != 1
        || h["host"].as_bytes() != state.host.as_bytes()
        || ["origin", "referer", "sec-fetch-site", "cookie"]
            .iter()
            .any(|k| h.contains_key(*k))
    {
        return error(403);
    }
    if h.get_all("authorization").iter().count() != 1
        || !bool::from(state.auth.as_bytes().ct_eq(h["authorization"].as_bytes()))
    {
        return error(401);
    }
    if h.get("content-length").is_some_and(|n| {
        n.to_str()
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .is_none_or(|n| n > LIMIT)
    }) {
        return error(413);
    }
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let json = h
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .eq_ignore_ascii_case("application/json")
        });
    let bytes = match timeout(
        Duration::from_secs(5),
        Limited::new(request.into_body(), LIMIT).collect(),
    )
    .await
    {
        Err(_) => return error(408),
        Ok(Err(_)) => return error(413),
        Ok(Ok(body)) => body.to_bytes(),
    };
    if !bytes.is_empty() && !json {
        return error(415);
    }
    if let Some(suffix) = path.strip_prefix("/v1/grabber/projects")
        && (suffix.is_empty() || suffix.starts_with('/'))
    {
        let suffix = suffix.to_owned();
        return tokio::task::spawn_blocking(move || state.projects.route(&method, &suffix, &bytes))
            .await
            .unwrap_or_else(|_| error(500));
    }
    if method == "POST" && path == "/v1/media/probe" {
        let Ok(slot) = state.probes.clone().try_acquire_owned() else {
            return error(429);
        };
        return tokio::task::spawn_blocking(move || {
            let _slot = slot;
            probe(&bytes)
        })
        .await
        .unwrap_or_else(|_| error(500));
    }
    if !bytes.is_empty() && !(method == "POST" && path == "/v1/jobs") {
        return error(400);
    }
    if method == "GET" && path == "/v1/events" {
        return subscribe(state.events.clone());
    }
    tokio::task::spawn_blocking(move || route(&state.queue, &method, &path, &bytes))
        .await
        .unwrap_or_else(|_| error(500))
}

fn probe(bytes: &[u8]) -> Reply {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Probe {
        url: String,
    }
    let Ok(input) = serde_json::from_slice::<Probe>(bytes) else {
        return error(400);
    };
    if input.url.len() > 8192 || queue::validate_url(&input.url).is_err() {
        return error(400);
    }
    match drift_engine::video::stream::inspect(
        &input.url,
        &Default::default(),
        &std::sync::atomic::AtomicBool::new(false),
    ) {
        Ok(choices) => reply(
            200,
            json!({"schema":1,"format":choices.format,"live_playlist":choices.live,"heights":choices.heights}),
        ),
        Err(_) => error(422),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewJob {
    url: String,
    queue: Option<String>,
    #[serde(default)]
    later: bool,
    checksum: Option<String>,
}

fn route(engine: &Queue, method: &str, path: &str, bytes: &[u8]) -> Reply {
    let parts = path.split('/').collect::<Vec<_>>();
    let ["", "v1", rest @ ..] = parts.as_slice() else {
        return error(404);
    };
    if method == "GET" {
        if rest == ["health"] {
            return reply(200, json!({"schema":1,"ok":true}));
        }
        let (jobs, settings, _) = engine.snapshot();
        let value = match rest {
            ["jobs"] => json!({"schema":1,"jobs":jobs.iter().map(public).collect::<Vec<_>>()}),
            ["jobs", id] => match jobs.iter().find(|j| j.id == *id) {
                Some(job) => json!({"schema":1,"job":public(job)}),
                None => return error(404),
            },
            ["schedules"] => json!({"schema":1,"schedules":settings.automation.schedules}),
            ["queues"] => {
                json!({"schema":1,"queues":std::iter::once("Main").chain(settings.automation.queues.keys().map(String::as_str)).collect::<Vec<_>>()})
            }
            ["settings"] => {
                json!({"schema":1,"active":settings.active,"connections":settings.connections,"limits":settings.automation.limits})
            }
            ["stats"] => stats(&jobs),
            _ => return error(404),
        };
        return reply(200, value);
    }
    let command = match (method, rest) {
        ("POST", ["jobs"]) => {
            let Ok(new) = serde_json::from_slice::<NewJob>(bytes) else {
                return error(400);
            };
            if new.url.len() > 8192 || queue::validate_url(&new.url).is_err() {
                return error(400);
            }
            Command::Add {
                urls: vec![new.url],
                folder: None,
                later: new.later,
                options: Box::new(queue::JobOptions {
                    queue: new.queue,
                    checksum: new.checksum,
                    ..Default::default()
                }),
            }
        }
        ("DELETE", ["jobs", id]) => Command::Change {
            verb: "remove".into(),
            ids: vec![id.to_string()],
        },
        (
            "POST",
            [
                "jobs",
                id,
                op @ ("pause" | "resume" | "retry" | "cancel" | "finish-recording"),
            ],
        ) => Command::Change {
            verb: if *op == "retry" {
                "resume".into()
            } else {
                op.to_string()
            },
            ids: vec![id.to_string()],
        },
        _ => return error(404),
    };
    let added = matches!(command, Command::Add { .. });
    match execute(engine, command) {
        Ok(result) => reply(
            if added { 201 } else { 200 },
            json!({"schema":1,"ids":result.ids}),
        ),
        Err((2, _)) => error(400),
        Err((3, _)) => error(404),
        Err((4, _)) => error(409),
        Err(_) => error(503),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn token_is_exclusive_and_only_our_own_file_is_removed() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let path = dir.join("token");
        let first = Token::issue(path.clone()).unwrap();
        assert!(Token::issue(path.clone()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), first.value);
        let original = first.value.clone();
        drop(first);
        assert!(!path.exists());
        let second = Token::issue(path.clone()).unwrap();
        assert_ne!(second.value, original);
        fs::write(&path, "other").unwrap();
        drop(second);
        assert_eq!(fs::read_to_string(&path).unwrap(), "other");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn only_one_hundred_requests_in_a_sliding_second() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let queue = Queue::open_idle(&dir).unwrap();
        let state = State {
            auth: "test".into(),
            host: String::new(),
            events: queue.subscribe(|| {}),
            queue,
            requests: Default::default(),
            probes: Arc::new(Semaphore::new(2)),
            projects: Default::default(),
        };
        assert!((0..100).all(|_| state.allowed()));
        assert!(!state.allowed());
        *state.requests.lock().unwrap().front_mut().unwrap() =
            Instant::now() - Duration::from_secs(2);
        assert!(state.allowed());
        assert!(!state.allowed());
        drop(state);
        fs::remove_dir_all(dir).unwrap();
    }
}
