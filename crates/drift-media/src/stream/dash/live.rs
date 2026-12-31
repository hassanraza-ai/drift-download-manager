//! Capture explicitly advertised segments. Never infer future segment URLs
//! from a wall clock or accept a change of representation halfway through.
use super::*;
use recovery::Recorder;
use std::{collections::VecDeque, sync::atomic::Ordering};

pub(in crate::stream) struct Window {
    url: Url,
    height: Option<u64>,
    tracks: Vec<Track>,
    delay: Option<Duration>,
}

fn changed() -> Error {
    Error::NeedsRepair("DASH timeline or representation changed. Staged recording retained.".into())
}

impl Window {
    pub(in crate::stream) fn parse(url: &Url, data: &[u8], height: Option<u64>) -> Result<Self> {
        let doc = document(data)?;
        let root = doc.root_element();
        let delay = if root.attribute("type") == Some("dynamic") {
            let interval = match root.attribute("minimumUpdatePeriod") {
                None => 5.,
                Some("PT0S") => 0.5,
                Some(s) => seconds(s).ok_or_else(invalid)?,
            };
            Some(Duration::from_secs_f64(interval.clamp(0.5, 7200.)))
        } else {
            None
        };
        let mut tracks = select(url, root, height)?;
        // Bind a resume to the complete set of selected representations.
        // A new or missing audio track cannot silently change the result.
        use sha2::{Digest, Sha256};
        let mut selection = Sha256::new();
        for track in &tracks {
            if track.dash_identity.is_none() || track.parts.iter().all(|p| p.initialization) {
                return Err(Error::Message(
                    "Live DASH requires an explicit SegmentTimeline.".into(),
                ));
            }
            selection.update(track.dash_identity.ok_or_else(invalid)?);
            let mut end = None;
            for part in track.parts.iter().filter(|p| !p.initialization) {
                let timing = part.timing.ok_or_else(invalid)?;
                if end.is_some_and(|t| t != timing.start) {
                    return Err(changed());
                }
                end = Some(timing.end);
            }
        }
        for (i, track) in tracks.iter_mut().enumerate() {
            track.dash_identity = Some(selection.clone().chain_update([i as u8]).finalize().into());
        }
        Ok(Self {
            url: url.clone(),
            height,
            tracks,
            delay,
        })
    }
}

struct Output {
    identity: [u8; 32],
    state: Recorder,
    file: File,
    pending: VecDeque<Part>,
}

impl Output {
    fn enqueue(&mut self, mut track: Track, first: bool) -> Result<()> {
        if track.dash_identity != Some(self.identity) {
            return Err(changed());
        }
        let start = track
            .parts
            .iter()
            .find_map(|p| p.timing)
            .ok_or_else(invalid)?
            .start;
        let skip = if let Some(next) = self.state.next() {
            let count = track
                .parts
                .iter()
                .take_while(|p| p.initialization || p.timing.is_some_and(|t| t.end <= next))
                .count();
            if start > next
                || (start != next
                    && track.parts[..count]
                        .last()
                        .and_then(|p| p.timing)
                        .is_none_or(|t| t.end != next))
            {
                return Err(changed());
            }
            count
        } else {
            0
        };
        if first {
            self.state
                .resume(&mut self.file, start, &track.parts[..skip])?;
        }
        track.parts.drain(..skip);
        self.pending = track.parts.into();
        Ok(())
    }
}

