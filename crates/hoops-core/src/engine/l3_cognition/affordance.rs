//! L3 机会识别层（Affordance Extraction）：0 堆分配、固定栈容量、基于个体 `WorldBelief`。
//!
//! 严格遵守公开信息边界：
//! - 只读自身 `PlayerHarness.belief`、`PlayerHarness.memory`、公开球员静态能力与**己方** `CoachIntent`。
//! - 绝不读取对手私有防守方案、对手 `CoachIntent`、或他人的内部 `ActiveIntent`。
//!
//! 严格 DAG 模块拓扑：
//! `affordance`（本入口） -> `{on_ball, off_ball, defense}` -> `shared`

mod defense;
mod off_ball;
mod on_ball;
mod shared;
pub(in crate::engine::l3_cognition) use shared::screen_detour_m;
pub(super) use shared::scan_pass_lane;
pub(in crate::engine) use shared::{evaluate_offensive_read_rules, OffensiveReadContext};
#[cfg(test)]
mod tests;

pub(in crate::engine::l3_cognition) use shared::pass_lead_factor;

use crate::engine::l3_cognition::harness::{abort_flags, IntentKind};
use crate::engine::SimulationEngine;
use crate::enums::ROSTER_IDX_NONE;

pub const MAX_AFFORDANCES: usize = 12;

/// 单个敞开的真实篮球机会。
#[derive(Debug, Clone, Copy)]
pub struct Affordance {
    pub kind: IntentKind,
    pub target_slot: u8,
    pub target_xy: [f64; 2],
    /// 预期直接攻防收益（期望得分/减损）
    pub expected_value: f32,
    /// 空间与队友协同价值
    pub spacing_value: f32,
    /// 与己方 CoachIntent 的原则匹配度
    pub coach_alignment: f32,
    /// 失误、犯规、体能与感知不确定性代价
    pub risk_cost: f32,
    /// 推荐承诺维持拍数
    pub commit_ticks: u8,
    /// 前提失效中断掩码
    pub abort_mask: u16,
}

impl Default for Affordance {
    fn default() -> Self {
        Self {
            kind: IntentKind::HoldSpace,
            target_slot: 0xFF,
            target_xy: [0.0, 0.0],
            expected_value: 0.0,
            spacing_value: 0.0,
            coach_alignment: 0.0,
            risk_cost: 0.0,
            commit_ticks: 3,
            abort_mask: abort_flags::ALL_LIVE_EVENTS,
        }
    }
}

/// 固定栈容量机会集（完全 0 堆分配）。
#[derive(Debug, Clone, Copy)]
pub struct AffordanceSet {
    pub items: [Affordance; MAX_AFFORDANCES],
    pub len: usize,
}

impl Default for AffordanceSet {
    fn default() -> Self {
        Self {
            items: [Affordance::default(); MAX_AFFORDANCES],
            len: 0,
        }
    }
}

impl AffordanceSet {
    #[inline]
    pub fn push(&mut self, item: Affordance) {
        if self.len < MAX_AFFORDANCES {
            self.items[self.len] = item;
            self.len += 1;
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[Affordance] {
        &self.items[..self.len]
    }
}

impl SimulationEngine {
    /// 为场上槽位 `slot`（`0..10`）从其自身 `WorldBelief`、`GameMemory` 与己方 `CoachIntent`
    /// 提取此刻所有敞开的真实篮球机会。
    #[cfg(test)]
    pub(in crate::engine) fn extract_affordances(
        &self,
        slot: usize,
        off_idx: usize,
        def_idx: usize,
    ) -> AffordanceSet {
        self.extract_affordances_with_shell(slot, off_idx, def_idx)
            .0
    }

    /// 提取机会并返回防守端本次分类得到的 `ShellRole`（避免 `policy.rs` 重复分类与提前覆写 `prev_shell_role`）。
    pub(in crate::engine) fn extract_affordances_with_shell(
        &self,
        slot: usize,
        off_idx: usize,
        def_idx: usize,
    ) -> (AffordanceSet, Option<u8>) {
        let mut set = AffordanceSet::default();
        let team_idx = slot / 5;
        let pos_idx = slot % 5;
        let roster = self.state.team_states[team_idx].active_lineup_slots[pos_idx];
        if roster == ROSTER_IDX_NONE {
            return (set, None);
        }
        let is_offense = team_idx == off_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let mut def_shell_role: Option<u8> = None;

        if is_offense {
            let is_handler = self.state.ball.owner_slot == Some(slot as u8);
            if is_handler {
                self.extract_on_ball_affordances(
                    slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set,
                );
            } else {
                self.extract_off_ball_affordances(
                    slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set,
                );
            }
        } else {
            def_shell_role = self.extract_defense_affordances(
                slot, roster, off_idx, def_idx, attack_dir, rim_xy, &mut set,
            );
        }
        let safe_bounds = self.geom.inbounds_nav_bounds_xy(
            crate::engine::l1_physics::feasibility::NAV_MARGIN_X_M,
            crate::engine::l1_physics::feasibility::NAV_MARGIN_Y_M,
        );
        for item in &mut set.items[..set.len] {
            let (cx, cy) = safe_bounds.clamp(item.target_xy[0], item.target_xy[1]);
            item.target_xy = [cx, cy];
        }
        (set, def_shell_role)
    }
}
