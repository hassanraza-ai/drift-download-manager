use super::{Progress, Project, layout, regular_or_absent, rewrite};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde_json::json;
use std::{collections::HashMap, fs, io::Write, path::Path};
use tempfile::NamedTempFile;
use url::Url;
use zip::{ZipWriter, write::SimpleFileOptions};

pub(super) fn save(file: NamedTempFile, path: &Path) -> Result<()> {
    regular_or_absent(path)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
fn write_file(dir: &Path, name: &str, body: &[u8]) -> Result<()> {
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(body)?;
    save(file, &dir.join(name))
}

fn record_header(
    out: &mut NamedTempFile,
    url: &Url,
    stamp: &str,
    mime: &str,
    len: usize,
) -> Result<()> {
    let id = uuid::Uuid::new_v4();
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
    let request =
        format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nAccept-Encoding: identity\r\n\r\n");
    write!(
        out,
        "WARC/1.1\r\nWARC-Type: request\r\nWARC-Record-ID: <urn:uuid:{id}>\r\nWARC-Date: {stamp}\r\nWARC-Target-URI: {url}\r\nContent-Type: application/http; msgtype=request\r\nContent-Length: {}\r\n\r\n{request}\r\n\r\n",
        request.len()
    )?;
    ensure!(
        !mime.contains(['\r', '\n']) && !stamp.contains(['\r', '\n']),
        "Invalid WARC header"
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
        len
    );
    write!(
        out,
        "WARC/1.1\r\nWARC-Type: response\r\nWARC-Record-ID: <urn:uuid:{}>\r\nWARC-Concurrent-To: <urn:uuid:{id}>\r\nWARC-Date: {stamp}\r\nWARC-Target-URI: {url}\r\nContent-Type: application/http; msgtype=response\r\nContent-Length: {}\r\n\r\n{response}",
        uuid::Uuid::new_v4(),
        response.len() + len
    )?;
    Ok(())
}

pub(super) fn write(
    p: &Project,
    db: &Connection,
    state: &Progress,
    stop: &super::AtomicBool,
) -> Result<()> {
    let root = &p.output_dir;
    let site = root.join("site");
    if !site.try_exists()? {
        fs::create_dir(&site)?;
    }
    layout::check_directory(&site)?;
    let mut layout = layout::Layout::default();
    let mut paths = HashMap::new();
    let mut report = vec![];
    let mut stmt = db.prepare(
        "SELECT pages.rowid,url,state,mime,sha,reason,coalesce(length(body),length(contents.payload),assets.size),base
        FROM pages LEFT JOIN contents USING (sha) LEFT JOIN assets USING (sha) ORDER BY pages.rowid",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let url: String = row.get(1)?;
        let status: String = row.get(2)?;
        if status == "done" {
            let path = layout.filename(
                &url,
                &row.get::<_, String>(3)?,
                row.get::<_, i64>(0)? == 1,
                p.preserve_paths,
            );
            paths
                .entry(row.get::<_, String>(7)?)
                .or_insert_with(|| path.clone());
            paths.insert(url.clone(), path);
        }
        report.push(json!({"url":url,"state":status,"file":paths.get(&url),"mime":row.get::<_,Option<String>>(3)?,
        "sha256":row.get::<_,Option<String>>(4)?,"reason":row.get::<_,Option<String>>(5)?,"bytes":row.get::<_,Option<i64>>(6)?}));
    }
    let mut archive = p
        .zip
        .then(|| NamedTempFile::new_in(root))
        .transpose()?
        .map(ZipWriter::new);
    let mut warc = p.warc.then(|| NamedTempFile::new_in(root)).transpose()?;
    let mut stmt = db.prepare(
        "SELECT url,base,mime,coalesce(body,contents.payload),sha,stamp,assets.size
        FROM pages LEFT JOIN contents USING (sha) LEFT JOIN assets USING (sha) WHERE state='done' ORDER BY pages.rowid",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let url: String = row.get(0)?;
        let base = Url::parse(&row.get::<_, String>(1)?)?;
        let mime: String = row.get(2)?;
        if stop.load(super::Ordering::Relaxed) {
            return Ok(());
        }
        let sha = row.get::<_, String>(4)?;
        let path = &paths[&url];
        let body: Option<Vec<u8>> = row.get(3)?;
        let size = match &body {
            Some(bytes) => bytes.len(),
            None => usize::try_from(row.get::<_, i64>(6)?)?,
        };
        if let Some(file) = &mut warc {
            record_header(file, &base, &row.get::<_, String>(5)?, &mime, size)?;
        }
        let Some(body) = body else {
            ensure!(!super::assets::document(&mime), "Invalid chunked document");
            let mut file = NamedTempFile::new_in(&site)?;
            if let Some(zip) = &mut archive {
                zip.start_file(
                    path,
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )?;
            }
            if !super::assets::stream(db, &sha, size, stop, |chunk| {
                file.write_all(chunk)?;
                if let Some(zip) = &mut archive {
                    zip.write_all(chunk)?;
                }
                if let Some(warc) = &mut warc {
                    warc.write_all(chunk)?;
                }
                Ok(())
            })? {
                return Ok(());
            }
            if let Some(warc) = &mut warc {
                warc.write_all(b"\r\n\r\n")?;
            }
            layout::publish(&site, path, file)?;
            continue;
        };
        ensure!(
            rewrite::digest(&body) == sha,
            "Stored content checksum mismatch"
        );
        if let Some(file) = &mut warc {
            file.write_all(&body)?;
            file.write_all(b"\r\n\r\n")?;
        }
        let mut warnings = p.warn_external.then(|| rewrite::Warnings::for_page(path));
        let local = if p.rewrite_links {
            rewrite::rewrite_with_warnings(base, &mime, &body, &paths, path, warnings.as_mut()).0
        } else {
            body
        };
        let mut save_page = |path: &str, data: &[u8]| -> Result<()> {
            let mut file = NamedTempFile::new_in(&site)?;
            file.write_all(data)?;
            layout::publish(&site, path, file)?;
            if let Some(zip) = &mut archive {
                zip.start_file(
                    path,
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )?;
                zip.write_all(data)?;
            }
            Ok(())
        };
        if let Some(warnings) = warnings
            && let Some(html) = warnings.render()
        {
            save_page(&warnings.filename, html.as_bytes())?;
        }
        save_page(path, &local)?;
    }
    if let Some(zip) = archive {
        save(zip.finish()?, &root.join("site.zip"))?;
    }
    if let Some(file) = warc {
        save(file, &root.join("site.warc"))?;
    }
    write_file(
        root,
        "report.json",
        &serde_json::to_vec_pretty(&json!({"summary":state,"pages":report}))?,
    )
}
