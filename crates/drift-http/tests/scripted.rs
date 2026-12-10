use drift_core::{ByteRange, RangeSupport};
use drift_http::{HttpError, HttpSource, RangeResponse};
use drift_testkit::{Fault, Fixture, FixtureConfig, ScriptedFault};
use std::{num::NonZeroUsize, time::Duration};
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

#[tokio::test]
async fn a_chunked_range_must_have_exactly_the_validated_byte_count() {
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let range = ByteRange::new(1, 6).unwrap();
    for body_length in [4, 6] {
        let fixture = fixture([(2, Fault::ChunkedRange { body_length })]);
        let source = client.probe(&url(&fixture), &cancel).await.unwrap();
        let response = client.fetch_range(&source, range, &cancel).await.unwrap();
        let RangeResponse::Stream(mut stream) = response else {
            panic!("expected a stream, got {response:?}");
        };
        let mut received = 0;
        let error = loop {
            match stream.next_chunk().await {
                Ok(Some(chunk)) => received += chunk.len() as u64,
                Ok(None) => panic!("stream unexpectedly reported a complete range"),
                Err(error) => break error,
            }
        };
        assert!(received <= range.byte_count());
        if body_length == 4 {
            assert_eq!(received, 4);
            assert!(matches!(
                error,
                HttpError::ShortBody {
                    expected: 5,
                    received: 4
                }
            ));
        } else {
            assert!(matches!(error, HttpError::LongBody { expected: 5 }));
        }
        assert!(matches!(
            stream.next_chunk().await,
            Err(HttpError::StreamFailed)
        ));
    }
}

#[tokio::test]
async fn cancellation_interrupts_a_pending_range_body_read() {
    let fixture = fixture([(2, Fault::DelayBody(Duration::from_secs(10)))]);
    let client = HttpSource::new().unwrap();
    let cancel = CancellationToken::new();
    let source = client.probe(&url(&fixture), &cancel).await.unwrap();
    let range = ByteRange::new(1, 6).unwrap();
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        client.fetch_range(&source, range, &cancel),
    )
    .await
    .expect("range headers should arrive without waiting for the body")
    .unwrap();
    let RangeResponse::Stream(mut stream) = response else {
        panic!("expected a stream, got {response:?}");
    };
    let cancel_after_poll = async {
        tokio::task::yield_now().await;
        cancel.cancel();
    };
    let (result, ()) = tokio::join!(stream.next_chunk(), cancel_after_poll);
    assert!(matches!(result, Err(HttpError::Cancelled)));
    assert!(matches!(
        stream.next_chunk().await,
        Err(HttpError::StreamFailed)
    ));
}
