//! Asynchronous HTTP probing and validated byte-range streaming.

use bytes::Bytes;
use drift_core::{
    ByteRange, ContentRange, EntityTag, RangeSupport, SourceIdentity, SourceInfo, Validator,
};
use reqwest::header::{self, HeaderMap, HeaderName};
use reqwest::{Client, Response, StatusCode};
use std::{fmt, time::Duration};
use tokio_util::sync::CancellationToken;
use url::Url;

mod stream;
pub use stream::RangeStream;

const MAX_REDIRECTS: usize = 10;

/// A connection pool for direct HTTP and HTTPS downloads.
#[derive(Clone)]
pub struct HttpSource {
    client: Client,
}

impl HttpSource {
    pub fn new() -> Result<Self, HttpError> {
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(16)
            .user_agent(concat!("Drift/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { client })
    }

    /// Probe with a one-byte range request. The response body is read only for
    /// a valid one-byte partial response.
    pub async fn probe(
        &self,
        url: &Url,
        cancel: &CancellationToken,
    ) -> Result<SourceInfo, HttpError> {
        let (final_url, response) = self.probe_response(url, cancel).await?;
        let headers = response.headers();
        let (ranges, total) = match response.status() {
            StatusCode::PARTIAL_CONTENT => {
                require_identity_encoding(headers)?;
                let content_range = response_range(headers)?;
                if content_range.range() != ByteRange::new(0, 1).expect("one-byte range") {
                    return Err(HttpError::InvalidHeader("Content-Range"));
                }
                require_length(headers, 1)?;
                (RangeSupport::Yes, content_range.total())
            }
            StatusCode::OK => {
                require_identity_encoding(headers)?;
                (RangeSupport::No, response_length(headers)?)
            }
            StatusCode::RANGE_NOT_SATISFIABLE if unsatisfied_total(headers)? == Some(0) => {
                (RangeSupport::No, Some(0))
            }
            status => return Err(HttpError::Status(status)),
        };
        let validator = response_validator(headers)?;
        let content_type = header_text(headers, &header::CONTENT_TYPE)?.map(str::to_owned);
        if ranges == RangeSupport::Yes {
            let mut stream = RangeStream::new(response, 1, cancel.clone());
            while stream.next_chunk().await?.is_some() {}
        }
        Ok(SourceInfo {
            identity: SourceIdentity { total, validator },
            ranges,
            filename: None,
            content_type,
            final_url,
        })
    }

    /// Open a range from the probed final resource. A redirect or a change in
    /// representation identity requires a new probe.
    pub async fn fetch_range(
        &self,
        source: &SourceInfo,
        range: ByteRange,
        cancel: &CancellationToken,
    ) -> Result<RangeResponse, HttpError> {
        let total = source.identity.total.ok_or(HttpError::UnverifiedSource)?;
        let Some(Validator::ETag(etag)) = &source.identity.validator else {
            return Err(HttpError::UnverifiedSource);
        };
        if !etag.is_strong() {
            return Err(HttpError::UnverifiedSource);
        }
        if !range.fits(total) {
            return Err(HttpError::RangeOutsideSource);
        }

        let final_url = http_url(&source.final_url)?;
        let request = self
            .range_request(
                final_url.clone(),
                format!("bytes={}-{}", range.start(), range.end_inclusive()),
            )
            .header(header::IF_RANGE, etag.as_str());
        let response = send(request, cancel).await?;
        if is_redirect(response.status()) || response.url() != &final_url {
            return Ok(RangeResponse::Changed);
        }
        let headers = response.headers();
        match response.status() {
            StatusCode::OK => {
                // The full response is never delivered as a range, even when
                // the validator is present and unchanged.
                if matching_etag(headers, etag)?
                    && identity_length(headers)?.is_none_or(|length| length == total)
                {
                    return Ok(RangeResponse::RangeUnsupported);
                }
                return Ok(RangeResponse::Changed);
            }
            StatusCode::RANGE_NOT_SATISFIABLE
                if unsatisfied_total(headers)?.is_some_and(|observed| observed != total) =>
            {
                return Ok(RangeResponse::Changed);
            }
            StatusCode::PARTIAL_CONTENT => {}
            status => return Err(HttpError::Status(status)),
        }
        require_identity_encoding(headers)?;
        let content_range = response_range(headers)?;
        let observed_total = content_range
            .total()
            .ok_or(HttpError::InvalidHeader("Content-Range"))?;
        if observed_total != total || !matching_etag(headers, etag)? {
            return Ok(RangeResponse::Changed);
        }
        if content_range.range() != range {
            return Err(HttpError::InvalidHeader("Content-Range"));
        }
        require_length(headers, range.byte_count())?;
        Ok(RangeResponse::Stream(RangeStream::new(
            response,
            range.byte_count(),
            cancel.clone(),
        )))
    }

    async fn probe_response(
        &self,
        url: &Url,
        cancel: &CancellationToken,
    ) -> Result<(Url, Response), HttpError> {
        let mut current = http_url(url)?;
        let mut redirects = 0;
        loop {
            let response = send(self.range_request(current.clone(), "bytes=0-0"), cancel).await?;
            if !is_redirect(response.status()) {
                return Ok((current, response));
            }
            if redirects == MAX_REDIRECTS {
                return Err(HttpError::TooManyRedirects);
            }
            redirects += 1;
            let location = header_text(response.headers(), &header::LOCATION)?
                .filter(|value| !value.is_empty())
                .ok_or(HttpError::InvalidRedirect)?;
            let target = current
                .join(location)
                .map_err(|_| HttpError::InvalidRedirect)?;
            current = http_url(&target).map_err(|_| HttpError::InvalidRedirect)?;
        }
    }

    fn range_request(&self, url: Url, range: impl AsRef<str>) -> reqwest::RequestBuilder {
        self.client
            .get(url)
            .header(header::RANGE, range.as_ref())
            .header(header::ACCEPT_ENCODING, "identity")
    }
}

#[derive(Debug)]
pub enum RangeResponse {
    Stream(RangeStream),
    /// The server ignored the range. Restart a full request without reusing
    /// bytes from this response.
    RangeUnsupported,
    /// The response could not re-establish the probed source identity.
    Changed,
}

#[derive(Debug)]
pub enum HttpError {
    InvalidUrl,
    InvalidRedirect,
    TooManyRedirects,
    InvalidHeader(&'static str),
    Status(StatusCode),
    UnverifiedSource,
    RangeOutsideSource,
    Cancelled,
    Transport(reqwest::Error),
    ShortBody { expected: u64, received: u64 },
    LongBody { expected: u64 },
    StreamFailed,
}

impl fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => {
                formatter.write_str("expected an HTTP or HTTPS URL without userinfo")
            }
            Self::InvalidRedirect => formatter.write_str("invalid HTTP redirect target"),
            Self::TooManyRedirects => formatter.write_str("HTTP redirect limit exceeded"),
            Self::InvalidHeader(name) => write!(formatter, "invalid HTTP {name} header"),
            Self::Status(status) => write!(formatter, "HTTP request returned {status}"),
            Self::UnverifiedSource => {
                formatter.write_str("range request needs a known size and strong ETag")
            }
            Self::RangeOutsideSource => formatter.write_str("range exceeds the source size"),
            Self::Cancelled => formatter.write_str("HTTP request cancelled"),
            Self::Transport(error) => write!(formatter, "{error}"),
            Self::ShortBody { expected, received } => write!(
                formatter,
                "HTTP body ended after {received} bytes, expected {expected}"
            ),
            Self::LongBody { expected } => write!(formatter, "HTTP body exceeded {expected} bytes"),
            Self::StreamFailed => formatter.write_str("HTTP range stream previously failed"),
        }
    }
}

