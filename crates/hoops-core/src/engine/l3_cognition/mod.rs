//! L3 — 全新统一球员认知引擎（Emergence v2 全量重构）。
//!
//! 架构范式：`球员 = PlayerHarness（有状态外壳）+ DecisionPolicy（默认 0-alloc 效用快路径，可选 DecisionRouter 外部钩子）`。
//! 每拍驱动全部 10 名球员运行单一流水线：`Perception → Affordance → Policy → Motor`。

pub mod affordance;
pub mod harness;
pub mod motor;
pub mod perception;
pub mod policy;

use crate::engine::SimulationEngine;

pub use harness::{
    abort_flags, ActiveIntent, BallBelief, BeliefSlot, GameMemory, IntentKind, MotorCommand,
    PlayerHarness, SpeedMode, WorldBelief, PLAYER_HARNESS_TAG,
};

impl SimulationEngine {
    /// 全新 L3 认知引擎唯一主入口（每 live tick 调用）：
    /// 驱动全部 10 名场上球员执行 `Perception → Affordance → Policy → Motor`。
    /// 全程固定顺序 `0..10`、0 堆分配、确定性。
    pub(in crate::engine) fn step_l3_cognition(&mut self, off_idx: usize, def_idx: usize) {
        // Stage 1: 有限视野更新全部 10 名球员的 WorldBelief 与公开 GameMemory
        self.update_all_player_beliefs();

        // Stage 2 & 3: 逐槽位提取真实篮球机会（Affordance）并经统一策略层裁决 ActiveIntent
        for slot in 0..10 {
            self.decide_player_intent(slot, off_idx, def_idx);
        }

        // Stage 4: 将全部 10 名球员唯一的 ActiveIntent 转译为单一 MotorCommand（供 L1 运动学消费）
        self.translate_all_intents_to_motor(off_idx, def_idx);
    }

    /// 新回合开始时重置场上 10 名球员的瞬态意图与运动指令（保留跨回合 `GameMemory`）。
    pub(in crate::engine) fn reset_harnesses_for_new_possession(&mut self) {
        let poss_id = self.state.possession_id;
        let tick = self.state.sim_tick;
        for h in &mut self.player_harnesses {
            h.reset_for_new_possession(poss_id, tick);
        }
    }

    /// 供 L1/physics 读取当前进攻方各槽位是否自主选择了 `CrashBoard`（冲抢前板）。
    pub(in crate::engine) fn decide_crash_offensive_glass(
        &mut self,
        off_idx: usize,
        crash: &mut [bool; 5],
    ) {
        #[allow(clippy::needless_range_loop)]
        for pos in 0..5 {
            let slot = off_idx * 5 + pos;
            crash[pos] = self.player_harnesses[slot].intent.kind == IntentKind::CrashBoard;
        }
    }
}
