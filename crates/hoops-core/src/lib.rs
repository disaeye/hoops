//! Hoops deterministic 10 Hz basketball simulation core (zero-IO, wasm32-compatible).

#[cfg(test)]
extern crate self as hoops_core;

pub mod canonical_le_bytes;
pub mod decision;
pub mod engine;
pub mod hash;
pub mod intent;
pub mod journal;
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
pub mod tactics;
pub mod wasm_abi;
pub mod wire_schema_v1;

pub use canonical_le_bytes::*;
pub use engine::*;
pub use hash::*;
pub use model::*;
pub use rng::*;
pub use wasm_abi::*;
pub use wire_schema_v1::*;
