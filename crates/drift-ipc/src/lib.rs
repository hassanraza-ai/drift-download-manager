//! Length-prefixed JSON framing for Drift messaging.

use serde::{Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};

/// Drift 0.4 browser native messaging and its desktop bridge.
pub const LEGACY_BROWSER: JsonFraming = JsonFraming {
    byte_order: ByteOrder::Native,
    max_payload_bytes: 16 * 1024,
};

/// Drift app-local IPC v2. Browser native messaging uses its platform byte order.
pub const LOCAL_V2: JsonFraming = JsonFraming {
    byte_order: ByteOrder::Little,
    max_payload_bytes: 1024 * 1024,
};

#[derive(Clone, Copy)]
enum ByteOrder {
    Native,
    Little,
}

/// A four-byte payload length followed by UTF-8 JSON.
#[derive(Clone, Copy)]
pub struct JsonFraming {
    byte_order: ByteOrder,
    max_payload_bytes: usize,
}

impl JsonFraming {
    pub const fn max_payload_bytes(self) -> usize {
        self.max_payload_bytes
    }

    /// Read exactly one frame. Validate its length before allocating the payload.
    pub fn read<T: DeserializeOwned>(self, mut reader: impl Read) -> io::Result<T> {
        let mut header = [0; 4];
        reader.read_exact(&mut header)?;
        let length = match self.byte_order {
            ByteOrder::Native => u32::from_ne_bytes(header),
            ByteOrder::Little => u32::from_le_bytes(header),
        } as usize;
        if !(1..=self.max_payload_bytes).contains(&length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSON frame length is outside the allowed range",
            ));
        }
        let mut payload = vec![0; length];
        reader.read_exact(&mut payload)?;
        serde_json::from_slice(&payload)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// Write and flush one frame. Invalid payloads are rejected before output.
    pub fn write(self, mut writer: impl Write, value: &impl Serialize) -> io::Result<()> {
        let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
        if payload.len() > self.max_payload_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSON frame payload exceeds the size limit",
            ));
        }
        let length = payload.len() as u32;
        let header = match self.byte_order {
            ByteOrder::Native => length.to_ne_bytes(),
            ByteOrder::Little => length.to_le_bytes(),
        };
        writer.write_all(&header)?;
        writer.write_all(&payload)?;
        writer.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn profiles_frame_one_json_value_at_a_time_in_their_wire_order() {
        let payload = json!({ "message": "hello 🌍" });
        let encoded = serde_json::to_vec(&payload).unwrap();
        for (codec, header) in [
            (LEGACY_BROWSER, (encoded.len() as u32).to_ne_bytes()),
            (LOCAL_V2, (encoded.len() as u32).to_le_bytes()),
        ] {
            let mut bytes = Vec::new();
            codec.write(&mut bytes, &payload).unwrap();
            assert_eq!(&bytes[..4], &header);
            assert_eq!(&bytes[4..], &encoded);
            codec.write(&mut bytes, &true).unwrap();

            let mut reader = bytes.as_slice();
            assert_eq!(codec.read::<Value>(&mut reader).unwrap(), payload);
            assert!(codec.read::<bool>(&mut reader).unwrap());
            assert!(reader.is_empty());
        }
    }

    #[test]
    fn profiles_accept_their_limit_and_reject_oversize_frames() {
        for (codec, limit, invalid_header) in [
            (LEGACY_BROWSER, 16 * 1024, (16 * 1024 + 1_u32).to_ne_bytes()),
            (LOCAL_V2, 1024 * 1024, (1024 * 1024 + 1_u32).to_le_bytes()),
        ] {
            assert_eq!(codec.max_payload_bytes(), limit);
            // JSON encodes this string with two additional quote bytes.
            let payload = "x".repeat(limit - 2);
            let mut bytes = Vec::new();
            codec.write(&mut bytes, &payload).unwrap();
            assert_eq!(bytes.len(), limit + 4);
            assert_eq!(codec.read::<String>(bytes.as_slice()).unwrap(), payload);

            assert_eq!(
                codec.read::<Value>(&invalid_header[..]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            bytes.clear();
            assert_eq!(
                codec
                    .write(&mut bytes, &"x".repeat(limit - 1))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            assert!(bytes.is_empty());
        }
    }

    #[test]
    fn v2_rejects_truncated_and_invalid_frames() {
        assert_eq!(
            LOCAL_V2.read::<Value>(&[1, 0][..]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            LOCAL_V2
                .read::<Value>(&[2, 0, 0, 0, b'{'][..])
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        for bytes in [&[0, 0, 0, 0][..], &[1, 0, 0, 0, b'{'], &[1, 0, 0, 0, 0xff]] {
            assert_eq!(
                LOCAL_V2.read::<Value>(bytes).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
