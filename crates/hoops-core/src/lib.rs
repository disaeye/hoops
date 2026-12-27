//! Hoops deterministic 10 Hz basketball simulation core (zero-IO, wasm32-compatible).

#[cfg(test)]
extern crate self as hoops_core;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
pub(crate) mod test_common;

pub mod canonical_le_bytes;
pub mod commands;
pub mod config_ir;
pub mod decision;
pub mod defense_plan;
pub mod engine;
pub mod enums;
pub mod events;
pub mod execution_hooks;
pub mod hash;
pub mod intent;
pub mod intent_state;
pub mod journal;
pub mod lab;
pub mod model;
pub mod offball;
pub mod perception;
pub mod physics;
pub mod resolve;
pub mod rng;
pub mod rotation;
pub mod rules;
pub mod screen_intent;
pub mod slice;
pub mod state;
pub mod tactical_ir;
pub mod tactics;
pub mod tunables;
pub mod wasm_abi;
pub mod wire_schema_v1;
pub use hoops_spec::world_physics;

pub use canonical_le_bytes::*;
pub use decision::*;
pub use engine::*;
pub use hash::*;
pub use intent_state::{IntentInterruptReason, PlayStatus, PreCatchScan};
pub use model::*;
pub use rng::*;
pub use tactical_ir::*;
pub use wasm_abi::*;
pub use wire_schema_v1::*;
