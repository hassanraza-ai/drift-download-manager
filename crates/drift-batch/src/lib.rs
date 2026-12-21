//! Deterministic expansion of URL batch patterns.

use std::{fmt, fmt::Write, net::Ipv6Addr};

pub const MAX_BATCH_SIZE: usize = 10_000;
pub const MAX_PATTERN_BYTES: usize = 8 * 1024;
pub const MAX_PADDING: usize = 20;
pub const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

/// Start, end, and minimum decimal width for every unescaped '*' in the pattern.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WildcardRange {
    pub start: u64,
    pub end: u64,
    pub padding: Option<usize>,
}

/// Batch input errors with zero-based byte offsets into the pattern.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchError {
    EmptyPattern,
    PatternTooLong,
    MissingWildcardRange { offset: usize },
    UnusedWildcardRange,
    InvalidRange { offset: usize },
    NumberOverflow { offset: usize },
    DescendingRange { offset: usize },
    PaddingTooWide { offset: usize },
    TooManyUrls,
    OutputTooLarge,
}

impl fmt::Display for BatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::EmptyPattern => formatter.write_str("The batch pattern is empty."),
            Self::PatternTooLong => {
                write!(
                    formatter,
                    "The batch pattern exceeds {MAX_PATTERN_BYTES} bytes."
                )
            }
            Self::MissingWildcardRange { offset } => {
                write!(
                    formatter,
                    "Set a start and end for '*' at byte {}.",
                    offset + 1
                )
            }
            Self::UnusedWildcardRange => {
                formatter.write_str("Wildcard options require '*' in the batch pattern.")
            }
            Self::InvalidRange { offset } => {
                write!(
                    formatter,
                    "Invalid range at byte {}. Use [001-100], [a-z], or {{1..12}}.",
                    offset + 1
                )
            }
            Self::NumberOverflow { offset } => {
                write!(
                    formatter,
                    "A range endpoint at byte {} exceeds {}.",
                    offset + 1,
                    u64::MAX
                )
            }
            Self::DescendingRange { offset } => {
                write!(
                    formatter,
                    "Range at byte {} starts after its end.",
                    offset + 1
                )
            }
            Self::PaddingTooWide { offset } => {
                write!(
                    formatter,
                    "Padding at byte {} exceeds {MAX_PADDING} digits.",
                    offset + 1
                )
            }
            Self::TooManyUrls => {
                write!(
                    formatter,
                    "The batch would generate more than {MAX_BATCH_SIZE} URLs."
                )
            }
            Self::OutputTooLarge => write!(
                formatter,
                "The combined expanded URL length may exceed {MAX_OUTPUT_BYTES} bytes."
            ),
        }
    }
}

impl std::error::Error for BatchError {}

enum Generator {
    Number { start: u64, padding: usize },
    Letter { start: u8 },
}

struct Range {
    generator: Generator,
    count: usize,
    width: usize,
}

impl Range {
    fn number(start: u64, end: u64, padding: usize, offset: usize) -> Result<Self, BatchError> {
        let distance = end
            .checked_sub(start)
            .ok_or(BatchError::DescendingRange { offset })?;
        if padding > MAX_PADDING {
            return Err(BatchError::PaddingTooWide { offset });
        }
        if distance >= MAX_BATCH_SIZE as u64 {
            return Err(BatchError::TooManyUrls);
        }
        let decimal_width = end.checked_ilog10().unwrap_or(0) as usize + 1;
        Ok(Self {
            generator: Generator::Number { start, padding },
            count: distance as usize + 1,
            width: decimal_width.max(padding),
        })
    }

    fn push_value(&self, index: usize, url: &mut String) {
        match self.generator {
            Generator::Number { start, padding } => {
                let value = start + index as u64;
                write!(url, "{value:0padding$}").expect("writing to a String cannot fail");
            }
            Generator::Letter { start } => url.push(char::from(start + index as u8)),
        }
    }
}

enum Part<'a> {
    Literal(&'a str),
    Range(Range),
}

/// Expand a pattern in ascending order, varying the rightmost range fastest.
///
/// IDM-style '*' uses the explicit wildcard range. Bracket syntax accepts
/// decimal ranges and same-case ASCII letters, while brace syntax accepts
/// decimal ranges. Use URL percent encoding for literal pattern characters
/// outside an IPv6 address. The caller validates the resulting URL schemes
/// and applies its own transfer eligibility rules. Limits on the number and
/// combined byte length of results are checked before allocating the URLs.
pub fn expand(pattern: &str, wildcard: Option<WildcardRange>) -> Result<Vec<String>, BatchError> {
    if pattern.is_empty() {
        return Err(BatchError::EmptyPattern);
    }
    if pattern.len() > MAX_PATTERN_BYTES {
        return Err(BatchError::PatternTooLong);
    }
    let parts = parse(pattern, wildcard)?;
    let mut count = 1;
    let mut max_width = 0;
    for part in &parts {
        match part {
            Part::Literal(text) => max_width += text.len(),
            Part::Range(range) => {
                count *= range.count;
                if count > MAX_BATCH_SIZE {
                    return Err(BatchError::TooManyUrls);
                }
                max_width += range.width;
            }
        }
    }
    if count * max_width > MAX_OUTPUT_BYTES {
        return Err(BatchError::OutputTooLarge);
    }

    let mut urls = Vec::with_capacity(count);
    for ordinal in 0..count {
        let mut url = String::with_capacity(max_width);
        let mut stride = count;
        for part in &parts {
            match part {
                Part::Literal(text) => url.push_str(text),
                Part::Range(range) => {
                    stride /= range.count;
                    range.push_value(ordinal / stride % range.count, &mut url);
                }
            }
        }
        urls.push(url);
    }
    Ok(urls)
}

