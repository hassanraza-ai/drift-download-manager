//! Hash the completed staging file before publishing it. Legacy digests are
//! supported for compatibility with existing download lists.
use drift_core::{Error, check};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, sync::atomic::AtomicBool};

pub fn validate(value: &str) -> Result<(&str, &str), Error> {
    let invalid =
        || Error::Message("Expected algorithm:hex using sha256, sha1, md5 or crc32.".into());
    let (kind, hex) = value.split_once(':').ok_or_else(invalid)?;
    let len = match kind {
        "sha256" => 64,
        "sha1" => 40,
        "md5" => 32,
        "crc32" => 8,
        _ => return Err(invalid()),
    };
    if hex.len() != len || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    Ok((kind, hex))
}

fn calculate(input: impl Read, kind: &str, stop: &AtomicBool) -> Result<String, Error> {
    fn hash<D: Digest>(
        mut input: impl Read,
        mut digest: D,
        stop: &AtomicBool,
    ) -> Result<String, Error> {
        let mut buf = vec![0; 256 * 1024];
        loop {
            check(stop)?;
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
            drift_core::fault("checksum");
        }
        Ok(digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect())
    }
    match kind {
        "md5" => hash(input, md5::Md5::new(), stop),
        "sha1" => hash(input, sha1::Sha1::new(), stop),
        "sha256" => hash(input, Sha256::new(), stop),
        "crc32" => {
            let mut crc = crc32fast::Hasher::new();
            let mut input = input;
            let mut buf = vec![0; 256 * 1024];
            loop {
                check(stop)?;
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                crc.update(&buf[..n]);
            }
            Ok(format!("{:08x}", crc.finalize()))
        }
        _ => Err(Error::Message("Unsupported checksum".into())),
    }
}

/// Read a completed or staged file through a single checked handle.
/// The progress callback counts newly read bytes. No job state is changed.
pub fn digest(
    path: &Path,
    kind: &str,
    stop: &AtomicBool,
    progress: impl Fn(u64),
) -> Result<String, Error> {
    struct Progress<'a, F>(&'a mut std::fs::File, F);
    impl<F: Fn(u64)> Read for Progress<'_, F> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.read(buf)?;
            (self.1)(n as u64);
            Ok(n)
        }
    }
    check(stop)?;
    let mut file = drift_store::read_private(path)?;
    let before = file.metadata()?;
    let actual = calculate(Progress(&mut file, progress), kind, stop)?;
    check(stop)?;
    let after = file.metadata()?;
    let current = drift_store::read_private(path)?;
    if before.len() != after.len()
        || before.modified()? != after.modified()?
        || !drift_store::same_identity(&file, &current)?
    {
        return Err(Error::Message(
            "The file changed during verification. Check it again.".into(),
        ));
    }
    Ok(actual)
}

pub fn verify(path: &Path, value: &str, stop: &AtomicBool) -> Result<(), Error> {
    let (kind, expected) = validate(value)?;
    let actual = digest(path, kind, stop, |_| {})?;
    if !expected.eq_ignore_ascii_case(&actual) {
        return Err(Error::NeedsRepair(format!(
            "{kind} mismatch. Expected {expected}, received {actual}. Staged file retained. Cancel and resume to restart."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_vectors_and_validation() {
        for (kind, expected) in [
            (
                "sha256",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            ("sha1", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            ("md5", "900150983cd24fb0d6963f7d28e17f72"),
            ("crc32", "352441c2"),
        ] {
            assert!(validate(&format!("{kind}:{expected}")).is_ok());
            assert_eq!(
                calculate(&b"abc"[..], kind, &AtomicBool::new(false)).unwrap(),
                expected
            );
        }
        assert!(validate("sha256:abcd").is_err());
        assert!(validate("crc32:zzzzzzzz").is_err());
    }
}
