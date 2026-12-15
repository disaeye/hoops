//! L3 — 球员认知与异步意图决策层（持球、4 无球、5 防守、异步生理时钟）。

pub mod defense;
pub(in crate::engine) mod defense_intent;
pub(in crate::engine) mod offball_intent;
pub mod offense;
pub(in crate::engine) mod offense_kinematics;
pub(in crate::engine) mod offense_possession;
pub(in crate::engine) mod offense_scoring;
pub(in crate::engine) mod offense_shooting;
pub(in crate::engine) mod policy_control;
pub mod strict_policy;
