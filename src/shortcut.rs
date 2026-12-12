use drift_core::deep_link::OpenRequest;
use std::{
    fs::OpenOptions,
    io::{self, Read},
    path::Path,
};

const MAX_SHORTCUT_BYTES: u64 = 32 * 1024;

pub(crate) fn open(path: &Path) -> io::Result<OpenRequest> {
    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("url"))
    {
        return Err(invalid());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    if !path.metadata()?.is_file() {
        return Err(invalid());
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MAX_SHORTCUT_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SHORTCUT_BYTES {
        return Err(invalid());
    }
    let address = read_address(&bytes)?;
    OpenRequest::Download(address)
        .validate()
        .map_err(io::Error::other)
}

fn read_address(bytes: &[u8]) -> io::Result<String> {
    let text = match bytes {
        [0xff, 0xfe, rest @ ..] | [0xfe, 0xff, rest @ ..] if rest.len().is_multiple_of(2) => {
            let words = rest.chunks_exact(2).map(|pair| {
                let pair = [pair[0], pair[1]];
                if bytes[0] == 0xff {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            });
            char::decode_utf16(words)
                .collect::<Result<String, _>>()
                .map_err(|_| invalid())?
        }
        _ => std::str::from_utf8(bytes)
            .map_err(|_| invalid())?
            .trim_start_matches('\u{feff}')
            .to_owned(),
    };
    let mut shortcut = false;
    let mut address = None;
    for line in text.lines().map(str::trim) {
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            shortcut = section.eq_ignore_ascii_case("InternetShortcut");
        } else if shortcut
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("URL")
        {
            if address.replace(value.trim()).is_some() {
                return Err(invalid());
            }
        }
    }
    address
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .ok_or_else(invalid)
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Choose an Internet shortcut file with one URL.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internet_shortcuts_accept_utf16_and_read_only_the_shortcut_section() {
        let value = "[Fixture]\r\nURL=file:///private\r\n[InternetShortcut]\r\nURL=https://example.test/file?token=fixture";
        let wide: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(value.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(
            read_address(&wide).unwrap(),
            "https://example.test/file?token=fixture"
        );
        assert!(
            read_address(b"[InternetShortcut]\nURL=https://one.test\nURL=https://two.test")
                .is_err()
        );
        assert!(read_address(b"[Fixture]\nURL=https://example.test").is_err());
    }
}
