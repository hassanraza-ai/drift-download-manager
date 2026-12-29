use scraper::{Html, Selector};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

fn format<'a>(path: &'a Path, fmt: Option<&'a str>) -> &'a str {
    match fmt {
        Some("auto") | None => path.extension().and_then(|s| s.to_str()).unwrap_or("text"),
        Some(v) => v,
    }
}

pub fn import(path: &Path, fmt: Option<&str>) -> io::Result<Vec<String>> {
    let mut input = String::new();
    File::open(path)?
        .take(16 * 1024 * 1024 + 1)
        .read_to_string(&mut input)?;
    if input.len() > 16 * 1024 * 1024 {
        return Err(io::Error::other("File exceeds 16 MiB"));
    }
    let urls = match format(path, fmt).to_ascii_lowercase().as_str() {
        "json" => serde_json::from_str::<Vec<String>>(&input)?,
        "csv" => {
            let mut reader = csv::ReaderBuilder::new()
                .has_headers(false)
                .from_reader(input.as_bytes());
            let mut urls = Vec::new();
            let mut column = 0;
            for (idx, record) in reader.records().enumerate() {
                let row = record.map_err(io::Error::other)?;
                if idx == 0
                    && let Some(i) = row.iter().position(|s| s.eq_ignore_ascii_case("url"))
                {
                    column = i;
                    continue;
                }
                urls.push(row.get(column).unwrap_or_default().to_owned());
            }
            urls
        }
        "html" | "htm" => Html::parse_document(&input)
            .select(&Selector::parse("a[href]").unwrap())
            .filter_map(|a| a.attr("href"))
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(str::to_string)
            .collect(),
        "idm" | "ef2" => input
            .split_whitespace()
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(str::to_owned)
            .collect(),
        "txt" | "text" => input
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(str::to_owned)
            .collect(),
        _ => return Err(io::Error::other("Unsupported list format")),
    };
    if urls.len() > 10000 || urls.iter().any(|s| s.contains(['\n', '\r'])) {
        return Err(io::Error::other("Invalid list or more than 10,000 URLs"));
    }
    Ok(urls)
}

pub fn encode(path: &Path, fmt: Option<&str>, urls: &[String]) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    match format(path, fmt).to_ascii_lowercase().as_str() {
        "json" => serde_json::to_writer_pretty(&mut data, urls)?,
        "csv" => {
            let mut writer = csv::Writer::from_writer(&mut data);
            writer.write_record(["url"])?;
            for url in urls {
                writer.write_record([url])?
            }
            writer.flush()?;
        }
        "html" | "htm" => {
            writeln!(
                data,
                "<!DOCTYPE html><meta charset=utf-8><title>Drift downloads</title>"
            )?;
            for url in urls {
                let escaped = url
                    .replace('&', "&amp;")
                    .replace('"', "&quot;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                writeln!(data, "<p><a href=\"{escaped}\">{escaped}</a></p>")?;
            }
        }
        "txt" | "text" => {
            for url in urls {
                writeln!(data, "{url}")?
            }
        }
        _ => return Err(io::Error::other("Unsupported export format")),
    }
    Ok(data)
}
