mod publication;
mod queue;
mod sparse;

pub use queue::{QueueState, QueueStore, read_queue_snapshot, read_settings};
pub use sparse::{BLOCK_SIZE, SegmentSink, SparseFile};

use drift_core::{CancellationToken, CollisionPolicy, Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    fs::File,
    io,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
struct Published {
    name: String,
    staged: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<[u8; 32]>,
}

pub fn home() -> PathBuf {
    #[cfg(target_os = "windows")]
    let value = env::var_os("USERPROFILE");
    #[cfg(not(target_os = "windows"))]
    let value = env::var_os("HOME");
    value.map_or_else(|| PathBuf::from("."), PathBuf::from)
}

pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    let base =
        env::var_os("LOCALAPPDATA").map_or_else(|| home().join("AppData/Local"), PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = home().join("Library/Application Support");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base =
        env::var_os("XDG_DATA_HOME").map_or_else(|| home().join(".local/share"), PathBuf::from);
    base.join("Drift")
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    serde_json::from_reader(io::BufReader::new(File::open(path)?)).map_err(io::Error::other)
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_atomic(path, |file| {
        serde_json::to_writer(file, value).map_err(io::Error::other)
    })
}

fn write_atomic(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = File::create(&temporary)?;
    write(&mut file)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, path)?;
    if let Some(directory) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        sync_directory(directory)?;
    }
    Ok(())
}

fn sync_directory(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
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
    Ok(())
}

pub fn publish(
    stage: &Path,
    file: &Path,
    folder: &Path,
    name: &str,
    policy: CollisionPolicy,
) -> Result<Option<PathBuf>> {
    prepare_publication(file, &CancellationToken::new())?.publish(stage, file, folder, name, policy)
}

pub struct Publication(Option<[u8; 32]>);

pub fn prepare_publication(file: &Path, stop: &CancellationToken) -> Result<Publication> {
    drift_core::check(stop)?;
    fs::OpenOptions::new().write(true).open(file)?.sync_all()?;
    let probe = file.with_file_name(format!(".link-test-{}", uuid::Uuid::new_v4().simple()));
    match fs::hard_link(file, &probe) {
        Ok(()) => {
            fs::remove_file(probe)?;
            Ok(Publication(None))
        }
        Err(error) if publication::no_hard_links(&error) => {
            Ok(Publication(Some(publication::hash(file, stop)?)))
        }
        Err(error) => Err(error.into()),
    }
}

impl Publication {
    pub fn publish(
        self,
        stage: &Path,
        file: &Path,
        folder: &Path,
        name: &str,
        policy: CollisionPolicy,
    ) -> Result<Option<PathBuf>> {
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
                    digest: self.0,
                },
            )?;
            let publish = if self.0.is_some() {
                publication::rename(file, &destination, false)
            } else {
                fs::hard_link(file, &destination)
            };
            match publish {
                Ok(()) => {
                    sync_directory(folder)?;
                    if self.0.is_some() {
                        sync_directory(stage)?;
                    }
                    return Ok(Some(destination));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => match policy {
                    CollisionPolicy::Rename => continue,
                    CollisionPolicy::Skip => return Ok(None),
                    CollisionPolicy::Overwrite => {
                        if self.0.is_some() {
                            publication::rename(file, &destination, true)?;
                            sync_directory(folder)?;
                            sync_directory(stage)?;
                            return Ok(Some(destination));
                        }
                        // Keep the staged inode so the marker can recognize a completed rename after a crash.
                        let replacement = stage.join("replace-target");
                        match fs::remove_file(&replacement) {
                            Ok(()) => (),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                            Err(error) => return Err(error.into()),
                        }
                        fs::hard_link(file, &replacement)?;
                        fs::rename(replacement, &destination)?;
                        sync_directory(folder)?;
                        return Ok(Some(destination));
                    }
                },
                Err(error) if error.kind() == io::ErrorKind::StorageFull => {
                    return Err(error.into());
                }
                Err(error) => {
                    return Err(Error::Message(format!(
                        "Could not publish the finished file. {error}"
                    )));
                }
            }
        }
        Err(Error::Message("Too many files share this name.".into()))
    }
}

pub fn recover_published(stage: &Path, folder: &Path) -> Option<PathBuf> {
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
    let target = destination.symlink_metadata().ok()?;
    if !target.is_file() {
        return None;
    }
    if let Some(expected) = marker.digest {
        // A consumed source distinguishes a successful move from a collision,
        // and the digest identifies the file that reached the destination.
        if staged
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            && publication::hash(&destination, &CancellationToken::new()).ok() == Some(expected)
        {
            return Some(destination);
        }
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let right = staged.metadata().ok()?;
        if target.dev() == right.dev() && target.ino() == right.ino() {
            return Some(destination);
        }
    }
    #[cfg(windows)]
    if same_file::is_same_file(&destination, staged).ok()? {
        return Some(destination);
    }
    None
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod publication_tests {
    use super::*;

    #[test]
    fn rename_publication_preserves_collisions_and_recovers_an_interrupted_commit() {
        let root = std::env::temp_dir().join(format!("drift-publish-{}", uuid::Uuid::new_v4()));
        let stage = root.join("stage");
        fs::create_dir_all(&stage).unwrap();
        let staged = stage.join("file.part");
        fs::write(&staged, b"new file").unwrap();
        let existing = root.join("archive.zip");
        fs::write(&existing, b"old file").unwrap();
        let fingerprint = publication::hash(&staged, &CancellationToken::new()).unwrap();

        let skipped = Publication(Some(fingerprint))
            .publish(&stage, &staged, &root, "archive.zip", CollisionPolicy::Skip)
            .unwrap();
        assert_eq!(skipped, None);
        assert_eq!(fs::read(&existing).unwrap(), b"old file");
        assert_eq!(recover_published(&stage, &root), None);

        let published = Publication(Some(fingerprint))
            .publish(
                &stage,
                &staged,
                &root,
                "archive.zip",
                CollisionPolicy::Rename,
            )
            .unwrap()
            .unwrap();
        assert_eq!(published, root.join("archive (1).zip"));
        assert!(!staged.exists());
        assert_eq!(recover_published(&stage, &root), Some(published.clone()));
        fs::write(&published, b"another file").unwrap();
        assert_eq!(recover_published(&stage, &root), None);
        fs::remove_dir_all(root).unwrap();
    }
}
