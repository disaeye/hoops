//! 内部回归与行为探针（仅测试 / baseline-probe 特性编译）。

#[cfg(test)]
pub(in crate::engine) mod attack_direction_probe;
#[cfg(any(test, feature = "baseline-probe"))]
pub mod baseline_probe;
pub mod decision_diagnostic_probe;
#[cfg(test)]
pub(in crate::engine) mod inbound_role_probe;
#[cfg(test)]
pub(in crate::engine) mod restore_probe;
#[cfg(test)]
pub(in crate::engine) mod shorthanded_probe;
#[cfg(test)]
pub(in crate::engine) mod shot_lifecycle_probe;