pub(in crate::stream) async fn record(
    profile: &Profile,
    mut window: Window,
    limits: Recording,
    stage: &Path,
    finish: &AtomicBool,
    advance: &impl Fn(u64),
) -> Result<Tracks> {
    if window.delay.is_none() && !stage.join("track0.dash.json").try_exists()? {
        return Err(Error::Message(
            "Use on-demand capture for a static DASH manifest.".into(),
        ));
    }
    let mut outputs = Vec::new();
    let mut total = 0;
    let mut elapsed = limits.duration as f64;
    for (i, track) in window.tracks.iter().enumerate() {
        let identity = track.dash_identity.ok_or_else(invalid)?;
        let path = stage.join(format!("track{i}.bin"));
        let (state, file) =
            Recorder::open_track(&path, path.with_extension("dash.json"), identity, &limits)
                .await?;
        total += state.boundary();
        elapsed = elapsed.min(state.elapsed());
        outputs.push(Output {
            identity,
            state,
            file,
            pending: VecDeque::new(),
        });
    }
    if total > limits.max_bytes {
        return Err(changed());
    }
    let deadline =
        Instant::now() + Duration::from_secs_f64((limits.duration as f64 - elapsed).max(0.));
    let request = Part::new(&window.url, window.url.as_str())?;
    let mut first = true;
    let work = async {
        loop {
            if window.tracks.len() != outputs.len() {
                return Err(changed());
            }
            for (output, track) in outputs.iter_mut().zip(window.tracks) {
                output.enqueue(track, first)?;
            }
            if first {
                advance(total);
                first = false;
            }
            // Interleave the tracks so finish requests see similar durations.
            while let Some(output) = outputs
                .iter_mut()
                .filter(|o| !o.pending.is_empty())
                .min_by(|a, b| a.state.elapsed().total_cmp(&b.state.elapsed()))
            {
                let part = output.pending.pop_front().ok_or_else(invalid)?;
                if let Some(timing) = part.timing
                    && output.state.elapsed() + timing.seconds() > limits.duration as f64 + 1e-8
                {
                    output.pending.clear();
                    window.delay = None;
                    continue;
                }
                let bytes = get(profile, &part, PART).await?;
                if total + bytes.len() as u64 > limits.max_bytes {
                    return Ok(());
                }
                output.file.write_all(&bytes)?;
                output.state.written(&output.file, &part, &bytes)?;
                total += bytes.len() as u64;
                advance(bytes.len() as u64);
            }
            let Some(delay) = window.delay else { break };
            if outputs
                .iter()
                .all(|o| o.state.elapsed() >= limits.duration as f64 - 1e-8)
            {
                break;
            }
            tokio::time::sleep(delay).await;
            let (base, data) = fetch(profile, &request, MANIFEST).await?;
            window = Window::parse(&base, &data, window.height)?;
        }
        Ok::<(), Error>(())
    };
    let finishing = async {
        while !finish.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    };
    tokio::select! {
        biased;
        _=finishing=>{},
        _=tokio::time::sleep_until(deadline.into())=>{},
        result=work=>result?,
    }
    for output in &outputs {
        let boundary = output.state.boundary();
        if boundary == 0 {
            return Err(Error::Message(
                "Recording ended before every DASH track had a complete segment.".into(),
            ));
        }
        output.file.set_len(boundary)?;
        output.file.sync_all()?;
    }
    Ok(Tracks {
        count: outputs.len(),
        duration: outputs.iter().map(|o| o.state.elapsed()).fold(0., f64::max),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(entries: &str) -> String {
        format!(
            r#"<MPD type="dynamic" minimumUpdatePeriod="PT1.25S">
        <Period id="demo"><AdaptationSet contentType="video">
        <SegmentTemplate media="$Time$.m4s" timescale="10">
        <SegmentTimeline>{entries}</SegmentTimeline></SegmentTemplate>
        <Representation id="one" height="360"/></AdaptationSet></Period></MPD>"#
        )
    }

    fn parse(text: &str) -> Result<Window> {
        Window::parse(
            &Url::parse("https://example.test/movie.mpd").unwrap(),
            text.as_bytes(),
            None,
        )
    }

    #[test]
    fn moving_timeline_keeps_track_identity_and_respects_update_period() {
        let raw = manifest(r#"<S t="80" d="15" r="1"/>"#);
        assert!(choices(raw.as_bytes()).unwrap().live);
        let window = parse(&raw).unwrap();
        assert_eq!(window.delay, Some(Duration::from_millis(1250)));
        let track = &window.tracks[0];
        assert_eq!(track.parts[1].url.path(), "/95.m4s");
        assert_eq!(track.parts[1].timing.unwrap().seconds(), 1.5);
        let moved = parse(&manifest(r#"<S t="95" d="15" r="2"/>"#)).unwrap();
        assert_eq!(track.dash_identity, moved.tracks[0].dash_identity);
        let switched = parse(&raw.replace("one", "two")).unwrap();
        assert_ne!(track.dash_identity, switched.tracks[0].dash_identity);
    }

    #[test]
    fn reject_gaps_overlaps_unbounded_and_protected_windows() {
        for invalid in [
            r#"<S d="10"/><S t="11" d="10"/>"#,
            r#"<S d="10"/><S t="9" d="10"/>"#,
            r#"<S d="1" r="-1"/>"#,
            r#"<S t="18446744073709551615" d="1"/>"#,
            r#"<S d="10"/><ContentProtection/>"#,
        ] {
            assert!(parse(&manifest(invalid)).is_err());
        }
        let raw = manifest(r#"<S d="10"/>"#);
        assert!(parse(&raw.replace("PT1.25S", "NaN")).is_err());
        assert!(parse(&raw.replace("$Time$", "https://elsewhere.invalid/$Time$")).is_err());
        assert!(
            tracks(
                &Url::parse("https://example.test/live").unwrap(),
                raw.as_bytes(),
                None
            )
            .is_err()
        );
    }
}
