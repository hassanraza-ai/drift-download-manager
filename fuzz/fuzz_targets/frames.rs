#![no_main]

use drift_browser_host::Request;
use drift_ipc::{read_frame, write_frame};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 4096 {
        return;
    }
    let name = String::from_utf8_lossy(data);
    let url = format!("https://files.example.test/{name}");
    let size = Some(data.len() as u64);
    let mut wire = Vec::new();
    write_frame(
        &mut wire,
        &Request::Check {
            url: url.clone(),
            size,
        },
    )
    .unwrap();
    assert_eq!(
        u32::from_ne_bytes(wire[..4].try_into().unwrap()) as usize,
        wire.len() - 4
    );
    let cut = data
        .iter()
        .fold(0usize, |acc, byte| acc + usize::from(*byte))
        % wire.len();
    assert!(read_frame::<Request>(&wire[..cut]).is_err());
    let Request::Check {
        url: decoded,
        size: bytes,
    } = read_frame(&wire[..]).unwrap()
    else {
        panic!()
    };
    assert_eq!(decoded, url);
    assert_eq!(size, bytes);
});
