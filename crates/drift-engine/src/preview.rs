//! Optional batch HEAD checks. No queue entries, directories or bodies are created.
use drift_core::{JobOptions, automation::Automation, filename, validate_url};
use drift_http::{Profile, RUNTIME};
use futures_util::{StreamExt, stream};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[derive(Debug)]
pub struct Row {
    pub index: usize,
    pub status: Option<u16>,
    pub size: Option<u64>,
    pub name: String,
    pub exists: Option<bool>,
}

async fn inspect(
    index: usize,
    address: &str,
    config: &Automation,
    options: &JobOptions,
    folder: &Path,
) -> Row {
    let mut row = Row {
        index,
        status: None,
        size: None,
        name: String::new(),
        exists: None,
    };
    let Ok(url) = validate_url(address) else {
        return row;
    };
    let fallback = filename(&url, None);
    row.name = fallback.clone();
    let Ok((_, _, target)) = config.route(&fallback, options) else {
        return row;
    };
    let Ok(profile) = Profile::new(url, &options.network) else {
        return row;
    };
    if let Ok(Ok(exchange)) = tokio::time::timeout(Duration::from_secs(5), profile.inspect()).await
    {
        let response = exchange.response;
        row.status = Some(response.status().as_u16());
        if response.status().is_success() {
            row.name = filename(response.url(), Some(response.headers()));
            row.size = drift_core::header_text(response.headers(), "content-length")
                .and_then(|s| s.parse().ok());
        }
    }
    let folder = target.map_or(folder, |path| path.as_path());
    if drift_core::portable::check(folder).is_ok() {
        row.exists = folder.join(&row.name).try_exists().ok();
    }
    row
}

/// Call off the UI thread. A busy origin stops new work across the batch.
pub fn run(
    links: &[String],
    config: &Automation,
    options: &JobOptions,
    folder: &Path,
    stop: &AtomicBool,
    mut emit: impl FnMut(Row),
) {
    if links.len() > 10_000 || stop.load(Ordering::Relaxed) {
        return;
    }
    RUNTIME.block_on(async {
        let mut rows = stream::iter(links.iter().enumerate())
            .map(|(i, url)| inspect(i, url, config, options, folder))
            .buffer_unordered(8);
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(80)) => (),
                row = rows.next() => {
                    let Some(row) = row else {break};
                    let busy = matches!(row.status,Some(429|503));
                    emit(row);
                    if busy {break;}
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };
    #[test]
    fn checks_report_routed_conflicts_and_never_download() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let route = root.join("Documents");
        fs::create_dir_all(&route).unwrap();
        fs::write(route.join("manual.pdf"), b"existing").unwrap();
        let mut config = Automation::default();
        config.categories.push(drift_core::automation::Category {
            name: "Documents".into(),
            queue: "Main".into(),
            mime_prefix: None,
            extensions: vec!["pdf".into()],
            folder: Some(route.clone()),
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(&socket);
                reader.read_line(&mut request).unwrap();
                assert!(request.starts_with("HEAD "));
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                if request.starts_with("HEAD /missing ") {
                    socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 99\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8123\r\nContent-Disposition: attachment; filename=manual.pdf\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
        });
        let urls = [
            format!("http://{addr}/report.pdf?token=hidden"),
            format!("http://{addr}/missing"),
        ];
        let mut rows = vec![];
        run(
            &urls,
            &config,
            &JobOptions::default(),
            &root,
            &AtomicBool::new(false),
            |row| rows.push(row),
        );
        worker.join().unwrap();
        rows.sort_by_key(|row| row.index);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "manual.pdf");
        assert_eq!(
            (rows[0].status, rows[0].size, rows[0].exists),
            (Some(200), Some(8123), Some(true))
        );
        assert_eq!(
            (rows[1].status, rows[1].size, rows[1].exists),
            (Some(404), None, Some(false))
        );
        run(
            &urls,
            &config,
            &JobOptions::default(),
            &root,
            &AtomicBool::new(true),
            |_| panic!("checked after stop"),
        );
        assert_eq!(fs::read(route.join("manual.pdf")).unwrap(), b"existing");
        fs::remove_dir_all(root).unwrap();
    }
}
