//! Depth-one, same-origin WebDAV metadata. Downloads use the normal HTTP engine.
use super::*;
use drift_core::validate_url;
use roxmltree::{Document, Node};
use std::collections::HashSet;

#[derive(Debug, Serialize)]
pub struct Entry {
    pub url: String,
    pub collection: bool,
    pub size: Option<u64>,
    pub etag: Option<String>,
    pub modified: Option<String>,
}

pub fn list(address: &str, login: Option<String>) -> Result<Vec<Entry>> {
    let base = validate_url(address)?;
    if !base.path().ends_with('/') || base.fragment().is_some() || base.query().is_some() {
        return Err(message(
            "Use the WebDAV collection URL ending in / without query or fragment.",
        ));
    }
    let profile = Profile::new(
        base.clone(),
        &Network {
            login,
            ..Default::default()
        },
    )?;
    let bytes = RUNTIME.block_on(async {
        timeout(Duration::from_secs(60), profile.propfind())
            .await
            .map_err(|_| message("WebDAV listing timed out."))?
    })?;
    parse(&base, &bytes)
}

fn child<'a, 'b>(node: Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    node.children().find(|n| n.has_tag_name(("DAV:", name)))
}

fn parse(base: &Url, bytes: &[u8]) -> Result<Vec<Entry>> {
    let error = || message("Invalid WebDAV multi-status response.");
    let xml = std::str::from_utf8(bytes).map_err(|_| error())?;
    let doc = Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: 150_000,
            ..Default::default()
        },
    )
    .map_err(|_| error())?;
    let root = doc.root_element();
    if !root.has_tag_name(("DAV:", "multistatus")) {
        return Err(error());
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for node in root
        .children()
        .filter(|n| n.has_tag_name(("DAV:", "response")))
    {
        let Some(href) = child(node, "href").and_then(|n| n.text()) else {
            continue;
        };
        let Ok(url) = base.join(href) else { continue };
        if href.len() > 8192
            || url.origin() != base.origin()
            || validate_url(url.as_str()).is_err()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            continue;
        }
        let Some(relative) = url.path().strip_prefix(base.path()) else {
            continue;
        };
        let leaf = relative.strip_suffix('/').unwrap_or(relative);
        if leaf.is_empty()
            || leaf.contains('/')
            || leaf.to_ascii_lowercase().contains("%2f")
            || leaf.to_ascii_lowercase().contains("%5c")
        {
            continue;
        }
        let mut entry = Entry {
            url: url.into(),
            collection: false,
            size: None,
            modified: None,
            etag: None,
        };
        let mut valid = false;
        for stat in node
            .children()
            .filter(|n| n.has_tag_name(("DAV:", "propstat")))
        {
            if child(stat, "status")
                .and_then(|n| n.text())
                .and_then(|s| s.split_whitespace().nth(1))
                != Some("200")
            {
                continue;
            }
            let Some(prop) = child(stat, "prop") else {
                continue;
            };
            valid = true;
            let value = |name| child(prop, name).and_then(|p| p.text()).map(str::to_owned);
            entry.size = entry
                .size
                .or_else(|| value("getcontentlength")?.parse().ok());
            entry.modified = entry.modified.or_else(|| value("getlastmodified"));
            entry.etag = entry.etag.or_else(|| value("getetag"));
            entry.collection |= child(prop, "resourcetype")
                .and_then(|n| child(n, "collection"))
                .is_some();
        }
        if valid && seen.insert(entry.url.clone()) {
            result.push(entry)
        }
    }
    Ok(result)
}

#[test]
fn only_immediate_successful_children_of_the_collection() {
    let base = Url::parse("https://files.test/docs/").unwrap();
    let mut xml = String::from("<multistatus xmlns='DAV:'>");
    for (href, status) in [
        ("/docs/", 200),
        ("a%20b", 200),
        ("sub/", 200),
        ("a%20b", 200),
        ("other", 403),
        ("../private", 200),
        ("nested/file", 200),
        ("https://else.test/docs/a", 200),
        ("https://user@files.test/docs/b", 200),
    ] {
        let prop = if href.ends_with('/') {
            "<resourcetype><collection/></resourcetype>"
        } else {
            "<getcontentlength>82</getcontentlength>"
        };
        xml.push_str(&format!("<response><href>{href}</href><propstat><status>HTTP/1.1 {status} test</status><prop>{prop}</prop></propstat></response>"));
    }
    xml.push_str("</multistatus>");
    let entries = parse(&base, xml.as_bytes()).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].size, Some(82));
    assert_eq!(entries[0].url, "https://files.test/docs/a%20b");
    assert!(entries[1].collection);
    assert!(parse(&base, b"<other/>").is_err());
}
