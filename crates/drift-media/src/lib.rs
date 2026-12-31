use drift_core::{self as transfer, Error};
use std::{
    env, fs,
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
    #[cfg(windows)]
    if let Some(root) = env::var_os("SystemRoot") {
        let taskkill = PathBuf::from(root).join("System32").join("taskkill.exe");
        if taskkill.is_absolute() {
            let _ = Command::new(taskkill)
                .args(["/T", "/F", "/PID"])
                .arg(child.id().to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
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

mod provider;
use provider::run_provider;

// A PATH entry or symlink pointing back into the active destination must
// never turn a downloaded file into a media helper.
fn check_tool(path: &Path, stage: &Path) -> Result<(), Error> {
    let folder = stage.canonicalize()?;
    let destination = folder
        .parent()
        .ok_or_else(|| Error::Message("Invalid staging directory.".into()))?;
    let executable = path.canonicalize()?;
    if executable.starts_with(destination)
        || path.parent().is_some_and(|p| {
            p.canonicalize()
                .is_ok_and(|dir| dir.starts_with(destination))
        })
    {
        return Err(Error::Message(
            "Install media tools outside the download folder.".into(),
        ));
    }
    Ok(())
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
        let stage = root.join("downloads/partial");
        fs::create_dir_all(&stage).unwrap();
        let provider = root.join("yt-dlp-fixture");
        fs::write(
            &provider,
            r#"#!/bin/sh
for last; do
  if [ "$last" = --version ]; then echo 2025.11.12; exit; fi
  if [ "$last" = -J ]; then
    echo '{"id":"aqz-KE-bpKQ","title":"A title / with a slash","filesize":13}'
    exit
  fi
done
[ "$last" = 'https://www.youtube.com/watch?v=aqz-KE-bpKQ' ] || exit 1
printf 'mock download' > media.mp4
echo "private diagnostic" >&2
"#,
        )
        .unwrap();
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o700)).unwrap();
        let url = Url::parse("https://www.youtube.com/watch?v=aqz-KE-bpKQ").unwrap();
        let report = std::cell::RefCell::new((String::new(), None, 0));
        let staged = run_provider(
            &provider,
            &url,
            &stage,
            &AtomicBool::new(false),
            |name, size, bytes| {
                report.replace((name.into(), size, bytes));
            },
            |_| (),
        );
        let staged = staged.unwrap();
        assert!(!stage.join("video.log").exists());
        assert_eq!(fs::read(staged).unwrap(), b"mock download");
        assert_eq!(
            report.into_inner(),
            ("A title _ with a slash.mp4".into(), Some(13), 13)
        );
        fs::remove_dir_all(root).unwrap();
    }
}
pub mod stream;
