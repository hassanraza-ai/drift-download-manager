#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut values = [0; 11];
    let len = data.len().min(values.len());
    values[..len].copy_from_slice(&data[..len]);
    let start = u64::from(u32::from_le_bytes(values[..4].try_into().unwrap()));
    let size = 1 + u64::from(u32::from_le_bytes(values[4..8].try_into().unwrap()));
    let duration = 1 + usize::from(u16::from_le_bytes(values[8..10].try_into().unwrap()));
    let repeat = usize::from(values[10] % 64);
    drift_media::stream::check_generated_manifests(start, size, duration, repeat);
});
