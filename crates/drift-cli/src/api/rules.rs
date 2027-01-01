//! Narrow automation edits for the bearer API. Never accept or return local
//! paths. Reuse the desktop editor's stale-write check and durable transaction.
use super::{Deserialize, Queue, Reply, Value, error, json, queue, reply};
use queue::automation::{Automation, Category, QueueRule, Schedule};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueInput {
    active: usize,
    #[serde(default)]
    fifo: bool,
    #[serde(default)]
    limit_kib: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CategoryInput {
    #[serde(default)]
    extensions: Vec<String>,
    mime_prefix: Option<String>,
    queue: String,
}
fn name(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    if bytes.len() > 240
        || bytes.iter().enumerate().any(|(i, &b)| {
            b == b'%'
                && !bytes
                    .get(i + 1..i + 3)
                    .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return None;
    }
    let name = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .ok()?;
    if name.trim().is_empty() || name.len() > 80 || name.contains(char::is_control) {
        return None;
    }
    Some(name.into_owned())
}

fn queues(config: &Automation) -> Value {
    let rules = config
        .queues
        .iter()
        .map(|(name, q)| {
            (
                name.clone(),
                json!({"active":q.active,"fifo":q.fifo,"limit_kib":q.limit_kib}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    json!({"schema":1,"queues":std::iter::once("Main").chain(config.queues.keys().map(String::as_str)).collect::<Vec<_>>(),"rules":rules})
}
fn categories(config: &Automation) -> Value {
    let items = config
        .categories
        .iter()
        .map(|c| {
            let mut item = json!({"name":c.name,"extensions":c.extensions,"queue":c.queue});
            if let Some(prefix) = &c.mime_prefix {
                item["mime_prefix"] = json!(prefix);
            }
            item
        })
        .collect::<Vec<_>>();
    json!({"schema":1,"categories":items})
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, u16> {
    serde_json::from_slice(bytes).map_err(|_| 400)
}

fn limits(config: &mut Automation, bytes: &[u8]) -> Result<(), u16> {
    let patch = decode::<serde_json::Map<String, Value>>(bytes)?;
    if patch.is_empty() {
        return Err(400);
    }
    let limits = &mut config.limits;
    for (key, value) in patch {
        let n = value.as_u64().ok_or(400u16)?;
        match key.as_str() {
            "global_connections" => limits.global_connections = n.try_into().map_err(|_| 400u16)?,
            "host_connections" => limits.host_connections = n.try_into().map_err(|_| 400u16)?,
            "global_kib" => limits.global_kib = n,
            "host_kib" => limits.host_kib = n,
            _ => return Err(400),
        }
    }
    limits.validate().map_err(|_| 400)
}

fn edit(config: &mut Automation, method: &str, path: &[&str], body: &[u8]) -> Result<u16, u16> {
    if method == "PATCH" && path == ["settings"] {
        limits(config, body)?;
        return Ok(200);
    }
    let [collection, segment] = path else {
        return Err(404);
    };
    let key = name(segment).ok_or(400u16)?;
    let delete = method == "DELETE";
    if !(delete || method == "PUT") || *collection == "settings" {
        return Err(404);
    }
    if delete && !body.is_empty() {
        return Err(400);
    }
    let existed = match *collection {
        "queues" => {
            if key.eq_ignore_ascii_case("Main") {
                return Err(409);
            }
            let old = config.queues.remove(&key);
            if !delete {
                let input: QueueInput = decode(body)?;
                let folder = old.as_ref().and_then(|q| q.folder.clone());
                config.queues.insert(
                    key,
                    QueueRule {
                        folder,
                        active: input.active,
                        fifo: input.fifo,
                        limit_kib: input.limit_kib,
                    },
                );
            } else if config.categories.iter().any(|c| c.queue == key)
                || config
                    .schedules
                    .values()
                    .any(|s| s.queue.as_ref() == Some(&key))
            {
                return Err(409);
            }
            old.is_some()
        }
        "categories" => {
            let mut matches = config
                .categories
                .iter()
                .enumerate()
                .filter(|(_, c)| c.name == key);
            let index = matches.next().map(|(i, _)| i);
            if matches.next().is_some() {
                return Err(409);
            }
            if delete {
                if let Some(i) = index {
                    config.categories.remove(i);
                }
            } else {
                let input: CategoryInput = decode(body)?;
                if input.extensions.len() > 256
                    || input.extensions.iter().any(|s| {
                        s.is_empty()
                            || s.len() > 80
                            || s.contains(['/', '\\'])
                            || s.contains(char::is_control)
                    })
                {
                    return Err(400);
                }
                let rule = Category {
                    name: key,
                    queue: input.queue,
                    extensions: input.extensions,
                    mime_prefix: input.mime_prefix,
                    folder: None,
                };
                if let Some(i) = index {
                    config.categories[i] = Category {
                        folder: config.categories[i].folder.clone(),
                        ..rule
                    };
                } else {
                    config.categories.push(rule)
                }
            }
            index.is_some()
        }
        "schedules" => {
            let old = config.schedules.remove(&key);
            if !delete {
                let rule: Schedule = decode(body)?;
                if rule.next.is_some() {
                    return Err(400);
                }
                config.schedules.insert(key, rule);
            }
            old.is_some()
        }
        _ => return Err(404),
    };
    match (delete, existed) {
        (true, false) => Err(404),
        (false, false) => Ok(201),
        _ => Ok(200),
    }
}

pub(super) fn route(engine: &Queue, method: &str, path: &[&str], body: &[u8]) -> Reply {
    if let ("POST", ["queues", segment, op @ ("start" | "pause")]) = (method, path) {
        let Some(key) = name(segment) else {
            return error(400);
        };
        return match engine.change_queue(Some(key), *op == "start") {
            Ok(ids) => reply(200, json!({"schema":1,"ids":ids})),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => error(404),
            Err(_) => error(409),
        };
    }
    let (_, settings, _) = engine.snapshot();
    let original = settings.automation;
    if method == "GET" {
        let data = match path {
            ["queues"] => queues(&original),
            ["categories"] => categories(&original),
            ["schedules"] => json!({"schema":1,"schedules":original.schedules}),
            ["settings"] => {
                json!({"schema":1,"active":settings.active,"connections":settings.connections,"limits":original.limits})
            }
            _ => return error(404),
        };
        return reply(200, data);
    }
    let mut updated = original.clone();
    let status = match edit(&mut updated, method, path, body) {
        Ok(status) => status,
        Err(status) => return error(status),
    };
    if updated
        .initialize_edit(queue::automation::now(), Some(&original))
        .is_err()
    {
        return error(400);
    }
    match engine.request_automation(original, updated).recv() {
        Ok(Ok(())) => reply(status, json!({"schema":1,"ok":true})),
        Ok(Err(_)) => error(409),
        Err(_) => error(503),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_preserves_private_paths_and_category_priority() {
        let mut config = Automation::default();
        let folder = Some(std::path::PathBuf::from("private-test-location"));
        config.queues.insert(
            "Q".into(),
            QueueRule {
                folder: folder.clone(),
                active: 3,
                fifo: true,
                limit_kib: 0,
            },
        );
        for label in ["Docs", "Other"] {
            config.categories.push(Category {
                name: label.into(),
                queue: "Q".into(),
                mime_prefix: None,
                extensions: vec!["txt".into()],
                folder: folder.clone(),
            });
        }
        assert_eq!(
            edit(&mut config, "PUT", &["queues", "Q"], br#"{"active":2}"#),
            Ok(200)
        );
        assert_eq!(
            edit(
                &mut config,
                "PUT",
                &["categories", "Docs"],
                br#"{"extensions":["pdf"],"queue":"Main"}"#
            ),
            Ok(200)
        );
        assert_eq!(config.categories[0].name, "Docs");
        assert_eq!(config.categories[0].folder, folder);
        assert_eq!(config.queues["Q"].folder, folder);
        for data in [queues(&config), categories(&config)] {
            assert!(!data.to_string().contains("private-test-location"));
        }
        config.categories.push(config.categories[0].clone());
        assert_eq!(
            edit(&mut config, "DELETE", &["categories", "Docs"], b""),
            Err(409)
        );
    }

    #[test]
    fn resource_names_decode_once() {
        assert_eq!(name("%E6%96%87%20%252B").as_deref(), Some("文 %2B"));
        assert_eq!(name("A+B").as_deref(), Some("A+B"));
        for segment in ["%", "%a", "%xz", "%0A", "%00", "%20", "%ff"] {
            assert!(name(segment).is_none());
        }
    }
}
