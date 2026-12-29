use drift_core::Error;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, Error>;
#[derive(Deserialize, Serialize)]
struct Published {
    name: String,
    staged: String,
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    serde_json::from_reader(io::BufReader::new(File::open(path)?)).map_err(io::Error::other)
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = File::create(&temporary)?;
    serde_json::to_writer(&mut file, value).map_err(io::Error::other)?;
    file.sync_all()?;
    fs::rename(temporary, path)?;
    sync_directory(path.parent().unwrap_or(Path::new(".")))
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

pub fn publish(stage: &Path, file: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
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
        match fs::hard_link(file, &destination) {
            Ok(()) => {
                sync_directory(folder)?;
                return Ok(destination);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let left = destination.metadata().ok()?;
        let right = staged.metadata().ok()?;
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

mod database;
pub use database::Database;

pub fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
mod sink;
pub use sink::{BLOCK, SegmentSink};
