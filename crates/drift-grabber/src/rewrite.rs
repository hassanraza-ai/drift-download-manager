use scraper::{Html, Node, Selector};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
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
        // Keep selectors, comments and unknown grammar byte-for-byte. Replace
        // only URL tokens and strings in a resource-bearing CSS context.
        let mut input = cssparser::ParserInput::new(css);
        let mut parser = cssparser::Parser::new(&mut input);
        let mut result = String::new();
        let mut copied = 0;
        self.scan_css(&mut parser, css, &mut result, &mut copied, false, 0);
        result.push_str(&css[copied..]);
        result
    }

    fn scan_css(
        &mut self,
        parser: &mut cssparser::Parser<'_, '_>,
        css: &str,
        out: &mut String,
        copied: &mut usize,
        strings: bool,
        depth: u32,
    ) {
        use cssparser::Token;
        let mut import = false;
        loop {
            let start = parser.position().byte_index();
            let Ok(token) = parser.next_including_whitespace_and_comments().cloned() else {
                break;
            };
            let bare = matches!(token, Token::UnquotedUrl(_));
            match token {
                Token::WhiteSpace(_) | Token::Comment(_) => continue,
                Token::AtKeyword(name) => {
                    import = name.eq_ignore_ascii_case("import");
                    continue;
                }
                Token::UnquotedUrl(value) | Token::QuotedString(value)
                    if bare || strings || import =>
                {
                    let replacement = self.link(&value);
                    if replacement != value.as_ref() {
                        let mut quoted = String::new();
                        cssparser::serialize_string(&replacement, &mut quoted)
                            .expect("string write");
                        out.push_str(&css[*copied..start]);
                        if bare {
                            out.push_str("url(");
                        }
                        out.push_str(&quoted.replace('<', "\\3c "));
                        if bare {
                            out.push(')');
                        }
                        *copied = parser.position().byte_index();
                    }
                }
                Token::Function(_)
                | Token::CurlyBracketBlock
                | Token::ParenthesisBlock
                | Token::SquareBracketBlock
                    if depth < 64 =>
                {
                    let images = matches!(&token,Token::Function(name) if ["url","image-set","-webkit-image-set"].iter().any(|kind|name.eq_ignore_ascii_case(kind)));
                    let _: Result<(), cssparser::ParseError<'_, ()>> =
                        parser.parse_nested_block(|child| {
                            self.scan_css(child, css, out, copied, images, depth + 1);
                            Ok(())
                        });
                }
                _ => (),
            }
            import = false;
        }
    }

    fn srcset(&mut self, mut input: &str) -> String {
        // Commas inside URLs (especially data: URLs) do not separate candidates.
        let mut entries = Vec::new();
        while !input.is_empty() {
            input = input.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
            if input.is_empty() {
                break;
            }
            let token_end = input
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(input.len());
            let token = &input[..token_end];
            input = &input[token_end..];
            let url = token.trim_end_matches(',');
            let mut end = 0;
            if url.len() == token.len() {
                let mut parens = 0_u32;
                for c in input.chars() {
                    match c {
                        '(' => parens += 1,
                        ')' => parens = parens.saturating_sub(1),
                        ',' if parens == 0 => break,
                        _ => (),
                    }
                    end += c.len_utf8();
                }
            }
            let descriptor = input[..end].trim_end();
            input = &input[end..];
            let link = self.link(url);
            if !link.is_empty() {
                entries.push(format!("{link}{descriptor}"));
            }
        }
        entries.join(", ")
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
                            "srcset" | "imagesrcset" => self.srcset(value),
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
