//! Only package verified local files. Retain the ready-to-mux receipt through
//! process loss, a failed tool invocation or a failed duration check.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;

type Fingerprint = [u8; 32];

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Tracks {
    pub count: usize,
    // Zero means no duration was advertised.
    pub duration: f64,
}

#[derive(Serialize, Deserialize)]
struct Ready {
    version: u8,
    source: Fingerprint,
    tracks: Tracks,
    hashes: Vec<Fingerprint>,
}

pub(super) fn source_id(url: &Url, options: &drift_core::JobOptions) -> Fingerprint {
    let mut hash = Sha256::new();
    hash.update(url.as_str());
    for option in [
        options.record_seconds,
        options.record_kib,
        options.max_height,
    ] {
        hash.update(option.unwrap_or(0).to_be_bytes());
    }
    hash.finalize().into()
}

fn damaged() -> Error {
    Error::NeedsRepair(
        "The saved media tracks could not be verified. Staged files retained.".into(),
    )
}

fn hashes(stage: &Path, count: usize, stop: &AtomicBool) -> Result<Vec<Fingerprint>> {
    if !(1..=2).contains(&count) {
        return Err(damaged());
    }
    let mut buffer = vec![0; 256 * 1024];
    (0..count)
        .map(|index| {
            let path = stage.join(format!("track{index}.bin"));
            let mut file = drift_store::read_private(&path)?;
            let before = file.metadata()?;
            let mut hash = Sha256::new();
            loop {
                check(stop)?;
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hash.update(&buffer[..n]);
            }
            let current = drift_store::read_private(&path)?;
            let after = current.metadata()?;
            if before.len() == 0
                || before.len() != after.len()
                || before.modified()? != after.modified()?
                || !drift_store::same_identity(&file, &current)?
            {
                return Err(damaged());
            }
            Ok(hash.finalize().into())
        })
        .collect()
}

pub(super) fn save(
    stage: &Path,
    source: Fingerprint,
    tracks: &Tracks,
    stop: &AtomicBool,
) -> Result<()> {
    let ready = Ready {
        version: 1,
        source,
        tracks: *tracks,
        hashes: hashes(stage, tracks.count, stop)?,
    };
    drift_store::write_json(&stage.join("mux.json"), &ready)?;
    Ok(())
}

pub(super) fn resume(
    stage: &Path,
    source: Fingerprint,
    stop: &AtomicBool,
) -> Result<Option<Tracks>> {
    let ready: Ready = match drift_store::read_json(&stage.join("mux.json")) {
        Ok(ready) => ready,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(damaged()),
    };
    if ready.version != 1
        || ready.source != source
        || !ready.tracks.duration.is_finite()
        || ready.tracks.duration < 0.
        || ready.hashes != hashes(stage, ready.tracks.count, stop)?
    {
        return Err(damaged());
    }
    Ok(Some(ready.tracks))
}

pub(super) fn track_hashes(stage: &Path) -> Result<[Fingerprint; 2]> {
    let ready: Ready = drift_store::read_json(&stage.join("mux.json"))?;
    ready.hashes.try_into().map_err(|_| damaged())
}

fn run(
    cmd: &mut Command,
    stop: &AtomicBool,
    timeout: u64,
    name: &str,
) -> Result<std::process::Child> {
    check(stop)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    loop {
        if check(stop).is_err() || start.elapsed() > Duration::from_secs(timeout) {
            stop_child(&mut child);
            check(stop)?;
            return Err(Error::Message(format!(
                "{name} timed out. Source tracks retained."
            )));
        }
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(Error::Message(format!(
                    "{name} failed. Source tracks retained."
                )));
            }
            return Ok(child);
        }
        std::thread::sleep(Duration::from_millis(100))
    }
}

fn check_duration(expected: f64, actual: f64) -> Result<()> {
    // Allow small differences from frame boundaries, audio padding and
    // rounded EXTINF durations. Never accept a zero or nonfinite output.
    let tolerance = (0.005 * expected).clamp(0.25, 2.0);
    if !actual.is_finite()
        || actual <= 0.
        || (expected > 0. && (expected - actual).abs() > tolerance)
    {
        return Err(Error::Message(format!(
            "MP4 duration check failed (expected {expected:.3} s, received {actual:.3} s). Source tracks retained."
        )));
    }
    Ok(())
}

