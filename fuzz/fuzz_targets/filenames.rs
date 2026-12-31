#![no_main]

use drift_core::{filename, safe_name, validate_url};
use http::{HeaderMap, HeaderValue};
use libfuzzer_sys::fuzz_target;
use std::path::Path;

fn check(name: &str) {
    assert!(!name.is_empty() && name.len() <= 180);
    assert_eq!(Path::new(name).file_name().unwrap(), name);
    assert!(!name.contains(['/', '\\', ':']));
    assert!(!name.ends_with(['.', ' ']));
    assert_eq!(safe_name(name), name);
}

fuzz_target!(|bytes: &[u8]| {
    if bytes.len() > 4096 {
        return;
    }
    let label = String::from_utf8_lossy(bytes);
    check(&safe_name(&label));
    let mut url = validate_url("https://files.example.test/").unwrap();
    url.path_segments_mut().unwrap().push(&label);
    let parsed = validate_url(url.as_str()).unwrap();
    assert_eq!(parsed, url);
    check(&filename(&url, None));
    let mut headers = HeaderMap::new();
    for disposition in [
        format!("attachment; filename=\"{label}\""),
        format!(
            "attachment; filename*=UTF-8''{}",
            url.path().trim_start_matches('/')
        ),
    ] {
        if let Ok(value) = HeaderValue::from_bytes(disposition.as_bytes()) {
            headers.insert("content-disposition", value);
            check(&filename(&url, Some(&headers)));
        }
    }
});
