//! Deterministic, local property checks. Never open generated URLs.
use drift_browser_host::Request;
use drift_engine::transfer::{filename, validate_url};
use drift_ipc::{read_frame, write_frame};
use http::{HeaderMap, HeaderValue};
use std::path::Path;

#[test]
fn input_smoke_filename_headers_urls_and_frames() {
    let mut seed = 20261229u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    let tokens = [
        "abc",
        " ",
        "/",
        ".",
        "?",
        "%2F",
        "%00",
        "\\",
        "%5C",
        "é",
        "東京",
        ".zip",
        "NUL",
        "%E2%82%AC",
        "-",
        "x",
    ];
    for _ in 0..1024 {
        let label: String = (0..1 + next() % 100)
            .map(|_| tokens[next() % tokens.len()])
            .collect();
        let raw = format!("https://files.example.test/{}", label.replace(' ', "%20"));
        let url = validate_url(&raw)
            .unwrap_or_else(|_| validate_url("https://files.example.test/file").unwrap());
        assert_eq!(validate_url(url.as_str()).unwrap(), url);
        let mut headers = HeaderMap::new();
        let value = format!("attachment; filename=\"{label}\"");
        headers.insert(
            "content-disposition",
            HeaderValue::from_bytes(value.as_bytes()).unwrap(),
        );
        for name in [filename(&url, None), filename(&url, Some(&headers))] {
            assert!(name.len() <= 180 && !name.contains(['/', '\\']));
            assert_eq!(Path::new(&name).file_name().unwrap(), name.as_str());
        }

        let request = Request::Check {
            url: raw.clone(),
            size: Some(next() as u64),
        };
        let mut wire = vec![];
        write_frame(&mut wire, &request).unwrap();
        let cut = next() % wire.len();
        assert!(read_frame::<Request>(&wire[..cut]).is_err());
        let Request::Check { url, .. } = read_frame(&wire[..]).unwrap() else {
            panic!()
        };
        assert_eq!(url, raw);
    }
}
