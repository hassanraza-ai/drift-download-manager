use drift_core::{ByteRange, RangeSupport};
use drift_http::{HttpError, HttpSource, RangeResponse};
use drift_testkit::{Fault, Fixture, FixtureConfig, ScriptedFault};
use std::num::NonZeroUsize;
use tokio_util::sync::CancellationToken;
use url::Url;

fn fixture(faults: impl IntoIterator<Item = (usize, Fault)>) -> Fixture {
    let faults = faults
        .into_iter()
        .map(|(request_number, action)| ScriptedFault {
            request_number: NonZeroUsize::new(request_number).unwrap(),
            action,
        });
    Fixture::spawn_scripted(FixtureConfig::new(16), faults).unwrap()
}

fn url(fixture: &Fixture) -> Url {
    Url::parse(&fixture.url()).unwrap()
}

#[tokio::test]
async fn reports_a_full_body_and_revalidates_its_identity() {
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let range = ByteRange::new(1, 2).unwrap();
    for omit_etag in [false, true] {
        let fixture = fixture([(2, Fault::IgnoreRange { omit_etag })]);
        let source = client.probe(&url(&fixture), &cancel).await.unwrap();
        let result = client.fetch_range(&source, range, &cancel).await.unwrap();
        match (omit_etag, result) {
            (false, RangeResponse::RangeUnsupported) | (true, RangeResponse::Changed) => {}
            (_, other) => panic!("unexpected fallback result {other:?}"),
        }
    }
}

#[tokio::test]
async fn rejects_mismatched_ranges_and_encoded_ranges_before_exposing_a_body() {
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let range = ByteRange::new(1, 2).unwrap();
    for (fault, header) in [
        (Fault::ContentRange("bytes 2-2/16"), "Content-Range"),
        (Fault::EncodeRangeGzip, "Content-Encoding"),
    ] {
        let fixture = fixture([(2, fault)]);
        let source = client.probe(&url(&fixture), &cancel).await.unwrap();
        let error = client
            .fetch_range(&source, range, &cancel)
            .await
            .unwrap_err();
        assert!(matches!(error, HttpError::InvalidHeader(name) if name == header));
    }
}

#[tokio::test]
async fn preserves_unknown_length_and_separate_range_support() {
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let range = ByteRange::new(1, 2).unwrap();
    for (fault, support) in [
        (Fault::ChunkedFull, RangeSupport::No),
        (Fault::ContentRange("bytes 0-0/*"), RangeSupport::Yes),
    ] {
        let fixture = fixture([(1, fault)]);
        let source = client.probe(&url(&fixture), &cancel).await.unwrap();
        assert_eq!(source.identity.total, None);
        assert_eq!(source.ranges, support);
        assert!(matches!(
            client.fetch_range(&source, range, &cancel).await,
            Err(HttpError::UnverifiedSource)
        ));
        assert_eq!(fixture.requests().len(), 1);
    }
}

#[tokio::test]
async fn follows_probe_redirects_without_forwarding_in_flight_ranges() {
    let other = Fixture::spawn(FixtureConfig::new(16)).unwrap();
    let target = fixture([(
        2,
        Fault::Redirect {
            location: other.url(),
        },
    )]);
    let origin = fixture([(
        1,
        Fault::Redirect {
            location: target.url(),
        },
    )]);
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let source = client.probe(&url(&origin), &cancel).await.unwrap();
    assert_eq!(source.final_url, url(&target));
    assert_eq!(target.requests()[0].if_range, None);

    let range = ByteRange::new(1, 2).unwrap();
    assert!(matches!(
        client.fetch_range(&source, range, &cancel).await.unwrap(),
        RangeResponse::Changed
    ));
    assert!(target.requests()[1].if_range.is_some());
    assert!(other.requests().is_empty());
}

#[tokio::test]
async fn stops_at_the_probe_redirect_limit() {
    let fixture = fixture((1..=11).map(|number| {
        (
            number,
            Fault::Redirect {
                location: "/file.bin".to_owned(),
            },
        )
    }));
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    assert!(matches!(
        client.probe(&url(&fixture), &cancel).await,
        Err(HttpError::TooManyRedirects)
    ));
    assert_eq!(fixture.requests().len(), 11);
}
