use drift_core::{Collision, Error};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Error>;
#[derive(Deserialize, Serialize)]
struct Published {
    name: String,
    staged: String,
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    serde_json::from_reader(io::BufReader::new(files::read(path)?)).map_err(io::Error::other)
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    files::atomic_write(path, |file| {
        serde_json::to_writer(file, value).map_err(io::Error::other)
    })
}

fn verified_stage(stage: &Path, folder: &Path) -> io::Result<()> {
    files::directory(stage)?;
    if stage.canonicalize()?.parent() != Some(folder.canonicalize()?.as_path()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Partial directory outside destination",
        ));
    }
    Ok(())
}

pub fn prepare_stage(stage: &Path) -> Result<()> {
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.recursive(true).create(stage)?;
    files::directory(stage)?;
    Ok(())
}

pub fn publish(stage: &Path, file: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    publish_with(stage, file, folder, name, Collision::Number)?
        .ok_or_else(|| Error::Message("Could not number the download.".into()))
}

pub fn publish_with(
    stage: &Path,
    file: &Path,
    folder: &Path,
    name: &str,
    policy: Collision,
) -> Result<Option<PathBuf>> {
    verified_stage(stage, folder)?;
    if file.parent() != Some(stage)
        || drift_core::safe_name(name) != name
        || Path::new(name).file_name().is_none_or(|leaf| leaf != name)
    {
        return Err(Error::Message("Invalid destination filename.".into()));
    }
    let _payload = files::read(file)?;
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let extension = if extension.is_empty() {
        String::new()
    } else {
        format!(".{extension}")
    };
    let staged = file
        .file_name()
        .expect("staged filename")
        .to_string_lossy()
        .into_owned();
    for index in 0..10_000 {
        let name = if index == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({index}){extension}")
        };
        let destination = folder.join(&name);
        write_json(
            &stage.join("publish.json"),
            &Published {
                name,
                staged: staged.clone(),
            },
        )?;
        let published = if policy == Collision::Replace {
            // Rename another link rather than the staged payload. Recovery
            // compares the retained file identity even after an abrupt exit.
            let link = stage.join("replacement.tmp");
            if let Ok(entry) = destination.symlink_metadata()
                && !files::regular(&entry)
            {
                return Err(Error::Message("Only regular files can be replaced.".into()));
            }
            fs::hard_link(file, &link)?;
            drift_core::fault("replace-link");
            let result = fs::rename(&link, &destination);
            if result.is_err() {
                let _ = files::remove_replacement(file);
            }
            result
        } else {
            fs::hard_link(file, &destination)
        };
        match published {
            Ok(()) => {
                drift_core::fault("publish");
                sync_directory(folder)?;
                drift_core::fault("publish-sync");
                return Ok(Some(destination));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => match policy {
                Collision::Skip => return Ok(None),
                Collision::Number => continue,
                Collision::Replace => return Err(error.into()),
            },
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
                ) =>
            {
                return Err(Error::NoSpace);
            }
            Err(error) => {
                return Err(Error::Message(format!(
                    "Could not save the finished file. Choose a folder that supports hard links. {error}"
                )));
            }
        }
    }
    Err(Error::Message("Too many files share this name.".into()))
}

pub fn recover_published(stage: &Path, folder: &Path) -> Option<PathBuf> {
    verified_stage(stage, folder).ok()?;
    let marker: Published = read_json(&stage.join("publish.json")).ok()?;
    let leaf = |value: &str| {
        Path::new(value)
            .file_name()
            .is_some_and(|name| name == value)
    };
    if !leaf(&marker.name) || !leaf(&marker.staged) {
        return None;
    }
    let destination = folder.join(marker.name);
    let staged = stage.join(marker.staged);
    // If the replacement rename did not happen, leave the destination alone.
    // Before the next attempt, restore the single-link invariant on our partial.
    let _ = files::remove_replacement(&staged);
    let left = destination.symlink_metadata().ok()?;
    let right = staged.symlink_metadata().ok()?;
    if !files::regular(&left) || !files::regular(&right) {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if left.dev() == right.dev() && left.ino() == right.ino() {
            return Some(destination);
        }
    }
    #[cfg(windows)]
    if same_file::is_same_file(&destination, staged).ok()? {
        return Some(destination);
    }
    None
}

mod files;
pub use files::{atomic_write, create_payload, open_payload, read as read_private, same_identity};
mod database;
pub use database::Database;

