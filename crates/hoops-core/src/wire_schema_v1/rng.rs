//! Canonical codec for the RNG purpose tag. The enum itself is a domain type
//! (`crate::rng::RngPurpose`); only its byte layout lives here.

use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::rng::RngPurpose;

impl CanonicalLeBytes for RngPurpose {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "RngPurpose",
            value: v as u32,
        })
    }
}
