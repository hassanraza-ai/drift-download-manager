use super::{LiveControl, media_parts, parse_playlist, reject_protection};
use crate::segments::{SegmentWriter, fetch_manifest, identity};
use drift_core::{CancellationToken, Error, Result, check};
use drift_http::HttpClient;
use drift_store::{prepare_stage, read_json, write_json};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, sleep};
use url::Url;

const MAX_DURATION: Duration = Duration::from_secs(2 * 60 * 60);
const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
struct Capture {
    source: [u8; 32],
    init: Option<[u8; 32]>,
    discontinuity: usize,
    next: usize,
    bytes: u64,
    duration: Duration,
    finished: bool,
}

pub(super) fn checkpointed_bytes(stage: &Path) -> io::Result<u64> {
    let state: Capture = read_json(&stage.join("hls-live.json"))?;
    if fs::metadata(stage.join("hls-live-output"))?.len() < state.bytes {
        return Err(io::Error::other("The HLS recording is incomplete."));
    }
    Ok(state.bytes)
}

pub(super) fn has_capture(stage: &Path, url: &Url) -> bool {
    read_json::<Capture>(&stage.join("hls-live.json"))
        .is_ok_and(|capture| capture.source == identity(url, "hls-live"))
}

pub(super) async fn capture(
    client: &HttpClient,
    manifest: (Url, String),
    stage: &Path,
    control: (&CancellationToken, LiveControl<'_>),
    stem: &str,
    callbacks: (impl Fn(&str, Option<u64>, u64), impl Fn(u64)),
) -> Result<PathBuf> {
    let (report, advance) = callbacks;
    let (stop, LiveControl { save, ready }) = control;
    let (mut url, mut text) = manifest;
    prepare_stage(stage)?;
    let source = identity(&url, "hls-live");
    let checkpoint = stage.join("hls-live.json");
    let path = stage.join("hls-live-output");
    let mut saved = read_json::<Capture>(&checkpoint)
        .ok()
        .filter(|state| state.source == source);
    if saved.is_none() {
        match fs::remove_file(&checkpoint) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    let saved_bytes = saved.as_ref().map_or(0, |state| state.bytes);
    if file.metadata()?.len() < saved_bytes {
        return Err(Error::Message(
            "The HLS recording is missing saved bytes.".into(),
        ));
    }
    file.set_len(saved_bytes)?;
    file.seek(SeekFrom::Start(saved_bytes))?;
    let started = Instant::now();
    let mut last_segment = started;
    loop {
        check(stop)?;
        reject_protection(&text)?;
        let playlist = parse_playlist(&text)?;
        let media = media_parts(&url, &text, &playlist)?;
        let init = media
            .init
            .as_ref()
            .map(|part| identity(&part.url, &format!("{:?}", part.range)));
        let name = format!("{stem}.{}", media.extension);
        let mut writer = SegmentWriter::new(client, stop);
        let state = saved.get_or_insert_with(|| Capture {
            source,
            init,
            discontinuity: playlist.discontinuity_sequence,
            next: playlist.media_sequence,
            bytes: 0,
            duration: Duration::ZERO,
            finished: false,
        });
        report(&name, None, state.bytes);
        if state.bytes > 0 {
            ready();
        }
        if state.finished || state.bytes > 0 && save.is_cancelled() {
            state.finished = true;
            write_json(&checkpoint, state)?;
            report(&name, Some(state.bytes), state.bytes);
            return Ok(path);
        }
        if state.init != init || state.discontinuity != playlist.discontinuity_sequence {
            return Err(Error::Message(
                "The HLS stream changed format during recording.".into(),
            ));
        }
        if state.next < playlist.media_sequence {
            return Err(Error::Message(
                "The HLS playlist advanced past the next segment in the recording.".into(),
            ));
        }

        if let Some(init) = media.init.filter(|_| state.bytes == 0)
            && !writer.write(init, &mut file, MAX_BYTES, &advance).await?
        {
            return Err(Error::Message(
                "The HLS initialization segment exceeds the recording limit.".into(),
            ));
        }
        for (part, segment) in media.parts.into_iter().zip(playlist.segments.values()) {
            if segment.number() < state.next {
                continue;
            }
            let duration = state.duration.saturating_add(segment.duration.duration());
            let available = MAX_BYTES.saturating_sub(file.stream_position()?);
            let written = if duration > MAX_DURATION || available == 0 {
                false
            } else {
                tokio::select! {
                    biased;
                    _ = save.cancelled(), if state.bytes > 0 => false,
                    written = writer.write(part, &mut file, available, &advance) => written?,
                }
            };
            if !written {
                file.set_len(state.bytes)?;
                if state.bytes == 0 {
                    return Err(Error::Message(
                        "The first HLS segment exceeds the recording limit.".into(),
                    ));
                }
                state.finished = true;
                break;
            }
            state.bytes = file.stream_position()?;
            state.next = segment
                .number()
                .checked_add(1)
                .ok_or_else(super::invalid_playlist)?;
            state.duration = duration;
            state.finished = duration >= MAX_DURATION || state.bytes >= MAX_BYTES;
            file.sync_data()?;
            write_json(&checkpoint, state)?;
            ready();
            last_segment = Instant::now();
            if state.finished {
                break;
            }
        }
        if playlist.has_end_list || started.elapsed() >= MAX_DURATION {
            state.finished = true;
        }
        if state.finished {
            file.sync_data()?;
            write_json(&checkpoint, state)?;
            report(&name, Some(state.bytes), state.bytes);
            return Ok(path);
        }
        let interval = (playlist.target_duration / 2)
            .clamp(Duration::from_millis(250), Duration::from_secs(30));
        if last_segment.elapsed() >= (interval * 10).max(Duration::from_secs(30)) {
            return Err(Error::Transient(
                "The HLS stream stopped publishing new segments.".into(),
            ));
        }
        drop(playlist);
        let next = tokio::select! {
            _ = stop.cancelled() => return Err(Error::Paused),
            _ = save.cancelled() => {
                state.finished = true;
                write_json(&checkpoint, state)?;
                report(&name, Some(state.bytes), state.bytes);
                return Ok(path);
            }
            next = async {
                sleep(interval).await;
                fetch_manifest(client, url, stop).await
            } => next,
        };
        (url, text) = next?;
    }
}
