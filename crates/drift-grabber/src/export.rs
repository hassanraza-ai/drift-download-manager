use super::{Progress, Project, regular_or_absent, rewrite};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde_json::json;
use std::{collections::HashMap, fs, io::Write, path::Path};
use tempfile::NamedTempFile;
use url::Url;
use zip::{ZipWriter, write::SimpleFileOptions};

fn save(file: NamedTempFile, path: &Path) -> Result<()> {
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

fn record(out: &mut NamedTempFile, url: &Url, stamp: &str, mime: &str, bytes: &[u8]) -> Result<()> {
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
        bytes.len()
    );
    write!(
        out,
        "WARC/1.1\r\nWARC-Type: response\r\nWARC-Record-ID: <urn:uuid:{}>\r\nWARC-Concurrent-To: <urn:uuid:{id}>\r\nWARC-Date: {stamp}\r\nWARC-Target-URI: {url}\r\nContent-Type: application/http; msgtype=response\r\nContent-Length: {}\r\n\r\n{response}",
        uuid::Uuid::new_v4(),
        response.len() + bytes.len()
    )?;
    out.write_all(bytes)?;
    out.write_all(b"\r\n\r\n")?;
    Ok(())
}

pub(super) fn write(p: &Project, db: &Connection, state: &Progress) -> Result<()> {
    let root = &p.output_dir;
    let site = root.join("site");
    if !site.try_exists()? {
        fs::create_dir(&site)?;
    }
    ensure!(site.symlink_metadata()?.is_dir(), "Invalid output folder");
    let mut paths = HashMap::new();
    let mut report = vec![];
    let mut stmt = db.prepare(
        "SELECT pages.rowid,url,state,mime,sha,reason,coalesce(length(body),length(contents.payload)),base
        FROM pages LEFT JOIN contents USING (sha) ORDER BY pages.rowid",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let url: String = row.get(1)?;
        let status: String = row.get(2)?;
        if status == "done" {
            let path =
                rewrite::filename(&url, &row.get::<_, String>(3)?, row.get::<_, i64>(0)? == 1);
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
        "SELECT url,base,mime,coalesce(body,contents.payload),sha,stamp
        FROM pages LEFT JOIN contents USING (sha) WHERE state='done' ORDER BY pages.rowid",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let url: String = row.get(0)?;
        let base = Url::parse(&row.get::<_, String>(1)?)?;
        let mime: String = row.get(2)?;
        let body: Vec<u8> = row.get(3)?;
        ensure!(
            rewrite::digest(&body) == row.get::<_, String>(4)?,
            "Stored content checksum mismatch"
        );
        if let Some(file) = &mut warc {
            record(file, &base, &row.get::<_, String>(5)?, &mime, &body)?;
        }
        let path = &paths[&url];
        let mut warnings = p.warn_external.then(|| rewrite::Warnings::for_page(path));
        let local = if p.rewrite_links {
            rewrite::rewrite_with_warnings(base, &mime, &body, &paths, warnings.as_mut()).0
        } else {
            body
        };
        let mut save_page = |path: &str, data: &[u8]| -> Result<()> {
            write_file(&site, path, data)?;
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
