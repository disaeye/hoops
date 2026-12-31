//! 统一战术链路状态机与跃迁遥测（0-alloc 内核，严格 180° 主客对称）。
//!
//! 将 `hoops-spec::tactical_ir` 中编译的 `ActionTriggerSpec / ActionStepSpec / ActionBranchSpec`
//! 提升为一等公民链路状态：
//! - `Pending`：等待进攻进入前场或原语前置收敛
//! - `Active`：原语正在球场物理展开
//! - `Succeeded`：物理通顺达成 `advance_on`，推进下一跳
//! - `Blocked`：被防守在物理上阻断（附精确 `BlockReason` 与 `blocker_slot`），触发分支或重选

use serde::{Deserialize, Serialize};

use super::chain_physics::{
    eval_screen_geometry, pass_lane_time_margin_s, rigid_clearance_m, roller_seal_offset_m,
    roller_threatens_rim, BlockReason, DEFAULT_BODY_HALF_WIDTH_M,
};
use super::harness::PublicCue;
use crate::engine::SimulationEngine;
use crate::enums::ROSTER_IDX_NONE;
use crate::tactical_ir::{CompiledActionStep, CompiledCoopPrimitive, CompiledStepAdvanceCond};

/// 战术链路单步环节状态（0-alloc、`Copy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum LinkStatus {
    #[default]
    Pending = 0,
    Active = 1,
    Succeeded = 2,
    Blocked = 3,
}

/// 战术链路环节跃迁事件（定长 `Copy`，无堆分配，可直接序列化给回放/实时流与赛后漏斗）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainTransitionEvent {
    pub tick: u32,
    pub possession_id: u32,
    pub side: u8,
    pub action_id: u16,
    pub step_idx: u8,
    pub status: LinkStatus,
    pub block_reason: BlockReason,
    /// 造成阻塞的防守球员槽位（0..10），无单一明确阻塞者时为 `0xFF`。
    pub blocker_slot: u8,
    /// 跳转目标步骤索引，`ACTION_STEP_TERMINAL (255)` 表示终态。
    pub next_step: u8,
    pub elapsed_ds: u16,
}

/// 单支球队当前回合的紧凑战术链路状态（0-alloc、`Copy`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayChainState {
    pub active_action_id: u16,
    pub step_idx: u8,
    pub status: LinkStatus,
    pub last_block_reason: BlockReason,
    pub last_blocker_slot: u8,
    pub step_entered_tick: u32,
    pub last_poss_id: u32,
    pub chains_this_poss: u8,
    pub initialized: bool,
}

impl Default for PlayChainState {
    fn default() -> Self {
        Self {
            active_action_id: u16::MAX,
            step_idx: 0,
            status: LinkStatus::Pending,
            last_block_reason: BlockReason::None,
            last_blocker_slot: 0xFF,
            step_entered_tick: 0,
            last_poss_id: u32::MAX,
            chains_this_poss: 0,
            initialized: false,
        }
    }
}

impl SimulationEngine {
    /// 只读查询某队当前战术链路状态。
    #[inline]
    pub fn play_chain_state(&self, side: usize) -> &PlayChainState {
        &self.play_chain_states[side.min(1)]
    }

    /// 只读获取本场累计的战术链路跃迁事件流。
    #[inline]
    pub fn chain_events(&self) -> &[ChainTransitionEvent] {
        &self.chain_events
    }

    /// 记录一次链路环节跃迁（仅在状态变化时调用，不参与 canonical_state_hash）。
    pub(crate) fn record_chain_transition(
        &mut self,
        off_idx: usize,
        action_id: u16,
        step_idx: u8,
        status: LinkStatus,
        block_reason: BlockReason,
        blocker_slot: u8,
        next_step: u8,
        elapsed_ds: u16,
    ) {
        let st = &mut self.play_chain_states[off_idx];
        if st.last_poss_id != self.state.possession_id {
            st.last_poss_id = self.state.possession_id;
            st.chains_this_poss = 0;
        }
        let same_active = st.initialized
            && st.last_poss_id == self.state.possession_id
            && st.active_action_id == action_id
            && st.step_idx == step_idx
            && st.status == status
            && status == LinkStatus::Active;
        if same_active {
            return;
        }
        st.active_action_id = action_id;
        st.step_idx = step_idx;
        st.status = status;
        st.last_block_reason = block_reason;
        st.last_blocker_slot = blocker_slot;
        if status == LinkStatus::Active {
            st.step_entered_tick = self.state.sim_tick;
        }
        st.initialized = true;

        self.chain_events.push(ChainTransitionEvent {
            tick: self.state.sim_tick,
            possession_id: self.state.possession_id,
            side: off_idx as u8,
            action_id,
            step_idx,
            status,
            block_reason,
            blocker_slot,
            next_step,
            elapsed_ds,
        });
    }

