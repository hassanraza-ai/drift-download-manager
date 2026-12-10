use crate::transfer::validate_url;
use drift_batch::{WildcardRange, expand};
use std::io::{self, Write};

pub const BATCH_USAGE: &str =
    "drift batch PATTERN --dry-run [--from START --to END [--padding DIGITS]]";

pub fn batch(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let pattern = args.next().ok_or_else(|| BATCH_USAGE.to_owned())?;
    if matches!(pattern.as_str(), "-h" | "--help") {
        println!("{BATCH_USAGE}");
        return Ok(());
    }

    let mut dry_run = false;
    let mut start = None;
    let mut end = None;
    let mut padding = None;
    while let Some(option) = args.next() {
        match option.as_str() {
            "--dry-run" if !dry_run => dry_run = true,
            "--from" if start.is_none() => start = Some(number(&mut args, "--from")?),
            "--to" if end.is_none() => end = Some(number(&mut args, "--to")?),
            "--padding" if padding.is_none() => padding = Some(number(&mut args, "--padding")?),
            _ => return Err(BATCH_USAGE.to_owned()),
        }
    }
    if !dry_run {
        return Err(BATCH_USAGE.to_owned());
    }
    let wildcard = match (start, end, padding) {
        (None, None, None) => None,
        (Some(start), Some(end), padding) => Some(WildcardRange {
            start,
            end,
            padding,
        }),
        _ => return Err("Specify both --from and --to for '*' in the batch pattern.".to_owned()),
    };
    let urls = expand(&pattern, wildcard).map_err(|error| error.to_string())?;
    for (index, url) in urls.iter().enumerate() {
        validate_url(url)
            .map_err(|_| format!("Batch URL {} is not a supported URL.", index + 1))?;
    }

    let mut output = io::stdout().lock();
    for url in urls {
        writeln!(output, "{}", url.trim()).map_err(|error| error.to_string())?;
    }
    output.flush().map_err(|error| error.to_string())
}

fn number<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<T, String> {
    args.next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| format!("{option} requires a nonnegative integer."))
}