fn parse(pattern: &str, wildcard: Option<WildcardRange>) -> Result<Vec<Part<'_>>, BatchError> {
    let ipv6_host = ipv6_host_span(pattern);
    let mut parts = Vec::new();
    let mut scan = 0;
    let mut literal_start = 0;
    let mut uses_wildcard = false;
    while let Some(next) = pattern[scan..].find(['*', '[', ']', '{', '}']) {
        let offset = scan + next;
        if let Some((start, end)) = ipv6_host
            && offset == start
        {
            scan = end;
            continue;
        }
        if offset > literal_start {
            parts.push(Part::Literal(&pattern[literal_start..offset]));
        }
        let (range, end) = match pattern.as_bytes()[offset] {
            b'*' => {
                let wildcard = wildcard.ok_or(BatchError::MissingWildcardRange { offset })?;
                uses_wildcard = true;
                (
                    Range::number(
                        wildcard.start,
                        wildcard.end,
                        wildcard.padding.unwrap_or(0),
                        offset,
                    )?,
                    offset + 1,
                )
            }
            b'[' => delimited_range(pattern, offset, ']', "-")?,
            b'{' => delimited_range(pattern, offset, '}', "..")?,
            _ => return Err(BatchError::InvalidRange { offset }),
        };
        parts.push(Part::Range(range));
        literal_start = end;
        scan = end;
    }

    if wildcard.is_some() && !uses_wildcard {
        return Err(BatchError::UnusedWildcardRange);
    }
    if literal_start < pattern.len() {
        parts.push(Part::Literal(&pattern[literal_start..]));
    }
    Ok(parts)
}

fn delimited_range(
    pattern: &str,
    offset: usize,
    closing: char,
    separator: &str,
) -> Result<(Range, usize), BatchError> {
    let syntax = BatchError::InvalidRange { offset };
    let rest = &pattern[offset + 1..];
    let end = rest.find(closing).ok_or(syntax)?;
    let (first, last) = rest[..end].split_once(separator).ok_or(syntax)?;

    let range = if closing == ']'
        && let ([first], [last]) = (first.as_bytes(), last.as_bytes())
        && first.is_ascii_alphabetic()
        && last.is_ascii_alphabetic()
    {
        if first.is_ascii_lowercase() != last.is_ascii_lowercase() {
            return Err(syntax);
        }
        let distance = last
            .checked_sub(*first)
            .ok_or(BatchError::DescendingRange { offset })?;
        Range {
            generator: Generator::Letter { start: *first },
            count: usize::from(distance) + 1,
            width: 1,
        }
    } else {
        let padding = [first, last]
            .into_iter()
            .filter(|text| text.len() > 1 && text.starts_with('0'))
            .map(str::len)
            .max()
            .unwrap_or(0);
        Range::number(
            decimal(first, offset)?,
            decimal(last, offset)?,
            padding,
            offset,
        )?
    };
    Ok((range, offset + end + 2))
}

fn decimal(text: &str, offset: usize) -> Result<u64, BatchError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(BatchError::InvalidRange { offset });
    }
    text.parse()
        .map_err(|_| BatchError::NumberOverflow { offset })
}

