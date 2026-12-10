//! Shared transfer types for Drift Download Manager.

mod byte_range;
mod source;

pub use byte_range::{ByteRange, ContentRange, RangeError};
pub use source::{EntityTag, RangeSupport, SourceIdentity, SourceInfo, Validator};
