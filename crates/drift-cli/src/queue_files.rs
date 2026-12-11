//! Portable queue links. Signed query strings remain private on export.

use crate::{Failure, parse_status, required, utf8};
use drift_core::{Job, Status, validate_url, youtube};
use drift_ipc::commands::{Command, Reply};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAX_IMPORT_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Auto,
    Text,
    Json,
}

#[derive(Deserialize, Serialize)]
struct QueueFile {
    version: u32,
    urls: Vec<String>,
}

pub(crate) fn run(
    directory: &Path,
    importing: bool,
    mut args: impl Iterator<Item = OsString>,
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
) -> Result<(), Failure> {
    let mut format = Format::Auto;
    let mut path = None;
    let mut folder = None;
    let mut status = None;
    let mut dry_run = false;
    let mut later = false;

    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--format") => {
                let value = utf8(required(&mut args, "--format")?, "format")?;
                format = match value.as_str() {
                    "auto" => Format::Auto,
                    "text" => Format::Text,
                    "json" => Format::Json,
                    _ => return Err(Failure::usage("Choose text, json, or auto format.")),
                };
            }
            Some("--dry-run") if importing => dry_run = true,
            Some("--later") if importing => later = true,
            Some("--folder") if importing => {
                folder = Some(PathBuf::from(required(&mut args, "--folder")?))
            }
            Some("--status") if !importing => {
                status = Some(parse_status(&utf8(
                    required(&mut args, "--status")?,
                    "status",
                )?)?);
            }
            Some(value) if value.starts_with('-') => {
                return Err(Failure::usage(format!("Unknown option {value}.")));
            }
            _ if path.is_none() => path = Some(PathBuf::from(arg)),
            _ => return Err(Failure::usage("Supply a single file path.")),
        }
    }
    let path = path.ok_or_else(|| Failure::usage("Supply a file path."))?;
    if format == Format::Auto {
        format = if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        {
            Format::Json
        } else {
            Format::Text
        };
    }

    if importing {
        let urls = load(&path, format)?;
        if dry_run {
            for url in urls {
                println!("{url}");
            }
            return Ok(());
        }
        crate::apply(
            execute,
            Command::Add {
                links: urls,
                folder,
                queue: None,
                mirrors: Vec::new(),
                later,
                checksum: None,
            },
        )
    } else {
        let snapshot = drift_store::read_queue_snapshot(directory)
            .map_err(|error| Failure::unavailable(error.to_string()))?;
        export(&path, format, snapshot.jobs, status)
    }
}

fn load(path: &Path, format: Format) -> Result<Vec<String>, Failure> {
    let mut contents = String::new();
    File::open(path)
        .and_then(|file| {
            file.take(MAX_IMPORT_BYTES + 1)
                .read_to_string(&mut contents)
        })
        .map_err(file_error)?;
    if contents.len() as u64 > MAX_IMPORT_BYTES {
        return Err(Failure::usage("The URL list exceeds 1 MiB."));
    }
    let contents = contents.trim_start_matches('\u{feff}');
    let raw = if format == Format::Json {
        let file: QueueFile =
            serde_json::from_str(contents).map_err(|error| Failure::usage(error.to_string()))?;
        if file.version != 1 {
            return Err(Failure::usage(format!(
                "Unsupported URL list version {}.",
                file.version
            )));
        }
        file.urls
    } else {
        contents
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect()
    };
    if raw.is_empty() || raw.len() > drift_core::batch::MAX_BATCH_URLS {
        return Err(Failure::usage(
            "A URL list must contain between 1 and 10,000 URLs.",
        ));
    }
    raw.into_iter()
        .enumerate()
        .map(|(index, link)| {
            validate_url(&link)
                .and_then(youtube::normalize)
                .map(Into::into)
                .map_err(|error| Failure::usage(format!("URL {}. {error}", index + 1)))
        })
        .collect()
}

fn export(
    path: &Path,
    format: Format,
    jobs: Vec<Job>,
    status: Option<Status>,
) -> Result<(), Failure> {
    let file = QueueFile {
        version: 1,
        urls: jobs
            .into_iter()
            .filter(|job| status.is_none_or(|status| job.status == status))
            .map(crate::redact)
            .map(|job| job.url)
            .filter(|url| !url.is_empty())
            .collect(),
    };
    let bytes = if format == Format::Json {
        serde_json::to_vec_pretty(&file).map_err(|error| Failure::usage(error.to_string()))?
    } else {
        file.urls
            .iter()
            .map(|url| format!("{url}\n"))
            .collect::<String>()
            .into_bytes()
    };
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(file_error)?;
    let result = output.write_all(&bytes).and_then(|()| output.sync_all());
    drop(output);
    if let Err(error) = result {
        let _ = std::fs::remove_file(path);
        return Err(file_error(error));
    }
    Ok(())
}

fn file_error(error: io::Error) -> Failure {
    Failure {
        code: 4,
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_export_filters_and_removes_signed_url_query_before_import() {
        let path = std::env::temp_dir().join(format!("drift-export-{}.json", uuid::Uuid::new_v4()));
        let job = |url: &str, status| Job {
            id: String::new(),
            url: url.into(),
            mirrors: Vec::new(),
            folder: PathBuf::new(),
            queue_id: drift_core::main_queue_id(),
            priority: Default::default(),
            category: drift_core::other_category(),
            browser_reserved: false,
            name: "file".into(),
            status,
            received: 0,
            total: None,
            path: String::new(),
            error: String::new(),
            checksum_expected: None,
            checksum_actual: None,
            rate: 0.0,
        };
        export(
            &path,
            Format::Json,
            vec![
                job(
                    "https://example.test/file?signature=abc#fragment",
                    Status::Completed,
                ),
                job("https://example.test/other", Status::Paused),
            ],
            Some(Status::Completed),
        )
        .map_err(|error| error.to_string())
        .unwrap();
        assert_eq!(
            load(&path, Format::Json)
                .map_err(|error| error.to_string())
                .unwrap(),
            ["https://example.test/file"],
        );
        assert!(export(&path, Format::Json, Vec::new(), None).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
