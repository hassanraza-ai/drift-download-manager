//! Explicit manifest capture. Network access belongs to Drift. The muxer
//! receives only local track files and a restricted set of demuxers.
mod dash;
mod hls;
mod recovery;
use super::{ffmpeg, stop_child};
use drift_core::{Error, check, filename, safe_name, validate_url};
use drift_http::{Profile, RUNTIME};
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
                .is_some_and(|v| v.starts_with(&prefix))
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
    track: Track,
    file: &mut File,
    mut recording: Option<&mut recovery::Recorder>,
    advance: &impl Fn(u64),
) -> Result<bool> {
    use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    if track.parts.is_empty() || track.parts.len() > MAX_PARTS {
        return Err(invalid());
    }

    let mut cached: Option<(Encryption, Vec<u8>)> = None;
    for part in track.parts {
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

fn mux(stage: &Path, count: usize, stop: &AtomicBool) -> Result<PathBuf> {
    let ffmpeg = ffmpeg()
        .ok_or_else(|| Error::Message("Install FFmpeg to mux the staged media tracks.".into()))?;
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
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    loop {
        if check(stop).is_err() || start.elapsed() > Duration::from_secs(1800) {
            stop_child(&mut child);
            check(stop)?;
            return Err(Error::Message("Muxing timed out.".into()));
        }
        if let Some(status) = child.try_wait()? {
            if !status.success() || output.metadata()?.len() == 0 {
                return Err(Error::Message(
                    "FFmpeg failed. Source tracks retained.".into(),
                ));
            }
            drift_store::open_payload(&output)?.sync_all()?;
            return Ok(output);
        }
        std::thread::sleep(Duration::from_millis(100))
    }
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

pub fn capture(
    url: Url,
    stage: &Path,
    options: &drift_core::JobOptions,
    stop: &AtomicBool,
    finish_recording: &AtomicBool,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    check(stop)?;
    drift_store::prepare_stage(stage)?;
    let name = filename(&url, None);
    let name = safe_name(&format!(
        "{}.mp4",
        name.rsplit_once('.')
            .map_or(name.as_str(), |(stem, _)| stem)
    ));
    report(&name, None, 0);
    let count = RUNTIME.block_on(async {
        let profile = Profile::new(url.clone(), &options.network)?.same_origin_only();
        let work = async {
            let (url, root) = fetch(&profile, &Part::new(&url, url.as_str())?, MANIFEST).await?;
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
                hls::record(
                    &profile,
                    &url,
                    &root,
                    limits,
                    &stage.join("track0.bin"),
                    finish_recording,
                    &advance,
                )
                .await?;
                return Ok(1);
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
            Ok(count)
        };
        let cancelled = async {
            while check(stop).is_ok() {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        };
        tokio::select! {r=work=>r,_=cancelled=>Err(Error::Paused)}
    })?;
    let output = mux(stage, count, stop)?;
    let len = output.metadata()?.len();
    report(&name, Some(len), len);
    Ok(output)
}

/// Offline property checks shared with the generated fixture harness.
#[cfg(feature = "test-fixtures")]
pub fn check_generated_manifests(start: u64, size: u64, duration: usize, repeat: usize) {
    hls::check_generated(start, size);
    dash::check_generated(start as usize, duration, repeat);
}