pub fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
mod allocation;
pub use allocation::{ALLOCATION_MESSAGE, take_allocation_notice};
mod sink;
pub use sink::{BLOCK, SegmentSink};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_hard_links_cannot_be_written_or_published() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("partial");
        prepare_stage(&stage).unwrap();
        let original = root.path().join("private");
        fs::write(&original, b"preserve").unwrap();
        let part = stage.join("file.part");
        fs::hard_link(&original, &part).unwrap();
        assert!(create_payload(&part).is_err());
        assert!(SegmentSink::open(&stage, 128).is_err());
        assert!(publish(&stage, &part, root.path(), "copy").is_err());
        assert_eq!(fs::read(original).unwrap(), b"preserve");
        assert!(!root.path().join("copy").exists());
    }

    #[test]
    fn recovery_only_removes_a_verified_second_name_for_the_staged_payload() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("partial");
        prepare_stage(&stage).unwrap();
        let original = root.path().join("old");
        fs::write(&original, b"old").unwrap();
        let file = stage.join("file.part");
        let link = stage.join("replacement.tmp");
        fs::write(&file, b"new").unwrap();
        write_json(
            &stage.join("publish.json"),
            &Published {
                name: "old".into(),
                staged: "file.part".into(),
            },
        )
        .unwrap();
        fs::hard_link(&original, &link).unwrap();
        assert!(recover_published(&stage, root.path()).is_none());
        assert_eq!(fs::read(&link).unwrap(), b"old");
        fs::remove_file(&link).unwrap();
        fs::hard_link(&file, &link).unwrap();
        let third = root.path().join("unrelated");
        fs::hard_link(&file, &third).unwrap();
        assert!(recover_published(&stage, root.path()).is_none());
        assert!(link.exists());
        assert!(open_payload(&file).is_err());
        fs::remove_file(third).unwrap();
        assert!(recover_published(&stage, root.path()).is_none());
        assert!(!link.exists());
        assert!(open_payload(&file).is_ok());
        assert_eq!(fs::read(original).unwrap(), b"old");
        assert_eq!(fs::read(file).unwrap(), b"new");
    }

    #[test]
    fn checkpoints_do_not_truncate_preexisting_temporary_files() {
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("partial");
        prepare_stage(&stage).unwrap();
        let original = root.path().join("private");
        fs::write(&original, b"preserve").unwrap();
        for name in ["ranges.tmp", "manifest.tmp"] {
            fs::hard_link(&original, stage.join(name)).unwrap();
        }
        write_json(&stage.join("manifest.json"), &1).unwrap();
        let mut sink = SegmentSink::open(&stage, 4).unwrap();
        sink.write(0, b"test").unwrap();
        sink.flush().unwrap();
        drop(sink);
        assert!(SegmentSink::open(&stage, 4).unwrap().missing().is_empty());
        assert_eq!(fs::read(original).unwrap(), b"preserve");
    }

    #[cfg(unix)]
    #[test]
    fn refuse_linked_directory_payload_and_recovery_target() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let stage = root.path().join("partial");
        let other = tempfile::tempdir().unwrap();
        symlink(other.path(), &stage).unwrap();
        assert!(prepare_stage(&stage).is_err());
        assert!(SegmentSink::open(&stage, 4).is_err());
        assert!(write_json(&stage.join("manifest.json"), &1).is_err());
        assert_eq!(other.path().read_dir().unwrap().count(), 0);
        fs::remove_file(&stage).unwrap();
        prepare_stage(&stage).unwrap();
        let secret = other.path().join("private");
        fs::write(&secret, b"preserve").unwrap();
        let part = stage.join("file.part");
        symlink(&secret, &part).unwrap();
        assert!(create_payload(&part).is_err());
        assert!(publish(&stage, &part, root.path(), "copy").is_err());
        assert_eq!(fs::read(&secret).unwrap(), b"preserve");
        fs::remove_file(&part).unwrap();
        fs::write(&part, b"test").unwrap();
        assert!(publish(&stage, &part, other.path(), "copy").is_err());
        let saved = publish(&stage, &part, root.path(), "copy").unwrap();
        assert_eq!(
            recover_published(&stage, root.path()).as_ref(),
            Some(&saved)
        );
        fs::remove_file(&saved).unwrap();
        symlink(&part, &saved).unwrap();
        assert!(recover_published(&stage, root.path()).is_none());
    }
}
