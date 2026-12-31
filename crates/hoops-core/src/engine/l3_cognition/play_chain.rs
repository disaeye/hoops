//! 统一战术链路状态机与跃迁遥测（0-alloc 内核，严格 180° 主客对称）。
//!
//! 将 `hoops-spec::tactical_ir` 中编译的 `ActionTriggerSpec / ActionStepSpec / ActionBranchSpec`
//! 提升为一等公民链路状态：
//! - `Pending`：等待进攻进入前场或原语前置收敛
//! - `Active`：原语正在球场物理展开
//! - `Succeeded`：物理通顺达成 `advance_on`，推进下一跳
//! - `Branched`：顺畅阅读防守策略（如沉退、换防、联防）切入反制分支，非阻塞
//! - `Blocked`：被防守在物理上阻断或超时停滞（附精确 `BlockReason` 与 `blocker_slot`）

use serde::{Deserialize, Serialize};

use super::chain_physics::{
    eval_screen_geometry, pass_lane_time_margin_s, rigid_clearance_m, roller_seal_offset_m,
    roller_threatens_rim, BlockReason,
};
use super::harness::PublicCue;
use crate::config_ir::AttrIdx;
use crate::engine::SimulationEngine;
use crate::enums::ROSTER_IDX_NONE;
use crate::tactical_ir::{
    ActiveTacticalContext, CompiledActionStep, CompiledActionTrigger, CompiledCoopPrimitive,
    CompiledStepAdvanceCond,
};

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
    Branched = 4,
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
    pub(crate) fn find_slot_for_role(&self, off_idx: usize, role_bindings: &[u16; 5], role_id: u16) -> Option<usize> {
        (0..5)
            .find(|&p| {
                self.state.team_states[off_idx].active_lineup_slots[p] != ROSTER_IDX_NONE
                    && role_bindings[p] == role_id
            })
            .map(|p| off_idx * 5 + p)
    }

    /// 辅助：获取指定槽位球员的最大无球速度与肩半宽（非激活槽位返回 `None`，零硬编码兜底）。
    pub(crate) fn slot_kinematics(&self, slot: usize) -> Option<(f64, f64)> {
        let team = slot / 5;
        let pos = slot % 5;
        let r = self.state.team_states[team].active_lineup_slots[pos];
        if r == ROSTER_IDX_NONE {
            return None;
        }
        let snap = &self.teams[team].players[usize::from(r) % 15];
        Some((
            crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                &self.tunables,
                snap,
            ),
            snap.physical.shoulder_half_width_m(),
        ))
    }

    /// 辅助：基于球员真实臂展计算单臂横向拦截半径（米）。
    fn slot_deflect_reach_m(&self, slot: usize) -> Option<f64> {
        let team = slot / 5;
        let pos = slot % 5;
        let r = self.state.team_states[team].active_lineup_slots[pos];
        if r == ROSTER_IDX_NONE {
            return None;
        }
        let snap = &self.teams[team].players[usize::from(r) % 15];
        Some(0.5 * snap.physical.wingspan_cm / 100.0)
    }

    /// 辅助：复用 L2 物理层传球速度公式估算指定槽位球员的常规传球速度（m/s）。
    fn slot_pass_speed_mps(&self, slot: usize) -> Option<f64> {
        let team = slot / 5;
        let pos = slot % 5;
        let r = self.state.team_states[team].active_lineup_slots[pos];
        if r == ROSTER_IDX_NONE {
            return None;
        }
        let snap = &self.teams[team].players[usize::from(r) % 15];
        Some(crate::engine::l2_rules::pass_flight::estimate_pass_speed_mps(
            snap.attributes[AttrIdx::PassAccuracy],
            snap.attributes[AttrIdx::Strength],
        ))
    }

    /// 判定某位置是否处于前场外线战术发起区（纯 `CourtGeometry` 推导，NBA/FIBA 自适应、180° 对称）：
    /// 必须位于进攻前场、在底角三分拐点之上（非底角终结点），且不在油漆区内。
    pub(crate) fn is_in_initiation_zone(&self, off_idx: usize, pos_xy: [f64; 2]) -> bool {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let depth = pos_xy[0] * attack_dir;
        if depth <= 0.0 {
            return false;
        }
        let dx_from_endline = self.geom.half_length_m - depth;
        if dx_from_endline <= self.geom.corner_break_dx() {
            return false;
        }
        let in_paint = dx_from_endline <= self.geom.paint_length_m
            && libm::fabs(pos_xy[1]) <= self.geom.paint_width_m * 0.5;
        !in_paint
    }

    /// 判定当前战术步骤是否包含掩护/手递手协作原语。
    #[inline]
    pub(crate) fn step_has_screen_primitive(step: &CompiledActionStep) -> bool {
        step.primitives.iter().flatten().any(|pr| {
            matches!(
                pr,
                CompiledCoopPrimitive::BallScreen { .. }
                    | CompiledCoopPrimitive::OffBallScreen { .. }
                    | CompiledCoopPrimitive::Dho { .. }
            )
        })
    }

    /// 返回步骤指定的持球发起角色（用于 Step 0 发起人门控与二次发起权判定）。
    pub(crate) fn step_onball_initiator_role(step: &CompiledActionStep) -> Option<u16> {
        for prim in step.primitives.iter().flatten() {
            match *prim {
                CompiledCoopPrimitive::BallScreen { handler_role, .. } => {
                    return Some(handler_role);
                }
                CompiledCoopPrimitive::Dho { handler_role, .. } => {
                    return Some(handler_role);
                }
                CompiledCoopPrimitive::GhostSlip {
                    beneficiary_role, ..
                } => {
                    return Some(beneficiary_role);
                }
                _ => {}
            }
        }
        None
    }

    /// 判定当前持球槽位是否具备二次战术发起/叫号权（第一性原理，零槽位/角色硬编码）：
    /// 1) 必须身处前场外线发起区（非油漆区/底角终结点）；
    /// 2) 必须是本队场上组织能力最高的主控（`BallHandle + PassVision + PassAccuracy`），
    ///    或是当前战术起手步明确指定的持球发起/策应轴心角色。
    pub(crate) fn slot_can_initiate_play(
        &self,
        off_idx: usize,
        owner_slot: usize,
        context: &ActiveTacticalContext,
        current_action: Option<&CompiledActionTrigger>,
    ) -> bool {
        let pos = owner_slot % 5;
        let owner_r = self.state.team_states[off_idx].active_lineup_slots[pos];
        if owner_r == ROSTER_IDX_NONE {
            return false;
        }
        let op = &self.state.players[usize::from(owner_r)];
        if !self.is_in_initiation_zone(off_idx, [op.x_m, op.y_m]) {
            return false;
        }
        let owner_role = context.role_bindings[pos];
        if let Some(action) = current_action {
            if let Some(step0) = action.steps[0].as_ref() {
                for prim in step0.primitives.iter().flatten() {
                    let is_step0_hub = match *prim {
                        CompiledCoopPrimitive::BallScreen { handler_role, .. } => {
                            owner_role == handler_role
                        }
                        CompiledCoopPrimitive::Dho { handler_role, .. } => {
                            owner_role == handler_role
                        }
                        CompiledCoopPrimitive::GhostSlip {
                            beneficiary_role, ..
                        } => owner_role == beneficiary_role,
                        _ => false,
                    };
                    if is_step0_hub {
                        return true;
                    }
                }
            }
        }
        // 否则仅允许本队当前在场组织能力最高的主控发起二次战术
        let playmaking_score = |r: u8| -> u16 {
            let snap = &self.teams[off_idx].players[usize::from(r) % 15];
            u16::from(snap.attributes[AttrIdx::BallHandle])
                + u16::from(snap.attributes[AttrIdx::PassVision])
                + u16::from(snap.attributes[AttrIdx::PassAccuracy])
        };
        let my_score = playmaking_score(owner_r);
        let mut max_score = my_score;
        for &r in &self.state.team_states[off_idx].active_lineup_slots {
            if r != ROSTER_IDX_NONE {
                max_score = max_score.max(playmaking_score(r));
            }
        }
        my_score == max_score
    }

    /// 基于纯公开 `WorldBelief` 与 `CourtGeometry` 观测对手是否落位联防（零读取对手私有 `CoachIntent`）。
    ///
    /// 篮球第一性原理：当至少 4 名防守人收缩在三分线内构成区域壳，且其中至少 3 名防守人
    /// 与最近进攻人的距离超过自身一步扑防半径（即守区域而非贴人）时，进攻方公开识别为联防。
    pub(crate) fn observe_zone_shell_from_belief(&self, off_idx: usize) -> bool {
        let def_idx = 1 - off_idx;
        let observer_slot = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx)
            .or_else(|| {
                (0..5)
                    .find(|&p| {
                        self.state.team_states[off_idx].active_lineup_slots[p] != ROSTER_IDX_NONE
                    })
                    .map(|p| off_idx * 5 + p)
            });
        let Some(obs_slot) = observer_slot else {
            return false;
        };
        let belief = &self.player_harnesses[obs_slot].belief;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);

        let mut fc_defenders = 0u8;
        let mut inside_arc = 0u8;
        let mut detached_zone_defenders = 0u8;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active || ds.pos_xy[0] * attack_dir <= 0.0 {
                continue;
            }
            fc_defenders += 1;
            let def_rim_dist = libm::hypot(ds.pos_xy[0] - rim_xy.0, ds.pos_xy[1] - rim_xy.1);
            if def_rim_dist <= self.geom.three_arc_radius_m {
                inside_arc += 1;
                let mut nearest_off = f64::INFINITY;
                for o_pos in 0..5 {
                    let o_slot = off_idx * 5 + o_pos;
                    let os = &belief.actors[o_slot];
                    if !os.active {
                        continue;
                    }
                    let d = libm::hypot(ds.pos_xy[0] - os.pos_xy[0], ds.pos_xy[1] - os.pos_xy[1]);
                    if d < nearest_off {
                        nearest_off = d;
                    }
                }
                let step_reach = self
                    .slot_kinematics(d_slot)
                    .map(|(v, _)| v * super::chain_physics::ONE_STEP_REACTION_S)
                    .unwrap_or(0.0);
                if step_reach > 0.0 && nearest_off > step_reach {
                    detached_zone_defenders += 1;
                }
            }
        }
        fc_defenders >= 4 && inside_arc >= 4 && detached_zone_defenders >= 3
    }

    /// 基于纯公开 `WorldBelief` 与球场状态观测对手是否实施全场紧逼（零读取对手私有 `CoachIntent`）。
    pub(crate) fn observe_full_court_press_from_belief(&self, off_idx: usize) -> bool {
        let def_idx = 1 - off_idx;
        if self.state.full_court_press[def_idx] {
            return true;
        }
        if self.state.ball_in_frontcourt {
            return false;
        }
        let observer_slot = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx)
            .or_else(|| {
                (0..5)
                    .find(|&p| {
                        self.state.team_states[off_idx].active_lineup_slots[p] != ROSTER_IDX_NONE
                    })
                    .map(|p| off_idx * 5 + p)
            });
        let Some(obs_slot) = observer_slot else {
            return false;
        };
        let belief = &self.player_harnesses[obs_slot].belief;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let mut backcourt_pressers = 0u8;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if ds.active && ds.pos_xy[0] * attack_dir < 0.0 {
                backcourt_pressers += 1;
            }
        }
        backcourt_pressers >= 2
    }

    /// 估算从当前持球人把球传到 `target_slot` 所需的物理传球飞行与接球稳态 tick 数（零硬编码兜底）。
    pub(crate) fn physical_entry_pass_eta_ds(
        &self,
        off_idx: usize,
        target_slot: usize,
        cap_ds: u8,
    ) -> u16 {
        if self.state.ball.owner_slot == Some(target_slot as u8) {
            return 0;
        }
        let target_r = self.state.team_states[off_idx].active_lineup_slots[target_slot % 5];
        if target_r == ROSTER_IDX_NONE {
            return 0;
        }
        let tp = &self.state.players[usize::from(target_r)];
        let Some((from_xy, pass_speed)) = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx)
            .and_then(|owner_slot| {
                let owner_r = self.state.team_states[off_idx].active_lineup_slots[owner_slot % 5];
                if owner_r == ROSTER_IDX_NONE {
                    return None;
                }
                let op = &self.state.players[usize::from(owner_r)];
                let v = self.slot_pass_speed_mps(owner_slot)?;
                Some(([op.x_m, op.y_m], v))
            })
            .or_else(|| {
                let v = self.slot_pass_speed_mps(target_slot)?;
                Some(([self.state.ball.position_m[0], self.state.ball.position_m[1]], v))
            })
        else {
            return 0;
        };
        let dist = libm::hypot(tp.x_m - from_xy[0], tp.y_m - from_xy[1]);
        // 至少计入 2 tick（传球出手 + 接球稳态）
        u16::from(super::chain_physics::kinematic_eta_ticks(
            dist, pass_speed, 2, cap_ds,
        ))
    }

    /// 由当前步骤原语与球员真实位置、速度、臂展、传球速度推导物理到位所需时间（单位 ds，0-alloc）。
    /// 避免在协同双方尚未物理跑达交汇点或传球尚未完成时就因静态短超时被误判为停滞。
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
                    let Some((r_speed, _)) = self.slot_kinematics(r_slot) else {
                        continue;
                    };
                    let travel_eta = u16::from(super::chain_physics::kinematic_eta_ticks(
                        (dist - reach).max(0.0),
                        r_speed,
                        0,
                        cap_ds,
                    ));
                    let entry_overhead = self.physical_entry_pass_eta_ds(off_idx, h_slot, cap_ds);
                    max_eta_ds =
                        max_eta_ds.max((travel_eta + entry_overhead).min(u16::from(cap_ds)));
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
                    let (Some((s_speed, s_hw)), Some((_, h_hw))) =
                        (self.slot_kinematics(s_slot), self.slot_kinematics(h_slot))
                    else {
                        continue;
                    };
                    let clearance = super::chain_physics::rigid_clearance_m(h_hw, s_hw);
                    let dist = libm::hypot(hp.x_m - sp.x_m, hp.y_m - sp.y_m);
                    let travel_eta = u16::from(super::chain_physics::kinematic_eta_ticks(
                        (dist - clearance).max(0.0),
                        s_speed,
                        0,
                        cap_ds,
                    ));
                    let entry_overhead = self.physical_entry_pass_eta_ds(off_idx, h_slot, cap_ds);
                    max_eta_ds =
                        max_eta_ds.max((travel_eta + entry_overhead).min(u16::from(cap_ds)));
                }
                CompiledCoopPrimitive::OffBallScreen {
                    screener_role,
                    beneficiary_role,
                    ..
                } => {
                    let (Some(b_slot), Some(s_slot)) = (
                        self.find_slot_for_role(off_idx, role_bindings, beneficiary_role),
                        self.find_slot_for_role(off_idx, role_bindings, screener_role),
                    ) else {
                        continue;
                    };
                    let br = self.state.team_states[off_idx].active_lineup_slots[b_slot % 5];
                    let sr = self.state.team_states[off_idx].active_lineup_slots[s_slot % 5];
                    if br == ROSTER_IDX_NONE || sr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let bp = &self.state.players[usize::from(br)];
                    let sp = &self.state.players[usize::from(sr)];
                    let (Some((s_speed, s_hw)), Some((_, b_hw))) =
                        (self.slot_kinematics(s_slot), self.slot_kinematics(b_slot))
                    else {
                        continue;
                    };
                    let clearance = super::chain_physics::rigid_clearance_m(b_hw, s_hw);
                    let dist = libm::hypot(bp.x_m - sp.x_m, bp.y_m - sp.y_m);
                    let travel_eta = u16::from(super::chain_physics::kinematic_eta_ticks(
                        (dist - clearance).max(0.0),
                        s_speed,
                        0,
                        cap_ds,
                    ));
                    max_eta_ds = max_eta_ds.max(travel_eta);
                }
                CompiledCoopPrimitive::PostSeal { actor_role, .. } => {
                    let Some(a_slot) = self.find_slot_for_role(off_idx, role_bindings, actor_role)
                    else {
                        continue;
                    };
                    let entry_eta = self.physical_entry_pass_eta_ds(off_idx, a_slot, cap_ds);
                    max_eta_ds = max_eta_ds.max(entry_eta);
                }
                _ => {}
            }
        }
        if let CompiledStepAdvanceCond::PassCompleted { role_id, .. } = step.advance_on {
            if let Some(recv_slot) = self.find_slot_for_role(off_idx, role_bindings, role_id) {
                let pass_eta = self.physical_entry_pass_eta_ds(off_idx, recv_slot, cap_ds);
                max_eta_ds = max_eta_ds.max(pass_eta);
            }
        }
        max_eta_ds
    }

    /// 基于第一性原理物理量判定当前持球人是否遭遇防守夹击（`BlockReason::Blitzed`）。
    ///
    /// 当至少两名防守人同时位于持球人 3 倍双人刚体接触跨度内，且该防守人确实面向持球人施压
    /// （位于 2 倍贴身包络内，或比任何其他激活进攻队友更靠近持球人，排除无球追防人路过误判）时，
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
        let (_, h_hw) = self.slot_kinematics(owner_slot)?;
        let mut close_count = 0u8;
        let mut closest_slot = 0xFFu8;
        let mut closest_d = f64::INFINITY;
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = &belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let Some((_, d_hw)) = self.slot_kinematics(d_slot) else {
                continue;
            };
            let clearance = rigid_clearance_m(h_hw, d_hw);
            let trap_envelope = clearance * 3.0;
            let d = libm::hypot(ds.pos_xy[0] - hxy[0], ds.pos_xy[1] - hxy[1]);
            if d > trap_envelope {
                continue;
            }
            // 若防守人不在紧贴包络内，则要求其比任何其他进攻队友都更靠近持球人（避免追无球掩护/空切路过误判）
            let tight_trap = d <= clearance * 2.0;
            let guarding_handler = tight_trap || {
                let mut closer_to_other = false;
                for o_pos in 0..5 {
                    let o_slot = off_idx * 5 + o_pos;
                    if o_slot == owner_slot || !belief.actors[o_slot].active {
                        continue;
                    }
                    let oxy = belief.actors[o_slot].pos_xy;
                    let d_other = libm::hypot(ds.pos_xy[0] - oxy[0], ds.pos_xy[1] - oxy[1]);
                    if d_other < d {
                        closer_to_other = true;
                        break;
                    }
                }
                !closer_to_other
            };
            if guarding_handler {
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
        let is_screen_step = Self::step_has_screen_primitive(step);

        // 1. 夹击最高优先（仅采信真实双人物理包夹，或在掩护步采信公开夹击观测）
        if let Some(blitzer) = self.detect_physical_blitz(off_idx) {
            return (BlockReason::Blitzed, blitzer);
        }
        if is_screen_step && self.intent.observed_coverage[off_idx] == 3 {
            return (BlockReason::Blitzed, 0xFF);
        }

        // 2. 传球 / 手递手 / 低位喂球环节：用真实传球速度与真实臂展截断半径计算 Δt_pass
        let pass_target_role = match step.advance_on {
            CompiledStepAdvanceCond::PassCompleted { role_id, .. } => Some(role_id),
            _ => step.primitives.iter().flatten().find_map(|pr| match *pr {
                CompiledCoopPrimitive::Dho { receiver_role, .. } => Some(receiver_role),
                CompiledCoopPrimitive::PostSeal { actor_role, .. } => Some(actor_role),
                _ => None,
            }),
        };
        if let Some(target_role) = pass_target_role {
            if let (Some(owner_slot), Some(recv_slot)) = (
                self.state
                    .ball
                    .owner_slot
                    .map(usize::from)
                    .filter(|&s| s < 10 && s / 5 == off_idx),
                self.find_slot_for_role(off_idx, role_bindings, target_role),
            ) {
                if owner_slot != recv_slot {
                    if let Some(pass_speed) = self.slot_pass_speed_mps(owner_slot) {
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
                            let (Some((d_v, _)), Some(deflect_reach)) = (
                                self.slot_kinematics(d_slot),
                                self.slot_deflect_reach_m(d_slot),
                            ) else {
                                continue;
                            };
                            let margin = pass_lane_time_margin_s(
                                p_xy,
                                t_xy,
                                pass_speed,
                                ds.pos_xy,
                                d_v,
                                deflect_reach,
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
            }
        }

        // 3. 掩护环节（持球/无球掩护）：用 eval_screen_geometry 归因 Dropped / Switched 并定位对应防守人
        let mut screen_eval_checked = false;
        let mut any_screen_in_geometry = false;
        for prim in step.primitives.iter().flatten() {
            let screen_pair = match *prim {
                CompiledCoopPrimitive::BallScreen {
                    handler_role,
                    screener_role,
                    ..
                } => Some((handler_role, screener_role)),
                CompiledCoopPrimitive::OffBallScreen {
                    beneficiary_role,
                    screener_role,
                    ..
                } => Some((beneficiary_role, screener_role)),
                _ => None,
            };
            if let Some((b_role, s_role)) = screen_pair {
                if let (Some(h_slot), Some(s_slot)) = (
                    self.find_slot_for_role(off_idx, role_bindings, b_role),
                    self.find_slot_for_role(off_idx, role_bindings, s_role),
                ) {
                    let (Some((h_v, _)), Some((_, s_hw))) =
                        (self.slot_kinematics(h_slot), self.slot_kinematics(s_slot))
                    else {
                        continue;
                    };
                    let belief = &self.player_harnesses[h_slot].belief;
                    let h_xy = belief.actors[h_slot].pos_xy;
                    let s_xy = belief.actors[s_slot].pos_xy;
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
                        if let Some((d_v, d_hw)) = self.slot_kinematics(usize::from(best_def_slot))
                        {
                            screen_eval_checked = true;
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
                            if eval.can_plant {
                                any_screen_in_geometry = true;
                                if eval.block_reason != BlockReason::None {
                                    return (eval.block_reason, best_def_slot);
                                }
                                if self.intent.observed_coverage[off_idx] == 2 {
                                    return (BlockReason::Switched, best_def_slot);
                                }
                                if self.intent.observed_coverage[off_idx] == 1 {
                                    return (BlockReason::Dropped, best_def_slot);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4. 顺下被弱侧协防 Tag 截断检查（仅限当前步骤参与顺下/空切/卡位的角色，严格使用 roller_seal_offset_m）
        for o_pos in 0..5 {
            let o_role = role_bindings[o_pos];
            let is_step_roller = step.primitives.iter().flatten().any(|pr| {
                matches!(
                    *pr,
                    CompiledCoopPrimitive::BallScreen { screener_role, .. } if screener_role == o_role
                ) || matches!(
                    *pr,
                    CompiledCoopPrimitive::GhostSlip { actor_role, .. }
                        | CompiledCoopPrimitive::PostSeal { actor_role, .. }
                        if actor_role == o_role
                )
            });
            if !is_step_roller {
                continue;
            }
            let o_slot = off_idx * 5 + o_pos;
            let o_belief = &self.player_harnesses[o_slot].belief;
            if o_belief.actors[o_slot].signal_cue != PublicCue::SlipOrRoll as u8 {
                continue;
            }
            let r_xy = o_belief.actors[o_slot].pos_xy;
            let Some((r_v, r_hw)) = self.slot_kinematics(o_slot) else {
                continue;
            };
            for d_pos in 0..5 {
                let d_slot = def_idx * 5 + d_pos;
                let ds = &o_belief.actors[d_slot];
                if !ds.active {
                    continue;
                }
                let Some((d_v, d_hw)) = self.slot_kinematics(d_slot) else {
                    continue;
                };
                let tag_off = roller_seal_offset_m(d_hw, r_hw);
                if roller_threatens_rim(r_xy, r_v, rim_xy, ds.pos_xy, d_v, tag_off)
                    && libm::hypot(ds.pos_xy[0] - r_xy[0], ds.pos_xy[1] - r_xy[1]) <= tag_off
                {
                    return (BlockReason::Tagged, d_slot as u8);
                }
            }
        }

        // 5. 仅在掩护步骤且掩护已实际进入几何落位（或未执行掩护几何校验）时允许回退到公开挡拆防守观测；
        //    若掩护人根本未到达掩护几何（!any_screen_in_geometry），严禁用陈旧粘性标签误判为换防/沉退
        if is_screen_step && (!screen_eval_checked || any_screen_in_geometry) {
            if self.intent.observed_coverage[off_idx] == 2 {
                return (BlockReason::Switched, 0xFF);
            }
            if self.intent.observed_coverage[off_idx] == 1 {
                return (BlockReason::Dropped, 0xFF);
            }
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
    #[test]
    fn non_initiator_in_corner_or_paint_cannot_hijack_secondary_play() {
        let spec = make_init_spec(77);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let make_simple = |id: u16, name: &str| {
            let mut steps: [Option<CompiledActionStep>; MAX_ACTION_STEPS] = [const { None }; MAX_ACTION_STEPS];
            steps[0] = Some(CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::TimeoutDs { ds: 1 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::BallScreen {
                        handler_role: 0,
                        screener_role: 4,
                        side: ScreenDirection::TowardMiddle,
                        roll_bias: 0.6,
                        pop_bias: 0.4,
                        angle_bias_rad: 0.0,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 0,
                branches: [None; crate::tactical_ir::MAX_STEP_BRANCHES],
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
            action_weights: vec![(0, 1.0), (1, 1.0)],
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
            actions: vec![make_simple(0, "horns_a"), make_simple(1, "horns_b")],
            read_rule_sets: vec![],
            team_gameplans: vec![team0],
            role_names: vec![],
        });
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.possession_id = 5;
        engine.state.shot_clock_ds = Some(180);
        engine.state.ball_in_frontcourt = true;
        engine.state.active_play_id[0] = PlayId::new("horns_a").unwrap();
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;

        // 1) 让非主控（槽位 4 大个）站在油漆区内持球，Step 0 完成后应记为 Succeeded，但绝不允许原地乱换战术
        let big_r = usize::from(engine.state.team_states[0].active_lineup_slots[4]);
        engine.state.players[big_r].x_m = engine.geom.half_length_m - 2.0;
        engine.state.players[big_r].y_m = 0.5;
        engine.state.ball.owner_slot = Some(4);
        engine.step_tactical_action(0);
        assert_eq!(engine.state.active_play_id[0].as_str(), "horns_a");
        assert!(
            engine
                .chain_events()
                .iter()
                .any(|e| e.step_idx == 0 && e.status == LinkStatus::Succeeded),
            "TimeoutDs completing its duration must record Succeeded, not Blocked"
        );

        // 2) 主控（槽位 0）在底角三分线外（非外线发起区）持球，也不应原地重抽战术
        let pg_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.players[pg_r].x_m = engine.geom.half_length_m - 1.5;
        engine.state.players[pg_r].y_m = engine.geom.corner_three_dist_m + 0.3;
        engine.state.ball.owner_slot = Some(0);
        engine.step_tactical_action(0);
        assert_eq!(engine.state.active_play_id[0].as_str(), "horns_a");

        // 3) 主控回到弧顶发起区持球，才合法衔接二次战术
        engine.state.players[pg_r].x_m = 5.5;
        engine.state.players[pg_r].y_m = 0.0;
        engine.step_tactical_action(0);
        assert_eq!(engine.state.active_play_id[0].as_str(), "horns_b");
    }

    #[test]
    fn screen_contact_succeeds_on_clean_drop_plane_clear_and_ignores_unrelated_screen() {
        let spec = make_init_spec(88);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let mut steps: [Option<CompiledActionStep>; MAX_ACTION_STEPS] = [const { None }; MAX_ACTION_STEPS];
        steps[0] = Some(CompiledActionStep {
            advance_on: CompiledStepAdvanceCond::ScreenContact { timeout_ds: 20 },
            primitive_count: 1,
            primitives: [
                Some(CompiledCoopPrimitive::BallScreen {
                    handler_role: 0,
                    screener_role: 4,
                    side: ScreenDirection::TowardMiddle,
                    roll_bias: 0.7,
                    pop_bias: 0.3,
                    angle_bias_rad: 0.0,
                }),
                None,
            ],
            default_next: ACTION_STEP_TERMINAL,
            branch_count: 0,
            branches: [None; crate::tactical_ir::MAX_STEP_BRANCHES],
        });
        let action = CompiledActionTrigger {
            action_id: 0,
            name: PlayId::new("drop_clear_pnr").unwrap(),
            min_shot_clock_ds: 40,
            step_count: 1,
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
        engine.state.active_play_id[0] = PlayId::new("drop_clear_pnr").unwrap();
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;

        let tc = engine
            .tactical_context(0, GameSituation::RegularHalfcourt)
            .unwrap();
        let h_pos = (0..5).find(|&p| tc.role_bindings[p] == 0).unwrap();
        let s_pos = (0..5).find(|&p| tc.role_bindings[p] == 4).unwrap();
        let other_pos = (0..5).find(|&p| p != h_pos && p != s_pos).unwrap();
        let h_r = engine.state.team_states[0].active_lineup_slots[h_pos];
        let s_r = engine.state.team_states[0].active_lineup_slots[s_pos];
        let other_r = engine.state.team_states[0].active_lineup_slots[other_pos];
        engine.state.ball.owner_slot = Some(h_pos as u8);

        // 1) 无关球员的掩护碰撞不得提前推进指定角色步骤
        engine.screen_observations[other_pos] = Some(crate::engine::l1_physics::screens::ScreenObservation {
            screener: other_r,
            beneficiary: h_r,
            defender: engine.state.team_states[1].active_lineup_slots[0],
            ready: true,
            contact: true,
            used: true,
            on_ball: true,
        });
        engine.step_tactical_action(0);
        assert_eq!(engine.state.play_phase_idx[0], 0);

        // 2) 指定掩护人立定（无碰撞，模拟防守沉退/绕后），持球人越过掩护平面向篮筐推进 -> 正常 Succeeded
        engine.screen_observations[other_pos] = None;
        engine.state.players[usize::from(s_r)].x_m = 6.5;
        engine.state.players[usize::from(s_r)].y_m = 1.0;
        engine.state.players[usize::from(h_r)].x_m = 7.4;
        engine.state.players[usize::from(h_r)].y_m = 0.8;
        engine.state.players[usize::from(h_r)].vx_m_s = 3.5;
        engine.state.players[usize::from(h_r)].vy_m_s = -0.3;
        engine.screen_observations[s_pos] = Some(crate::engine::l1_physics::screens::ScreenObservation {
            screener: s_r,
            beneficiary: h_r,
            defender: engine.state.team_states[1].active_lineup_slots[0],
            ready: true,
            contact: false,
            used: false,
            on_ball: true,
        });
        engine.step_tactical_action(0);
        assert_eq!(engine.state.play_phase_idx[0], 1);
        assert!(
            engine
                .chain_events()
                .iter()
                .any(|e| e.step_idx == 0 && e.status == LinkStatus::Succeeded),
            "clean under/drop screen clear must succeed rather than stall as Blocked"
        );
    }

    #[test]
    fn zone_branch_uses_public_belief_not_opponent_coach_intent() {
        let spec = make_init_spec(55);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.owner_slot = Some(0);
        // 确认即使对手私有 CoachIntent 不是联防，只要公开 WorldBelief 中防线呈紧凑区域壳即可观测到联防
        let belief = &mut engine.player_harnesses[0].belief;
        let off_xy = [
            [4.5, 0.0],
            [6.5, 6.2],
            [6.5, -6.2],
            [12.5, 6.8],
            [12.5, -6.8],
        ];
        for (p, &xy) in off_xy.iter().enumerate() {
            belief.actors[p].active = true;
            belief.actors[p].pos_xy = xy;
        }
        // 2-3 区域壳：5 名防守人全部收缩在三分线内且远离外线 5-out 射手
        let zone_def_xy = [
            [8.2, 1.8],
            [8.2, -1.8],
            [10.8, 3.0],
            [11.2, 0.0],
            [10.8, -3.0],
        ];
        for (p, &xy) in zone_def_xy.iter().enumerate() {
            belief.actors[5 + p].active = true;
            belief.actors[5 + p].pos_xy = xy;
        }
        assert!(engine.observe_zone_shell_from_belief(0));

        // 若防守人改为人盯人紧贴各自对位，则不得误判为联防
        for (p, &xy) in off_xy.iter().enumerate() {
            engine.player_harnesses[0].belief.actors[5 + p].pos_xy = [xy[0] + 0.8, xy[1]];
        }
        assert!(!engine.observe_zone_shell_from_belief(0));
    }

    #[test]
    fn offball_defender_glued_to_teammate_does_not_false_positive_as_blitz() {
        let spec = make_init_spec(66);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        engine.state.ball.owner_slot = Some(0);
        let b = &mut engine.player_harnesses[0].belief;
        // 持球人在 (6.0, 0.0)，主防人 5 在 (7.0, 0.0)
        b.actors[0].active = true;
        b.actors[0].pos_xy = [6.0, 0.0];
        b.actors[5].active = true;
        b.actors[5].pos_xy = [7.0, 0.0];
        // 队友 1（无球掩护/空切路过）在 (6.0, 1.65)，其追防人 6 紧贴队友 1 在 (6.0, 1.55)（距持球人 1.55m > 2*clearance 且更靠近队友 1）
        b.actors[1].active = true;
        b.actors[1].pos_xy = [6.0, 1.65];
        b.actors[6].active = true;
        b.actors[6].pos_xy = [6.0, 1.55];
        assert!(
            engine.detect_physical_blitz(0).is_none(),
            "defender tightly guarding an off-ball teammate must not trigger false blitz"
        );
    }
    #[test]
    fn initiation_zone_and_zone_shell_observation_are_180_degree_symmetric() {
        let spec = make_init_spec(91);
        let mut eng_h = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let mut eng_a = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        eng_h.state.game_phase = GamePhase::LiveBall;
        eng_a.state.game_phase = GamePhase::LiveBall;

        // 弧顶外线发起区 / 油漆区 / 底角在 Home(0) 与 Away(1) 180° 镜像下完全一致
        let probes = [
            ([5.5, 0.0], true),
            ([eng_h.geom.half_length_m - 2.0, 0.4], false),
            (
                [eng_h.geom.half_length_m - 1.5, eng_h.geom.corner_three_dist_m + 0.3],
                false,
            ),
            ([-4.0, 0.0], false),
        ];
        for (xy, expected) in probes {
            assert_eq!(eng_h.is_in_initiation_zone(0, xy), expected);
            assert_eq!(eng_a.is_in_initiation_zone(1, [-xy[0], -xy[1]]), expected);
        }

        // 联防公开观测在 Home(0) 与 Away(1) 180° 镜像下完全一致
        eng_h.state.ball.owner_slot = Some(0);
        eng_a.state.ball.owner_slot = Some(5);
        let off_xy = [
            [4.5, 0.0],
            [6.5, 6.2],
            [6.5, -6.2],
            [12.5, 6.8],
            [12.5, -6.8],
        ];
        let zone_def_xy = [
            [8.2, 1.8],
            [8.2, -1.8],
            [10.8, 3.0],
            [11.2, 0.0],
            [10.8, -3.0],
        ];
        for p_idx in 0..5 {
            eng_h.player_harnesses[0].belief.actors[p_idx].active = true;
            eng_h.player_harnesses[0].belief.actors[p_idx].pos_xy = off_xy[p_idx];
            eng_h.player_harnesses[0].belief.actors[5 + p_idx].active = true;
            eng_h.player_harnesses[0].belief.actors[5 + p_idx].pos_xy = zone_def_xy[p_idx];

            eng_a.player_harnesses[5].belief.actors[5 + p_idx].active = true;
            eng_a.player_harnesses[5].belief.actors[5 + p_idx].pos_xy =
                [-off_xy[p_idx][0], -off_xy[p_idx][1]];
            eng_a.player_harnesses[5].belief.actors[p_idx].active = true;
            eng_a.player_harnesses[5].belief.actors[p_idx].pos_xy =
                [-zone_def_xy[p_idx][0], -zone_def_xy[p_idx][1]];
        }
        assert!(eng_h.observe_zone_shell_from_belief(0));
        assert!(eng_a.observe_zone_shell_from_belief(1));
    }

    #[test]
    fn early_branch_distinguishes_branched_read_from_blocked_blitz() {
        let spec = make_init_spec(92);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let make_branch_action = |branch_cond: BranchCondition| {
            let mut branches = [None; crate::tactical_ir::MAX_STEP_BRANCHES];
            branches[0] = Some(CompiledActionBranch {
                when: branch_cond,
                next_step: 1,
            });
            let mut steps: [Option<CompiledActionStep>; MAX_ACTION_STEPS] =
                [const { None }; MAX_ACTION_STEPS];
            steps[0] = Some(CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::ScreenContact { timeout_ds: 25 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::BallScreen {
                        handler_role: 0,
                        screener_role: 4,
                        side: ScreenDirection::TowardMiddle,
                        roll_bias: 0.7,
                        pop_bias: 0.3,
                        angle_bias_rad: 0.0,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 1,
                branches,
            });
            steps[1] = Some(CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::TimeoutDs { ds: 5 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::PostSeal {
                        actor_role: 4,
                        target_role: 0,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 0,
                branches: [None; crate::tactical_ir::MAX_STEP_BRANCHES],
            });
            CompiledActionTrigger {
                action_id: 0,
                name: PlayId::new("early_branch_pnr").unwrap(),
                min_shot_clock_ds: 40,
                step_count: 2,
                steps,
            }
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
            spacings: vec![spacing.clone()],
            actions: vec![make_branch_action(BranchCondition::DefenseSwitch)],
            read_rule_sets: vec![],
            team_gameplans: vec![team0.clone()],
            role_names: vec![],
        });
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.active_play_id[0] = PlayId::new("early_branch_pnr").unwrap();
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;

        let tc = engine
            .tactical_context(0, GameSituation::RegularHalfcourt)
            .unwrap();
        let h_pos = (0..5).find(|&p| tc.role_bindings[p] == 0).unwrap();
        let s_pos = (0..5).find(|&p| tc.role_bindings[p] == 4).unwrap();
        let h_r = engine.state.team_states[0].active_lineup_slots[h_pos];
        let s_r = engine.state.team_states[0].active_lineup_slots[s_pos];
        engine.state.ball.owner_slot = Some(h_pos as u8);
        engine.state.players[usize::from(h_r)].x_m = 5.5;
        engine.state.players[usize::from(h_r)].y_m = 0.5;
        engine.state.players[usize::from(s_r)].x_m = 6.2;
        engine.state.players[usize::from(s_r)].y_m = 0.5;

        // 1) 掩护就绪且识别到换防 -> 未超时即提前切分支，且记为 LinkStatus::Branched（非 Blocked）
        engine.intent.observed_coverage[0] = 2;
        engine.screen_observations[s_pos] = Some(crate::engine::l1_physics::screens::ScreenObservation {
            screener: s_r,
            beneficiary: h_r,
            defender: engine.state.team_states[1].active_lineup_slots[0],
            ready: true,
            contact: false,
            used: false,
            on_ball: true,
        });
        engine.step_tactical_action(0);
        assert_eq!(engine.state.play_phase_idx[0], 1);
        assert!(
            engine.chain_events().iter().any(|e| {
                e.step_idx == 0
                    && e.status == LinkStatus::Branched
                    && e.block_reason == BlockReason::Switched
                    && e.next_step == 1
            }),
            "smooth early switch read must record LinkStatus::Branched"
        );

        // 2) 物理双人夹击 -> 未超时即提前切分支，且记为 LinkStatus::Blocked(Blitzed)
        engine.tactical_catalog = Some(CompiledTacticalCatalog {
            spacings: vec![spacing],
            actions: vec![make_branch_action(BranchCondition::DefenseBlitz)],
            read_rule_sets: vec![],
            team_gameplans: vec![team0],
            role_names: vec![],
        });
        engine.chain_events.clear();
        engine.screen_observations[s_pos] = None;
        engine.intent.observed_coverage[0] = crate::intent_state::SELF_COACH_NONE;
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        let b = &mut engine.player_harnesses[h_pos].belief;
        b.actors[h_pos].active = true;
        b.actors[h_pos].pos_xy = [5.5, 0.5];
        b.actors[5].active = true;
        b.actors[5].pos_xy = [6.3, 0.6];
        b.actors[6].active = true;
        b.actors[6].pos_xy = [5.8, -0.3];
        engine.step_tactical_action(0);
        assert_eq!(engine.state.play_phase_idx[0], 1);
        assert!(
            engine.chain_events().iter().any(|e| {
                e.step_idx == 0
                    && e.status == LinkStatus::Blocked
                    && e.block_reason == BlockReason::Blitzed
                    && e.next_step == 1
            }),
            "physical blitz trap must trigger early LinkStatus::Blocked(Blitzed)"
        );
    }

    #[test]
    fn setup_eta_covers_offball_screen_post_seal_and_pass_completed() {
        let spec = make_init_spec(93);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let bindings = [0u16, 1, 2, 3, 4];
        for p in 0..5 {
            let r = usize::from(engine.state.team_states[0].active_lineup_slots[p]);
            engine.state.players[r].x_m = 2.0 + p as f64 * 2.2;
            engine.state.players[r].y_m = (p as f64 - 2.0) * 2.0;
        }
        engine.state.ball.owner_slot = Some(0);

        let offball_step = CompiledActionStep {
            advance_on: CompiledStepAdvanceCond::ScreenPlanted { timeout_ds: 5 },
            primitive_count: 1,
            primitives: [
                Some(CompiledCoopPrimitive::OffBallScreen {
                    screener_role: 4,
                    beneficiary_role: 1,
                    style: crate::tactical_ir::OffBallScreenStyle::PinDown,
                }),
                None,
            ],
            default_next: ACTION_STEP_TERMINAL,
            branch_count: 0,
            branches: [None; crate::tactical_ir::MAX_STEP_BRANCHES],
        };
        assert!(engine.step_physical_setup_eta_ds(0, &offball_step, &bindings) > 0);

        let pass_step = CompiledActionStep {
            advance_on: CompiledStepAdvanceCond::PassCompleted {
                role_id: 3,
                timeout_ds: 5,
            },
            primitive_count: 1,
            primitives: [
                Some(CompiledCoopPrimitive::PostSeal {
                    actor_role: 3,
                    target_role: 0,
                }),
                None,
            ],
            default_next: ACTION_STEP_TERMINAL,
            branch_count: 0,
            branches: [None; crate::tactical_ir::MAX_STEP_BRANCHES],
        };
        assert!(engine.step_physical_setup_eta_ds(0, &pass_step, &bindings) >= 2);
    }

    #[test]
    fn diagnose_step_block_does_not_attribute_sticky_switch_when_screener_not_in_geometry() {
        let spec = make_init_spec(94);
        for (off_idx, sgn) in [(0usize, 1.0_f64), (1usize, -1.0_f64)] {
            let def_idx = 1 - off_idx;
            let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
            let bindings = [0u16, 1, 2, 3, 4];
            let h_slot = off_idx * 5;
            let s_slot = off_idx * 5 + 4;
            let d_slot = def_idx * 5;
            engine.state.ball.owner_slot = Some(h_slot as u8);
            // 残留陈旧换防观测标签，但掩护人远在 6m 外根本未进入掩护几何
            engine.intent.observed_coverage[off_idx] = 2;
            let b = &mut engine.player_harnesses[h_slot].belief;
            b.actors[h_slot].active = true;
            b.actors[h_slot].pos_xy = [sgn * 5.5, sgn * 1.0];
            b.actors[s_slot].active = true;
            b.actors[s_slot].pos_xy = [sgn * 9.5, -sgn * 4.5];
            b.actors[d_slot].active = true;
            b.actors[d_slot].pos_xy = [sgn * 6.6, sgn * 0.8];

            let bs_step = CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::ScreenContact { timeout_ds: 20 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::BallScreen {
                        handler_role: 0,
                        screener_role: 4,
                        side: ScreenDirection::TowardMiddle,
                        roll_bias: 0.65,
                        pop_bias: 0.35,
                        angle_bias_rad: 0.0,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 0,
                branches: [None; crate::tactical_ir::MAX_STEP_BRANCHES],
            };
            let (reason, _) = engine.diagnose_step_block(off_idx, &bs_step, &bindings);
            assert_eq!(
                reason,
                BlockReason::Stalled,
                "off_idx={off_idx}: unplanted distant screener must diagnose Stalled, never sticky Switched"
            );
        }
    }

    #[test]
    fn early_branch_defense_drop_requires_screen_engagement_not_bare_ready() {
        let spec = make_init_spec(95);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let mut steps = [const { None }; MAX_ACTION_STEPS];
        let mut branches = [None; crate::tactical_ir::MAX_STEP_BRANCHES];
        branches[0] = Some(CompiledActionBranch {
            when: BranchCondition::DefenseDrop,
            next_step: 1,
        });
        steps[0] = Some(CompiledActionStep {
            advance_on: CompiledStepAdvanceCond::ScreenContact { timeout_ds: 20 },
            primitive_count: 1,
            primitives: [
                Some(CompiledCoopPrimitive::BallScreen {
                    handler_role: 0,
                    screener_role: 4,
                    side: ScreenDirection::TowardMiddle,
                    roll_bias: 0.65,
                    pop_bias: 0.35,
                    angle_bias_rad: 0.0,
                }),
                None,
            ],
            default_next: ACTION_STEP_TERMINAL,
            branch_count: 1,
            branches,
        });
        steps[1] = Some(CompiledActionStep {
            advance_on: CompiledStepAdvanceCond::TimeoutDs { ds: 4 },
            primitive_count: 1,
            primitives: [
                Some(CompiledCoopPrimitive::GhostSlip {
                    actor_role: 4,
                    beneficiary_role: 0,
                    pop_bias: 0.7,
                }),
                None,
            ],
            default_next: ACTION_STEP_TERMINAL,
            branch_count: 0,
            branches: [None; crate::tactical_ir::MAX_STEP_BRANCHES],
        });
        let action = CompiledActionTrigger {
            action_id: 0,
            name: PlayId::new("drop_branch_pnr").unwrap(),
            min_shot_clock_ds: 40,
            step_count: 2,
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
        engine.state.active_play_id[0] = PlayId::new("drop_branch_pnr").unwrap();
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;

        let tc = engine
            .tactical_context(0, GameSituation::RegularHalfcourt)
            .unwrap();
        let h_pos = (0..5).find(|&p| tc.role_bindings[p] == 0).unwrap();
        let s_pos = (0..5).find(|&p| tc.role_bindings[p] == 4).unwrap();
        let h_r = engine.state.team_states[0].active_lineup_slots[h_pos];
        let s_r = engine.state.team_states[0].active_lineup_slots[s_pos];
        engine.state.ball.owner_slot = Some(h_pos as u8);
        // 持球人尚在掩护墙后方、未越过掩护面且无接触
        engine.state.players[usize::from(h_r)].x_m = 4.8;
        engine.state.players[usize::from(h_r)].y_m = 0.5;
        engine.state.players[usize::from(h_r)].vx_m_s = 0.0;
        engine.state.players[usize::from(s_r)].x_m = 6.2;
        engine.state.players[usize::from(s_r)].y_m = 0.5;
        engine.intent.observed_coverage[0] = 1; // Observed Drop
        engine.screen_observations[s_pos] = Some(crate::engine::l1_physics::screens::ScreenObservation {
            screener: s_r,
            beneficiary: h_r,
            defender: engine.state.team_states[1].active_lineup_slots[0],
            ready: true,
            contact: false,
            used: false,
            on_ball: true,
        });
        engine.step_tactical_action(0);
        assert_eq!(
            engine.state.play_phase_idx[0], 0,
            "DefenseDrop must NOT early-branch on bare ready before screen engagement"
        );

        // 持球人借掩护越过掩护面后，再推进即可识别沉退并切入分支
        engine.state.players[usize::from(h_r)].x_m = 7.4;
        engine.state.players[usize::from(h_r)].vx_m_s = 3.5;
        engine.step_tactical_action(0);
        assert_eq!(
            engine.state.play_phase_idx[0], 1,
            "DefenseDrop must branch once handler engages/clears the planted screen"
        );
    }

    #[test]
    fn advantage_created_clean_expiry_succeeds_while_shot_flight_pauses_step_and_blitz_blocks() {
        use crate::tactical_ir::{
            CompiledActionStep, CompiledActionTrigger, CompiledCoopPrimitive,
            CompiledSituationalProfile, CompiledSpacingAnchor, CompiledSpacingTopology,
            CompiledStepAdvanceCond, CompiledTacticalCatalog, CompiledTeamGameplan, GameSituation,
            SidePolicy, TempoProfile, ACTION_STEP_TERMINAL, MAX_ACTION_STEPS, MAX_STEP_BRANCHES,
        };
        use hoops_spec::PlayId;

        for (side, cmd_side, dir) in [
            (0usize, CommandSide::Home, 1.0_f64),
            (1usize, CommandSide::Away, -1.0_f64),
        ] {
            let spec = make_init_spec(107 + side as u64);
            let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
            engine.state.game_phase = GamePhase::LiveBall;
            engine.state.possession_side = Some(cmd_side);
            engine.state.ball_in_frontcourt = true;
            engine.state.possession_tick = 10;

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
            let mut steps: [Option<CompiledActionStep>; MAX_ACTION_STEPS] =
                std::array::from_fn(|_| None);
            steps[0] = Some(CompiledActionStep {
                advance_on: CompiledStepAdvanceCond::AdvantageCreated { timeout_ds: 5 },
                primitive_count: 1,
                primitives: [
                    Some(CompiledCoopPrimitive::GhostSlip {
                        actor_role: 4,
                        beneficiary_role: 0,
                        pop_bias: 0.3,
                    }),
                    None,
                ],
                default_next: ACTION_STEP_TERMINAL,
                branch_count: 0,
                branches: [None; MAX_STEP_BRANCHES],
            });
            let action = CompiledActionTrigger {
                action_id: 0,
                name: PlayId::new("adv_read_window").unwrap(),
                min_shot_clock_ds: 0,
                step_count: 1,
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
            let mk_team = |team_id: u16| CompiledTeamGameplan {
                team_id,
                role_defs: vec![],
                situational_profiles: vec![profile.clone()],
                defense_gameplan_id: 0,
                defense_situational_overrides: vec![],
                rotation_script: Default::default(),
            };

            engine.tactical_catalog = Some(CompiledTacticalCatalog {
                spacings: vec![spacing],
                actions: vec![action],
                read_rule_sets: vec![],
                team_gameplans: vec![mk_team(0), mk_team(1)],
                role_names: vec![],
            });
            engine.state.active_play_id[side] = PlayId::new("adv_read_window").unwrap();
            engine.state.play_phase_idx[side] = 0;
            engine.state.play_phase_elapsed_ds[side] = 4;
            let tc = engine
                .tactical_context(side, GameSituation::RegularHalfcourt)
                .unwrap();
            let h_pos = (0..5).find(|&p| tc.role_bindings[p] == 0).unwrap();
            let h_slot = side * 5 + h_pos;
            let def_base = (1 - side) * 5;
            for p in 0..5 {
                let r = usize::from(engine.state.team_states[side].active_lineup_slots[p]);
                engine.state.players[r].x_m = dir * (4.0 + p as f64 * 0.8);
                engine.state.players[r].y_m = (p as f64 - 2.0) * 1.8;
                let dr = usize::from(engine.state.team_states[1 - side].active_lineup_slots[p]);
                engine.state.players[dr].x_m = dir * (8.5 + p as f64 * 0.6);
                engine.state.players[dr].y_m = (p as f64 - 2.0) * 2.0;
            }
            engine.state.ball.owner_slot = Some(h_slot as u8);

            // 1) ShotFlight 期间不得继续累加计时或误判阻塞
            engine.state.ball.ball_state = crate::enums::BallState::ShotFlight;
            engine.step_tactical_action(side);
            assert_eq!(
                engine.state.play_phase_elapsed_ds[side], 4,
                "ShotFlight must pause tactical step timer (side={side})"
            );
            assert!(
                engine.chain_events().is_empty(),
                "ShotFlight must not emit timeout transition (side={side})"
            );

            // 2) 开放式 AdvantageCreated 窗到期且无物理防守破坏 -> 正常流转 Succeeded（非 Blocked(Stalled)）
            engine.state.ball.ball_state = crate::enums::BallState::Held;
            engine.step_tactical_action(side);
            assert!(
                engine.chain_events().iter().any(|e| {
                    e.side == side as u8
                        && e.step_idx == 0
                        && e.status == LinkStatus::Succeeded
                        && e.block_reason == BlockReason::None
                }),
                "clean AdvantageCreated window expiry without disruption must record Succeeded (side={side})"
            );

            // 3) 若 AdvantageCreated 窗到期时存在真实物理双人夹击 -> 仍准确记为 Blocked(Blitzed)
            engine.chain_events.clear();
            engine.state.play_phase_idx[side] = 0;
            engine.state.play_phase_elapsed_ds[side] = 4;
            let b = &mut engine.player_harnesses[h_slot].belief;
            b.actors[h_slot].active = true;
            b.actors[h_slot].pos_xy = [dir * 5.5, 0.5];
            b.actors[def_base].active = true;
            b.actors[def_base].pos_xy = [dir * 6.3, 0.6];
            b.actors[def_base + 1].active = true;
            b.actors[def_base + 1].pos_xy = [dir * 5.8, -0.3];
            engine.step_tactical_action(side);
            assert!(
                engine.chain_events().iter().any(|e| {
                    e.side == side as u8
                        && e.step_idx == 0
                        && e.status == LinkStatus::Blocked
                        && e.block_reason == BlockReason::Blitzed
                }),
                "physically blitzed AdvantageCreated expiry must still record Blocked(Blitzed) (side={side})"
            );
        }
    }
}
