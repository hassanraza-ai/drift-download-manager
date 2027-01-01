//! Explicit manifest capture. Network access belongs to Drift. The muxer
//! receives only local track files and a restricted set of demuxers.
mod dash;
mod hls;
mod mux;
mod recovery;
mod separate;
use super::{ffmpeg, stop_child};
use drift_core::{Error, check, filename, safe_name, validate_url};
use drift_http::{Profile, RUNTIME};
use mux::Tracks;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use url::Url;

const MANIFEST: usize = 4 * 1024 * 1024;
const PART: usize = 128 * 1024 * 1024;
const MAX_PARTS: usize = 100_000;
type Result<T> = std::result::Result<T, Error>;

fn invalid() -> Error {
    Error::Message("Invalid or unsupported stream manifest.".into())
}
fn drm() -> Error {
    Error::Message("Protected stream. Drift does not bypass DRM.".into())
}

#[derive(Clone, PartialEq)]
struct Encryption {
    key: Url,
    iv: [u8; 16],
}
#[derive(Clone, Copy)]
struct Timing {
    start: u64,
    end: u64,
    scale: u64,
}
impl Timing {
    fn seconds(self) -> f64 {
        (self.end - self.start) as f64 / self.scale as f64
    }
}

struct Part {
    timing: Option<Timing>,
    initialization: bool,
    duration: f32,
    discontinuity: u64,
    map: Option<[u8; 32]>,
    url: Url,
    range: Option<(u64, u64)>,
    encryption: Option<Encryption>,
}
impl Part {
    fn new(base: &Url, uri: &str) -> Result<Self> {
        let url = base.join(uri.trim()).map_err(|_| invalid())?;
        if base.origin() != url.origin() {
            return Err(Error::Message(
                "Cross-origin media references are disabled.".into(),
            ));
        }
        Ok(Self {
            url: validate_url(url.as_str())?,
            initialization: false,
            timing: None,
            duration: 0.,
            discontinuity: 0,
            map: None,
            range: None,
            encryption: None,
        })
    }
}

#[derive(Default)]
struct Track {
    index: Option<Part>,
    dash_identity: Option<[u8; 32]>,
    parts: Vec<Part>,
    duration: f64,
}

async fn get(profile: &Profile, part: &Part, cap: usize) -> Result<Vec<u8>> {
    fetch(profile, part, cap).await.map(|(_, data)| data)
}

// Resolve relative references against the final URL after a same-origin redirect.
async fn fetch(profile: &Profile, part: &Part, cap: usize) -> Result<(Url, Vec<u8>)> {
    let mut exchange = profile
        .request(part.url.clone(), false, part.range, None)
        .await?;
    let res = &mut exchange.response;
    let expected = if let Some((start, end)) = part.range {
        let prefix = format!("bytes {start}-{end}/");
        if res.status() != 206
            || !drift_core::header_text(res.headers(), "content-range")
                .and_then(|v| v.strip_prefix(&prefix))
                .is_some_and(|v| {
                    v == "*"
                        || (v.bytes().all(|b| b.is_ascii_digit())
                            && v.parse::<u64>().is_ok_and(|total| total > end))
                })
            || drift_core::header_text(res.headers(), "content-encoding")
                .is_some_and(|v| !v.eq_ignore_ascii_case("identity"))
        {
            return Err(Error::RangeMismatch);
        }
        Some(
            end.checked_sub(start)
                .and_then(|s| s.checked_add(1))
                .ok_or_else(invalid)?,
        )
    } else {
        if res.status() != 200 {
            return Err(Error::Message(format!("Media HTTP {}", res.status())));
        }
        res.content_length()
    };
    if expected.is_some_and(|n| n > cap as u64) {
        return Err(Error::Message("Media resource exceeds size limit.".into()));
    }
    let mut data = Vec::new();
    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|_| Error::Message("Media connection interrupted.".into()))?
    {
        if data.len() + chunk.len() > cap {
            return Err(invalid());
        }
        profile.pace(res.url(), chunk.len() as u64).await;
        data.extend_from_slice(&chunk);
    }
    if data.is_empty() || expected.is_some_and(|n| n != data.len() as u64) {
        return Err(invalid());
    }
    Ok((res.url().clone(), data))
}

struct Recording {
    duration: u64,
    max_bytes: u64,
}

async fn save_track(
    profile: &Profile,
    mut track: Track,
    file: &mut File,
    mut recording: Option<&mut recovery::Recorder>,
    advance: &impl Fn(u64),
) -> Result<bool> {
    use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    let fragments = if let Some(index) = track.index.take() {
        let bytes = get(profile, &index, dash::sidx::MAX_INDEX).await?;
        Some(dash::sidx::fragments(index, &bytes)?)
    } else {
        None
    };
    let count = track.parts.len() + fragments.as_ref().map_or(0, |f| f.len());
    if !(1..=MAX_PARTS).contains(&count) {
        return Err(invalid());
    }

    let mut cached: Option<(Encryption, Vec<u8>)> = None;
    for part in track
        .parts
        .into_iter()
        .chain(fragments.into_iter().flatten())
    {
        let mut bytes = get(profile, &part, PART).await?;
        let plain = if let Some(enc) = &part.encryption {
            if !cached.as_ref().is_some_and(|(source, _)| source == enc) {
                let key = get(profile, &Part::new(&enc.key, enc.key.as_str())?, 16).await?;
                cached = Some((enc.clone(), key));
            }
            let key = &cached.as_ref().unwrap().1;
            cbc::Decryptor::<aes::Aes128>::new_from_slices(key, &enc.iv)
                .map_err(|_| invalid())?
                .decrypt_padded_mut::<Pkcs7>(&mut bytes)
                .map_err(|_| invalid())?
        } else {
            bytes.as_slice()
        };
        if let Some(cap) = &recording
            && file.metadata()?.len().saturating_add(plain.len() as u64) > cap.max_bytes
        {
            return Ok(false);
        }
        file.write_all(plain)?;
        if let Some(state) = recording.as_deref_mut() {
            state.written(file, &part, plain)?;
        }
        advance(plain.len() as u64);
    }
    file.sync_all()?;
    Ok(true)
}

