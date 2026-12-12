//! Shared wire types for the browser host and desktop app.

pub mod commands;
pub mod desktop;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

// Preserve the framing and request shapes used by the existing extensions.
const MAX_MESSAGE: usize = 16 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BrowserRequest {
    Ping,
    Status,
    Open,
    Check { url: String, size: Option<u64> },
    Reserve { url: String },
    Batch { urls: Vec<String> },
    Finish { id: String, start: bool },
    Video { url: String },
}

#[derive(Debug, Deserialize, Serialize)]
pub struct BrowserDownload {
    pub name: String,
    pub status: String,
    pub received: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct BrowserReply {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub downloads: Vec<BrowserDownload>,
}

pub fn read_browser_frame<T: DeserializeOwned>(io: impl Read) -> io::Result<T> {
    read_frame(io, MAX_MESSAGE, u32::from_ne_bytes)
}

fn read_frame<T: DeserializeOwned>(
    mut io: impl Read,
    max_size: usize,
    decode: fn([u8; 4]) -> u32,
) -> io::Result<T> {
    let mut length = [0; 4];
    io.read_exact(&mut length)?;
    let length = decode(length) as usize;
    if length > max_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Message exceeds the size limit",
        ));
    }
    let mut payload = zeroize::Zeroizing::new(vec![0; length]);
    io.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(io::Error::other)
}

pub fn write_browser_frame(io: impl Write, value: &impl Serialize) -> io::Result<()> {
    write_frame(io, value, MAX_MESSAGE, u32::to_ne_bytes)
}

fn write_frame(
    mut io: impl Write,
    value: &impl Serialize,
    max_size: usize,
    encode: fn(u32) -> [u8; 4],
) -> io::Result<()> {
    let payload = zeroize::Zeroizing::new(serde_json::to_vec(value).map_err(io::Error::other)?);
    if payload.len() > max_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Message exceeds the size limit",
        ));
    }
    io.write_all(&encode(payload.len() as u32))?;
    io.write_all(&payload)?;
    io.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn native_messages_are_length_prefixed_and_bounded() {
        let mut buffer = Vec::new();
        write_browser_frame(
            &mut buffer,
            &BrowserReply {
                ok: true,
                ..BrowserReply::default()
            },
        )
        .unwrap();
        let message: BrowserReply = read_browser_frame(Cursor::new(&buffer)).unwrap();
        assert!(message.ok);
        assert_eq!(
            read_browser_frame::<BrowserReply>(&buffer[..5])
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            read_browser_frame::<BrowserReply>(&(MAX_MESSAGE as u32 + 1).to_ne_bytes()[..])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
        );
    }

    #[test]
    fn native_ping_accepts_a_legacy_reply_without_capabilities() {
        let reply: BrowserReply = serde_json::from_str(r#"{"ok":true,"version":"0.4.0"}"#).unwrap();
        assert!(reply.ok);
        assert!(reply.capabilities.is_empty());
    }
}
