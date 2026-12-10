use drift_core::{ByteRange, EntityTag, RangeSupport, Validator};
use drift_http::{HttpError, HttpSource, RangeResponse, RangeStream};
use drift_testkit::{Disconnect, Fixture, FixtureConfig, payload};
use std::num::NonZeroUsize;
use tokio_util::sync::CancellationToken;
use url::Url;

fn fixture_url(fixture: &Fixture) -> Url {
    Url::parse(&fixture.url()).unwrap()
}

fn stream(response: RangeResponse) -> RangeStream {
    let RangeResponse::Stream(stream) = response else {
        panic!("expected range stream, got {response:?}");
    };
    stream
}

#[tokio::test]
async fn probes_and_delivers_only_the_requested_bytes() {
    let fixture = Fixture::spawn(FixtureConfig::new(128 * 1024)).unwrap();
    let url = fixture_url(&fixture);
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let source = client.probe(&url, &cancel).await.unwrap();
    assert_eq!(source.final_url, url);
    assert_eq!(source.identity.total, Some(128 * 1024));
    assert_eq!(source.ranges, RangeSupport::Yes);
    let Some(Validator::ETag(etag)) = source.identity.validator.as_ref() else {
        panic!("missing probe ETag");
    };
    assert!(etag.is_strong());

    let range = ByteRange::new(17, 100_017).unwrap();
    let mut result = stream(client.fetch_range(&source, range, &cancel).await.unwrap());
    let mut received = Vec::new();
    while let Some(chunk) = result.next_chunk().await.unwrap() {
        received.extend_from_slice(&chunk);
    }
    assert_eq!(received, payload(17, 100_000));
    assert!(result.next_chunk().await.unwrap().is_none());

    let requests = fixture.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].range.as_deref(), Some("bytes=0-0"));
    assert_eq!(requests[0].if_range, None);
    assert_eq!(requests[1].range.as_deref(), Some("bytes=17-100016"));
    assert_eq!(requests[1].if_range.as_deref(), Some(etag.as_str()));
}

#[tokio::test]
async fn recognizes_a_known_empty_representation() {
    let fixture = Fixture::spawn(FixtureConfig::new(0)).unwrap();
    let source = HttpSource::new()
        .unwrap()
        .probe(&fixture_url(&fixture), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(source.identity.total, Some(0));
    assert_eq!(source.ranges, RangeSupport::No);
}

#[tokio::test]
async fn a_mismatched_validator_never_yields_the_full_response_as_a_range() {
    let fixture = Fixture::spawn(FixtureConfig::new(256)).unwrap();
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let mut source = client.probe(&fixture_url(&fixture), &cancel).await.unwrap();
    source.identity.validator = Some(Validator::ETag(EntityTag::parse("\"stale\"").unwrap()));
    let range = ByteRange::new(20, 24).unwrap();

    assert!(matches!(
        client.fetch_range(&source, range, &cancel).await.unwrap(),
        RangeResponse::Changed
    ));
    assert_eq!(fixture.requests()[1].if_range.as_deref(), Some("\"stale\""));
}

#[tokio::test]
async fn rejects_weak_validators_and_out_of_bounds_ranges_before_sending() {
    let fixture = Fixture::spawn(FixtureConfig::new(256)).unwrap();
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let mut source = client.probe(&fixture_url(&fixture), &cancel).await.unwrap();
    let outside = ByteRange::new(255, 257).unwrap();
    assert!(matches!(
        client.fetch_range(&source, outside, &cancel).await,
        Err(HttpError::RangeOutsideSource)
    ));

    source.identity.validator = Some(Validator::ETag(EntityTag::parse("W/\"weak\"").unwrap()));
    let valid = ByteRange::new(20, 24).unwrap();
    assert!(matches!(
        client.fetch_range(&source, valid, &cancel).await,
        Err(HttpError::UnverifiedSource)
    ));
    assert_eq!(fixture.requests().len(), 1);
}

#[tokio::test]
async fn reports_a_disconnected_partial_body_as_failed() {
    let mut config = FixtureConfig::new(128 * 1024);
    config.disconnect = Some(Disconnect {
        request_number: NonZeroUsize::new(2).unwrap(),
        after_bytes: 8192,
    });
    let fixture = Fixture::spawn(config).unwrap();
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let source = client.probe(&fixture_url(&fixture), &cancel).await.unwrap();
    let range = ByteRange::new(1, 12_000).unwrap();
    let mut result = stream(client.fetch_range(&source, range, &cancel).await.unwrap());
    loop {
        match result.next_chunk().await {
            Ok(Some(_)) => continue,
            Err(HttpError::Transport(_) | HttpError::ShortBody { .. }) => break,
            value => panic!("expected a failed stream, got {value:?}"),
        }
    }
    assert!(matches!(
        result.next_chunk().await,
        Err(HttpError::StreamFailed)
    ));
}

#[tokio::test]
async fn cancellation_applies_before_the_request_and_during_streaming() {
    let fixture = Fixture::spawn(FixtureConfig::new(16)).unwrap();
    let url = fixture_url(&fixture);
    let client = HttpSource::new().unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        client.probe(&url, &cancelled).await,
        Err(HttpError::Cancelled)
    ));
    assert!(fixture.requests().is_empty());

    let cancel = CancellationToken::new();
    let source = client.probe(&url, &cancel).await.unwrap();
    let range = ByteRange::new(1, 2).unwrap();
    let mut result = stream(client.fetch_range(&source, range, &cancel).await.unwrap());
    cancel.cancel();
    assert!(matches!(
        result.next_chunk().await,
        Err(HttpError::Cancelled)
    ));
    assert!(matches!(
        result.next_chunk().await,
        Err(HttpError::StreamFailed)
    ));
}

#[tokio::test]
async fn rejects_unsupported_urls_without_returning_the_secret() {
    let client = HttpSource::new().unwrap();
    for url in [
        "ftp://example.com/file",
        "https://account:secret@example.com/download?token=secret",
    ] {
        let error = client
            .probe(&Url::parse(url).unwrap(), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(error, HttpError::InvalidUrl));
        assert!(!error.to_string().contains("secret"));
    }
}