/// Public metadata only. A preview never exposes a variant URL or fetches
/// a child playlist, media segment, encryption key or license.
#[derive(Debug)]
pub struct Choices {
    pub format: &'static str,
    pub live: bool,
    pub heights: Vec<u64>,
}

pub fn inspect(address: &str, network: &drift_core::Network, stop: &AtomicBool) -> Result<Choices> {
    check(stop)?;
    let url = validate_url(address)?;
    let profile = Profile::new(url.clone(), network)?.same_origin_only();
    let root = Part::new(&url, url.as_str())?;
    let (base,bytes)=RUNTIME.block_on(async {
        tokio::select!{
            result=fetch(&profile,&root,MANIFEST)=>result,
            _=async{while check(stop).is_ok(){tokio::time::sleep(Duration::from_millis(80)).await;}}=>Err(Error::Paused)
        }
    })?;
    check(stop)?;
    let mut choices = if bytes.starts_with(b"#EXTM3U") {
        hls::choices(&base, &bytes)?
    } else {
        dash::choices(&bytes)?
    };
    choices.heights.retain(|h| (1..=16384).contains(h));
    choices.heights.sort_unstable_by(|a, b| b.cmp(a));
    choices.heights.dedup();
    Ok(choices)
}

pub enum Capture {
    File(PathBuf),
    Separate {
        video: PathBuf,
        audio: PathBuf,
        bytes: u64,
    },
}

pub fn capture(
    url: Url,
    stage: &Path,
    options: &drift_core::JobOptions,
    stop: &AtomicBool,
    finish_recording: &AtomicBool,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<Capture> {
    check(stop)?;
    drift_store::prepare_stage(stage)?;
    let name = filename(&url, None);
    let name = safe_name(&format!(
        "{}.mp4",
        name.rsplit_once('.')
            .map_or(name.as_str(), |(stem, _)| stem)
    ));
    report(&name, None, 0);
    let source = mux::source_id(&url, options);
    let tracks = if let Some(ready) = mux::resume(stage, source, stop)? {
        ready
    } else {
        let ready = RUNTIME.block_on(async {
            let profile = Profile::new(url.clone(), &options.network)?.same_origin_only();
            let work = async {
                let (url, root) =
                    fetch(&profile, &Part::new(&url, url.as_str())?, MANIFEST).await?;
                if let Some(duration) = options.record_seconds {
                    let limits = Recording {
                        duration,
                        max_bytes: options.record_kib.unwrap_or(4_194_304).min(4_194_304) * 1024,
                    };
                    if !root.starts_with(b"#EXTM3U") {
                        return dash::record(
                            &profile,
                            dash::Window::parse(&url, &root, options.max_height)?,
                            limits,
                            stage,
                            finish_recording,
                            &advance,
                        )
                        .await;
                    }
                    let duration = hls::record(
                        &profile,
                        &url,
                        &root,
                        limits,
                        &stage.join("track0.bin"),
                        finish_recording,
                        &advance,
                    )
                    .await?;
                    return Ok(Tracks { count: 1, duration });
                }
                let tracks = if root.starts_with(b"#EXTM3U") {
                    hls::tracks(&profile, &url, &root, options.max_height).await?
                } else {
                    dash::tracks(&url, &root, options.max_height)?
                };
                let count = tracks.len();
                if !(1..=2).contains(&count) {
                    return Err(invalid());
                }
                let duration = tracks.iter().map(|t| t.duration).fold(0., f64::max);
                for (index, track) in tracks.into_iter().enumerate() {
                    save_track(
                        &profile,
                        track,
                        &mut drift_store::create_payload(&stage.join(format!("track{index}.bin")))?,
                        None,
                        &advance,
                    )
                    .await?;
                }
                Ok(Tracks { count, duration })
            };
            let cancelled = async {
                while check(stop).is_ok() {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            };
            tokio::select! {r=work=>r,_=cancelled=>Err(Error::Paused)}
        })?;
        mux::save(stage, source, &ready, stop)?;
        ready
    };
    if separate::requested(options, tracks.count, || {
        ffmpeg().is_some() && crate::ffprobe().is_some()
    })? {
        return separate::save(stage, options.name.as_deref().unwrap_or(&name), stop);
    }
    let output = mux::finish(stage, tracks, stop)?;
    let len = output.metadata()?.len();
    report(&name, Some(len), len);
    Ok(Capture::File(output))
}

/// Offline property checks shared with the generated fixture harness.
#[cfg(feature = "test-fixtures")]
pub fn check_generated_manifests(start: u64, size: u64, duration: usize, repeat: usize) {
    hls::check_generated(start, size);
    dash::check_generated(start as usize, duration, repeat);
}
