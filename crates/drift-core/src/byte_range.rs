use std::fmt;

/// A nonempty interval of byte offsets with an exclusive end.
///
/// A zero-length representation has no byte ranges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    start: u64,
    end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end_exclusive: u64) -> Result<Self, RangeError> {
        if start >= end_exclusive {
            return Err(RangeError::EmptyOrReversed);
        }
        Ok(Self {
            start,
            end: end_exclusive,
        })
    }

    /// Convert the closed interval used in HTTP range headers.
    pub fn from_inclusive(start: u64, end_inclusive: u64) -> Result<Self, RangeError> {
        let end = end_inclusive.checked_add(1).ok_or(RangeError::Overflow)?;
        Self::new(start, end)
    }

    pub fn start(self) -> u64 {
        self.start
    }

    pub fn end_exclusive(self) -> u64 {
        self.end
    }

    pub fn end_inclusive(self) -> u64 {
        self.end - 1
    }

    pub fn byte_count(self) -> u64 {
        self.end - self.start
    }

    pub fn fits(self, total: u64) -> bool {
        self.end <= total
    }
}

/// A satisfiable HTTP Content-Range response using the bytes unit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContentRange {
    range: ByteRange,
    total: Option<u64>,
}

impl ContentRange {
    /// Parse a single `bytes start-end/total` or `bytes start-end/*` value.
    ///
    /// Unsatisfied ranges such as `bytes */0` are a different response form.
    pub fn parse(value: &str) -> Result<Self, RangeError> {
        let (unit, value) = value.split_once(' ').ok_or(RangeError::InvalidHeader)?;
        if !unit.eq_ignore_ascii_case("bytes") {
            return Err(RangeError::InvalidHeader);
        }
        let (bounds, total) = value.split_once('/').ok_or(RangeError::InvalidHeader)?;
        let (start, end) = bounds.split_once('-').ok_or(RangeError::InvalidHeader)?;
        let range = ByteRange::from_inclusive(parse_offset(start)?, parse_offset(end)?)?;
        let total = if total == "*" {
            None
        } else {
            let total = parse_offset(total)?;
            if !range.fits(total) {
                return Err(RangeError::OutsideRepresentation);
            }
            Some(total)
        };
        Ok(Self { range, total })
    }

    pub fn range(self) -> ByteRange {
        self.range
    }

    pub fn total(self) -> Option<u64> {
        self.total
    }
}

fn parse_offset(value: &str) -> Result<u64, RangeError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(RangeError::InvalidHeader);
    }
    value.parse().map_err(|_| RangeError::Overflow)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RangeError {
    EmptyOrReversed,
    Overflow,
    OutsideRepresentation,
    InvalidHeader,
}

impl fmt::Display for RangeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::EmptyOrReversed => "byte range is empty or reversed",
            Self::Overflow => "byte range exceeds the supported integer size",
            Self::OutsideRepresentation => "byte range exceeds the representation length",
            Self::InvalidHeader => "invalid Content-Range response",
        })
    }
}

impl std::error::Error for RangeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_a_single_byte_and_checks_total() {
        let range = ByteRange::from_inclusive(7, 7).unwrap();
        assert_eq!(range.start(), 7);
        assert_eq!(range.end_exclusive(), 8);
        assert_eq!(range.end_inclusive(), 7);
        assert_eq!(range.byte_count(), 1);
        assert!(range.fits(8));
        assert!(!range.fits(7));
        assert!(!range.fits(0));
    }

    #[test]
    fn rejects_empty_reversed_and_overflowing_intervals() {
        assert_eq!(ByteRange::new(0, 0), Err(RangeError::EmptyOrReversed));
        assert_eq!(ByteRange::new(10, 9), Err(RangeError::EmptyOrReversed));
        assert_eq!(
            ByteRange::from_inclusive(10, 9),
            Err(RangeError::EmptyOrReversed),
        );
        assert_eq!(
            ByteRange::from_inclusive(0, u64::MAX),
            Err(RangeError::Overflow),
        );
        assert_eq!(
            ByteRange::from_inclusive(0, u64::MAX - 1)
                .unwrap()
                .byte_count(),
            u64::MAX,
        );
    }

    #[test]
    fn parses_content_ranges_with_known_or_unknown_size() {
        let known = ContentRange::parse("Bytes 12-19/20").unwrap();
        assert_eq!(known.range(), ByteRange::new(12, 20).unwrap());
        assert_eq!(known.total(), Some(20));
        let unknown = ContentRange::parse("bytes 000-0/*").unwrap();
        assert_eq!(unknown.range(), ByteRange::new(0, 1).unwrap());
        assert_eq!(unknown.total(), None);
    }

    #[test]
    fn rejects_unsatisfied_malformed_and_out_of_bounds_content_ranges() {
        for value in [
            "bytes */0",
            "chars 0-0/1",
            "bytes 0-0",
            "bytes 0-0/",
            "bytes +0-0/1",
            "bytes 0-0/+1",
            "bytes 0-0/١",
            "bytes 0 -0/1",
            "bytes 0-0/1, 1-1/2",
        ] {
            assert_eq!(
                ContentRange::parse(value),
                Err(RangeError::InvalidHeader),
                "{value}"
            );
        }
        assert_eq!(
            ContentRange::parse("bytes 0-0/0"),
            Err(RangeError::OutsideRepresentation),
        );
        assert_eq!(
            ContentRange::parse("bytes 3-2/4"),
            Err(RangeError::EmptyOrReversed),
        );
        assert_eq!(
            ContentRange::parse("bytes 0-18446744073709551615/*"),
            Err(RangeError::Overflow),
        );
        assert_eq!(
            ContentRange::parse("bytes 0-0/18446744073709551616"),
            Err(RangeError::Overflow),
        );
    }
}
