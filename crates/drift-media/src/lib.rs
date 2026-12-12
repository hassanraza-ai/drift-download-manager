pub mod dash;
pub mod hls;
mod segments;

use drift_core::{CancellationToken, Error, check, safe_name};
use drift_store::{home, prepare_stage, read_json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};
use url::Url;

fn quality_rank(
    height: Option<u16>,
    rate: u64,
    preferred: Option<std::num::NonZeroU16>,
) -> (u8, u16, u64) {
    match (height, preferred) {
        (_, None) => (0, 0, rate),
        (Some(height), Some(preferred)) if height <= preferred.get() => (2, height, rate),
        (Some(height), Some(_)) => (1, u16::MAX - height, rate),
        (None, Some(_)) => (0, 0, rate),
    }
}

pub fn tool() -> Result<PathBuf, Error> {
    let program = if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    };
    find_executable(program).ok_or_else(|| Error::Message(
        "YouTube downloads require yt-dlp and a supported JavaScript runtime. See Drift’s YouTube setup guide.".into(),
    ))
}

fn find_executable(program: &str) -> Option<PathBuf> {
    let home = home();
    let candidates = [
        home.join(".local/bin"),
        home.join(".deno/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
    ];
    let paths = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&paths)
        .chain(candidates)
        .filter(|path| path.is_absolute())
        .map(|path| path.join(program))
        .find(|path| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                path.metadata().is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            }
            #[cfg(not(unix))]
            {
                path.is_file()
            }
        })
}

async fn mux(
    video: (&Path, &str),
    audio: (&Path, &str),
    stage: &Path,
    stop: &CancellationToken,
    expected_duration: Option<f64>,
) -> Result<PathBuf, Error> {
    check(stop)?;
    let program = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let tool = find_executable(program).ok_or_else(|| {
        Error::Message(
            "Install FFmpeg to merge these downloaded tracks, then resume the job.".into(),
        )
    })?;
    let merged = stage.join("merged.mp4");
    let mut child = tokio::process::Command::new(tool)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-y",
            "-protocol_whitelist",
            "file",
            "-f",
            video.1,
            "-i",
        ])
        .arg(video.0)
        .args(["-protocol_whitelist", "file", "-f", audio.1, "-i"])
        .arg(audio.0)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-map_metadata",
            "-1",
            "-c",
            "copy",
            "-movflags",
            "+faststart",
        ])
        .arg(&merged)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let status = tokio::select! {
        status = child.wait() => status?,
        _ = stop.cancelled() => {
            let _ = child.kill().await;
            return Err(Error::Paused);
        }
    };
    if !status.success()
        || merged
            .metadata()
            .map_or(true, |metadata| metadata.len() == 0)
    {
        return Err(Error::Message(
            "FFmpeg could not merge the downloaded audio and video.".into(),
        ));
    }
    let duration = probe_duration(&merged, stop).await?;
    if let Some(expected) = expected_duration
        && (duration - expected).abs() > (expected * 0.02).max(1.0)
    {
        return Err(Error::Message(
            "The merged file duration differs from the media manifest.".into(),
        ));
    }
    fs::File::open(&merged)?.sync_all()?;
    Ok(merged)
}

async fn probe_duration(path: &Path, stop: &CancellationToken) -> Result<f64, Error> {
    let program = if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    };
    let tool = find_executable(program).ok_or_else(|| {
        Error::Message("Install FFprobe to verify the merged file, then resume the job.".into())
    })?;
    let mut command = tokio::process::Command::new(tool);
    command
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            "-i",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let output = tokio::select! {
        output = command.output() => output?,
        _ = stop.cancelled() => return Err(Error::Paused),
    };
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout))
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|duration| duration.is_finite() && *duration > 0.0)
        .ok_or_else(|| {
            Error::Message("FFprobe could not verify the duration of the merged file.".into())
        })
}

