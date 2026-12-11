use crate::{Error, Result};
use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Algorithm {
    Md5,
    Sha1,
    Sha256,
    Crc32,
}

impl Algorithm {
    fn digits(self) -> usize {
        match self {
            Self::Md5 => 32,
            Self::Sha1 => 40,
            Self::Sha256 => 64,
            Self::Crc32 => 8,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Md5 => "md5",
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
            Self::Crc32 => "crc32",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Checksum {
    algorithm: Algorithm,
    expected: String,
}

impl Checksum {
    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    pub fn expected(&self) -> &str {
        &self.expected
    }
}

impl FromStr for Checksum {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self> {
        let invalid = || {
            Error::Message(
                "Enter a checksum as sha256:hex, sha1:hex, md5:hex, or crc32:hex.".into(),
            )
        };
        let (name, expected) = input.trim().split_once(':').ok_or_else(invalid)?;
        let algorithm = match name.to_ascii_lowercase().as_str() {
            "md5" => Algorithm::Md5,
            "sha1" | "sha-1" => Algorithm::Sha1,
            "sha256" | "sha-256" => Algorithm::Sha256,
            "crc32" => Algorithm::Crc32,
            _ => return Err(invalid()),
        };
        if expected.len() != algorithm.digits()
            || !expected.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(Error::Message(format!(
                "{} requires {} hexadecimal digits.",
                algorithm.name(),
                algorithm.digits()
            )));
        }
        Ok(Self {
            algorithm,
            expected: expected.to_ascii_lowercase(),
        })
    }
}

impl fmt::Display for Checksum {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.algorithm.name(), self.expected)
    }
}
