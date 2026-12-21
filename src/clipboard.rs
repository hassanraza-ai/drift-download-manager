use crate::transfer::validate_url;

pub fn links_in(text: &str) -> Option<String> {
    if text.len() > 16 * 1024 {
        return None;
    }
    let links = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            validate_url(line)
                .and_then(crate::video::normalize)
                .map(|url| url.to_string())
        })
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (!links.is_empty()).then(|| links.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::links_in;

    #[test]
    fn recognizes_copied_urls_without_importing_other_clipboard_text() {
        assert_eq!(
            links_in("  https://youtu.be/aqz-KE-bpKQ?t=22\nhttps://example.org/my%20file"),
            Some(
                "https://www.youtube.com/watch?v=aqz-KE-bpKQ\nhttps://example.org/my%20file".into()
            )
        );
        assert_eq!(links_in("secret notes\nhttps://example.com"), None);
        assert_eq!(links_in("https://youtube.com/playlist?list=abc"), None);
        assert_eq!(links_in(""), None);
    }
}
