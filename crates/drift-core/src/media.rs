use crate::{Error, Result};
use std::num::NonZeroU16;
use url::Url;

pub const VIDEO_HEIGHTS: [u16; 6] = [360, 480, 720, 1080, 1440, 2160];

pub fn video_height(value: u16) -> Result<NonZeroU16> {
    NonZeroU16::new(value)
        .filter(|height| (144..=4320).contains(&height.get()))
        .ok_or_else(|| Error::Message("Choose a video height from 144 to 4320 pixels.".into()))
}

pub fn is_manifest(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.path().rsplit_once('.').is_some_and(|(_, suffix)| {
            suffix.eq_ignore_ascii_case("m3u8") || suffix.eq_ignore_ascii_case("mpd")
        })
}
