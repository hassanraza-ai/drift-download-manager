//! One explicitly requested item. Keep the provider's full JSON, temporary
//! playback URLs and raw diagnostics out of the queue and the staging area.
use super::*;
use serde::Deserialize;
use std::{io::Read, sync::mpsc, time::Instant};

const PROBE_LIMIT: u64 = 8 * 1024 * 1024;
const MAX_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const MAX_TIME: Duration = Duration::from_secs(2 * 60 * 60);

fn failed() -> Error {
    Error::Message(
        "yt-dlp could not process this video. Check availability and your local tool installation."
            .into(),
    )
}
fn too_large() -> Error {
    Error::Message("The video exceeds the 64 GiB download limit.".into())
}

fn command(provider: &Path, stage: &Path) -> Command {
    let mut cmd = Command::new(provider);
    cmd.current_dir(stage)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-cache-dir",
            "--no-remote-components",
            "--no-js-runtimes",
        ]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd
}

fn item(provider: &Path, stage: &Path) -> Result<Command, Error> {
    let mut cmd = command(provider, stage);
    for runtime in ["deno", "node"] {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        if let Some(executable) = find_executable(&format!("{runtime}{suffix}")) {
            check_tool(&executable, stage)?;
            let mut argument = std::ffi::OsString::from(format!("{runtime}:"));
            argument.push(executable);
            cmd.arg("--js-runtimes").arg(argument);
        }
    }
    cmd.args([
        "--no-playlist",
        "--newline",
        "--no-progress",
        "--socket-timeout",
        "12",
        "--retries",
        "2",
        "--format",
        "best[ext=mp4]/best",
    ]);
    Ok(cmd)
}

// Drain while waiting. Stop at a hard bound even if the helper keeps writing.
fn probe(
    cmd: &mut Command,
    stop: &AtomicBool,
    cap: u64,
    timeout: Duration,
) -> Result<Vec<u8>, Error> {
    transfer::check(stop)?;
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let (send, recv) = mpsc::sync_channel(1);
    let result = (|| {
        thread::Builder::new()
            .name("drift-video-info".into())
            .spawn(move || {
                let mut data = Vec::new();
                let _ = send.send(stdout.take(cap + 1).read_to_end(&mut data).map(|_| data));
            })?;
        let start = Instant::now();
        let mut output = None;
        loop {
            transfer::check(stop)?;
            if start.elapsed() >= timeout {
                return Err(Error::Message("yt-dlp metadata check timed out.".into()));
            }
            if output.is_none() {
                match recv.try_recv() {
                    Ok(Ok(data)) if data.len() as u64 <= cap => output = Some(data),
                    Err(mpsc::TryRecvError::Empty) => (),
                    _ => return Err(failed()),
                }
            }
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    return Err(failed());
                }
                if let Some(data) = output {
                    return Ok(data);
                }
            }
            thread::sleep(Duration::from_millis(60));
        }
    })();
    if result.is_err() {
        stop_child(&mut child);
    }
    result
}

fn version(bytes: &[u8]) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| failed())?.trim();
    let mut fields = text.split('.');
    let mut number = || {
        fields
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or_else(failed)
    };
    let date = (number()?, number()?, number()?);
    if date < (2025, 11, 12) {
        return Err(Error::Message(
            "Update yt-dlp to 2025.11.12 or later. Drift does not update external tools.".into(),
        ));
    }
    if date.0 > 2026 {
        eprintln!("This yt-dlp release is newer than the versions tested with Drift.");
    }
    Ok(())
}

#[derive(Deserialize)]
struct Metadata {
    id: String,
    title: String,
    #[serde(rename = "_type")]
    kind: Option<String>,
    filesize: Option<u64>,
    is_live: Option<bool>,
    has_drm: Option<serde_json::Value>,
}

fn metadata(data: &[u8], url: &Url) -> Result<Metadata, Error> {
    let info: Metadata = serde_json::from_slice(data).map_err(|_| failed())?;
    if info.has_drm.as_ref().is_some_and(|flag| flag != false) {
        return Err(Error::Message(
            "Protected stream. Drift does not bypass DRM.".into(),
        ));
    }
    if info.id.is_empty()
        || info.title.trim().is_empty()
        || info.title.len() > 8192
        || info.kind.as_deref().is_some_and(|k| k != "video")
        || info.is_live == Some(true)
        || url.query_pairs().any(|(k, v)| k == "v" && v != info.id)
    {
        return Err(Error::Message(
            "Select a single available, non-live video.".into(),
        ));
    }
    if info.filesize.is_some_and(|n| n > MAX_BYTES) {
        return Err(too_large());
    }
    Ok(info)
}

