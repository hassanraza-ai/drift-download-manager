//! Expansion for the batch download preview.

use crate::{Error, Result, validate_download_url, youtube};

pub const MAX_BATCH_URLS: usize = 10_000;

#[derive(Debug)]
pub struct ProbeResult {
    pub status: Option<u16>,
    pub size: Option<u64>,
    pub conflict: bool,
    pub message: Option<String>,
}

#[derive(Clone, Copy)]
pub struct Wildcard {
    pub from: u64,
    pub to: u64,
    pub padding: usize,
}

pub fn expand(pattern: &str, wildcard: Wildcard) -> Result<Vec<String>> {
    let pattern = pattern.trim();
    if pattern.len() > 8 * 1024 {
        return Err(Error::Message("Use a batch pattern under 8 KiB.".into()));
    }
    let mut parts = Vec::new();
    let mut literal_start = 0;
    let mut cursor = 0;
    let mut count: usize = 1;
    let bytes = pattern.as_bytes();

    while cursor < bytes.len() {
        let (end, values) = match bytes[cursor] {
            b'*' => (
                cursor + 1,
                Values::Numeric(wildcard.from, wildcard.to, wildcard.padding),
            ),
            b'[' | b'{' => {
                let (close, separator) = if bytes[cursor] == b'[' {
                    (']', "-")
                } else {
                    ('}', "..")
                };
                let tail = &pattern[cursor + 1..];
                let Some(end) = tail.find(close) else {
                    return Err(Error::Message(format!(
                        "Missing {close} in the batch pattern."
                    )));
                };
                let contents = &tail[..end];
                if bytes[cursor] == b'[' && contents.contains(':') {
                    cursor += end + 2;
                    continue;
                }
                (cursor + end + 2, values(contents, separator)?)
            }
            _ => {
                cursor += 1;
                continue;
            }
        };
        let length = values.count()?;
        count = count
            .checked_mul(length)
            .filter(|product| *product <= MAX_BATCH_URLS)
            .ok_or_else(too_large)?;
        parts.push((&pattern[literal_start..cursor], values, length));
        cursor = end;
        literal_start = end;
    }
    if parts.is_empty() {
        return Err(Error::Message(
            "Enter a batch pattern with a wildcard or range.".into(),
        ));
    }

    let mut urls = Vec::with_capacity(count);
    let mut indices = vec![0; parts.len()];
    for mut choice in 0..count {
        for (index, (_, _, length)) in parts.iter().enumerate().rev() {
            indices[index] = choice % length;
            choice /= length;
        }
        let mut url = String::with_capacity(pattern.len());
        for ((literal, values, _), index) in parts.iter().zip(indices.iter().copied()) {
            url.push_str(literal);
            values.append(index, &mut url);
        }
        url.push_str(&pattern[literal_start..]);
        urls.push(youtube::normalize(validate_download_url(&url)?)?.into());
    }
    Ok(urls)
}

enum Values {
    Numeric(u64, u64, usize),
    Letters(u8, u8),
}

impl Values {
    fn count(&self) -> Result<usize> {
        let (start, end) = match *self {
            Self::Numeric(start, end, padding) => {
                if padding > 20 {
                    return Err(Error::Message("Use at most 20 digits of padding.".into()));
                }
                (start, end)
            }
            Self::Letters(start, end) => (u64::from(start), u64::from(end)),
        };
        let distance = end.checked_sub(start).ok_or_else(|| {
            Error::Message("The end of a batch range must follow its start.".into())
        })?;
        if distance >= MAX_BATCH_URLS as u64 {
            return Err(too_large());
        }
        Ok(distance as usize + 1)
    }

    fn append(&self, index: usize, output: &mut String) {
        use std::fmt::Write;
        match *self {
            Self::Numeric(start, _, width) => {
                let value = start + index as u64;
                write!(output, "{value:0width$}").expect("writing to a String succeeds");
            }
            Self::Letters(start, _) => output.push(char::from(start + index as u8)),
        }
    }
}

fn values(contents: &str, separator: &str) -> Result<Values> {
    let Some((start, end)) = contents.split_once(separator) else {
        return Err(invalid_range());
    };
    if !start.is_empty()
        && !end.is_empty()
        && start.bytes().all(|byte| byte.is_ascii_digit())
        && end.bytes().all(|byte| byte.is_ascii_digit())
    {
        let width = [start, end]
            .into_iter()
            .filter(|number| number.len() > 1 && number.starts_with('0'))
            .map(str::len)
            .max()
            .unwrap_or_default();
        return Ok(Values::Numeric(
            start.parse().map_err(|_| invalid_range())?,
            end.parse().map_err(|_| invalid_range())?,
            width,
        ));
    }
    if let ([start], [end]) = (start.as_bytes(), end.as_bytes())
        && ((start.is_ascii_lowercase() && end.is_ascii_lowercase())
            || (start.is_ascii_uppercase() && end.is_ascii_uppercase()))
    {
        return Ok(Values::Letters(*start, *end));
    }
    Err(invalid_range())
}

fn invalid_range() -> Error {
    Error::Message(
        "Use numeric ranges like [001-100] or {1..12}, or letter ranges like [a-z].".into(),
    )
}

fn too_large() -> Error {
    Error::Message(format!(
        "A batch can contain at most {MAX_BATCH_URLS} URLs."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WILDCARD: Wildcard = Wildcard {
        from: 7,
        to: 8,
        padding: 3,
    };

    #[test]
    fn expands_ranges_and_preserves_numeric_padding() {
        assert_eq!(
            expand("https://example.test/[a-b]/image{1..2}-*.png", WILDCARD).unwrap(),
            [
                "https://example.test/a/image1-007.png",
                "https://example.test/a/image1-008.png",
                "https://example.test/a/image2-007.png",
                "https://example.test/a/image2-008.png",
                "https://example.test/b/image1-007.png",
                "https://example.test/b/image1-008.png",
                "https://example.test/b/image2-007.png",
                "https://example.test/b/image2-008.png",
            ]
        );
        assert_eq!(
            expand("https://[::1]/file[009-10].zip", WILDCARD).unwrap(),
            ["https://[::1]/file009.zip", "https://[::1]/file010.zip"]
        );
    }

    #[test]
    fn bounds_output_before_expansion_and_validates_resulting_urls() {
        assert!(expand("https://example.test/[1-100][1-101]", WILDCARD).is_err());
        assert!(expand("https://example.test/[8-7]", WILDCARD).is_err());
        assert!(expand("https://example.test/{1..9", WILDCARD).is_err());
        assert!(expand("file:///private/[1-3]", WILDCARD).is_err());
        assert!(
            expand(
                "https://example.test/*",
                Wildcard {
                    padding: 21,
                    ..WILDCARD
                }
            )
            .is_err()
        );
    }
}
