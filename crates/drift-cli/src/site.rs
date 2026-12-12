use super::{Failure, required, utf8};
use drift_core::CancellationToken;
use drift_site::{Project, Report};
use std::{ffi::OsString, path::PathBuf};

pub(super) fn run(mut args: impl Iterator<Item = OsString>) -> Result<(), Failure> {
    let operation = utf8(required(&mut args, "site project operation")?, "operation")?;
    if matches!(operation.as_str(), "export" | "export-warc") {
        let directory = PathBuf::from(required(&mut args, "project directory")?);
        let destination = PathBuf::from(required(&mut args, "archive path")?);
        if args.next().is_some() {
            return Err(Failure::usage(
                "Supply a project directory and archive path.",
            ));
        }
        let stop = CancellationToken::new();
        let result = if operation == "export-warc" {
            drift_site::export_warc(&directory, &destination, &stop)
        } else {
            drift_site::export_zip(&directory, &destination, &stop)
        };
        result.map_err(|error| Failure::unavailable(error.to_string()))?;
        println!("{}", destination.display());
        return Ok(());
    }
    let mut show_failures = false;
    let (report, path) = match operation.as_str() {
        "start" => start(args)?,
        "resume" | "status" => {
            let path = PathBuf::from(required(&mut args, "project directory")?);
            if let Some(flag) = args.next() {
                if operation == "status" && flag == "--failures" && args.next().is_none() {
                    show_failures = true;
                } else {
                    return Err(Failure::usage(
                        "Use drift site status PROJECT_DIR [--failures] or drift site resume PROJECT_DIR.",
                    ));
                }
            }
            let report = if operation == "resume" {
                drift_site::resume(&path)
            } else {
                drift_site::status(&path)
            }
            .map_err(|error| Failure::unavailable(error.to_string()))?;
            (report, path)
        }
        _ => {
            return Err(Failure::usage(
                "Use drift site start, resume, status, or export.",
            ));
        }
    };
    println!(
        "{} saved, {} pending, {} skipped, {} failed, {} bytes",
        report.saved, report.pending, report.skipped, report.failed, report.bytes
    );
    if show_failures {
        for failure in &report.failures {
            println!("{}\t{}", failure.address, failure.reason);
        }
    }
    if report.saved > 0 && path.join("files/index.html").is_file() {
        println!("{}", path.join("files/index.html").display());
    }
    Ok(())
}

fn start(mut args: impl Iterator<Item = OsString>) -> Result<(Report, PathBuf), Failure> {
    let url = utf8(required(&mut args, "start URL")?, "URL")?;
    let path = PathBuf::from(required(&mut args, "new project directory")?);
    let mut project = Project::new(url);
    while let Some(option) = args.next() {
        match option.to_str() {
            Some("--levels") => project.levels = number(&mut args, "level limit")?,
            Some("--max-pages") => project.max_pages = number(&mut args, "resource limit")?,
            Some("--max-mib") => {
                let mib: u64 = number(&mut args, "size limit in MiB")?;
                project.max_bytes = mib
                    .checked_mul(1024 * 1024)
                    .ok_or_else(|| Failure::usage("The size limit is too large."))?;
            }
            Some("--delay-ms") => project.delay_ms = number(&mut args, "delay in milliseconds")?,
            Some("--path-prefix") => {
                project.prefix = utf8(required(&mut args, "path prefix")?, "path prefix")?
            }
            Some("--include") => project.include.push(utf8(
                required(&mut args, "include pattern")?,
                "include pattern",
            )?),
            Some("--exclude") => project.exclude.push(utf8(
                required(&mut args, "exclude pattern")?,
                "exclude pattern",
            )?),
            Some("--mime") => project
                .mime_allow
                .push(utf8(required(&mut args, "MIME filter")?, "MIME filter")?),
            Some("--allow-local") => project.allow_local = true,
            Some("--use-site-login") => project.use_site_login = true,
            Some("--record-warc") => project.record_warc = true,
            _ => return Err(Failure::usage("Unknown site project option.")),
        }
    }
    let report = drift_site::start(&path, project)
        .map_err(|error| Failure::unavailable(error.to_string()))?;
    Ok((report, path))
}

fn number<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = OsString>,
    label: &str,
) -> Result<T, Failure> {
    utf8(required(args, label)?, label)?
        .parse()
        .map_err(|_| Failure::usage(format!("Enter a valid {label}.")))
}
