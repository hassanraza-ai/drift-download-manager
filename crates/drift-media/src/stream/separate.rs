//! Keep public tracks independent of the private, hash-verified mux inputs.
//! A receipt per track allows retry after only one file reached the destination.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek};

pub(super) fn requested(
    options: &drift_core::JobOptions,
    count: usize,
    installed: impl FnOnce() -> bool,
) -> Result<bool> {
    if !options.keep_tracks && (count != 2 || installed()) {
        return Ok(false);
    }
    if count != 2 {
        return Err(Error::Message(
            "This stream has no separate audio track. Resume to package the saved media.".into(),
        ));
    }
    if options.checksum.is_some() {
        return Err(Error::Message(
            "The expected checksum requires a merged output. Install FFmpeg and ffprobe, then retry.".into(),
        ));
    }
    Ok(true)
}

fn extension(file: &mut File, audio: bool) -> Result<&'static str> {
    let mut header = [0u8; 12];
    let n = file.read(&mut header)?;
    file.rewind()?;
    let bytes = &header[..n];
    Ok(
        if matches!(bytes.get(4..8), Some(b"ftyp" | b"styp" | b"moov")) {
            if audio { "m4a" } else { "mp4" }
        } else if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
            if audio { "mka" } else { "mkv" }
        } else if bytes.starts_with(&[0x47]) {
            "ts"
        } else if audio && bytes.len() >= 2 && bytes[0] == 0xff && bytes[1] & 0xf6 == 0xf0 {
            "aac"
        } else {
            "bin"
        },
    )
}

fn digest_copy(mut file: File, mut out: impl Write, stop: &AtomicBool) -> Result<[u8; 32]> {
    let mut buffer = vec![0; 256 * 1024];
    let mut hash = Sha256::new();
    loop {
        check(stop)?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        out.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
    }
}

fn export(
    stage: &Path,
    stem: &str,
    index: usize,
    expected: [u8; 32],
    stop: &AtomicBool,
) -> Result<(PathBuf, u64)> {
    let folder = stage.parent().ok_or_else(invalid)?;
    let mut file = drift_store::read_private(&stage.join(format!("track{index}.bin")))?;
    let size = file.metadata()?.len();
    let suffix = extension(&mut file, index == 1)?;
    let kind = if index == 0 { "video" } else { "audio" };
    let receipt = stage.join(format!("{kind}-export.json"));
    // Leave room for numbering and both suffixes without splitting UTF-8.
    let shortened = &stem[..stem.floor_char_boundary(150)];
    let candidate = |index: u32| {
        let number = if index == 0 {
            String::new()
        } else {
            format!(" ({index})")
        };
        safe_name(&format!("{shortened}{number}.{kind}.{suffix}"))
    };
    if let Ok(index @ 0..=9999) = drift_store::read_json::<u32>(&receipt) {
        let path = folder.join(candidate(index));
        if let Ok(existing) = drift_store::read_private(&path)
            && existing.metadata()?.len() == size
            && digest_copy(existing, std::io::sink(), stop)? == expected
        {
            return Ok((path, size));
        }
    }
    let mut tmp = tempfile::NamedTempFile::new_in(stage)?;
    if digest_copy(file, &mut tmp, stop)? != expected {
        return Err(Error::NeedsRepair("Media changed during export.".into()));
    }
    tmp.as_file().sync_all()?;
    for index in 0..10_000 {
        check(stop)?;
        let path = folder.join(candidate(index));
        if path.symlink_metadata().is_ok() {
            continue;
        }
        drift_store::write_json(&receipt, &index)?;
        match tmp.persist_noclobber(&path) {
            Ok(_) => {
                drift_store::sync_directory(folder)?;
                return Ok((path, size));
            }
            Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => tmp = err.file,
            Err(err) => return Err(err.error.into()),
        }
    }
    Err(Error::Message(
        "Too many files share this track name.".into(),
    ))
}

pub(super) fn save(stage: &Path, name: &str, stop: &AtomicBool) -> Result<Capture> {
    let [video, audio] = mux::track_hashes(stage)?;
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let (video, left) = export(stage, stem, 0, video, stop)?;
    let (audio, right) = export(stage, stem, 1, audio, stop)?;
    Ok(Capture::Separate {
        video,
        audio,
        bytes: left + right,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_core::JobOptions;
    use std::fs;

    #[test]
    fn missing_tools_export_only_a_pair_without_a_merged_checksum() {
        let mut options = JobOptions::default();
        assert!(requested(&options, 2, || false).unwrap());
        assert!(!requested(&options, 2, || true).unwrap());
        assert!(!requested(&options, 1, || false).unwrap());
        options.checksum = Some("sha256:expected".into());
        assert!(requested(&options, 2, || false).is_err());
        options.checksum = None;
        options.keep_tracks = true;
        assert!(requested(&options, 1, || true).is_err());
        assert!(requested(&options, 2, || true).unwrap());
    }

    #[test]
    fn retry_after_first_track_verifies_the_copy_and_keeps_user_changes() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("stage");
        drift_store::prepare_stage(&stage).unwrap();
        let stop = AtomicBool::new(false);
        let data = b"\x00\x00\x00\x18ftypisom";
        fs::write(stage.join("track0.bin"), data).unwrap();
        let expected = Sha256::digest(data).into();
        let copy = || export(&stage, "movie", 0, expected, &stop).unwrap().0;
        let path = copy();
        assert_eq!(path, root.path().join("movie.video.mp4"));
        assert_eq!(path, copy());
        fs::write(&path, b"new contents").unwrap();
        let second = copy();
        assert_eq!(second, root.path().join("movie (1).video.mp4"));
        assert_eq!(fs::read(path).unwrap(), b"new contents");
        assert_eq!(fs::read(second).unwrap(), data);
        assert!(export(&stage, "other", 0, [0; 32], &stop).is_err());
        assert!(!root.path().join("other.video.mp4").exists());
    }
}
