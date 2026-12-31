//! API-created anonymous projects live in private, server-assigned directories.
//! Only opaque IDs and counts leave this module.
use super::{Reply, error, queue, reply};
use drift_grabber::Project;
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
use uuid::Uuid;

struct Active {
    id: String,
    stop: Arc<AtomicBool>,
    worker: thread::JoinHandle<bool>,
}

#[derive(Default)]
struct Session {
    active: Option<Active>,
    last_failure: Option<String>,
}
impl Session {
    fn collect(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|task| task.worker.is_finished())
        {
            let task = self.active.take().unwrap();
            if !task.worker.join().unwrap_or(false) {
                self.last_failure = Some(task.id);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Projects(Mutex<Session>);

fn directory(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir()) && queue::portable::check(path).is_ok()
}
fn valid_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn identifiers(root: &Path) -> io::Result<Vec<String>> {
    let mut ids = vec![];
    for item in root.read_dir()? {
        let item = item?;
        if let Ok(name) = item.file_name().into_string()
            && valid_id(&name)
            && directory(&item.path())
            && item
                .path()
                .join("project.sqlite")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            ids.push(name);
        }
    }
    ids.sort_unstable();
    Ok(ids)
}

fn create(root: &Path, data: &[u8]) -> Reply {
    let Ok(mut project) = serde_json::from_slice::<Project>(data) else {
        return error(400);
    };
    if !project.output_dir.as_os_str().is_empty() || project.auth_profile.is_some() {
        return error(400);
    }
    let id = Uuid::new_v4().simple().to_string();
    project.output_dir = root.join(&id);
    if project.output_dir.symlink_metadata().is_ok() {
        return error(409);
    }
    if drift_grabber::prepare(&project).is_err() {
        return error(400);
    }
    reply(201, json!({"schema":1, "id":id}))
}

impl Projects {
    pub(super) fn route(&self, method: &str, path: &str, bytes: &[u8]) -> Reply {
        let root = queue::data_dir().join("projects");
        if queue::portable::check(&root).is_err() {
            return error(409);
        }
        if !root.exists() && method == "GET" && path.is_empty() {
            return reply(200, json!({"schema":1, "projects":[]}));
        }
        if method == "POST" && path.is_empty() && !root.exists() && fs::create_dir(&root).is_err() {
            return error(503);
        }
        if !directory(&root) {
            return error(404);
        }
        if path.is_empty() && method == "POST" {
            return create(&root, bytes);
        }
        if !bytes.is_empty() {
            return error(400);
        }
        if path.is_empty() && method == "GET" {
            return match identifiers(&root) {
                Ok(ids) => reply(200, json!({"schema":1,"projects":ids})),
                Err(_) => error(503),
            };
        }
        let Some(rest) = path.strip_prefix('/') else {
            return error(404);
        };
        let (id, action) = rest.split_once('/').unwrap_or((rest, ""));
        if !valid_id(id) {
            return error(404);
        }
        let dir: PathBuf = root.join(id);
        if !directory(&dir) {
            return error(404);
        }
        let mut session = self.0.lock().unwrap();
        session.collect();
        let active = session.active.as_ref().filter(|task| task.id == id);
        match (method, action) {
            ("GET", "") => {
                let Ok(p) = drift_grabber::read_progress(&dir) else {
                    return error(409);
                };
                reply(
                    200,
                    json!({"schema":1,"id":id,"running":active.is_some(),
                    "run_error":session.last_failure.as_deref()==Some(id),
                    "done":p.done,"failed":p.failed,"skipped":p.skipped,"pending":p.pending,"bytes":p.bytes}),
                )
            }
            ("POST", "pause") => {
                let Some(task) = active else {
                    return error(409);
                };
                task.stop.store(true, Ordering::Relaxed);
                reply(202, json!({"schema":1,"id":id}))
            }
            ("POST", "resume") => {
                if session.active.is_some() {
                    return error(409);
                }
                let Ok(p) = drift_grabber::load(&dir) else {
                    return error(409);
                };
                if p.output_dir != dir || p.auth_profile.is_some() {
                    return error(409);
                }
                let stop = Arc::new(AtomicBool::new(false));
                let signal = stop.clone();
                let Ok(worker) =
                    thread::Builder::new()
                        .name("drift-grabber".into())
                        .spawn(move || {
                            drift_grabber::run(&p, &signal, |_| {}).is_ok()
                                || signal.load(Ordering::Relaxed)
                        })
                else {
                    return error(503);
                };
                session.last_failure = None;
                session.active = Some(Active {
                    id: id.to_owned(),
                    stop,
                    worker,
                });
                reply(202, json!({"schema":1,"id":id}))
            }
            _ => error(404),
        }
    }
}
impl Drop for Projects {
    fn drop(&mut self) {
        if let Some(task) = self
            .0
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .take()
        {
            task.stop.store(true, Ordering::Relaxed);
            let _ = task.worker.join();
        }
    }
}
