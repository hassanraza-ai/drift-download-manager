//! Explicit expansion only. Ordinary URL entry preserves literal '*' characters.
use crate::{Error, validate_url};
const LIMIT: usize = 10_000;
const MAX_BYTES: usize = 16 * 1024 * 1024;

fn invalid() -> Error {
    Error::Message("Use ascending ranges like [001-100], [a-z] or {1..12}.".into())
}
fn too_large() -> Error {
    Error::Message("Batch exceeds 10,000 URLs or 16 MiB.".into())
}

fn values(a: &str, b: &str) -> Result<Vec<String>, Error> {
    if a.len() == 1 && b.len() == 1 {
        let (x, y) = (a.as_bytes()[0], b.as_bytes()[0]);
        if x.is_ascii_alphabetic()
            && y.is_ascii_alphabetic()
            && x.is_ascii_lowercase() == y.is_ascii_lowercase()
            && x <= y
        {
            return Ok((x..=y).map(|n| (n as char).to_string()).collect());
        }
    }
    if a.len() > 20 || b.len() > 20 || !a.bytes().chain(b.bytes()).all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let width = if a.starts_with('0') && a.len() > 1 || b.starts_with('0') && b.len() > 1 {
        a.len().max(b.len())
    } else {
        0
    };
    let (x, y) = (
        a.parse::<u64>().map_err(|_| invalid())?,
        b.parse::<u64>().map_err(|_| invalid())?,
    );
    if y.checked_sub(x).ok_or_else(invalid)? >= LIMIT as u64 {
        return Err(too_large());
    }
    Ok((x..=y).map(|n| format!("{n:0width$}")).collect())
}

pub fn expand(text: &str, wildcard: Option<(&str, &str)>) -> Result<Vec<String>, Error> {
    let mut output = Vec::new();
    let mut bytes = 0;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.len() > 16384 {
            return Err(too_large());
        }
        let mut rest = line;
        let mut items = vec![String::new()];
        while let Some(index) = rest.find(['[', '{', '*']) {
            let prefix = &rest[..index];
            let tail = &rest[index + 1..];
            let (choices, suffix) = match rest.as_bytes()[index] {
                b'*' => {
                    let (a, b) = wildcard.ok_or_else(|| {
                        Error::Message("Enter start and end values for *.".into())
                    })?;
                    (values(a, b)?, tail)
                }
                c => {
                    let (end, sep) = if c == b'[' { (']', "-") } else { ('}', "..") };
                    let (range, suffix) = tail.split_once(end).ok_or_else(invalid)?;
                    if c == b'[' && range.parse::<std::net::Ipv6Addr>().is_ok() {
                        for item in &mut items {
                            item.push_str(&rest[..rest.len() - suffix.len()]);
                        }
                        rest = suffix;
                        continue;
                    }
                    let (a, b) = range.split_once(sep).ok_or_else(invalid)?;
                    (values(a, b)?, suffix)
                }
            };
            if output.len() + items.len() * choices.len() > LIMIT {
                return Err(too_large());
            }
            let mut next = Vec::new();
            let mut size = bytes;
            for item in items {
                for v in &choices {
                    size += item.len() + prefix.len() + v.len() + suffix.len();
                    if size > MAX_BYTES {
                        return Err(too_large());
                    }
                    next.push(format!("{item}{prefix}{v}"));
                }
            }
            items = next;
            rest = suffix;
        }
        for mut url in items {
            url.push_str(rest);
            bytes += url.len();
            if output.len() == LIMIT || bytes > MAX_BYTES {
                return Err(too_large());
            }
            validate_url(&url)?;
            output.push(url);
        }
    }
    if output.is_empty() {
        return Err(invalid());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn product_padding_and_ipv6() {
        let list = expand("https://[::1]/[a-b]/{1..2}/file*.zip", Some(("008", "010"))).unwrap();
        assert_eq!(list.len(), 12);
        assert_eq!(list[0], "https://[::1]/a/1/file008.zip");
        assert_eq!(list[11], "https://[::1]/b/2/file010.zip");
        assert_eq!(expand("https://x/[1-11]", None).unwrap()[0], "https://x/1");
    }
    #[test]
    fn rejects_oversized_or_malformed_batches() {
        for s in [
            "[2-1]",
            "[A-z]",
            "[1-100][0-100]",
            "{0..18446744073709551615}",
            "*",
            "{1..}",
        ] {
            assert!(expand(&format!("https://x/{s}"), None).is_err());
        }
    }
}