pub(super) fn run_provider(
    provider: &Path,
    url: &Url,
    stage: &Path,
    stop: &AtomicBool,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf, Error> {
    check_tool(provider, stage)?;
    let mut current = video_bytes(stage)?;
    version(&probe(
        command(provider, stage).arg("--version"),
        stop,
        128,
        Duration::from_secs(15),
    )?)?;
    let info = metadata(
        &probe(
            item(provider, stage)?
                .args(["-J", "--simulate", "--"])
                .arg(url.as_str()),
            stop,
            PROBE_LIMIT,
            Duration::from_secs(90),
        )?,
        url,
    )?;
    let name = transfer::safe_name(&info.title);
    report(&name, info.filesize, current);
    let mut child = item(provider, stage)?
        .args([
            "--no-simulate",
            "--no-overwrites",
            "--no-mtime",
            "--max-filesize",
        ])
        .arg(MAX_BYTES.to_string())
        .args(["--output", "media.%(ext)s", "--"])
        .arg(url.as_str())
        .spawn()?;
    let start = Instant::now();
    let result = (|| loop {
        transfer::check(stop)?;
        if start.elapsed() >= MAX_TIME {
            return Err(Error::Message(
                "Video download reached the two-hour time limit.".into(),
            ));
        }
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let bytes = video_bytes(stage)?;
        if bytes < current {
            report(&name, info.filesize, bytes);
        } else if bytes > current {
            advance(bytes - current);
        }
        current = bytes;
        thread::sleep(Duration::from_millis(160));
    })();
    if result.is_err() {
        stop_child(&mut child);
    }
    if !result?.success() {
        return Err(failed());
    }
    video_bytes(stage)?;
    let mut files = stage
        .read_dir()?
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let extension = name.strip_prefix("media.")?;
            if !(2..=5).contains(&extension.len())
                || !extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
            {
                return None;
            }
            let metadata = fs::symlink_metadata(entry.path()).ok()?;
            (metadata.is_file() && metadata.len() > 0)
                .then(|| (entry.path(), extension.to_owned(), metadata.len()))
        });
    let (path, extension, size) = files
        .next()
        .filter(|_| files.next().is_none())
        .ok_or_else(|| Error::Message("yt-dlp did not produce one complete video file.".into()))?;
    drift_store::read_private(&path)?;
    drift_store::open_payload(&path)?.sync_all()?;
    report(
        &transfer::safe_name(&format!("{}.{extension}", info.title)),
        Some(size),
        size,
    );
    Ok(path)
}

fn video_bytes(stage: &Path) -> Result<u64, Error> {
    let mut total = 0_u64;
    for entry in stage.read_dir()? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with("media.") {
            continue;
        }
        let file = match drift_store::read_private(&entry.path()) {
            Ok(file) => file,
            // The helper renames a .part file on completion.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        total = total.saturating_add(file.metadata()?.len());
        if total > MAX_BYTES {
            return Err(too_large());
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_preflight_reject_ambiguous_or_unbounded_items() {
        assert!(version(b"2025.11.11").is_err());
        assert!(version(b"not-a-version").is_err());
        version(b"2025.11.12\n").unwrap();
        let url = Url::parse("https://example.invalid/watch?v=demo").unwrap();
        for field in [
            r#""_type":"playlist""#,
            r#""filesize":68719476737"#,
            r#""is_live":true"#,
            r#""has_drm":true"#,
            r#""has_drm":"maybe""#,
        ] {
            let raw = format!(r#"{{"id":"demo","title":"Demo",{field}}}"#);
            assert!(metadata(raw.as_bytes(), &url).is_err());
        }
        assert!(metadata(br#"{"id":"other","title":"Demo"}"#, &url).is_err());
        assert!(metadata(br#"{"id":"demo","title":"Demo","has_drm":false}"#, &url).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn provider_probe_stops_on_timeout_or_excess_output() {
        let stop = AtomicBool::new(false);
        assert!(
            probe(
                Command::new("printf").arg("oversize"),
                &stop,
                4,
                Duration::from_secs(2)
            )
            .is_err()
        );
        let start = Instant::now();
        let err = probe(
            Command::new("sleep").arg("20"),
            &stop,
            4,
            Duration::from_millis(120),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(matches!(
            probe(
                Command::new("sleep").arg("20"),
                &AtomicBool::new(true),
                4,
                Duration::from_secs(1)
            ),
            Err(Error::Paused)
        ));
    }

    #[test]
    fn helpers_cannot_be_loaded_from_the_destination() {
        let root = env::temp_dir().join(format!("drift-tools-test-{}", uuid::Uuid::new_v4()));
        let stage = root.join("downloads/stage");
        fs::create_dir_all(&stage).unwrap();
        let tool = root.join("downloads/program");
        fs::write(&tool, "fixture").unwrap();
        assert!(check_tool(&tool, &stage).is_err());
        #[cfg(unix)]
        {
            let alias = root.join("alias");
            std::os::unix::fs::symlink(&tool, &alias).unwrap();
            assert!(check_tool(&alias, &stage).is_err());
            fs::remove_file(alias).unwrap();
        }
        fs::remove_file(tool).unwrap();
        fs::remove_dir(&stage).unwrap();
        fs::remove_dir(root.join("downloads")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    #[ignore = "requires a local synthetic MP4 server and installed yt-dlp"]
    fn provider_loopback() {
        let port = env::var("DRIFT_TEST_VIDEO_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let url = Url::parse(&format!("http://127.0.0.1:{port}/clip.mp4")).unwrap();
        let stage = env::temp_dir()
            .join(format!("drift-provider-test-{}", uuid::Uuid::new_v4()))
            .join("stage");
        drift_store::prepare_stage(&stage).unwrap();
        let path = run_provider(
            &tool().unwrap(),
            &url,
            &stage,
            &AtomicBool::new(false),
            |_, _, _| {},
            |_| {},
        )
        .unwrap();
        let data = fs::read(&path).unwrap();
        let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&data));
        assert_eq!(digest, env::var("DRIFT_TEST_VIDEO_HASH").unwrap());
        assert!(!stage.join("video.log").exists());
        assert!(!stage.join("video-title.json").exists());
        fs::remove_file(path).unwrap();
        fs::remove_dir(&stage).unwrap();
        fs::remove_dir(stage.parent().unwrap()).unwrap();
    }
}