impl std::error::Error for HttpError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            _ => None,
        }
    }
}

impl From<reqwest::Error> for HttpError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(error.without_url())
    }
}

async fn send(
    request: reqwest::RequestBuilder,
    cancel: &CancellationToken,
) -> Result<Response, HttpError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(HttpError::Cancelled),
        result = request.send() => Ok(result?),
    }
}

fn http_url(url: &Url) -> Result<Url, HttpError> {
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(HttpError::InvalidUrl);
    }
    let mut url = url.clone();
    url.set_fragment(None);
    Ok(url)
}

fn is_redirect(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

fn header_text<'a>(
    headers: &'a HeaderMap,
    name: &'static HeaderName,
) -> Result<Option<&'a str>, HttpError> {
    let values = headers.get_all(name);
    let mut values = values.iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let error = || HttpError::InvalidHeader(name.as_str());
    if values.next().is_some() {
        return Err(error());
    }
    let value = std::str::from_utf8(value.as_bytes()).map_err(|_| error())?;
    Ok(Some(value.trim_matches([' ', '\t'])))
}

fn identity_encoding(headers: &HeaderMap) -> Result<bool, HttpError> {
    Ok(header_text(headers, &header::CONTENT_ENCODING)?
        .is_none_or(|value| value.eq_ignore_ascii_case("identity")))
}