fn stop_child(child: &mut Child) {
    #[cfg(unix)]
    {
        // The provider may spawn a JavaScript runtime. Stop the whole transfer group.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub fn download(
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    limit: Option<std::num::NonZeroU64>,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf, Error> {
    check(stop)?;
    prepare_stage(stage)?;
    let provider = tool()?;
    run_provider(&provider, url, stage, stop, limit, report, advance)
}

fn run_provider(
    provider: &Path,
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    limit: Option<std::num::NonZeroU64>,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf, Error> {
    let title = stage.join("video-title.json");
    match fs::remove_file(&title) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    let log = fs::File::create(stage.join("video.log"))?;
    let mut command = Command::new(provider);
    command.arg("--no-js-runtimes");
    if let Some(limit) = limit {
        command.arg("--limit-rate").arg(limit.to_string());
    }
    for runtime in ["deno", "node"] {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        if let Some(executable) = find_executable(&format!("{runtime}{suffix}")) {
            let mut argument = std::ffi::OsString::from(format!("{runtime}:"));
            argument.push(executable);
            command.arg("--js-runtimes").arg(argument);
        }
    }
    command
        .current_dir(stage)
        .args([
            "--ignore-config",
            "--no-playlist",
            "--no-simulate",
            "--no-progress",
            "--socket-timeout",
            "12",
            "--retries",
            "2",
            "--no-overwrites",
            "--no-mtime",
            "--format",
            "best[ext=mp4]/best",
            "--output",
            "media.%(ext)s",
            "--print-to-file",
            "after_move:%(title)j",
            "video-title.json",
            "--",
        ])
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }

    let mut current = video_bytes(stage);
    let id = url.query_pairs().find(|(key, _)| key == "v").map_or_else(
        || "YouTube video".to_owned(),
        |(_, id)| format!("YouTube {id}"),
    );
    report(&id, None, current);
    let mut child = command.spawn()?;
    let status = loop {
        if let Err(error) = check(stop) {
            stop_child(&mut child);
            return Err(error);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => (),
            Err(error) => {
                stop_child(&mut child);
                return Err(error.into());
            }
        }
        let bytes = video_bytes(stage);
        if bytes < current {
            report(&id, None, bytes);
        } else if bytes > current {
            advance(bytes - current);
        }
        current = bytes;
        thread::sleep(Duration::from_millis(160));
    };

    if !status.success() {
        let details = fs::read_to_string(stage.join("video.log")).unwrap_or_default();
        let reason = details
            .lines()
            .rev()
            .find(|line| line.starts_with("ERROR: "))
            .unwrap_or("yt-dlp could not download this video.")
            .chars()
            .take(450)
            .collect::<String>();
        return Err(Error::Message(reason));
    }
    let title: String = read_json(&title)?;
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
    report(
        &safe_name(&format!("{title}.{extension}")),
        Some(size),
        size,
    );
    fs::File::open(&path)?.sync_all()?;
    Ok(path)
}

fn video_bytes(stage: &Path) -> u64 {
    stage
        .read_dir()
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("media.")
                .is_some_and(|suffix| suffix.ends_with(".part") || !suffix.contains('.'))
        })
        .filter_map(|entry| entry.metadata().ok().map(|metadata| metadata.len()))
        .max()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn provider_output_stays_staged_until_it_can_be_published() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("drift-video-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let provider = root.join("yt-dlp-fixture");
        fs::write(
            &provider,
            r#"#!/bin/sh
seen=
previous=
for argument; do
    if [ "$previous" = "--limit-rate" ] && [ "$argument" = "1024" ]; then
        seen=1
    fi
    previous=$argument
done
[ "$seen" = 1 ] || exit 1
for last; do :; done
[ "$last" = 'https://www.youtube.com/watch?v=aqz-KE-bpKQ' ] || exit 1
printf 'mock download' > media.mp4
printf '"A title / with a slash"\n' > video-title.json
"#,
        )
        .unwrap();
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
        let url = Url::parse("https://www.youtube.com/watch?v=aqz-KE-bpKQ").unwrap();
        let report = std::cell::RefCell::new((String::new(), None, 0));
        let staged = run_provider(
            &provider,
            &url,
            &root,
            &CancellationToken::new(),
            std::num::NonZeroU64::new(1024),
            |name, size, bytes| {
                report.replace((name.into(), size, bytes));
            },
            |_| (),
        );
        let staged = staged.unwrap();
        assert_eq!(fs::read(staged).unwrap(), b"mock download");
        assert_eq!(
            report.into_inner(),
            ("A title _ with a slash.mp4".into(), Some(13), 13)
        );
        fs::remove_dir_all(root).unwrap();
    }
}
