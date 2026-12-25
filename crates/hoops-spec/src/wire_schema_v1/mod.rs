//! Canonical wire codecs for the configuration schema (`PSM`). Domain types are
//! re-exported so every existing `wire_schema_v1::{commands,config_ir,enums,tunables}::T`
//! path resolves.

pub mod commands;
pub mod config_ir;
pub mod enums;
pub mod tactical;
pub mod tunables;

pub use commands::*;
pub use config_ir::*;
pub use enums::*;
pub use tactical::*;
pub use tunables::*;

use crate::canonical_le_bytes::{CanonicalReader, DecodeError};

pub const ENVELOPE_HEADER_BYTES: usize = 6;
pub const MAGIC_CHECKPOINT_V3: [u8; 4] = *b"HCP3";
pub const MAGIC_SPEC_V3: [u8; 4] = *b"MSP3";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionedEnvelopeHeader {
    pub magic: [u8; 4],
    pub version: u16,
}

impl VersionedEnvelopeHeader {
    pub const fn new(magic: [u8; 4], version: u16) -> Self {
        Self { magic, version }
    }

    pub fn write_le(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.magic);
        out.extend_from_slice(&self.version.to_le_bytes());
    }

    pub fn peek(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < ENVELOPE_HEADER_BYTES {
            return None;
        }
        Some(Self {
            magic: [bytes[0], bytes[1], bytes[2], bytes[3]],
            version: u16::from_le_bytes([bytes[4], bytes[5]]),
        })
    }

    pub fn read_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let raw = reader.read_bytes(ENVELOPE_HEADER_BYTES)?;
        Ok(Self {
            magic: [raw[0], raw[1], raw[2], raw[3]],
            version: u16::from_le_bytes([raw[4], raw[5]]),
        })
    }
}
