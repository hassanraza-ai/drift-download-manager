use drift_core::{self as transfer, Error};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::AtomicBool,
    thread,
    time::Duration,
};
use url::Url;

pub fn youtube_host(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some(
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "youtu.be" | "music.youtube.com"
        )
    )
}

pub fn youtube_url(url: &Url) -> Option<Url> {
    if !youtube_host(url) || url.port().is_some() {
        return None;
    }
    let id = match (url.host_str()?, url.path()) {
        ("youtu.be", path) => path.strip_prefix('/')?.to_owned(),
        (_, "/watch") => url
            .query_pairs()
            .find(|(key, _)| key == "v")?
            .1
            .into_owned(),
        (_, path) => path
            .strip_prefix("/shorts/")
            .or_else(|| path.strip_prefix("/live/"))?
            .to_owned(),
    };
    if id.len() != 11
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return None;
    }
    Url::parse(&format!("https://www.youtube.com/watch?v={id}")).ok()
}

pub fn normalize(url: Url) -> Result<Url, Error> {
    if youtube_host(&url) {
        return youtube_url(&url)
            .ok_or_else(|| Error::Message("Paste a link to a single YouTube video.".into()));
    }
    Ok(url)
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

pub fn ffmpeg() -> Option<PathBuf> {
    find_executable(if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    })
}

pub fn ffprobe() -> Option<PathBuf> {
    find_executable(if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    })
}

fn find_executable(program: &str) -> Option<PathBuf> {
    let home = drift_core::home();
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
    stop: &AtomicBool,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf, Error> {
    transfer::check(stop)?;
    drift_store::prepare_stage(stage)?;
    let provider = tool()?;
    run_provider(&provider, url, stage, stop, report, advance)
}

fn run_provider(
    provider: &Path,
    url: &Url,
    stage: &Path,
    stop: &AtomicBool,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf, Error> {
    let title = stage.join("video-title.json");
    match fs::remove_file(&title) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    let log = drift_store::create_payload(&stage.join("video.log"))?;
    let mut command = Command::new(provider);
    command.arg("--no-js-runtimes");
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
        if let Err(error) = transfer::check(stop) {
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
    let title: String = drift_store::read_json(&title)?;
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
        &transfer::safe_name(&format!("{title}.{extension}")),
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

    #[test]
    fn canonicalizes_one_video_and_drops_playlist_parameters() {
        for link in [
            "https://youtu.be/aqz-KE-bpKQ?t=9",
            "https://m.youtube.com/shorts/aqz-KE-bpKQ",
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ&list=optional",
            "https://youtube.com/live/aqz-KE-bpKQ",
        ] {
            let url = youtube_url(&Url::parse(link).unwrap()).unwrap();
            assert_eq!(url.as_str(), "https://www.youtube.com/watch?v=aqz-KE-bpKQ");
        }
        for link in [
            "https://youtube.com.example.org/watch?v=aqz-KE-bpKQ",
            "https://www.youtube.com/watch?list=only",
            "https://www.youtube.com/watch?v=-argument",
            "https://www.youtube.com:9999/watch?v=aqz-KE-bpKQ",
        ] {
            assert!(youtube_url(&Url::parse(link).unwrap()).is_none());
        }
    }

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
            &AtomicBool::new(false),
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
pub mod stream;
