use drift_core::{Error, Result, Validator, check, safe_name, validate_url};
use percent_encoding::percent_decode_str;
use std::{sync::atomic::AtomicBool, time::Duration};
use ureq::http::{HeaderMap, Response, header};
use url::Url;

fn disposition_filename(value: &str) -> Option<String> {
    let (mut quoted, mut escaped) = (false, false);
    let mut plain = None;
    for parameter in value
        .split(|character| {
            if escaped {
                escaped = false;
            } else if quoted && character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = !quoted;
            } else if character == ';' && !quoted {
                return true;
            }
            false
        })
        .skip(1)
    {
        let Some((key, value)) = parameter.trim().split_once('=') else {
            continue;
        };
        let value = value.trim();
        if key.trim().eq_ignore_ascii_case("filename*")
            && let Some((encoding, rest)) = value.split_once('\'')
            && encoding.eq_ignore_ascii_case("utf-8")
            && let Some((_, encoded)) = rest.split_once('\'')
            && let Ok(decoded) = percent_decode_str(encoded).decode_utf8()
        {
            return Some(decoded.into_owned());
        }
        if key.trim().eq_ignore_ascii_case("filename") && plain.is_none() {
            plain = Some(
                value
                    .trim_matches('"')
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\"),
            );
        }
    }
    plain
}

pub fn filename(url: &Url, headers: Option<&HeaderMap>) -> String {
    if let Some(value) = headers.and_then(|headers| header_text(headers, "content-disposition"))
        && let Some(name) = disposition_filename(value)
    {
        return safe_name(name.rsplit(['/', '\\']).next().unwrap_or_default());
    }
    let part = url.path().rsplit('/').next().unwrap_or_default();
    safe_name(&percent_decode_str(part).decode_utf8_lossy())
}

pub fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

pub fn strong_validator(headers: &HeaderMap) -> Option<Validator> {
    if let Some(etag) = header_text(headers, "etag")
        && let Some(inner) = etag
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
        && inner
            .bytes()
            .all(|byte| byte == b'!' || (0x23..=0x7e).contains(&byte))
    {
        return Some(Validator("ETag".into(), etag.into()));
    }
    let modified = header_text(headers, "last-modified")?;
    let date = httpdate::parse_http_date(header_text(headers, "date")?).ok()?;
    let modified_at = httpdate::parse_http_date(modified).ok()?;
    if date.duration_since(modified_at).ok()? >= Duration::from_secs(60) {
        Some(Validator("Last-Modified".into(), modified.into()))
    } else {
        None
    }
}

pub fn request(
    agent: &ureq::Agent,
    mut url: Url,
    range: Option<(u64, u64)>,
    validator: Option<&Validator>,
    stop: &AtomicBool,
) -> Result<(Url, Response<ureq::Body>)> {
    for _ in 0..=10 {
        check(stop)?;
        let mut request = agent
            .get(url.as_str())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(
                header::USER_AGENT,
                concat!("Drift/", env!("CARGO_PKG_VERSION")),
            );
        if let Some((start, end)) = range {
            request = request.header(header::RANGE, format!("bytes={start}-{end}"));
        }
        if let Some(Validator(_, value)) = validator {
            request = request.header(header::IF_RANGE, value);
        }
        let response = request
            .call()
            .map_err(|error| Error::Message(format!("HTTP request failed. {error}")))?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok((url, response));
        }
        let target =
            header_text(response.headers(), "location").and_then(|value| url.join(value).ok());
        url = target
            .and_then(|value| validate_url(value.as_str()).ok())
            .ok_or_else(|| Error::Message("The server redirected to an unsupported URL.".into()))?;
    }
    Err(Error::Message(
        "The server redirected too many times.".into(),
    ))
}

pub fn bounds(headers: &HeaderMap) -> Option<(u64, u64, u64)> {
    let (unit, value) = header_text(headers, "content-range")?.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (interval, total) = value.split_once('/')?;
    let (start, end) = interval.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

pub fn length(headers: &HeaderMap) -> Option<u64> {
    if headers.contains_key(header::TRANSFER_ENCODING) {
        return None;
    }
    header_text(headers, "content-length")?.parse().ok()
}

pub fn identity_encoding(headers: &HeaderMap) -> bool {
    header_text(headers, "content-encoding")
        .is_none_or(|value| value.eq_ignore_ascii_case("identity"))
}