    /// 辅助：按本队战术角色编号在场上 5 人中查找对应槽位（0..10）。
    fn find_slot_for_role(&self, off_idx: usize, role_bindings: &[u16; 5], role_id: u16) -> Option<usize> {
        (0..5)
            .find(|&p| {
                self.state.team_states[off_idx].active_lineup_slots[p] != ROSTER_IDX_NONE
                    && role_bindings[p] == role_id
            })
            .map(|p| off_idx * 5 + p)
    }

    /// 辅助：获取指定槽位球员的最大无球速度与肩半宽。
    fn slot_kinematics(&self, slot: usize) -> (f64, f64) {
        let team = slot / 5;
        let pos = slot % 5;
        let r = self.state.team_states[team].active_lineup_slots[pos];
        if r == ROSTER_IDX_NONE {
            return (6.0, DEFAULT_BODY_HALF_WIDTH_M);
        }
        let snap = &self.teams[team].players[usize::from(r) % 15];
        (
            crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(&self.tunables, snap),
            snap.physical.shoulder_half_width_m(),
        )
    }

    /// 由当前步骤原语与球员真实位置、速度、臂展推导物理到位所需时间（单位 ds，0-alloc）。
    /// 避免在协同双方尚未物理跑达交汇点时就因静态短超时被误判为停滞。
    pub(crate) fn step_physical_setup_eta_ds(
        &self,
        off_idx: usize,
        step: &CompiledActionStep,
        role_bindings: &[u16; 5],
    ) -> u16 {
        let cap_ds = (self.ruleset.clocks.full_shot_clock_ds / 6).max(20) as u8;
        let mut max_eta_ds = 0u16;
        for prim in step.primitives.iter().flatten() {
            match *prim {
                CompiledCoopPrimitive::Dho {
                    handler_role,
                    receiver_role,
                    ..
                } => {
                    let (Some(h_slot), Some(r_slot)) = (
                        self.find_slot_for_role(off_idx, role_bindings, handler_role),
                        self.find_slot_for_role(off_idx, role_bindings, receiver_role),
                    ) else {
                        continue;
                    };
                    let hr = self.state.team_states[off_idx].active_lineup_slots[h_slot % 5];
                    let rr = self.state.team_states[off_idx].active_lineup_slots[r_slot % 5];
                    if hr == ROSTER_IDX_NONE || rr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let hp = &self.state.players[usize::from(hr)];
                    let rp = &self.state.players[usize::from(rr)];
                    let h_snap = &self.teams[off_idx].players[usize::from(hr) % 15];
                    let r_snap = &self.teams[off_idx].players[usize::from(rr) % 15];
                    let reach = super::chain_physics::handoff_reach_m(
                        h_snap.physical.wingspan_cm,
                        r_snap.physical.wingspan_cm,
                    );
                    let dist = libm::hypot(hp.x_m - rp.x_m, hp.y_m - rp.y_m);
                    let (r_speed, _) = self.slot_kinematics(r_slot);
                    let travel_eta = u16::from(super::chain_physics::kinematic_eta_ticks(
                        (dist - reach).max(0.0),
                        r_speed,
                        0,
                        cap_ds,
                    ));
                    // 若球尚未交到轴心手中，额外计入一次起手传球飞行与接球稳态时间（约 1.0s）
                    let entry_overhead = if self.state.ball.owner_slot == Some(h_slot as u8) {
                        0
                    } else {
                        10
                    };
                    max_eta_ds = max_eta_ds.max((travel_eta + entry_overhead).min(u16::from(cap_ds)));
                }
                CompiledCoopPrimitive::BallScreen {
                    handler_role,
                    screener_role,
                    ..
                } => {
                    let (Some(h_slot), Some(s_slot)) = (
                        self.find_slot_for_role(off_idx, role_bindings, handler_role),
                        self.find_slot_for_role(off_idx, role_bindings, screener_role),
                    ) else {
                        continue;
                    };
                    let hr = self.state.team_states[off_idx].active_lineup_slots[h_slot % 5];
                    let sr = self.state.team_states[off_idx].active_lineup_slots[s_slot % 5];
                    if hr == ROSTER_IDX_NONE || sr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let hp = &self.state.players[usize::from(hr)];
                    let sp = &self.state.players[usize::from(sr)];
                    let (s_speed, s_hw) = self.slot_kinematics(s_slot);
                    let (_, h_hw) = self.slot_kinematics(h_slot);
                    let clearance = super::chain_physics::rigid_clearance_m(h_hw, s_hw);
                    let dist = libm::hypot(hp.x_m - sp.x_m, hp.y_m - sp.y_m);
                    let travel_eta = u16::from(super::chain_physics::kinematic_eta_ticks(
                        (dist - clearance).max(0.0),
                        s_speed,
                        0,
                        cap_ds,
                    ));
                    max_eta_ds = max_eta_ds.max(travel_eta);
                }
                _ => {}
            }
        }
        max_eta_ds
    }

