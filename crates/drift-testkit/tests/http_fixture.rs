use drift_testkit::{Disconnect, Fixture, FixtureConfig, payload};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    num::NonZeroUsize,
    time::Duration,
};

struct Response {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then(|| value.trim()))
    }
}

fn request(fixture: &Fixture, request: &str) -> Response {
    let mut stream = TcpStream::connect(fixture.address()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .write_all(format!("{request}Host: localhost\r\nConnection: close\r\n\r\n").as_bytes())
        .unwrap();
    let mut bytes = Vec::new();
    if let Err(error) = stream.read_to_end(&mut bytes) {
        assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
    }
    let end = bytes
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap();
    let body = bytes.split_off(end + 4);
    let headers = String::from_utf8(bytes).unwrap();
    let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
    Response {
        status,
        headers,
        body,
    }
}

#[test]
fn head_and_full_get_describe_identical_representations() {
    let fixture = Fixture::spawn(FixtureConfig::new(201)).unwrap();
    assert_eq!(
        fixture.url(),
        format!("http://{}/file.bin", fixture.address())
    );
    let head = request(&fixture, "HEAD /file.bin HTTP/1.1\r\nRange: bytes=3-9\r\n");
    let get = request(&fixture, "GET /file.bin HTTP/1.1\r\n");

    assert_eq!(head.status, 200);
    assert_eq!(get.status, 200);
    for response in [&head, &get] {
        assert_eq!(response.header("Content-Length"), Some("201"));
        assert_eq!(response.header("ETag"), Some("\"drift-testkit-v1\""));
        assert_eq!(response.header("Accept-Ranges"), Some("bytes"));
        assert_eq!(response.header("Content-Range"), None);
    }
    assert!(head.body.is_empty());
    assert_eq!(get.body, payload(0, 201));
    let logged = fixture.requests();
    assert_eq!(logged[0].number, 1);
    assert_eq!(logged[0].method, "HEAD");
    assert_eq!(logged[0].path, "/file.bin");
    assert_eq!(logged[0].range.as_deref(), Some("bytes=3-9"));
    assert_eq!(logged[1].number, 2);
}

#[test]
fn valid_ranges_support_explicit_open_and_suffix_bounds() {
    let fixture = Fixture::spawn(FixtureConfig::new(101)).unwrap();
    for (range, start, length, content_range) in [
        ("bytes=3-9", 3, 7, "bytes 3-9/101"),
        ("bytes=98-", 98, 3, "bytes 98-100/101"),
        ("bytes=98-500", 98, 3, "bytes 98-100/101"),
        ("bytes=-9", 92, 9, "bytes 92-100/101"),
        ("bytes=-200", 0, 101, "bytes 0-100/101"),
    ] {
        let response = request(
            &fixture,
            &format!("GET /file.bin HTTP/1.1\r\nRange: {range}\r\n"),
        );
        assert_eq!(response.status, 206);
        assert_eq!(response.header("Content-Range"), Some(content_range));
        assert_eq!(response.body, payload(start, length));
    }
}

#[test]
fn malformed_and_multiple_ranges_fall_back_to_full_object() {
    let fixture = Fixture::spawn(FixtureConfig::new(7)).unwrap();
    for headers in [
        "Range: bytes=3-1\r\n",
        "Range: bytes=+3-4\r\n",
        "Range: bytes=-\r\n",
        "Range: bytes=1-2,3-4\r\n",
        "Range: bytes=1-2\r\nRange: bytes=3-4\r\n",
        "Range: items=1-2\r\n",
    ] {
        let response = request(&fixture, &format!("GET /file.bin HTTP/1.1\r\n{headers}"));
        assert_eq!(response.status, 200, "{headers:?}");
        assert_eq!(response.header("Content-Range"), None);
        assert_eq!(response.body, payload(0, 7));
    }
}

#[test]
fn valid_out_of_bounds_ranges_report_current_size() {
    for (size, range, content_range) in [
        (0, "bytes=0-0", "bytes */0"),
        (3, "bytes=3-10", "bytes */3"),
        (3, "bytes=-0", "bytes */3"),
    ] {
        let fixture = Fixture::spawn(FixtureConfig::new(size)).unwrap();
        let response = request(
            &fixture,
            &format!("GET /file.bin HTTP/1.1\r\nRange: {range}\r\n"),
        );
        assert_eq!(response.status, 416);
        assert_eq!(response.header("Content-Range"), Some(content_range));
        assert!(response.body.is_empty());
    }
}

#[test]
fn if_range_requires_an_exact_strong_validator() {
    let fixture = Fixture::spawn(FixtureConfig {
        etag: "\"current\"".to_string(),
        ..FixtureConfig::new(201)
    })
    .unwrap();
    for validator in [
        "\"stale\"",
        "W/\"current\"",
        "Thu, 01 Jan 1970 00:00:00 GMT",
    ] {
        let response = request(
            &fixture,
            &format!("GET /file.bin HTTP/1.1\r\nRange: bytes=3-9\r\nIf-Range: {validator}\r\n"),
        );
        assert_eq!(response.status, 200);
        assert_eq!(response.body, payload(0, 201));
    }
    let response = request(
        &fixture,
        "GET /file.bin HTTP/1.1\r\nRange: bytes=3-9\r\nIf-Range: \"current\"\r\n",
    );
    assert_eq!(response.status, 206);
    assert_eq!(response.body, payload(3, 7));
    assert_eq!(
        fixture.requests()[3].if_range.as_deref(),
        Some("\"current\"")
    );
    assert!(
        Fixture::spawn(FixtureConfig {
            etag: "invalid tag".to_string(),
            ..FixtureConfig::new(201)
        })
        .is_err()
    );
}

#[test]
fn selected_request_disconnects_at_a_body_offset() {
    let fixture = Fixture::spawn(FixtureConfig {
        disconnect: Some(Disconnect {
            request_number: NonZeroUsize::new(2).unwrap(),
            after_bytes: 70_023,
        }),
        ..FixtureConfig::new(300_000)
    })
    .unwrap();
    let head = request(&fixture, "HEAD /file.bin HTTP/1.1\r\n");
    assert!(head.body.is_empty());
    let range_request = "GET /file.bin HTTP/1.1\r\nRange: bytes=11-200010\r\n";
    let failed = request(&fixture, range_request);
    assert_eq!(failed.status, 206);
    assert_eq!(failed.header("Content-Length"), Some("200000"));
    assert_eq!(failed.body, payload(11, 70_023));
    let retried = request(&fixture, range_request);
    assert_eq!(retried.body, payload(11, 200_000));
}

#[test]
fn supports_large_offsets_without_allocating_the_object() {
    const START: u64 = 4 * 1024 * 1024 * 1024 + 5;
    let fixture = Fixture::spawn(FixtureConfig::new(START + 20)).unwrap();
    let response = request(
        &fixture,
        &format!("GET /file.bin HTTP/1.1\r\nRange: bytes={START}-\r\n"),
    );
    assert_eq!(response.status, 206);
    assert_eq!(response.body, payload(START, 20));
    assert_ne!(response.body, payload(START - 1024 * 1024, 20));
    assert_eq!(&response.body[3..14], payload(START + 3, 11));
}

#[test]
fn dropping_the_fixture_closes_open_connections() {
    let fixture = Fixture::spawn(FixtureConfig::new(1)).unwrap();
    let address = fixture.address();
    let mut connection = TcpStream::connect(address).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    connection
        .write_all(b"HEAD /file.bin HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut reader = BufReader::new(connection);
    let mut line = String::new();
    loop {
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        line.clear();
    }
    drop(fixture);
    let mut buffer = [0; 1];
    match reader.read(&mut buffer) {
        Ok(length) => assert_eq!(length, 0),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset),
    }
    assert!(TcpStream::connect(address).is_err());
}
