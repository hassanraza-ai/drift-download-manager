use std::sync::Arc;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrayAction {
    Show,
    Pause,
    Limit(u64),
    Quit,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayLabels {
    pub show: &'static str,
    pub pause: &'static str,
    pub cap: &'static str,
    pub configured: &'static str,
    pub quit: &'static str,
}

type SendAction = Arc<dyn Fn(TrayAction) + Send + Sync>;
impl TrayLabels {
    fn limits(self) -> [(&'static str, u64); 4] {
        [
            (self.configured, 0),
            ("256 KiB/s", 256),
            ("1 MiB/s", 1024),
            ("10 MiB/s", 10240),
        ]
    }
}

fn icon() -> Vec<u8> {
    let mut pixels = Vec::with_capacity(32 * 32 * 4);
    for y in 0_i32..32 {
        for x in 0_i32..32 {
            let dx = (x - 16).abs();
            let edge = (dx - 10).max(0).pow(2) + ((y - 16).abs() - 10).max(0).pow(2);
            let arrow = (dx <= 1 && (6..=19).contains(&y))
                || (dx <= 6 && (18..=21).contains(&(dx + y)))
                || (dx <= 8 && (23..=25).contains(&y));
            pixels.extend(if edge > 25 {
                [0; 4]
            } else if arrow {
                [9, 38, 42, 255]
            } else {
                [100, 228, 197, 255]
            });
        }
    }
    pixels
}
#[cfg(target_os = "linux")]
#[path = "tray/linux.rs"]
mod native;
#[cfg(any(target_os = "windows", target_os = "macos"))]
#[path = "tray/native.rs"]
mod native;
pub use native::Tray;