fn ipv6_host_span(pattern: &str) -> Option<(usize, usize)> {
    let authority_start = if pattern.starts_with("//") {
        2
    } else {
        let (scheme, _) = pattern.split_once("://")?;
        if scheme.contains(['/', '?', '#']) {
            return None;
        }
        scheme.len() + 3
    };
    let rest = &pattern[authority_start..];
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let userinfo_len = authority.rfind('@').map_or(0, |position| position + 1);
    let host = authority[userinfo_len..].strip_prefix('[')?;
    let closing = host.find(']')?;
    let body = &host[..closing];
    let address = body
        .split_once("%25")
        .filter(|(_, zone)| !zone.is_empty())
        .map_or(body, |(address, _)| address);
    address.parse::<Ipv6Addr>().ok()?;
    let host_start = authority_start + userinfo_len;
    Some((host_start, host_start + closing + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_supported_ranges_and_padding() {
        assert_eq!(
            expand(
                "https://example.test/file*.zip",
                Some(WildcardRange {
                    start: 9,
                    end: 10,
                    padding: Some(3),
                }),
            )
            .unwrap(),
            [
                "https://example.test/file009.zip",
                "https://example.test/file010.zip",
            ],
        );
        assert_eq!(
            expand("https://example.test/file[098-100].zip", None).unwrap(),
            [
                "https://example.test/file098.zip",
                "https://example.test/file099.zip",
                "https://example.test/file100.zip",
            ],
        );
        assert_eq!(
            expand("https://example.test/{98..100}.jpg", None).unwrap(),
            [
                "https://example.test/98.jpg",
                "https://example.test/99.jpg",
                "https://example.test/100.jpg",
            ],
        );
        assert_eq!(
            expand("https://example.test/[X-Z]/index.html", None).unwrap(),
            [
                "https://example.test/X/index.html",
                "https://example.test/Y/index.html",
                "https://example.test/Z/index.html",
            ],
        );
    }

    #[test]
    fn varies_the_rightmost_range_first() {
        assert_eq!(
            expand("ftp://example.test/[a-b]/{1..2}/[03-04]", None).unwrap(),
            [
                "ftp://example.test/a/1/03",
                "ftp://example.test/a/1/04",
                "ftp://example.test/a/2/03",
                "ftp://example.test/a/2/04",
                "ftp://example.test/b/1/03",
                "ftp://example.test/b/1/04",
                "ftp://example.test/b/2/03",
                "ftp://example.test/b/2/04",
            ],
        );
        assert_eq!(
            expand(
                "https://example.test/*/*",
                Some(WildcardRange {
                    start: 1,
                    end: 2,
                    padding: None
                }),
            )
            .unwrap(),
            [
                "https://example.test/1/1",
                "https://example.test/1/2",
                "https://example.test/2/1",
                "https://example.test/2/2",
            ]
        );
    }

    #[test]
    fn preserves_literal_ipv6_hosts_and_percent_encodings() {
        let pattern = "sftp://user@[fe80::1%25eth0]:[40-41]/café%2A%7B%5b?x=%5D";
        assert_eq!(
            expand(pattern, None).unwrap(),
            [
                "sftp://user@[fe80::1%25eth0]:40/café%2A%7B%5b?x=%5D",
                "sftp://user@[fe80::1%25eth0]:41/café%2A%7B%5b?x=%5D",
            ],
        );
        assert_eq!(
            expand("https://[2001:db8::1]/%5B%5D", None).unwrap(),
            ["https://[2001:db8::1]/%5B%5D"],
        );
        assert_eq!(
            expand("https://[1-2].example.test", None).unwrap(),
            ["https://1.example.test", "https://2.example.test"],
        );
    }

    #[test]
    fn reports_malformed_ranges_and_inconsistent_options() {
        for (pattern, offset) in [
            ("[]", 0),
            ("[1-]", 0),
            ("[a-1]", 0),
            ("[A-z]", 0),
            ("[1-2", 0),
            ("{1...2}", 0),
            ("{a..b}", 0),
            ("1]", 1),
            ("[[1-2]]", 0),
        ] {
            assert_eq!(
                expand(pattern, None),
                Err(BatchError::InvalidRange { offset })
            );
        }
        for pattern in ["[3-1]", "[z-a]", "{8..3}"] {
            assert_eq!(
                expand(pattern, None),
                Err(BatchError::DescendingRange { offset: 0 })
            );
        }
        assert_eq!(expand("", None), Err(BatchError::EmptyPattern));
        assert_eq!(
            expand("*", None),
            Err(BatchError::MissingWildcardRange { offset: 0 })
        );
        assert_eq!(
            expand(
                "file%2A.zip",
                Some(WildcardRange {
                    start: 1,
                    end: 2,
                    padding: None
                })
            ),
            Err(BatchError::UnusedWildcardRange)
        );
    }

    #[test]
    fn handles_full_width_numbers_without_overflow() {
        assert_eq!(
            expand("[18446744073709551614-18446744073709551615]", None).unwrap(),
            ["18446744073709551614", "18446744073709551615"],
        );
        assert_eq!(
            expand("[0-18446744073709551615]", None),
            Err(BatchError::TooManyUrls),
        );
        assert_eq!(
            expand("[18446744073709551616-18446744073709551617]", None),
            Err(BatchError::NumberOverflow { offset: 0 }),
        );
        assert_eq!(
            expand(
                "*",
                Some(WildcardRange {
                    start: 1,
                    end: 2,
                    padding: Some(usize::MAX)
                })
            ),
            Err(BatchError::PaddingTooWide { offset: 0 }),
        );
    }

    #[test]
    fn checks_count_and_byte_budgets_before_expanding() {
        let urls = expand("[1-100]/{1..100}", None).unwrap();
        assert_eq!(urls.len(), MAX_BATCH_SIZE);
        assert_eq!(urls.first().unwrap(), "1/1");
        assert_eq!(urls.last().unwrap(), "100/100");
        assert_eq!(expand("[1-10001]", None), Err(BatchError::TooManyUrls));
        assert_eq!(
            expand("[1-100]/{1..101}", None),
            Err(BatchError::TooManyUrls)
        );
        assert_eq!(
            expand(&"x".repeat(MAX_PATTERN_BYTES + 1), None),
            Err(BatchError::PatternTooLong)
        );
        let long_batch = format!("https://example.test/{}/[1-10000]", "x".repeat(2_000));
        assert_eq!(expand(&long_batch, None), Err(BatchError::OutputTooLarge));
    }
}
