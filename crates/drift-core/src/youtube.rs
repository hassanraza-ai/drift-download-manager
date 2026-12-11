use crate::Error;
use url::Url;

pub fn youtube_host(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && matches!(
            url.host_str(),
            Some(
                "youtube.com"
                    | "www.youtube.com"
                    | "m.youtube.com"
                    | "youtu.be"
                    | "music.youtube.com"
            )
        )
}

pub fn youtube_url(url: &Url) -> Option<Url> {
    if !youtube_host(url) || url.port().is_some() {
        return None;
    }
    let id = match (url.host_str()?, url.path()) {
        ("youtu.be", path) => path.strip_prefix('/')?.to_owned(),
        (_, "/watch") => url
            .query_pairs()
            .find(|(key, _)| key == "v")?
            .1
            .into_owned(),
        (_, path) => path
            .strip_prefix("/shorts/")
            .or_else(|| path.strip_prefix("/live/"))?
            .to_owned(),
    };
    if id.len() != 11
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return None;
    }
    Url::parse(&format!("https://www.youtube.com/watch?v={id}")).ok()
}

pub fn normalize(url: Url) -> Result<Url, Error> {
    if youtube_host(&url) {
        return youtube_url(&url)
            .ok_or_else(|| Error::Message("Paste a link to a single YouTube video.".into()));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_one_video_and_drops_playlist_parameters() {
        for link in [
            "https://youtu.be/aqz-KE-bpKQ?t=9",
            "https://m.youtube.com/shorts/aqz-KE-bpKQ",
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ&list=optional",
            "https://youtube.com/live/aqz-KE-bpKQ",
        ] {
            let url = youtube_url(&Url::parse(link).unwrap()).unwrap();
            assert_eq!(url.as_str(), "https://www.youtube.com/watch?v=aqz-KE-bpKQ");
        }
        for link in [
            "https://youtube.com.example.org/watch?v=aqz-KE-bpKQ",
            "https://www.youtube.com/watch?list=only",
            "https://www.youtube.com/watch?v=-argument",
            "https://www.youtube.com:9999/watch?v=aqz-KE-bpKQ",
        ] {
            assert!(youtube_url(&Url::parse(link).unwrap()).is_none());
        }
    }
}
