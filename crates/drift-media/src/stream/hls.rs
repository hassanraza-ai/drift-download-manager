use super::*;
use m3u8_rs::{AlternativeMediaType, ByteRange, KeyMethod, MediaPlaylist, Playlist};

fn parse(data: &[u8]) -> Result<Playlist> {
    let text = std::str::from_utf8(data).map_err(|_| invalid())?;
    for line in text.lines().map(str::trim) {
        if line.starts_with("#EXT-X-SESSION-KEY")
            || (line.starts_with("#EXT-X-KEY:")
                && (line.contains("SAMPLE-AES")
                    || line.contains("KEYFORMAT=") && !line.contains("KEYFORMAT=\"identity\"")))
        {
            return Err(drm());
        }
    }
    m3u8_rs::parse_playlist_res(data).map_err(|_| invalid())
}

fn set_range(part: &mut Part, range: ByteRange, previous: Option<&Part>) -> Result<()> {
    let offset = range
        .offset
        .or_else(|| {
            let last = previous.filter(|p| p.url == part.url)?;
            last.range?.1.checked_add(1)
        })
        .ok_or_else(invalid)?;
    part.range = Some((
        offset,
        offset
            .checked_add(range.length.checked_sub(1).ok_or_else(invalid)?)
            .ok_or_else(invalid)?,
    ));
    Ok(())
}

fn media(base: &Url, list: MediaPlaylist) -> Result<Track> {
    if !list.end_list {
        return Err(Error::Message(
            "Live playlists require a recording duration.".into(),
        ));
    }
    let mut track = Track::default();
    let mut active = None;
    let mut map = None;
    let mut discontinuity = list.discontinuity_sequence;
    for (index, segment) in list.segments.into_iter().enumerate() {
        if let Some(key) = segment.key {
            match key.method {
                KeyMethod::None => active = None,
                KeyMethod::AES128 if key.keyformat.as_deref().is_none_or(|v| v == "identity") => {
                    let key_url = Part::new(base, &key.uri.ok_or_else(invalid)?)?.url;
                    let iv = key
                        .iv
                        .map(|s| {
                            u128::from_str_radix(
                                s.trim_start_matches("0x").trim_start_matches("0X"),
                                16,
                            )
                            .map(u128::to_be_bytes)
                            .map_err(|_| invalid())
                        })
                        .transpose()?;
                    active = Some((key_url, iv))
                }
                _ => return Err(drm()),
            }
        }
        if let Some(init_map) = segment.map {
            let mut init = Part::new(base, &init_map.uri)?;
            init.initialization = true;
            if let Some(range) = init_map.byte_range {
                set_range(&mut init, range, track.parts.last())?
            }
            if let Some((key, iv)) = &active {
                init.encryption = Some(Encryption {
                    key: key.clone(),
                    iv: iv.ok_or_else(invalid)?,
                })
            }
            map = Some(recovery::reference(&init));
            track.parts.push(init);
        }
        let mut part = Part::new(base, &segment.uri)?;
        if let Some(range) = segment.byte_range {
            set_range(&mut part, range, track.parts.last())?
        }
        if let Some((key, iv)) = &active {
            let sequence = list
                .media_sequence
                .checked_add(index as u64)
                .ok_or_else(invalid)?;
            part.encryption = Some(Encryption {
                key: key.clone(),
                iv: iv.unwrap_or((sequence as u128).to_be_bytes()),
            });
        }
        if segment.discontinuity {
            discontinuity = discontinuity.checked_add(1).ok_or_else(invalid)?;
        }
        part.discontinuity = discontinuity;
        part.map = map;
        part.duration = segment.duration;
        track.duration += f64::from(segment.duration);
        track.parts.push(part);
    }
    Ok(track)
}

pub(super) fn choices(base: &Url, data: &[u8]) -> Result<Choices> {
    let mut choices = Choices {
        format: "HLS",
        live: false,
        heights: Vec::new(),
    };
    match parse(data)? {
        Playlist::MediaPlaylist(mut list) => {
            choices.live = !list.end_list;
            // Validate this window without starting a live recording.
            list.end_list = true;
            media(base, list)?;
        }
        Playlist::MasterPlaylist(master) => {
            choices.heights = master
                .variants
                .iter()
                .filter(|v| !v.is_i_frame && Part::new(base, &v.uri).is_ok())
                .filter_map(|v| v.resolution.as_ref().map(|r| r.height))
                .collect();
        }
    }
    Ok(choices)
}

pub(super) async fn tracks(
    profile: &Profile,
    url: &Url,
    data: &[u8],
    height: Option<u64>,
) -> Result<Vec<Track>> {
    let master = match parse(data)? {
        Playlist::MediaPlaylist(list) => return Ok(vec![media(url, list)?]),
        Playlist::MasterPlaylist(m) => m,
    };
    let variant = master
        .variants
        .iter()
        .filter(|v| {
            !v.is_i_frame
                && Part::new(url, &v.uri).is_ok()
                && height.is_none_or(|max| v.resolution.as_ref().is_some_and(|r| r.height <= max))
        })
        .max_by_key(|v| v.bandwidth)
        .ok_or_else(invalid)?;
    let mut uris = vec![variant.uri.as_str()];
    if let Some(group) = &variant.audio
        && let Some(audio) = master
            .alternatives
            .iter()
            .filter(|a| a.group_id == *group && matches!(a.media_type, AlternativeMediaType::Audio))
            .max_by_key(|a| a.default)
        && let Some(uri) = &audio.uri
    {
        uris.push(uri)
    }
    let mut tracks = Vec::new();
    for uri in uris {
        let part = Part::new(url, uri)?;
        let (base, bytes) = fetch(profile, &part, MANIFEST).await?;
        let Playlist::MediaPlaylist(list) = parse(&bytes)? else {
            return Err(invalid());
        };
        tracks.push(media(&base, list)?);
    }
    Ok(tracks)
}

