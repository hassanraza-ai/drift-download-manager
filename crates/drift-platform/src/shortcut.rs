//! Extract a single web URL from a user-selected shortcut. Never follow a
//! local command, working directory, executable or file association.
use super::{Launch, parse_launch};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};
use url::Url;
const MAX: u64 = 32 * 1024;
fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Choose a regular .url, .desktop link, XML .webloc or .txt file with one HTTP(S) address, up to 32 KiB.",
    )
}
fn ini(text: &str, desktop: bool) -> Option<&str> {
    let mut section = false;
    let mut valid_type = !desktop;
    let mut url = None;
    let mut seen = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line.eq_ignore_ascii_case(if desktop {
                "[Desktop Entry]"
            } else {
                "[InternetShortcut]"
            });
            if section && seen {
                return None;
            }
            seen |= section;
        } else if section && let Some((key, value)) = line.split_once('=') {
            match key.trim().to_ascii_lowercase().as_str() {
                "url" if url.is_none() => url = Some(value.trim()),
                "type" if desktop && !valid_type && value.trim() == "Link" => valid_type = true,
                "type" | "url" | "exec" => return None,
                _ => {}
            }
        }
    }
    url.filter(|_| valid_type)
}

fn webloc(text: &str) -> Option<String> {
    // Strip Apple's standard plist doctype. Keep DTD and entity processing disabled.
    let clean=text.replacen(r#"<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">"#,"",1);
    let document = roxmltree::Document::parse(&clean).ok()?;
    let root = document.root_element();
    if !root.has_tag_name("plist") {
        return None;
    }
    let dict = root.first_element_child()?;
    if !dict.has_tag_name("dict") || dict.next_sibling_element().is_some() {
        return None;
    }
    let key = dict.first_element_child()?;
    let value = key.next_sibling_element()?;
    if !key.has_tag_name("key")
        || key.text() != Some("URL")
        || !value.has_tag_name("string")
        || value.next_sibling_element().is_some()
        || value.first_element_child().is_some()
    {
        return None;
    }
    value.text().map(str::to_owned)
}
fn parse(text: &str, ext: &str) -> io::Result<String> {
    let text = text.trim_start_matches('\u{feff}').trim();
    let url = match ext {
        "url" => ini(text, false).map(str::to_owned),
        "desktop" => ini(text, true).map(str::to_owned),
        "webloc" => webloc(text),
        "txt" if text.lines().count() == 1 => Some(text.into()),
        _ => None,
    }
    .ok_or_else(invalid)?;
    let mut uri = Url::parse("drift://add").unwrap();
    uri.query_pairs_mut().append_pair("url", &url);
    if !matches!(parse_launch(Some(uri.as_str())), Ok(Launch::Add { .. })) {
        return Err(invalid());
    }
    Ok(uri.into())
}
pub fn shortcut_uri(path: &Path) -> io::Result<String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .ok_or_else(invalid)?
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "txt" | "url" | "desktop" | "webloc") {
        return Err(invalid());
    }
    let stat = fs::symlink_metadata(path)?;
    if !stat.is_file() || stat.len() > MAX {
        return Err(invalid());
    }
    let mut text = String::new();
    fs::File::open(path)?
        .take(MAX + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX as usize {
        return Err(invalid());
    }
    parse(&text, &ext)
}
#[test]
fn reads_web_links_without_executing_shortcuts() {
    let expected = "https://example.org/doc?a=1&b=2";
    for (ext, text) in [
        (
            "url",
            "[InternetShortcut]\r\nURL=https://example.org/doc?a=1&b=2",
        ),
        (
            "desktop",
            "[Desktop Entry]\nType=Link\nURL=https://example.org/doc?a=1&b=2",
        ),
        (
            "webloc",
            "<plist><dict><key>URL</key><string>https://example.org/doc?a=1&amp;b=2</string></dict></plist>",
        ),
        ("txt", expected),
    ] {
        let link = parse(text, ext).unwrap();
        assert_eq!(
            parse_launch(Some(&link)).unwrap(),
            Launch::Add {
                url: expected.into(),
                referer: None
            }
        );
    }
    for (ext, text) in [
        (
            "desktop",
            "[Desktop Entry]\nType=Application\nExec=true\nURL=https://example.org",
        ),
        ("url", "[InternetShortcut]\nURL=file:///etc/hosts"),
        ("url", "[InternetShortcut]\nURL=https://a\nURL=https://b"),
        (
            "webloc",
            "<plist><dict><key>URL</key><string>file:///</string></dict></plist>",
        ),
        ("txt", "https://a\nhttps://b"),
    ] {
        assert!(parse(text, ext).is_err());
    }
}
