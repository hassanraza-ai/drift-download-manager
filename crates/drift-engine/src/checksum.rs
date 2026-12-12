use aws_lc_rs::digest::{Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
use drift_core::{
    CancellationToken, Error, Result, check,
    checksum::{Algorithm, Checksum},
};
use md5::{Digest, Md5};
use std::{
    fmt::Write as _,
    fs::OpenOptions,
    io::{self, Read},
    path::Path,
};

enum Hasher {
    Md5(Md5),
    Secure(Context),
    Crc32(crc32fast::Hasher),
}

pub(crate) fn verify(path: &Path, checksum: &Checksum, stop: &CancellationToken) -> Result<String> {
    check(stop)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let mut file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("The checksum requires a regular file.").into());
    }
    let mut hasher = match checksum.algorithm() {
        Algorithm::Md5 => Hasher::Md5(Md5::new()),
        Algorithm::Sha1 => Hasher::Secure(Context::new(&SHA1_FOR_LEGACY_USE_ONLY)),
        Algorithm::Sha256 => Hasher::Secure(Context::new(&SHA256)),
        Algorithm::Crc32 => Hasher::Crc32(crc32fast::Hasher::new()),
    };
    let mut buffer = vec![0; 128 * 1024];
    loop {
        check(stop)?;
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let bytes = &buffer[..read];
        match &mut hasher {
            Hasher::Md5(digest) => digest.update(bytes),
            Hasher::Secure(digest) => digest.update(bytes),
            Hasher::Crc32(digest) => digest.update(bytes),
        }
    }
    Ok(match hasher {
        Hasher::Md5(digest) => hex(digest.finalize().as_ref()),
        Hasher::Secure(digest) => hex(digest.finish().as_ref()),
        Hasher::Crc32(digest) => format!("{:08x}", digest.finalize()),
    })
}

pub(crate) fn mismatch(checksum: &Checksum, actual: &str) -> Error {
    Error::Message(format!(
        "Checksum mismatch. Expected {checksum}. Actual hash: {actual}. The staged file was retained."
    ))
}

fn hex(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(result, "{byte:02x}").expect("writing to a String succeeds");
    }
    result
}
