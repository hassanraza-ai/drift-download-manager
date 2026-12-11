use crate::{Project, frontier, links, load, project_lock};
use drift_core::{CancellationToken, Error, Result, check, site::normalize_url};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub fn export_zip(directory: &Path, destination: &Path, stop: &CancellationToken) -> Result<()> {
    let directory = directory.canonicalize()?;
    let project: Project = load(&directory)?;
    let start = project.validate()?;
    let _lock = project_lock(&directory)?;
    let files = directory.join("files");
    if !fs::symlink_metadata(&files)?.is_dir() {
        return Err(Error::Message(
            "The site project's files directory is unavailable.".into(),
        ));
    }
    let database = frontier::open(&directory)?;
    let saved = frontier::saved_addresses(&database)?;
    if saved.is_empty() {
        return Err(Error::Message(
            "This project has no saved resources to export.".into(),
        ));
    }

    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut zip = ZipWriter::new(temporary.as_file_mut());
        let mut buffer = vec![0_u8; 64 * 1024];
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for address in saved {
            check(stop)?;
            let url = normalize_url(&address)?;
            let name = links::local_name(&url, &start);
            let path = files.join(&name);
            if !fs::symlink_metadata(&path)?.is_file() {
                return Err(Error::Message(
                    "A saved site resource is unavailable.".into(),
                ));
            }
            let mut file = File::open(path)?;
            zip.start_file(
                &name,
                options.large_file(file.metadata()?.len() >= u32::MAX as u64),
            )
            .map_err(zip_error)?;
            loop {
                check(stop)?;
                let bytes = file.read(&mut buffer)?;
                if bytes == 0 {
                    break;
                }
                zip.write_all(&buffer[..bytes])?;
            }
        }
        zip.finish().map_err(zip_error)?;
    }
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(destination)
        .map_err(|error| Error::from(error.error))?;
    Ok(())
}

fn zip_error(error: zip::result::ZipError) -> Error {
    match error {
        zip::result::ZipError::Io(error) => error.into(),
        _ => Error::Message("Could not write the site ZIP archive.".into()),
    }
}
