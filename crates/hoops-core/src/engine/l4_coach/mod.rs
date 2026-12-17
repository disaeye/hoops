//! L4 — 教练与球队战术层（轮换、换人、共享战术意图 CoachIntent、暂停与挑战）。

pub(in crate::engine) mod coach_decisions;
pub(in crate::engine) mod coach_intent;
pub(in crate::engine) mod play_handoff;
pub(in crate::engine) mod play_orchestration;
pub(in crate::engine) mod rotation;

pub use coach_intent::{ATO_SELECTION_MAX_SHOT_CLOCK_DS, ato_window_is_open, select_offensive_play, select_pass_kind};