pub(super) fn finish(stage: &Path, tracks: Tracks, stop: &AtomicBool) -> Result<PathBuf> {
    let count = tracks.count;
    let missing = || {
        Error::Message(
            "Install FFmpeg and ffprobe on PATH, then resume to package the saved tracks.".into(),
        )
    };
    let ffmpeg = ffmpeg().ok_or_else(missing)?;
    let ffprobe = crate::ffprobe().ok_or_else(missing)?;
    crate::check_tool(&ffmpeg, stage)?;
    crate::check_tool(&ffprobe, stage)?;
    let output = stage.join("stream.mp4");
    match std::fs::remove_file(&output) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.current_dir(stage)
        .args(["-hide_banner", "-nostdin", "-n", "-loglevel", "error"]);
    for i in 0..count {
        cmd.args([
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mpegts,mov,aac,mp3,matroska,webm",
            "-i",
        ])
        .arg(format!("track{i}.bin"));
    }
    if count == 2 {
        cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
    }
    cmd.args(["-c", "copy", "-movflags", "+faststart", "stream.mp4"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    run(&mut cmd, stop, 1800, "FFmpeg")?;
    let file = drift_store::read_private(&output)?;
    let mut probe = Command::new(ffprobe);
    probe
        .current_dir(stage)
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mov",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
            "stream.mp4",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut result = String::new();
    run(&mut probe, stop, 60, "ffprobe")?
        .stdout
        .ok_or_else(damaged)?
        .take(128)
        .read_to_string(&mut result)?;
    check_duration(
        tracks.duration,
        result.trim().parse().map_err(|_| {
            Error::Message(
                "ffprobe could not read the MP4 duration. Source tracks retained.".into(),
            )
        })?,
    )?;
    let current = drift_store::open_payload(&output)?;
    if !drift_store::same_identity(&file, &current)? || current.metadata()?.len() == 0 {
        return Err(damaged());
    }
    current.sync_all()?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_allows_frame_padding_but_not_truncation() {
        for (expected, actual) in [(4., 4.032), (0., 2.), (7200., 7199.)] {
            check_duration(expected, actual).unwrap();
        }
        for actual in [0., -1., f64::INFINITY, f64::NAN, 3., 5.] {
            assert!(check_duration(4., actual).is_err());
        }
        assert!(check_duration(7200., 7197.).is_err());
    }

    #[test]
    fn only_repackage_verified_tracks_from_the_same_capture() {
        let stage = std::env::temp_dir().join(format!("drift-mux-{}", uuid::Uuid::new_v4()));
        drift_store::prepare_stage(&stage).unwrap();
        let stop = AtomicBool::new(false);
        let tracks = Tracks {
            count: 2,
            duration: 33.,
        };
        let video = stage.join("track0.bin");
        let audio = stage.join("track1.bin");
        std::fs::write(&video, b"video").unwrap();
        std::fs::write(&audio, b"audio").unwrap();
        assert!(resume(&stage, [1; 32], &stop).unwrap().is_none());
        save(&stage, [1; 32], &tracks, &stop).unwrap();
        assert_eq!(
            resume(&stage, [1; 32], &stop).unwrap().unwrap().duration,
            33.
        );
        assert!(resume(&stage, [2; 32], &stop).is_err());
        assert!(matches!(
            resume(&stage, [1; 32], &AtomicBool::new(true)),
            Err(Error::Paused)
        ));
        std::fs::write(&audio, b"wrong").unwrap();
        assert!(resume(&stage, [1; 32], &stop).is_err());
        assert_eq!(std::fs::read(&video).unwrap(), b"video");
        std::fs::remove_file(audio).unwrap();
        assert!(resume(&stage, [1; 32], &stop).is_err());
        std::fs::remove_file(video).unwrap();
        std::fs::remove_file(stage.join("mux.json")).unwrap();
        std::fs::remove_dir(stage).unwrap();
    }
}
