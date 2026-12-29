use serde::{Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};
pub const MAX_MESSAGE: usize = 1024 * 1024;
pub fn read_frame<T: DeserializeOwned>(mut io: impl Read) -> io::Result<T> {
    read_bounded(&mut io, MAX_MESSAGE)
}
pub fn read_bounded<T: DeserializeOwned>(mut io: impl Read, limit: usize) -> io::Result<T> {
    let mut length = [0; 4];
    io.read_exact(&mut length)?;
    let length = u32::from_ne_bytes(length) as usize;
    if length > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Message exceeds the size limit",
        ));
    }
    let mut payload = vec![0; length];
    io.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(io::Error::other)
}

pub fn write_frame(mut io: impl Write, value: &impl Serialize) -> io::Result<()> {
    write_bounded(&mut io, value, MAX_MESSAGE)
}

pub fn write_bounded(mut io: impl Write, value: &impl Serialize, limit: usize) -> io::Result<()> {
    let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
    if payload.len() > limit.min(u32::MAX as usize) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Message exceeds the size limit",
        ));
    }
    io.write_all(&(payload.len() as u32).to_ne_bytes())?;
    io.write_all(&payload)?;
    io.flush()
}
#[cfg(unix)]
pub mod local;
#[cfg(windows)]
#[path = "pipe.rs"]
pub mod local;
