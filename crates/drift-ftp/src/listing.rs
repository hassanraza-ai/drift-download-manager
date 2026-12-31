//! A single FTP directory listing using structured MLSD facts.
use super::{dav::Entry, *};
use std::collections::HashSet;

const LIMIT: u64 = 4 * 1024 * 1024;

fn directory(address: &str) -> Result<Url> {
    let address = address.trim();
    if !address.ends_with('/') || address.len() > 8186 {
        return Err(message("Use a directory URL ending in /."));
    }
    let mut url = drift_core::transfer_url(&format!("{address}entry"))?;
    if !matches!(url.scheme(), "ftp" | "ftps" | "ftpes") {
        return Err(message("Choose an FTP, FTPES or FTPS directory."));
    }
    url.path_segments_mut()
        .map_err(|_| message("Invalid directory."))?
        .pop()
        .push("");
    Ok(url)
}

pub fn list(address: &str) -> Result<Vec<Entry>> {
    list_with_mode(address, false)
}

pub fn list_with_mode(address: &str, ftp_active: bool) -> Result<Vec<Entry>> {
    let url = directory(address)?;
    let network = Network {
        ftp_active,
        ..Default::default()
    };
    let remote = Remote {
        url: &url,
        network: &network,
    };
    RUNTIME.block_on(async {
        let mut child = remote
            .command()?
            .args(["--request", "MLSD", "--max-time", "60"])
            .spawn()?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() as u64 > LIMIT {
            return Err(message("FTP listing exceeds 4 MiB."));
        }
        let status = child.wait().await?;
        if !status.success() {
            return Err(failure(status.code()));
        }
        parse(&url, &bytes)
    })
}

fn parse(base: &Url, bytes: &[u8]) -> Result<Vec<Entry>> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| message("Expected a UTF-8 directory listing."))?;
    let mut entries = vec![];
    let mut seen = HashSet::new();
    for line in text.lines() {
        let Some((facts, name)) = line.split_once(' ') else {
            continue;
        };
        if !facts.ends_with(';')
            || matches!(name, "" | "." | "..")
            || name.contains(['/', '\\'])
            || name.contains(char::is_control)
            || name.to_ascii_lowercase().contains(";type=")
        {
            continue;
        }
        let fact = |key: &str| {
            facts
                .split(';')
                .filter_map(|pair| pair.split_once('='))
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        };
        let collection = match fact("type") {
            Some(t) if t.eq_ignore_ascii_case("file") => false,
            Some(t) if t.eq_ignore_ascii_case("dir") => true,
            _ => continue,
        };
        let mut url = base.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| message("Invalid directory."))?;
            path.pop_if_empty().push(name);
            if collection {
                path.push("");
            }
        }
        if url.as_str().len() > 8186 || !seen.insert(url.clone()) {
            continue;
        }
        if entries.len() >= 10000 {
            return Err(message("FTP listing exceeds 10,000 entries."));
        }
        let modified = fact("modify")
            .filter(|v| {
                v.len() >= 14 && v.len() <= 24 && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            })
            .map(str::to_owned);
        let size = if collection {
            None
        } else {
            fact("size").and_then(|n| n.parse().ok())
        };
        entries.push(Entry {
            url: url.into(),
            collection,
            size,
            modified,
            etag: None,
        });
    }
    Ok(entries)
}

#[test]
fn mlsd_children_never_replace_the_directory_or_host() {
    for invalid in [
        "ftp://user@s.test/",
        "http://s.test/",
        "ftp://s.test/a",
        "ftp://s.test/%0a/",
        "sftp://s.test/",
        "ftp://s.test/a?b=/",
    ] {
        assert!(directory(invalid).is_err());
    }
    let root = directory("ftpes://server.test/manual/").unwrap();
    let rows=parse(&root,b"type=cdir; .\r\ntype=pdir; ..\r\ntype=file; ../bad\r\ntype=file; /bad\r\ntype=file; x;type=a\r\ntype=OS.unix=slink; shortcut\r\nType=dir; folder 1\r\nsize=18;TYPE=file;modify=20261231213400; %2e%2e #?.pdf\r\ntype=dir; folder 1\r\n").unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].url, "ftpes://server.test/manual/folder%201/");
    assert_eq!(
        rows[1].url,
        "ftpes://server.test/manual/%252e%252e%20%23%3F.pdf"
    );
    assert_eq!(rows[1].size, Some(18));
    assert_eq!(rows[1].modified.as_deref(), Some("20261231213400"));
}
