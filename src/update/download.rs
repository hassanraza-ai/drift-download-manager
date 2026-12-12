use super::{Artifact, https, invalid, verify_digest};
use aws_lc_rs::digest::{Context, SHA256};
use std::{
    io::{self, Write},
    path::Path,
};

pub(super) async fn package(
    destination: &Path,
    artifact: &Artifact,
    expires_at: u64,
) -> io::Result<()> {
    let mut output = PackageFile::new(destination)?;
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 || https(attempt.url().as_str()).is_err() {
            attempt.error("Invalid update package redirect")
        } else {
            attempt.follow()
        }
    });
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .redirect(policy)
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(900))
        .user_agent(concat!("Drift/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| invalid("Could not initialize the update package connection."))?
        .get(https(&artifact.url)?)
        .send()
        .await
        .map_err(|_| invalid("Could not reach the update package."))?;
    if !response.status().is_success() {
        return Err(invalid("The update package is unavailable."));
    }
    if response
        .content_length()
        .is_some_and(|bytes| bytes != artifact.bytes)
    {
        return Err(invalid(
            "The package length differs from the signed manifest.",
        ));
    }
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| invalid("The update package connection was interrupted."))?
    {
        output.write(&chunk, artifact.bytes)?;
    }
    if drift_core::schedule::unix_seconds() > expires_at {
        return Err(invalid(
            "The signed update manifest expired during the download.",
        ));
    }
    output.finish(destination, artifact)
}

struct PackageFile {
    file: tempfile::NamedTempFile,
    context: Context,
    bytes: u64,
}

impl PackageFile {
    fn new(destination: &Path) -> io::Result<Self> {
        let parent = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if destination.symlink_metadata().is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Choose a new update package filename.",
            ));
        }
        Ok(Self {
            file: tempfile::Builder::new()
                .prefix(".drift-update-")
                .tempfile_in(parent)?,
            context: Context::new(&SHA256),
            bytes: 0,
        })
    }

    fn write(&mut self, chunk: &[u8], signed_bytes: u64) -> io::Result<()> {
        let bytes = self
            .bytes
            .checked_add(chunk.len() as u64)
            .filter(|bytes| *bytes <= signed_bytes)
            .ok_or_else(|| invalid("The package length differs from the signed manifest."))?;
        self.file.write_all(chunk)?;
        self.context.update(chunk);
        self.bytes = bytes;
        Ok(())
    }

    fn finish(self, destination: &Path, artifact: &Artifact) -> io::Result<()> {
        verify_digest(self.context, self.bytes, artifact)?;
        self.file.as_file().sync_all()?;
        self.file
            .persist_noclobber(destination)
            .map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_only_the_signed_bytes_and_leaves_existing_files_intact() {
        let folder = tempfile::tempdir().unwrap();
        let destination = folder.path().join("drift.package");
        let artifact = Artifact {
            platform: "linux".into(),
            architecture: "x86_64".into(),
            url: "https://example.test/drift.package".into(),
            bytes: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        };
        let mut bad = PackageFile::new(&destination).unwrap();
        assert!(bad.write(b"abcd", artifact.bytes).is_err());
        bad.write(b"bad", artifact.bytes).unwrap();
        assert!(bad.finish(&destination, &artifact).is_err());
        assert!(!destination.exists());

        let mut race = PackageFile::new(&destination).unwrap();
        race.write(b"abc", artifact.bytes).unwrap();
        std::fs::write(&destination, b"existing").unwrap();
        assert_eq!(
            race.finish(&destination, &artifact).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"existing");
        std::fs::remove_file(&destination).unwrap();

        let mut good = PackageFile::new(&destination).unwrap();
        good.write(b"a", artifact.bytes).unwrap();
        good.write(b"bc", artifact.bytes).unwrap();
        good.finish(&destination, &artifact).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"abc");
        assert_eq!(folder.path().read_dir().unwrap().count(), 1);
    }
}