// Poll a media playlist, carrying the sequence cursor across sliding windows.
// Keep the entire window during parsing so IV and implicit byte offsets remain valid.
pub(super) async fn record(
    profile: &Profile,
    url: &Url,
    root: &[u8],
    recording: Recording,
    path: &Path,
    finish: &AtomicBool,
    advance: &impl Fn(u64),
) -> Result<f64> {
    let duration = recording.duration;
    let mut data = root.to_vec();
    let mut base = url.clone();
    let (mut state, mut file) = recovery::Recorder::open(path, url, &recording).await?;
    let mut recorded = state.elapsed();
    let mut first = true;
    let deadline = Instant::now() + Duration::from_secs_f64((duration as f64 - recorded).max(0.));
    let windows = async {
        loop {
            let Playlist::MediaPlaylist(mut list) = parse(&data)? else {
                return Err(Error::Message(
                    "Select a direct HLS media playlist to record.".into(),
                ));
            };
            let start = list.media_sequence;
            let next = state.next().unwrap_or(start);
            if next < start {
                return Err(Error::Message(
                    "Missed live segments. Staged prefix retained.".into(),
                ));
            }
            let delay = Duration::from_millis(list.target_duration.clamp(1, 60) * 500);
            let ended = list.end_list;
            let mut skip = 0;
            let mut keep = 0;
            for (i, segment) in list.segments.iter().enumerate() {
                if start.checked_add(i as u64).ok_or_else(invalid)? < next {
                    skip += 1 + usize::from(segment.map.is_some());
                    keep += 1;
                    continue;
                }
                if !segment.duration.is_finite() || segment.duration <= 0. {
                    return Err(invalid());
                }
                if recorded + f64::from(segment.duration) > duration as f64 {
                    break;
                }
                recorded += f64::from(segment.duration);
                keep += 1;
            }
            let capped = keep < list.segments.len() || recorded >= duration as f64;
            list.segments.truncate(keep);
            list.end_list = true;
            let mut track = media(&base, list)?;
            if next - start > keep as u64 {
                return Err(Error::NeedsRepair(
                    "Live sequence reset. Staged recording retained.".into(),
                ));
            }
            if first {
                state.resume(&mut file, start, &track.parts[..skip])?;
                advance(state.boundary());
                first = false;
            } else if skip != 0 {
                // A channel can restart while the recorder is awake. Reusing
                // a sequence number must not splice unrelated broadcasts.
                state.check_predecessor(&track.parts[..skip])?;
            }
            track.parts.drain(..skip);
            if !track.parts.is_empty()
                && !save_track(profile, track, &mut file, Some(&mut state), advance).await?
            {
                break;
            }
            if ended || capped || Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(delay.min(deadline.saturating_duration_since(Instant::now()))).await;
            if Instant::now() >= deadline {
                break;
            }
            (base, data) = fetch(profile, &Part::new(url, url.as_str())?, MANIFEST).await?;
        }
        Ok::<(), Error>(())
    };
    let finishing = async {
        while !finish.load(std::sync::atomic::Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    };
    tokio::select! {
        biased;
        _=finishing=>{},
        _=tokio::time::sleep_until(deadline.into())=>{},
        result=windows=>result?,
    }
    // A request may be in flight after a new initialization map. Only
    // publish the prefix through the last completely written media part.
    file.set_len(state.boundary())?;
    file.sync_all()?;
    if state.boundary() == 0 {
        return Err(Error::Message(
            "Recording ended before a complete media segment was saved.".into(),
        ));
    }
    Ok(state.elapsed())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byterange_and_default_iv() {
        let Playlist::MediaPlaylist(p)=parse(b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:4\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF:1,\n#EXT-X-BYTERANGE:32@0\nfile\n#EXTINF:1,\n#EXT-X-BYTERANGE:16\nfile\n#EXT-X-ENDLIST\n").unwrap() else{panic!()};
        let track = media(&Url::parse("https://example.test/a.m3u8").unwrap(), p).unwrap();
        assert_eq!(track.parts[1].range, Some((32, 47)));
        assert_eq!(
            track.parts[1].encryption.as_ref().unwrap().iv,
            5u128.to_be_bytes()
        );
    }
    #[test]
    fn protected_stream_is_refused() {
        assert!(
            parse(b"#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"")
                .unwrap_err()
                .to_string()
                .contains("DRM")
        );
    }
}

#[test]
fn input_smoke_hls_byte_ranges() {
    for i in 1..=256u64 {
        let offset = i * 31;
        let size = 1 + i * 97 % 4096;
        check_generated(offset, size);
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
pub(super) fn check_generated(offset: u64, size: u64) {
    let url = Url::parse("https://media.example.test/demo.m3u8").unwrap();
    let raw = format!(
        "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:1,\n#EXT-X-BYTERANGE:{size}@{offset}\nclip\n#EXTINF:1,\n#EXT-X-BYTERANGE:{size}\nclip\n#EXT-X-ENDLIST\n"
    );
    let Playlist::MediaPlaylist(list) = parse(raw.as_bytes()).unwrap() else {
        panic!()
    };
    let track = media(&url, list).unwrap();
    assert_eq!(track.parts.len(), 2);
    assert_eq!(track.parts[0].range, Some((offset, offset + size - 1)));
    assert_eq!(
        track.parts[1].range,
        Some((offset + size, offset + 2 * size - 1))
    );
}
