#![no_main]

use drift_core::{validate_url, youtube};
use drift_ipc::{BrowserRequest, read_browser_frame, write_browser_frame};
use libfuzzer_sys::fuzz_target;
use std::io::Read;

fuzz_target!(|data: &[u8]| {
    if let Ok(value) = std::str::from_utf8(data)
        && let Ok(url) = validate_url(value)
    {
        assert!(matches!(url.scheme(), "http" | "https"));
        assert!(url.has_host() && url.username().is_empty() && url.password().is_none());
        if let Ok(canonical) = youtube::normalize(url) {
            assert!(validate_url(canonical.as_str()).is_ok());
        }
    }

    let _ = read_browser_frame::<BrowserRequest>(data);
    let encoded_length = (data.len() as u32).to_ne_bytes();
    if let Ok(request) = read_browser_frame::<BrowserRequest>(encoded_length.as_slice().chain(data))
    {
        let mut encoded = Vec::new();
        if write_browser_frame(&mut encoded, &request).is_ok() {
            assert!(read_browser_frame::<BrowserRequest>(encoded.as_slice()).is_ok());
        }
    }
});