fn require_identity_encoding(headers: &HeaderMap) -> Result<(), HttpError> {
    if !identity_encoding(headers)? {
        return Err(HttpError::InvalidHeader("Content-Encoding"));
    }
    Ok(())
}

fn identity_length(headers: &HeaderMap) -> Result<Option<u64>, HttpError> {
    if identity_encoding(headers)? {
        response_length(headers)
    } else {
        Ok(None)
    }
}

fn response_length(headers: &HeaderMap) -> Result<Option<u64>, HttpError> {
    header_text(headers, &header::CONTENT_LENGTH)?
        .map(|value| parse_size(value).ok_or(HttpError::InvalidHeader("Content-Length")))
        .transpose()
}

fn require_length(headers: &HeaderMap, expected: u64) -> Result<(), HttpError> {
    if response_length(headers)?.is_some_and(|length| length != expected) {
        return Err(HttpError::InvalidHeader("Content-Length"));
    }
    Ok(())
}

fn parse_size(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn response_range(headers: &HeaderMap) -> Result<ContentRange, HttpError> {
    header_text(headers, &header::CONTENT_RANGE)?
        .and_then(|value| ContentRange::parse(value).ok())
        .ok_or(HttpError::InvalidHeader("Content-Range"))
}

fn unsatisfied_total(headers: &HeaderMap) -> Result<Option<u64>, HttpError> {
    let Some((unit, value)) =
        header_text(headers, &header::CONTENT_RANGE)?.and_then(|value| value.split_once(' '))
    else {
        return Ok(None);
    };
    if unit.eq_ignore_ascii_case("bytes") {
        Ok(value.strip_prefix("*/").and_then(parse_size))
    } else {
        Ok(None)
    }
}

fn response_validator(headers: &HeaderMap) -> Result<Option<Validator>, HttpError> {
    if let Some(etag) = response_etag(headers)? {
        return Ok(Some(Validator::ETag(etag)));
    }
    Ok(header_text(headers, &header::LAST_MODIFIED)?
        .and_then(|value| httpdate::parse_http_date(value).ok())
        .map(Validator::LastModified))
}

fn response_etag(headers: &HeaderMap) -> Result<Option<EntityTag>, HttpError> {
    Ok(header_text(headers, &header::ETAG)?.and_then(EntityTag::parse))
}

fn matching_etag(headers: &HeaderMap, expected: &EntityTag) -> Result<bool, HttpError> {
    Ok(response_etag(headers)?.as_ref() == Some(expected))
}