    /// 基于第一性原理物理量判定当前持球人是否遭遇防守夹击（`BlockReason::Blitzed`）。
    ///
    /// 取代硬编码 `< 1.85m`：当至少两名防守人同时位于持球人 3 倍双人刚体接触跨度内（即两步防守干扰包络内）时，
    /// 判定为真实双人夹击，并返回最近协防夹击者槽位。
    pub(crate) fn detect_physical_blitz(&self, off_idx: usize) -> Option<u8> {
        let def_idx = 1 - off_idx;
        let owner_slot = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx)?;
        let belief = &self.player_harnesses[owner_slot].belief;
        let hxy = belief.actors[owner_slot].pos_xy;
        let (_, h_hw) = self.slot_kinematics(owner_slot);
        let mut close_count = 0u8;
        let mut closest_slot = 0xFFu8;
        let mut closest_d = f64::INFINITY;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let (_, d_hw) = self.slot_kinematics(d_slot);
            let trap_envelope = rigid_clearance_m(h_hw, d_hw) * 3.0;
            let d = libm::hypot(ds.pos_xy[0] - hxy[0], ds.pos_xy[1] - hxy[1]);
            if d <= trap_envelope {
                close_count = close_count.saturating_add(1);
                if d < closest_d {
                    closest_d = d;
                    closest_slot = d_slot as u8;
                }
            }
        }
        if close_count >= 2 {
            Some(closest_slot)
        } else {
            None
        }
    }

    /// 当当前步骤遇阻或超时未达成主推进条件时，基于第一性原理物理量归因阻塞原因与阻塞者槽位。
    pub(crate) fn diagnose_step_block(
        &self,
        off_idx: usize,
        step: &CompiledActionStep,
        role_bindings: &[u16; 5],
    ) -> (BlockReason, u8) {
        let def_idx = 1 - off_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);

        // 1. 夹击最高优先（双防守人物理封锁持球人包络）
        if let Some(blitzer) = self.detect_physical_blitz(off_idx) {
            return (BlockReason::Blitzed, blitzer);
        }
        if self.intent.observed_coverage[off_idx] == 3 {
            return (BlockReason::Blitzed, 0xFF);
        }

        // 2. 传球 / 手递手环节：用物理传球拦截余量 Δt_pass 诊断是被哪名防守人切断路线
        if let CompiledStepAdvanceCond::PassCompleted { role_id, .. } = step.advance_on {
            if let (Some(owner_slot), Some(recv_slot)) = (
                self.state
                    .ball
                    .owner_slot
                    .map(usize::from)
                    .filter(|&s| s < 10 && s / 5 == off_idx),
                self.find_slot_for_role(off_idx, role_bindings, role_id),
            ) {
                let belief = &self.player_harnesses[owner_slot].belief;
                let p_xy = belief.actors[owner_slot].pos_xy;
                let t_xy = belief.actors[recv_slot].pos_xy;
                let mut worst_margin = f64::INFINITY;
                let mut denier = 0xFFu8;
                for d_pos in 0..5 {
                    let d_slot = def_idx * 5 + d_pos;
                    let ds = &belief.actors[d_slot];
                    if !ds.active {
                        continue;
                    }
                    let (d_v, d_hw) = self.slot_kinematics(d_slot);
                    // 传球速度取常规平传速度 13.0 m/s，拦截半径取 2 倍肩半宽（横向伸臂包络）
                    let margin = pass_lane_time_margin_s(
                        p_xy,
                        t_xy,
                        13.0,
                        ds.pos_xy,
                        d_v,
                        d_hw * 2.0,
                    );
                    if margin < worst_margin {
                        worst_margin = margin;
                        denier = d_slot as u8;
                    }
                }
                if worst_margin <= 0.0 && denier != 0xFF {
                    return (BlockReason::Denied, denier);
                }
            }
        }

        // 3. 掩护环节：用 eval_screen_geometry 归因 Dropped / Switched 并定位对应防守人
        for prim in step.primitives.iter().flatten() {
            if let CompiledCoopPrimitive::BallScreen {
                handler_role,
                screener_role,
                ..
            } = *prim
            {
                if let (Some(h_slot), Some(s_slot)) = (
                    self.find_slot_for_role(off_idx, role_bindings, handler_role),
                    self.find_slot_for_role(off_idx, role_bindings, screener_role),
                ) {
                    let belief = &self.player_harnesses[h_slot].belief;
                    let h_xy = belief.actors[h_slot].pos_xy;
                    let s_xy = belief.actors[s_slot].pos_xy;
                    let (h_v, _) = self.slot_kinematics(h_slot);
                    let (_, s_hw) = self.slot_kinematics(s_slot);
                    let mut best_d = f64::INFINITY;
                    let mut best_def_slot = 0xFFu8;
                    let mut best_def_xy = [0.0, 0.0];
                    for d_pos in 0..5 {
                        let d_slot = def_idx * 5 + d_pos;
                        let ds = &belief.actors[d_slot];
                        if !ds.active {
                            continue;
                        }
                        let d = libm::hypot(ds.pos_xy[0] - h_xy[0], ds.pos_xy[1] - h_xy[1]);
                        if d < best_d {
                            best_d = d;
                            best_def_slot = d_slot as u8;
                            best_def_xy = ds.pos_xy;
                        }
                    }
                    if best_def_slot != 0xFF {
                        let (d_v, d_hw) = self.slot_kinematics(usize::from(best_def_slot));
                        let eval = eval_screen_geometry(
                            h_xy,
                            h_v,
                            Some(best_def_xy),
                            d_v,
                            s_xy,
                            rigid_clearance_m(s_hw, d_hw),
                            rim_xy,
                            false,
                        );
                        if self.intent.observed_coverage[off_idx] == 2 {
                            return (BlockReason::Switched, best_def_slot);
                        }
                        if self.intent.observed_coverage[off_idx] == 1 {
                            return (BlockReason::Dropped, best_def_slot);
                        }
                        if eval.block_reason != BlockReason::None {
                            return (eval.block_reason, best_def_slot);
                        }
                    }
                }
            }
        }

        // 4. 顺下被弱侧协防 Tag 截断检查
        for o_pos in 0..5 {
            let o_slot = off_idx * 5 + o_pos;
            let o_belief = &self.player_harnesses[o_slot].belief;
            if o_belief.actors[o_slot].signal_cue != PublicCue::SlipOrRoll as u8 {
                continue;
            }
            let r_xy = o_belief.actors[o_slot].pos_xy;
            let (r_v, r_hw) = self.slot_kinematics(o_slot);
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &o_belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let (d_v, d_hw) = self.slot_kinematics(d_slot);
                let tag_off = roller_seal_offset_m(d_hw, r_hw);
                if roller_threatens_rim(r_xy, r_v, rim_xy, ds.pos_xy, d_v, tag_off)
                    && libm::hypot(ds.pos_xy[0] - r_xy[0], ds.pos_xy[1] - r_xy[1]) <= tag_off * 1.35
                {
                    return (BlockReason::Tagged, d_slot as u8);
                }
            }
        }

        if self.intent.observed_coverage[off_idx] == 2 {
            return (BlockReason::Switched, 0xFF);
        }
        if self.intent.observed_coverage[off_idx] == 1 {
            return (BlockReason::Dropped, 0xFF);
        }
        (BlockReason::Stalled, 0xFF)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::NullSimSink;
    use crate::enums::{CommandSide, GamePhase};
    use crate::tactical_ir::{
        BranchCondition, CompiledActionBranch, CompiledActionStep, CompiledActionTrigger,
        CompiledCoopPrimitive, CompiledSituationalProfile, CompiledSpacingAnchor,
        CompiledSpacingTopology, CompiledStepAdvanceCond, CompiledTacticalCatalog,
        CompiledTeamGameplan, GameSituation, ScreenDirection, SidePolicy, TempoProfile,
        ACTION_STEP_TERMINAL, MAX_ACTION_STEPS,
    };
    use crate::test_common::make_init_spec;
    use hoops_spec::commands::PlayId;

    #[test]
    fn play_chain_records_active_and_blocked_branch_transitions_deterministically() {
        let spec = make_init_spec(42);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let make_step = |prim: CompiledCoopPrimitive,
                         advance_on: CompiledStepAdvanceCond,
                         default_next: u8,
                         branch: Option<CompiledActionBranch>| {
            let mut branches = [None; crate::tactical_ir::MAX_STEP_BRANCHES];
            let branch_count = if let Some(b) = branch {
                branches[0] = Some(b);
                1
            } else {
                0
            };
            Some(CompiledActionStep {
                advance_on,
                primitive_count: 1,
                primitives: [Some(prim), None],
                default_next,
                branch_count,
                branches,
            })
        };
        let mut steps = [const { None }; MAX_ACTION_STEPS];
        steps[0] = make_step(
            CompiledCoopPrimitive::BallScreen {
                handler_role: 0,
                screener_role: 1,
                side: ScreenDirection::TowardMiddle,
                roll_bias: 0.7,
                pop_bias: 0.3,
                angle_bias_rad: 0.0,
            },
            CompiledStepAdvanceCond::ScreenPlanted { timeout_ds: 2 },
            1,
            Some(CompiledActionBranch {
                when: BranchCondition::DefenseSwitch,
                next_step: 2,
            }),
        );
        steps[1] = make_step(
            CompiledCoopPrimitive::PostSeal {
                actor_role: 1,
                target_role: 0,
            },
            CompiledStepAdvanceCond::TimeoutDs { ds: 2 },
            ACTION_STEP_TERMINAL,
            None,
        );
        steps[2] = make_step(
            CompiledCoopPrimitive::PostSeal {
                actor_role: 1,
                target_role: 0,
            },
            CompiledStepAdvanceCond::TimeoutDs { ds: 2 },
            ACTION_STEP_TERMINAL,
            None,
        );
        let action = CompiledActionTrigger {
            action_id: 0,
            name: PlayId::new("high_pnr").unwrap(),
            min_shot_clock_ds: 40,
            step_count: 3,
            steps,
        };
        let profile = CompiledSituationalProfile {
            situation: GameSituation::RegularHalfcourt,
            spacing_id: 0,
            action_weights: vec![(0, 1.0)],
            read_rule_set_id: 0,
            matchup_hunt: None,
            tempo_profile: TempoProfile {
                early_offense_threshold_ds: 160,
                crash_offensive_rebounders: 1,
            },
        };
        let team0 = CompiledTeamGameplan {
            team_id: 0,
            role_defs: vec![],
            situational_profiles: vec![profile],
            defense_gameplan_id: 0,
            defense_situational_overrides: vec![],
            rotation_script: Default::default(),
        };
        let spacing = CompiledSpacingTopology {
            topology_id: 0,
            anchors: [CompiledSpacingAnchor {
                dist_rim_m: 7.2,
                angle_rad: 0.0,
                side_policy: SidePolicy::Center,
                float_radius_m: 0.7,
                role_id: 0,
            }; 5],
            drift_gain: 0.65,
            lift_gain: 0.45,
            fill_behind_gain: 0.55,
        };
        engine.tactical_catalog = Some(CompiledTacticalCatalog {
            spacings: vec![spacing],
            actions: vec![action],
            read_rule_sets: vec![],
            team_gameplans: vec![team0],
            role_names: vec![],
        });
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.position_m = [6.0, 0.0, 1.0];
        engine.state.ball.owner_slot = Some(0);
        for p in 0..5 {
            let r = usize::from(engine.state.team_states[0].active_lineup_slots[p]);
            engine.state.players[r].x_m = 5.0 + p as f64 * 0.5;
            engine.state.players[r].y_m = (p as f64 - 2.0) * 1.5;
        }
        engine.state.active_play_id[0] = PlayId::new("high_pnr").unwrap();
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        // 模拟观察到防守换防，触发第 0 步遇阻并跳转至第 2 步分支
        engine.intent.observed_coverage[0] = 2;
        engine.step_tactical_action(0);
        engine.step_tactical_action(0);

        assert_eq!(engine.state.play_phase_idx[0], 2);
        let events = engine.chain_events();
        assert!(
            events
                .iter()
                .any(|e| e.step_idx == 0 && e.status == LinkStatus::Active),
            "must record Active entry on step 0: {events:?}"
        );
        assert!(
            events.iter().any(|e| {
                e.step_idx == 0
                    && e.status == LinkStatus::Blocked
                    && e.block_reason == BlockReason::Switched
                    && e.next_step == 2
            }),
            "must record Blocked(Switched) -> step 2 branch transition: {events:?}"
        );
    }

    #[test]
    fn detect_physical_blitz_is_180_degree_symmetric() {
        let spec = make_init_spec(42);
        let mut eng_h = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let mut eng_a = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        eng_h.state.ball.owner_slot = Some(0);
        eng_a.state.ball.owner_slot = Some(5);

        eng_h.player_harnesses[0].belief.actors[0].active = true;
        eng_h.player_harnesses[0].belief.actors[0].pos_xy = [6.0, 2.0];
        eng_h.player_harnesses[0].belief.actors[5].active = true;
        eng_h.player_harnesses[0].belief.actors[5].pos_xy = [7.0, 2.2];
        eng_h.player_harnesses[0].belief.actors[6].active = true;
        eng_h.player_harnesses[0].belief.actors[6].pos_xy = [6.5, 0.9];

        eng_a.player_harnesses[5].belief.actors[5].active = true;
        eng_a.player_harnesses[5].belief.actors[5].pos_xy = [-6.0, -2.0];
        eng_a.player_harnesses[5].belief.actors[0].active = true;
        eng_a.player_harnesses[5].belief.actors[0].pos_xy = [-7.0, -2.2];
        eng_a.player_harnesses[5].belief.actors[1].active = true;
        eng_a.player_harnesses[5].belief.actors[1].pos_xy = [-6.5, -0.9];

        let bh = eng_h.detect_physical_blitz(0);
        let ba = eng_a.detect_physical_blitz(1);
        assert!(bh.is_some());
        assert!(ba.is_some());
        assert_eq!(bh.unwrap() % 5, ba.unwrap() % 5);
    }

    #[test]
    fn dho_handoff_uses_physical_wingspan_reach_and_chains_at_most_once_per_possession() {
        let spec = make_init_spec(99);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let make_dho_action = |id: u16, name: &str| {
            let mut steps: [Option<CompiledActionStep>; 6] = [None, None, None, None, None, None];
            steps[0] = Some(CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::DhoHandoff { timeout_ds: 20 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::Dho {
                        handler_role: 4,
                        receiver_role: 0,
                        fake_keep: false,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 0,
                branches: [None, None, None],
            });
            CompiledActionTrigger {
                action_id: id,
                name: PlayId::new(name).unwrap(),
                min_shot_clock_ds: 60,
                step_count: 1,
                steps,
            }
        };
        let profile = CompiledSituationalProfile {
            situation: GameSituation::RegularHalfcourt,
            spacing_id: 0,
            action_weights: vec![(0, 1.0), (1, 1.0), (2, 1.0)],
            read_rule_set_id: 0,
            matchup_hunt: None,
            tempo_profile: TempoProfile {
                early_offense_threshold_ds: 160,
                crash_offensive_rebounders: 1,
            },
        };
        let team0 = CompiledTeamGameplan {
            team_id: 0,
            role_defs: vec![],
            situational_profiles: vec![profile],
            defense_gameplan_id: 0,
            defense_situational_overrides: vec![],
            rotation_script: Default::default(),
        };
        let spacing = CompiledSpacingTopology {
            topology_id: 0,
            anchors: [CompiledSpacingAnchor {
                dist_rim_m: 7.2,
                angle_rad: 0.0,
                side_policy: SidePolicy::Center,
                float_radius_m: 0.7,
                role_id: 0,
            }; 5],
            drift_gain: 0.65,
            lift_gain: 0.45,
            fill_behind_gain: 0.55,
        };
        engine.tactical_catalog = Some(CompiledTacticalCatalog {
            spacings: vec![spacing],
            actions: vec![
                make_dho_action(0, "pistol_a"),
                make_dho_action(1, "pistol_b"),
                make_dho_action(2, "pistol_c"),
            ],
            read_rule_sets: vec![],
            team_gameplans: vec![team0],
            role_names: vec![],
        });
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.possession_id = 1;
        engine.state.shot_clock_ds = Some(180);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.position_m = [6.0, 0.0, 1.0];
        engine.state.active_play_id[0] = PlayId::new("pistol_a").unwrap();
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;

        let tc = engine
            .tactical_context(0, GameSituation::RegularHalfcourt)
            .unwrap();
        let h_pos = (0..5).find(|&p| tc.role_bindings[p] == 4).unwrap();
        let r_pos = (0..5).find(|&p| tc.role_bindings[p] == 0).unwrap();
        let h_r = engine.state.team_states[0].active_lineup_slots[h_pos];
        let r_r = engine.state.team_states[0].active_lineup_slots[r_pos];
        let reach = super::super::chain_physics::handoff_reach_m(
            engine.teams[0].players[usize::from(h_r) % 15].physical.wingspan_cm,
            engine.teams[0].players[usize::from(r_r) % 15].physical.wingspan_cm,
        );

        // 1) 超出双方半臂展之和（reach + 1.0m）的远距离传球不得判为手递手完成
        engine.state.players[usize::from(h_r)].x_m = 6.0;
        engine.state.players[usize::from(h_r)].y_m = 0.0;
        engine.state.players[usize::from(r_r)].x_m = 6.0;
        engine.state.players[usize::from(r_r)].y_m = reach + 1.0;
        engine.state.sim_tick = 10;
        engine.state.ball.owner_slot = Some(r_pos as u8);
        engine.state.ball.last_passer_roster_idx = Some(h_r);
        engine.state.ball.last_pass_completed_tick = 10;
        engine.step_tactical_action(0);
        assert_eq!(engine.state.active_play_id[0].as_str(), "pistol_a");
        assert_eq!(engine.state.play_phase_idx[0], 0);

        // 2) 进入双方臂展交接范围（reach - 0.5m）才完成手递手，并最多衔接 1 次二次动作
        engine.state.players[usize::from(r_r)].y_m = (reach - 0.5).max(0.6);
        engine.state.sim_tick = 11;
        engine.state.ball.last_pass_completed_tick = 11;
        engine.step_tactical_action(0);
        let chained_play = engine.state.active_play_id[0];
        assert_ne!(chained_play.as_str(), "pistol_a");
        assert_eq!(engine.play_chain_state(0).chains_this_poss, 1);

        // 3) 二次动作完成后，同一回合内不得再次切第 3 套战术
        engine.state.sim_tick = 12;
        engine.state.ball.last_pass_completed_tick = 12;
        engine.step_tactical_action(0);
        assert_eq!(engine.state.active_play_id[0], chained_play);
    }
}
