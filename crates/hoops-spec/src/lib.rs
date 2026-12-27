//! Hoops specification schema: the deterministic configuration domain types
//! (`PIM`) together with their frozen canonical wire codecs (`PSM`).
//!
//! A type and its inherent codec live in one crate so that domain types never
//! depend on the simulation engine and the codec never needs engine-private
//! state. `hoops-core` re-exports every module, so existing
//! `hoops_core::{enums, config_ir, wire_schema_v1}` paths keep resolving.

pub mod canonical_le_bytes;
pub mod commands;
pub mod config_ir;
pub mod enums;
pub mod tactical_ir;
pub mod tunables;
pub mod wire_schema_v1;
pub mod world_physics;

pub use canonical_le_bytes::*;
pub use commands::*;
pub use config_ir::*;
pub use enums::*;
pub use tactical_ir::*;
pub use tunables::*;
