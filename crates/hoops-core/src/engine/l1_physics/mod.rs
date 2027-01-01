//! L1 — 连续物理与空间约束层（10Hz 运动学、掩护接触、投篮弹道与碰撞约束）。

pub(in crate::engine) mod feasibility;
pub(in crate::engine) mod kinematics;
pub(in crate::engine) mod physics;
pub(in crate::engine) mod screens;
pub(in crate::engine) mod shot_forms;
pub(in crate::engine) mod shot_hand;
