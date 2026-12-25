// Configuration codecs live in `hoops-spec`; these modules forward to them so
// every existing `wire_schema_v1::{commands,config_ir,enums,tunables}` path resolves.
pub mod commands;
pub mod config_ir;
pub mod enums;
pub mod tunables;

pub use commands::*;
pub use config_ir::*;
pub use enums::*;
pub use tunables::*;

pub mod events;
pub mod frames;
pub mod htr;
pub mod intent_state;
pub mod rng;
pub mod sidecar;
pub mod state;

pub use hoops_spec::wire_schema_v1::{
    tactical_catalog_extension_bytes, VersionedEnvelopeHeader, ENVELOPE_HEADER_BYTES,
    MAGIC_CHECKPOINT_V3, MAGIC_SPEC_V3,
};

pub use events::*;
pub use frames::*;
pub use htr::*;
pub use intent_state::*;
pub use sidecar::*;
pub use state::*;
