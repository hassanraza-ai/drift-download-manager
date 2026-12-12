use aws_lc_rs::digest::{SHA256, digest};
use drift_core::Result;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use scraper::{Html, Node};
use url::Url;

pub(crate) fn local_name(url: &Url, start: &Url) -> String {
    if url == start {
        return "index.html".into();
    }
    let name = drift_http::filename(url, None);
    let (stem, extension) = name
        .rsplit_once('.')
        .filter(|(_, extension)| {
            (1..=10).contains(&extension.len())
                && extension.bytes().all(|c| c.is_ascii_alphanumeric())
        })
        .unwrap_or((&name, "html"));
    let stem: String = stem.chars().take(20).collect();
    let hash = digest(&SHA256, url.as_str().as_bytes());
    let key: String = hash
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{stem}-{key}.{extension}")
}

pub(crate) fn local_href(url: &Url, start: &Url) -> String {
    const PATH_COMPONENT: &AsciiSet = &CONTROLS
        .add(b' ')
        .add(b'"')
        .add(b'#')
        .add(b'%')
        .add(b'<')
        .add(b'>')
        .add(b'?')
        .add(b'`')
        .add(b'{')
        .add(b'}');
    utf8_percent_encode(&local_name(url, start), PATH_COMPONENT).to_string()
}

pub(crate) fn rewrite_html(
    bytes: &[u8],
    source: &Url,
    mut add: impl FnMut(&Url, bool) -> Result<Option<String>>,
) -> Result<Vec<u8>> {
    let mut document = Html::parse_document(&String::from_utf8_lossy(bytes));
    let base = document
        .tree
        .nodes()
        .find_map(|node| {
            let element = node.value().as_element()?;
            (element.name() == "base")
                .then(|| element.attr("href"))
                .flatten()
        })
        .and_then(|address| source.join(address).ok())
        .unwrap_or_else(|| source.clone());

    let nodes: Vec<_> = document
        .tree
        .nodes()
        .filter_map(|node| {
            let style = node.parent().is_some_and(|parent| {
                parent
                    .value()
                    .as_element()
                    .is_some_and(|element| element.name() == "style")
            });
            (node.value().is_element() || style).then_some((node.id(), style))
        })
        .collect();
    for (id, style) in nodes {
        let Some(mut node) = document.tree.get_mut(id) else {
            continue;
        };
        if style && let Node::Text(text) = node.value() {
            let content = rewrite_css(text, &base, |target| add(target, false))?;
            text.text = content.as_str().into();
            continue;
        }
        let Node::Element(element) = node.value() else {
            continue;
        };
        let anchor = match element.name() {
            "a" | "area" => true,
            "base" => {
                node.detach();
                continue;
            }
            _ => false,
        };
        let tag = element.name().to_owned();
        for (key, value) in &mut element.attrs {
            let attr = key.local.as_str();
            if tag == "meta" && attr == "charset" {
                *value = "utf-8".into();
                continue;
            }
            if matches!(tag.as_str(), "img" | "source") && attr == "srcset" {
                let rewritten = rewrite_srcset(value, &base, |target| add(target, false))?;
                *value = rewritten.as_str().into();
                continue;
            }
            if attr == "style" {
                let style = rewrite_css(value, &base, |target| add(target, false))?;
                *value = style.as_str().into();
                continue;
            }
            if !matches!(
                (tag.as_str(), attr),
                ("a" | "area" | "link", "href")
                    | ("img" | "script" | "source" | "video" | "audio", "src")
                    | ("video", "poster")
            ) {
                continue;
            }
            if let Some(rewritten) = rewrite_reference(value, &base, |target| add(target, anchor))?
            {
                *value = rewritten.as_str().into();
            }
        }
    }
    Ok(document.html().into_bytes())
}

pub(crate) fn rewrite_css(
    source: &str,
    base: &Url,
    mut add: impl FnMut(&Url) -> Result<Option<String>>,
) -> Result<String> {
    crate::css::rewrite(source, |reference| {
        rewrite_reference(reference, base, &mut add)
    })
}

fn rewrite_srcset(
    mut input: &str,
    base: &Url,
    mut add: impl FnMut(&Url) -> Result<Option<String>>,
) -> Result<String> {
    let mut sources = Vec::new();
    loop {
        input = input.trim_start_matches(|character: char| {
            character.is_ascii_whitespace() || character == ','
        });
        if input.is_empty() {
            break;
        }
        let url_end = input
            .find(|character: char| character.is_ascii_whitespace())
            .unwrap_or(input.len());
        let (url, tail) = input.split_at(url_end);
        let (url, descriptors, next) = if url.ends_with(',') {
            (url.trim_end_matches(','), "", tail)
        } else {
            let mut parens = 0_usize;
            let boundary = tail
                .find(|character| {
                    match character {
                        '(' => parens += 1,
                        ')' => parens = parens.saturating_sub(1),
                        ',' if parens == 0 => return true,
                        _ => {}
                    }
                    false
                })
                .unwrap_or(tail.len());
            (url, tail[..boundary].trim(), &tail[boundary..])
        };
        let mut entry = rewrite_reference(url, base, &mut add)?.unwrap_or_else(|| url.to_owned());
        if !descriptors.is_empty() {
            entry.push(' ');
            entry.push_str(descriptors);
        }
        sources.push(entry);
        input = next;
    }
    Ok(sources.join(", "))
}

fn rewrite_reference(
    address: &str,
    base: &Url,
    add: impl FnOnce(&Url) -> Result<Option<String>>,
) -> Result<Option<String>> {
    let address = address.trim();
    if address.starts_with('#') || address.is_empty() {
        return Ok(None);
    }
    let Some(mut target) = base.join(address).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.as_str().len() <= 8192
    }) else {
        return Ok(None);
    };
    let fragment = target.fragment().map(str::to_owned);
    target.set_fragment(None);
    let mut rewritten = add(&target)?.unwrap_or_else(|| target.to_string());
    if let Some(fragment) = fragment {
        rewritten.push('#');
        rewritten.push_str(&fragment);
    }
    Ok(Some(rewritten))
}
