use regex::{Captures, Regex};
use scraper::{Html, Node, Selector};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::LazyLock};
use url::Url;

pub fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn filename(url: &str, mime: &str, first: bool) -> String {
    if first && mime == "text/html" {
        return "index.html".into();
    }
    let ext = match mime {
        "text/html" | "application/xhtml+xml" => "html",
        "text/css" => "css",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "image/avif" => "avif",
        "image/x-icon" => "ico",
        "font/woff" => "woff",
        "font/woff2" => "woff2",
        "font/ttf" => "ttf",
        "application/pdf" => "pdf",
        "application/javascript" | "text/javascript" => "js",
        "text/plain" => "txt",
        "application/json" => "json",
        "video/mp4" => "mp4",
        "audio/mpeg" => "mp3",
        _ => "bin",
    };
    format!("{}.{}", &digest(url.as_bytes())[..32], ext)
}

struct Links<'a> {
    base: Url,
    paths: &'a HashMap<String, String>,
    discovered: Vec<Url>,
}
impl Links<'_> {
    fn link(&mut self, value: &str) -> String {
        let value = value.trim();
        if value.starts_with('#') || value.is_empty() || value.starts_with("data:") {
            return value.to_owned();
        }
        let Ok(mut url) = self.base.join(value) else {
            return String::new();
        };
        if !matches!(url.scheme(), "https" | "http") {
            return if matches!(url.scheme(), "mailto" | "tel") {
                url.into()
            } else {
                String::new()
            };
        }
        if !url.username().is_empty() || url.password().is_some() || url.as_str().len() > 8192 {
            return String::new();
        }
        let absolute = url.to_string();
        let fragment = url.fragment().map(|f| format!("#{f}")).unwrap_or_default();
        url.set_fragment(None);
        let local = self
            .paths
            .get(url.as_str())
            .map(|p| format!("{p}{fragment}"));
        if self.discovered.len() < 10000 {
            self.discovered.push(url);
        }
        local.unwrap_or(absolute)
    }

    fn css(&mut self, css: &str) -> String {
        static URL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
            r#"(?is)/\*.*?\*/|(?:url\(\s*|@import\s+|image-set\(\s*)(?:"([^"]*)"|'([^']*)'|([^\s)'";]+))"#).unwrap()
        });
        URL.replace_all(css, |c: &Captures| {
            let all = c.get(0).unwrap();
            let Some(m) = c.get(1).or(c.get(2)).or(c.get(3)) else {
                return all.as_str().to_owned();
            };
            let start = m.start() - all.start();
            let end = m.end() - all.start();
            let replacement = self
                .link(m.as_str())
                .replace('\'', "%27")
                .replace('"', "%22")
                .replace('<', "%3C");
            format!(
                "{}{}{}",
                &all.as_str()[..start],
                replacement,
                &all.as_str()[end..]
            )
        })
        .into_owned()
    }

    fn html(&mut self, body: &str) -> String {
        let mut doc = Html::parse_document(body);
        if let Some(base) = doc
            .select(&Selector::parse("base[href]").unwrap())
            .next()
            .and_then(|b| b.attr("href"))
            && let Ok(base) = self.base.join(base)
        {
            self.base = base;
        }
        let nodes = doc
            .tree
            .nodes()
            .map(|n| {
                (
                    n.id(),
                    n.parent()
                        .and_then(|p| p.value().as_element())
                        .is_some_and(|e| e.name() == "style"),
                )
            })
            .collect::<Vec<_>>();
        for (id, style) in nodes {
            let mut node = doc.tree.get_mut(id).unwrap();
            match node.value() {
                Node::Element(el) => {
                    if el.name() == "base"
                        || (el.name() == "meta"
                            && el
                                .attr("http-equiv")
                                .is_some_and(|s| s.eq_ignore_ascii_case("refresh")))
                    {
                        node.detach();
                        continue;
                    }
                    let tag = el.name().to_owned();
                    if tag == "head" {
                        el.attrs.clear();
                    }
                    for (key, value) in &mut el.attrs {
                        let attr = key.local.as_ref();
                        let next = match attr {
                            "href" if matches!(tag.as_str(), "a" | "link" | "area") => {
                                self.link(value)
                            }
                            "src"
                                if matches!(
                                    tag.as_str(),
                                    "img"
                                        | "script"
                                        | "source"
                                        | "video"
                                        | "audio"
                                        | "iframe"
                                        | "track"
                                ) =>
                            {
                                self.link(value)
                            }
                            "poster" if tag == "video" => self.link(value),
                            "style" => self.css(value),
                            "srcset" if !value.contains("data:") => value
                                .split(',')
                                .map(|item| {
                                    let mut parts = item.split_whitespace();
                                    let Some(url) = parts.next() else {
                                        return String::new();
                                    };
                                    std::iter::once(self.link(url))
                                        .chain(parts.map(str::to_owned))
                                        .collect::<Vec<_>>()
                                        .join(" ")
                                })
                                .collect::<Vec<_>>()
                                .join(", "),
                            _ => continue,
                        };
                        *value = next.into();
                    }
                }
                Node::Text(t) if style => t.text = self.css(&t.text).into(),
                _ => (),
            }
        }
        // Offline pages must not execute scripts, submit forms or silently load remote content.
        doc.html().replacen("<head>",r#"<head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'self' 'unsafe-inline' file:; img-src 'self' file: data:; font-src 'self' file: data:; media-src 'self' file:; form-action 'none'; base-uri 'none'">"#,1)
    }
}

pub fn rewrite(
    base: Url,
    mime: &str,
    body: &[u8],
    paths: &HashMap<String, String>,
) -> (Vec<u8>, Vec<Url>) {
    let mut links = Links {
        base,
        paths,
        discovered: Vec::new(),
    };
    let result = match mime {
        "text/html" | "application/xhtml+xml" => links.html(&String::from_utf8_lossy(body)),
        "text/css" => links.css(&String::from_utf8_lossy(body)),
        _ => return (body.to_owned(), Vec::new()),
    };
    (result.into_bytes(), links.discovered)
}
