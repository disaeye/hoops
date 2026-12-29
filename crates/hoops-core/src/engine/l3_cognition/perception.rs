//! L3 有限视野感知与局内记忆更新（Perception -> WorldBelief & GameMemory）。
//!
//! 严格遵守公开信息边界：
//! - 绝不读取对手教练的战术剧本、防守策略或他人内部 `ActiveIntent`。
//! - 仅从公开可见的场上物理位置、速度、朝向、动作态与球体状态更新个体 `WorldBelief`。
//! - 视野锥内刷新真值（`staleness_ticks = 0`）；视野锥外按速度外推并递增 `staleness_ticks`。

use crate::engine::l3_cognition::harness::{BallBelief, BeliefSlot, IntentKind, PublicCue};
use crate::engine::SimulationEngine;
use crate::enums::{BallState, CommandSide, DribbleStatus, PlayerActionState, ROSTER_IDX_NONE};
use hoops_spec::AttrIdx;

const DT_S: f64 = 0.1;
/// 场上语音呼叫（CallScreen / SwitchCall）全向声学听觉半径（米，仅限同队队友）。
pub(in crate::engine) const COURT_AUDIO_HEAR_RADIUS_M: f64 = 16.0;

/// 统一视野外球员信念瞬态字段 TTL 衰减（消除各字段孤立衰减/永不衰减的漂移）。
#[inline]
pub(in crate::engine) fn decay_out_of_fov_actor(
    prev: &mut BeliefSlot,
    ball_visible: bool,
    owner_slot_u8: u8,
    target: usize,
) {
    // 1. 持球信念：若球可见且在他人手中则立即清零，否则 0.2s (2 拍) 后衰减
    if ball_visible && owner_slot_u8 != target as u8 {
        prev.has_ball = false;
    } else {
        prev.has_ball = prev.has_ball && prev.staleness_ticks <= 2;
    }
    // 2. 协同手势/信号：0.4s (4 拍) 后自然衰减清零
    if prev.staleness_ticks >= 4 {
        prev.signal_cue = PublicCue::None as u8;
        prev.signal_target_slot = 0xFF;
    }
    // 3. 合球死球状态：0.5s (5 拍) 后衰减，避免长期误判视野外对手已死球
    if prev.staleness_ticks >= 5 {
        prev.dribble_gathered = false;
    }
    // 4. 任意非中性瞬时动作态（掩护/传球/投篮/封盖起跳/切入等）：0.6s (6 拍) 后统一衰减为 Jog
    if prev.staleness_ticks >= 6
        && prev.action_cue != PlayerActionState::Idle as u8
        && prev.action_cue != PlayerActionState::Jog as u8
        && prev.action_cue != PlayerActionState::Sprint as u8
    {
        prev.action_cue = PlayerActionState::Jog as u8;
    }
}

/// 统一视野外球体信念 TTL 衰减与速度阻尼（避免不可见球永久保持旧飞行态/旧持球人）。
#[inline]
pub(in crate::engine) fn decay_out_of_fov_ball(bb: &mut BallBelief) {
    bb.vel_xy[0] *= 0.82;
    bb.vel_xy[1] *= 0.82;
    if bb.staleness_ticks >= 5 {
        bb.in_flight = false;
        bb.is_shot = false;
    }
    if bb.staleness_ticks >= 8 {
        bb.owner_slot = 0xFF;
    }
}

/// 将角度差归一化到 `[-PI, PI]`。
#[inline]
pub(super) fn wrap_angle(mut a: f64) -> f64 {
    const PI: f64 = core::f64::consts::PI;
    const TWO_PI: f64 = core::f64::consts::TAU;
    while a > PI {
        a -= TWO_PI;
    }
    while a < -PI {
        a += TWO_PI;
    }
    a
}

fn action_role_matches_slot(
    engine: &SimulationEngine,
    team_idx: usize,
    slot: usize,
    role_id: u16,
) -> bool {
    let situation = engine.active_offensive_situation(team_idx);
    engine
        .tactical_context(team_idx, situation)
        .is_some_and(|context| context.role_bindings[slot % 5] == role_id)
}

fn catalog_action_cue(engine: &SimulationEngine, actor_slot: usize) -> Option<(u8, u8)> {
    let team_idx = actor_slot / 5;
    let off_idx = match engine.state.possession_side {
        Some(CommandSide::Home) => 0,
        Some(CommandSide::Away) => 1,
        _ => return None,
    };
    if team_idx != off_idx {
        return None;
    }
    let situation = engine.active_offensive_situation(team_idx);
    let context = engine.tactical_context(team_idx, situation)?;
    let catalog = engine.tactical_catalog.as_ref()?;
    let action = catalog
        .actions
        .iter()
        .find(|a| a.action_id == context.action_id)?;
    let step_idx = usize::from(engine.state.play_phase_idx[team_idx]);
    if step_idx >= usize::from(action.step_count) {
        return None;
    }
    let step = action.steps.get(step_idx)?.as_ref()?;
    for primitive in step.primitives.iter().flatten() {
        match primitive {
            crate::tactical_ir::CompiledCoopPrimitive::BallScreen {
                handler_role,
                screener_role,
                ..
            } => {
                if action_role_matches_slot(engine, team_idx, actor_slot, *handler_role) {
                    let target = (0..5)
                        .map(|p| team_idx * 5 + p)
                        .find(|s| action_role_matches_slot(engine, team_idx, *s, *screener_role))?;
                    return Some((PublicCue::CallScreen as u8, target as u8));
                }
                if action_role_matches_slot(engine, team_idx, actor_slot, *screener_role) {
                    let target = (0..5)
                        .map(|p| team_idx * 5 + p)
                        .find(|s| action_role_matches_slot(engine, team_idx, *s, *handler_role))?;
                    return Some((PublicCue::OffBallScreen as u8, target as u8));
                }
            }
            crate::tactical_ir::CompiledCoopPrimitive::Dho {
                handler_role,
                receiver_role,
                ..
            } => {
                if action_role_matches_slot(engine, team_idx, actor_slot, *handler_role) {
                    let target = (0..5)
                        .map(|p| team_idx * 5 + p)
                        .find(|s| action_role_matches_slot(engine, team_idx, *s, *receiver_role))?;
                    return Some((PublicCue::CallScreen as u8, target as u8));
                }
                if action_role_matches_slot(engine, team_idx, actor_slot, *receiver_role) {
                    return Some((PublicCue::CallForBall as u8, 0xFF));
                }
            }
            crate::tactical_ir::CompiledCoopPrimitive::OffBallScreen {
                screener_role,
                beneficiary_role,
                ..
            } => {
                if action_role_matches_slot(engine, team_idx, actor_slot, *screener_role) {
                    let target = (0..5).map(|p| team_idx * 5 + p).find(|s| {
                        action_role_matches_slot(engine, team_idx, *s, *beneficiary_role)
                    })?;
                    return Some((PublicCue::OffBallScreen as u8, target as u8));
                }
                if action_role_matches_slot(engine, team_idx, actor_slot, *beneficiary_role) {
                    return Some((PublicCue::CallForBall as u8, 0xFF));
                }
            }
            crate::tactical_ir::CompiledCoopPrimitive::GhostSlip {
                actor_role,
                beneficiary_role,
                ..
            } => {
                if action_role_matches_slot(engine, team_idx, actor_slot, *actor_role) {
                    return Some((PublicCue::SlipOrRoll as u8, 0xFF));
                }
                if action_role_matches_slot(engine, team_idx, actor_slot, *beneficiary_role) {
                    return Some((PublicCue::CallForBall as u8, 0xFF));
                }
            }
            crate::tactical_ir::CompiledCoopPrimitive::PostSeal { actor_role, .. } => {
                if action_role_matches_slot(engine, team_idx, actor_slot, *actor_role) {
                    return Some((PublicCue::CallForBall as u8, 0xFF));
                }
            }
            crate::tactical_ir::CompiledCoopPrimitive::InboundClear {
                primary_receiver_role,
                ..
            } => {
                if action_role_matches_slot(engine, team_idx, actor_slot, *primary_receiver_role) {
                    return Some((PublicCue::CallForBall as u8, 0xFF));
                }
            }
        }
    }
    None
}

///
/// 仅在 `perception.rs`（世界到感官的投影层）调用，且严格只在观察者视野锥 `visible == true` 时刷新进入 `BeliefSlot`。
pub(super) fn public_cue_for_actor(engine: &SimulationEngine, actor_slot: usize) -> (u8, u8) {
    if let Some((cue, target)) = catalog_action_cue(engine, actor_slot) {
        return (cue, target);
    }
    let team_idx = actor_slot / 5;
    let pos = actor_slot % 5;
    let roster = engine.state.team_states[team_idx].active_lineup_slots[pos];
    if roster == ROSTER_IDX_NONE {
        return (PublicCue::None as u8, 0xFF);
    }
    let off_idx = match engine.state.possession_side {
        Some(CommandSide::Home) => 0,
        Some(CommandSide::Away) => 1,
        _ => return (PublicCue::None as u8, 0xFF),
    };
    if team_idx != off_idx {
        let h = &engine.player_harnesses[actor_slot];
        if h.intent.kind == IntentKind::SwitchAssign {
            let tgt =
                if h.intent.target_slot < 10 && usize::from(h.intent.target_slot) / 5 == off_idx {
                    h.intent.target_slot
                } else {
                    0xFF
                };
            return (PublicCue::SwitchCall as u8, tgt);
        }
        return (PublicCue::None as u8, 0xFF);
    }

    let h = &engine.player_harnesses[actor_slot];
    let p = &engine.state.players[usize::from(roster)];
    let has_ball = engine.state.ball.owner_slot == Some(actor_slot as u8);

    if has_ball {
        if h.intent.kind == IntentKind::CallScreen {
            let tgt = if h.intent.target_slot < 10
                && usize::from(h.intent.target_slot) / 5 == team_idx
                && usize::from(h.intent.target_slot) != actor_slot
                && engine.state.team_states[team_idx].active_lineup_slots
                    [usize::from(h.intent.target_slot) % 5]
                    != ROSTER_IDX_NONE
            {
                h.intent.target_slot
            } else {
                0xFF
            };
            return (PublicCue::CallScreen as u8, tgt);
        }
        if h.intent.kind == IntentKind::Drive || p.action_state == PlayerActionState::Drive {
            let attack_dir = crate::rules::attack_direction(engine.state.quarter, team_idx);
            let rim_xy = engine.geom.rim_xy(attack_dir);
            let dist_rim = libm::hypot(rim_xy.0 - p.x_m, rim_xy.1 - p.y_m);
            if dist_rim <= engine.geom.three_arc_radius_m + 1.5 {
                return (PublicCue::AttackRim as u8, 0xFF);
            }
        }
        return (PublicCue::None as u8, 0xFF);
    }

    let attack_dir = crate::rules::attack_direction(engine.state.quarter, team_idx);
    let rim_xy = engine.geom.rim_xy(attack_dir);

    if h.intent.kind == IntentKind::SetScreen
        && h.intent.target_slot < 10
        && usize::from(h.intent.target_slot) / 5 == team_idx
    {
        if engine.state.ball.owner_slot == Some(h.intent.target_slot) {
            return (PublicCue::BallScreen as u8, h.intent.target_slot);
        }
        let d_to_scr_tgt =
            libm::hypot(p.x_m - h.intent.target_xy[0], p.y_m - h.intent.target_xy[1]);
        if h.motor.holding_screen
            || p.action_state == PlayerActionState::SetScreen
            || d_to_scr_tgt <= 2.4
        {
            return (PublicCue::OffBallScreen as u8, h.intent.target_slot);
        }
    }

    if h.intent.kind == IntentKind::Cut {
        // 掩护后顺下/拆出（target_slot == 0xFF 或掩护接触余温期内冲筐）-> SlipOrRoll；常规空切要球 -> CallForBall
        let to_rim_x = rim_xy.0 - p.x_m;
        let to_rim_y = rim_xy.1 - p.y_m;
        let d_rim = libm::hypot(to_rim_x, to_rim_y).max(0.2);
        let vel_to_rim = (p.vx_m_s * to_rim_x + p.vy_m_s * to_rim_y) / d_rim;
        if h.intent.target_slot == 0xFF
            || (engine.state.play_screen_contact_ds[team_idx] > 0 && vel_to_rim > 1.0)
        {
            return (PublicCue::SlipOrRoll as u8, 0xFF);
        }
        return (PublicCue::CallForBall as u8, 0xFF);
    }

    // 静止站位空位三分射手举手要球（公开身体姿态：前场三分射程内、低速站稳、具备外线投射能力、周边无紧贴防守人）
    let speed = libm::hypot(p.vx_m_s, p.vy_m_s);
    if matches!(h.intent.kind, IntentKind::HoldSpace | IntentKind::PopOut)
        && speed < 1.2
        && engine.geom.is_in_frontcourt_three_range(
            p.x_m,
            p.y_m,
            attack_dir,
            engine.geom.three_arc_radius_m + 1.25,
        )
    {
        let snap = &engine.teams[team_idx].players[usize::from(roster) % 15];
        if snap.attributes[AttrIdx::ThreePoint] >= 66 {
            let def_idx = 1 - team_idx;
            let mut min_def_d = f64::INFINITY;
            for d_pos in 0..5 {
                let dr = engine.state.team_states[def_idx].active_lineup_slots[d_pos];
                if dr == ROSTER_IDX_NONE {
                    continue;
                }
                let dp = &engine.state.players[usize::from(dr)];
                let d = libm::hypot(dp.x_m - p.x_m, dp.y_m - p.y_m);
                if d < min_def_d {
                    min_def_d = d;
                }
            }
            if min_def_d > 1.95 {
                return (PublicCue::CallForBall as u8, 0xFF);
            }
        }
    }

    (PublicCue::None as u8, 0xFF)
}

impl SimulationEngine {
    /// 每个 live tick 更新全部 10 名场上球员的 `WorldBelief` 与公开可见的 `GameMemory`。
    /// 全程固定槽位顺序 `0..10`，0 堆分配、完全确定性。
    pub(in crate::engine) fn update_all_player_beliefs(&mut self) {
        let sim_tick = self.state.sim_tick;
        let poss_id = self.state.possession_id;

        // 1. 收集 10 个场上槽位的公开物理快照（纯栈数组，0 堆分配）
        let mut pub_roster = [ROSTER_IDX_NONE; 10];
        let mut pub_pos = [[0.0_f64; 2]; 10];
        let mut pub_vel = [[0.0_f64; 2]; 10];
        let mut pub_z = [0.0_f64; 10];
        let mut pub_vz = [0.0_f64; 10];
        let mut pub_facing = [0.0_f64; 10];
        let mut pub_action = [0u8; 10];
        let mut pub_fouls = [0u8; 10];
        let mut pub_gathered = [false; 10];
        let mut pub_signal_cue = [PublicCue::None as u8; 10];
        let mut pub_signal_target = [0xFFu8; 10];
        let owner_slot_u8 = self.state.ball.owner_slot.unwrap_or(0xFF);

        for team_idx in 0..2 {
            for pos in 0..5 {
                let slot = team_idx * 5 + pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[pos];
                pub_roster[slot] = r;
                if r != ROSTER_IDX_NONE {
                    let p = &self.state.players[usize::from(r)];
                    pub_pos[slot] = [p.x_m, p.y_m];
                    pub_vel[slot] = [p.vx_m_s, p.vy_m_s];
                    pub_z[slot] = p.z_m;
                    pub_vz[slot] = p.vz_m_s;
                    pub_facing[slot] = p.facing_rad;
                    pub_action[slot] = p.action_state as u8;
                    pub_fouls[slot] = p.personal_fouls;
                    pub_gathered[slot] = p.footwork.dribble_status == DribbleStatus::Gathered;
                    let (cue, cue_tgt) = public_cue_for_actor(self, slot);
                    pub_signal_cue[slot] = cue;
                    pub_signal_target[slot] = cue_tgt;
                }
            }
        }

        let ball_pos = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        let ball_vel = [
            self.state.ball.velocity_m_s[0],
            self.state.ball.velocity_m_s[1],
        ];
        let ball_in_flight = matches!(
            self.state.ball.ball_state,
            BallState::PassFlight | BallState::ShotFlight
        );
        let ball_is_shot = self.state.ball.ball_state == BallState::ShotFlight;
        let foul_limit = self.ruleset.fouls.foul_out_limit.max(1) as f32;
        let belief_bounds = self.geom.playable_bounds(0.0);

        // 2. 逐个球员按有限视野锥更新 WorldBelief
        for slot in 0..10 {
            let r = pub_roster[slot];
            if r == ROSTER_IDX_NONE {
                self.player_harnesses[slot].roster_idx = ROSTER_IDX_NONE;
                continue;
            }
            if self.player_harnesses[slot].roster_idx != r {
                self.player_harnesses[slot].reset_for_roster(r, poss_id);
            }

            let team_idx = slot / 5;
            let snap = &self.teams[team_idx].players[usize::from(r) % 15];
            let vision_norm = f64::from(snap.attributes[AttrIdx::PassVision]) / 99.0;
            let help_iq_norm = f64::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
            let perim_def_norm = f64::from(snap.attributes[AttrIdx::PerimeterDefense]) / 99.0;
            let iq = (0.5 * vision_norm + 0.5 * help_iq_norm).clamp(0.25, 1.0);
            let tracking_awareness = (0.5 * help_iq_norm + 0.5 * perim_def_norm).clamp(0.25, 1.0);

            // 视野半角：基础 ~1.45 rad (83°)，高球商可扩展至 ~2.05 rad (117°)
            let half_fov_rad = 1.45 + 0.60 * iq;
            // 外推速度保留系数：高球商球员外推更准确、衰减更慢
            let extrap_decay = 0.78 + 0.16 * iq;
            let my_pos = pub_pos[slot];
            let my_facing = pub_facing[slot];

            let harness = &mut self.player_harnesses[slot];
            let is_fresh_belief = harness.belief.last_update_tick == 0;

            // 更新犯规谨慎度（公开个人犯规数）
            let fouls = pub_fouls[slot] as f32;
            let caution = if fouls + 1.0 >= foul_limit {
                0.85
            } else if fouls + 2.0 >= foul_limit {
                0.50
            } else if fouls >= 3.0 && self.state.quarter <= 2 {
                0.45
            } else {
                (fouls / foul_limit) * 0.25
            };
            harness.memory.foul_trouble_caution = caution.clamp(0.0, 0.95);

            // 先判定球体是否可见（供视野外槽位消除双持球人矛盾，同时仍绝不偷读不可见球的 owner_slot_u8）
            let bdx = ball_pos[0] - my_pos[0];
            let bdy = ball_pos[1] - my_pos[1];
            let bdist = libm::hypot(bdx, bdy);
            let bang = libm::fabs(wrap_angle(libm::atan2(bdy, bdx) - my_facing));
            let ball_visible = owner_slot_u8 == slot as u8
                || bdist <= 3.0
                || bang <= (half_fov_rad + 0.45)
                || ball_in_flight;

            // 更新对 10 名球员的感知槽位
            for target in 0..10 {
                if pub_roster[target] == ROSTER_IDX_NONE {
                    harness.belief.actors[target].active = false;
                    harness.belief.actors[target].visible = false;
                    harness.belief.actors[target].signal_cue = PublicCue::None as u8;
                    harness.belief.actors[target].signal_target_slot = 0xFF;
                    continue;
                }
                if target == slot {
                    let prev_had_ball = harness.belief.actors[target].has_ball;
                    let now_has_ball = owner_slot_u8 == target as u8;
                    if now_has_ball && !prev_had_ball {
                        harness.ball_acquired_tick = sim_tick;
                    } else if !now_has_ball {
                        harness.ball_acquired_tick = 0;
                    }
                    // 自身本体感觉永远精确可见
                    harness.belief.actors[target] = BeliefSlot {
                        pos_xy: pub_pos[target],
                        vel_xy: pub_vel[target],
                        z_m: pub_z[target],
                        vz_m_s: pub_vz[target],
                        facing_rad: pub_facing[target],
                        staleness_ticks: 0,
                        visible: true,
                        active: true,
                        has_ball: owner_slot_u8 == target as u8,
                        dribble_gathered: pub_gathered[target],
                        action_cue: pub_action[target],
                        signal_cue: pub_signal_cue[target],
                        signal_target_slot: pub_signal_target[target],
                    };
                    continue;
                }

                let dx = pub_pos[target][0] - my_pos[0];
                let dy = pub_pos[target][1] - my_pos[1];
                let dist = libm::hypot(dx, dy);
                let angle_to = libm::atan2(dy, dx);
                let ang_err = libm::fabs(wrap_angle(angle_to - my_facing));

                // 周边近距离身体感知（< 1.8m）或视野锥内（< 22m 且在半角内）视为可见；
                // 检查简单遮挡：若有第三人紧密挡在视线正中间（距自己 > 0.6m 且横向偏移 < 0.32m），缩小有效视野
                let mut occluded = false;
                if dist > 2.6 && ang_err <= half_fov_rad {
                    let inv_d = 1.0 / dist;
                    let ux = dx * inv_d;
                    let uy = dy * inv_d;
                    for occ in 0..10 {
                        if occ == slot || occ == target || pub_roster[occ] == ROSTER_IDX_NONE {
                            continue;
                        }
                        let ox = pub_pos[occ][0] - my_pos[0];
                        let oy = pub_pos[occ][1] - my_pos[1];
                        let proj = ox * ux + oy * uy;
                        if proj > 0.6 && proj < dist - 0.6 {
                            let perp = libm::fabs(ox * uy - oy * ux);
                            if perp < 0.30 {
                                occluded = true;
                                break;
                            }
                        }
                    }
                }

                let in_vision = !occluded
                    && (dist <= 1.85 || (ang_err <= half_fov_rad && dist <= 20.0 + 8.0 * iq));

                if in_vision || is_fresh_belief {
                    let prev_slot = &harness.belief.actors[target];
                    let prev_vel = prev_slot.vel_xy;
                    let observed_vel =
                        if is_fresh_belief || !prev_slot.active || prev_slot.staleness_ticks > 0 {
                            pub_vel[target]
                        } else {
                            // 连续一阶视觉速度追踪滤波器（零硬编码延迟环）：
                            // 匀速零稳态误差；变向/急停在视野中心与余光/转髋态下自然产生连续相位滞后
                            let alpha = visual_velocity_tracking_alpha(
                                ang_err,
                                half_fov_rad,
                                dist,
                                tracking_awareness,
                            );
                            [
                                prev_vel[0] + alpha * (pub_vel[target][0] - prev_vel[0]),
                                prev_vel[1] + alpha * (pub_vel[target][1] - prev_vel[1]),
                            ]
                        };
                    harness.belief.actors[target] = BeliefSlot {
                        pos_xy: pub_pos[target],
                        vel_xy: observed_vel,
                        z_m: pub_z[target],
                        vz_m_s: pub_vz[target],
                        facing_rad: pub_facing[target],
                        staleness_ticks: 0,
                        visible: in_vision,
                        active: true,
                        has_ball: owner_slot_u8 == target as u8,
                        dribble_gathered: pub_gathered[target],
                        action_cue: pub_action[target],
                        // 公开协同信号：视觉身体语言严格限视野锥内；同队语音呼叫（CallScreen/SwitchCall）在听觉半径内全向可达
                        signal_cue: if in_vision
                            || (target / 5 == team_idx
                                && dist <= COURT_AUDIO_HEAR_RADIUS_M
                                && PublicCue::from_u8(pub_signal_cue[target]).is_vocal_call())
                        {
                            pub_signal_cue[target]
                        } else {
                            PublicCue::None as u8
                        },
                        signal_target_slot: if in_vision
                            || (target / 5 == team_idx
                                && dist <= COURT_AUDIO_HEAR_RADIUS_M
                                && PublicCue::from_u8(pub_signal_cue[target]).is_vocal_call())
                        {
                            pub_signal_target[target]
                        } else {
                            0xFF
                        },
                    };
                } else {
                    // 视野外：按速度外推，并递增 staleness_ticks
                    let prev = &mut harness.belief.actors[target];
                    let (cx, cy) = belief_bounds.clamp(
                        prev.pos_xy[0] + prev.vel_xy[0] * DT_S,
                        prev.pos_xy[1] + prev.vel_xy[1] * DT_S,
                    );
                    prev.pos_xy[0] = cx;
                    prev.pos_xy[1] = cy;
                    prev.vel_xy[0] *= extrap_decay;
                    prev.vel_xy[1] *= extrap_decay;
                    if prev.z_m > 0.0 || prev.vz_m_s > 0.0 {
                        let next_z = prev.z_m + prev.vz_m_s * DT_S
                            - 0.5 * crate::model::GRAVITY_M_S2 * DT_S * DT_S;
                        if next_z <= 0.0 {
                            prev.z_m = 0.0;
                            prev.vz_m_s = 0.0;
                        } else {
                            prev.z_m = next_z;
                            prev.vz_m_s -= crate::model::GRAVITY_M_S2 * DT_S;
                        }
                    }
                    prev.staleness_ticks = prev.staleness_ticks.saturating_add(1);
                    prev.visible = false;
                    prev.active = true;
                    decay_out_of_fov_actor(prev, ball_visible, owner_slot_u8, target);
                    // 同队近距空间/听觉感知（5.5m）：不泄露视野外视觉信号，仅更新位置与速度供同队避让
                    if target / 5 == team_idx && dist <= 5.5 {
                        prev.pos_xy = pub_pos[target];
                        prev.vel_xy = pub_vel[target];
                        prev.has_ball = owner_slot_u8 == target as u8;
                    }
                    // 球场全向语音通道：同队队友在听觉半径内喊挡拆/换防时，即使背对视野外也可听到语音指令
                    if target / 5 == team_idx
                        && dist <= COURT_AUDIO_HEAR_RADIUS_M
                        && PublicCue::from_u8(pub_signal_cue[target]).is_vocal_call()
                    {
                        prev.signal_cue = pub_signal_cue[target];
                        prev.signal_target_slot = pub_signal_target[target];
                    }
                }
            }

            // 更新球体感知信念（球几乎总是被场上球员通过视觉或声音追踪，但在完全背对远距离时仍有轻微延迟）

            if ball_visible || is_fresh_belief {
                harness.belief.ball = BallBelief {
                    pos_xy: ball_pos,
                    vel_xy: ball_vel,
                    owner_slot: owner_slot_u8,
                    in_flight: ball_in_flight,
                    is_shot: ball_is_shot,
                    staleness_ticks: 0,
                    visible: ball_visible,
                };
            } else {
                let bb = &mut harness.belief.ball;
                let (bx, by) = belief_bounds.clamp(
                    bb.pos_xy[0] + bb.vel_xy[0] * DT_S,
                    bb.pos_xy[1] + bb.vel_xy[1] * DT_S,
                );
                bb.pos_xy[0] = bx;
                bb.pos_xy[1] = by;
                bb.staleness_ticks = bb.staleness_ticks.saturating_add(1);
                bb.visible = false;
                decay_out_of_fov_ball(bb);
            }
            harness.belief.last_update_tick = sim_tick;

            // 若自身为持球人，从公开物理观测更新夹击频率与挡拆绕下/换防观察
            if owner_slot_u8 == slot as u8 {
                let opp_team = 1 - team_idx;
                let mut close_defs = 0u8;
                for d_pos in 0..5 {
                    let d_slot = opp_team * 5 + d_pos;
                    if harness.belief.actors[d_slot].active {
                        let d = libm::hypot(
                            harness.belief.actors[d_slot].pos_xy[0] - my_pos[0],
                            harness.belief.actors[d_slot].pos_xy[1] - my_pos[1],
                        );
                        if d < 1.85 {
                            close_defs += 1;
                        }
                    }
                }
                let double_sample = if close_defs >= 2 { 1.0f32 } else { 0.0f32 };
                harness.memory.double_team_freq_ema =
                    harness.memory.double_team_freq_ema * 0.96 + double_sample * 0.04;

                // 观察公开的掩护后防守走位（是否绕下）：当有队友正在设掩护时检查最近防守人是否沉在掩护后方
                let attack_dir = crate::rules::attack_direction(self.state.quarter, team_idx);
                let rim_xy = self.geom.rim_xy(attack_dir);
                for t_pos in 0..5 {
                    let t_slot = team_idx * 5 + t_pos;
                    if t_slot == slot || !harness.belief.actors[t_slot].active {
                        continue;
                    }
                    if harness.belief.actors[t_slot].action_cue
                        == PlayerActionState::SetScreen as u8
                    {
                        let s_xy = harness.belief.actors[t_slot].pos_xy;
                        if libm::hypot(s_xy[0] - my_pos[0], s_xy[1] - my_pos[1]) < 2.8 {
                            // 找最近防守人看其是否处于掩护与篮筐之间（公开可见的绕下/沉退形态）
                            let mut nearest_d = f64::INFINITY;
                            let mut nearest_xy = [0.0, 0.0];
                            for d_pos in 0..5 {
                                let d_slot = opp_team * 5 + d_pos;
                                if !harness.belief.actors[d_slot].active {
                                    continue;
                                }
                                let dxy = harness.belief.actors[d_slot].pos_xy;
                                let d = libm::hypot(dxy[0] - my_pos[0], dxy[1] - my_pos[1]);
                                if d < nearest_d {
                                    nearest_d = d;
                                    nearest_xy = dxy;
                                }
                            }
                            let new_pnr_event = poss_id
                                != harness.memory.last_pnr_obs_possession_id
                                || sim_tick.saturating_sub(harness.memory.last_pnr_obs_tick) >= 25;
                            if nearest_d < 5.0 && new_pnr_event {
                                let d_rim_def =
                                    libm::hypot(nearest_xy[0] - rim_xy.0, nearest_xy[1] - rim_xy.1);
                                let d_rim_scr = libm::hypot(s_xy[0] - rim_xy.0, s_xy[1] - rim_xy.1);
                                let went_under = d_rim_def + 0.35 < d_rim_scr && nearest_d > 1.75;
                                // 公开检测换防/错位：遍历全部实际防守人，基于真实体型/速度与能力差异识别错位贴防（零位置号假定）
                                let my_h = snap.physical.height_cm as f32;
                                let my_w = snap.physical.weight_kg as f32;
                                let my_spd = f32::from(snap.attributes[AttrIdx::TopSpeed]);
                                let mut mismatch_switched = false;
                                for d_pos in 0..5 {
                                    let d_slot = opp_team * 5 + d_pos;
                                    if !harness.belief.actors[d_slot].active {
                                        continue;
                                    }
                                    let d_roster = pub_roster[d_slot];
                                    if d_roster == ROSTER_IDX_NONE {
                                        continue;
                                    }
                                    let dxy = harness.belief.actors[d_slot].pos_xy;
                                    if libm::hypot(dxy[0] - my_pos[0], dxy[1] - my_pos[1]) < 1.75 {
                                        let d_snap = &self.teams[opp_team].players
                                            [usize::from(d_roster) % 15];
                                        let dh = d_snap.physical.height_cm as f32 - my_h;
                                        let dw = d_snap.physical.weight_kg as f32 - my_w;
                                        let d_lat =
                                            f32::from(d_snap.attributes[AttrIdx::LateralAgility]);
                                        let d_spd = f32::from(d_snap.attributes[AttrIdx::TopSpeed]);
                                        let big_on_small = (dh >= 8.0 || dw >= 10.0)
                                            && (my_spd - d_spd >= 6.0 || my_spd - d_lat >= 8.0);
                                        let small_on_big = dh <= -8.0 || dw <= -10.0;
                                        if big_on_small
                                            || small_on_big
                                            || harness.belief.actors[d_slot].signal_cue
                                                == PublicCue::SwitchCall as u8
                                        {
                                            mismatch_switched = true;
                                            break;
                                        }
                                    }
                                }
                                let under_val = if went_under { 1.0f32 } else { 0.0f32 };
                                let switch_val = if mismatch_switched { 1.0f32 } else { 0.0f32 };
                                harness.memory.opp_pnr_under_ema =
                                    harness.memory.opp_pnr_under_ema * 0.78 + under_val * 0.22;
                                harness.memory.opp_pnr_switch_ema =
                                    harness.memory.opp_pnr_switch_ema * 0.78 + switch_val * 0.22;
                                if went_under {
                                    harness.memory.pnr_under_streak =
                                        harness.memory.pnr_under_streak.saturating_add(1);
                                } else {
                                    harness.memory.pnr_under_streak = 0;
                                }
                                harness.memory.last_pnr_obs_possession_id = poss_id;
                                harness.memory.last_pnr_obs_tick = sim_tick;
                            }
                        }
                    }
                }
            }
        }
        // M65.1: 按球队聚合 5 名在场球员纯 WorldBelief 累积的公开挡拆防守观测；
        // 当全队证据随对手变阵衰减至阈值以下时，自然清零回 SELF_COACH_NONE (u8::MAX) 避免陈旧锁死。
        for team_idx in 0..2 {
            let mut max_blitz = 0.0f32;
            let mut max_switch = 0.0f32;
            let mut max_under = 0.0f32;
            for pos in 0..5 {
                let mem = &self.player_harnesses[team_idx * 5 + pos].memory;
                max_blitz = max_blitz.max(mem.double_team_freq_ema);
                max_switch = max_switch.max(mem.opp_pnr_switch_ema);
                max_under = max_under.max(mem.opp_pnr_under_ema);
            }
            self.intent.observed_coverage[team_idx] = if max_blitz >= 0.28 {
                3u8 // Blitz
            } else if max_switch >= 0.34 && max_switch >= max_under {
                2u8 // Switch
            } else if max_under >= 0.34 {
                1u8 // Drop
            } else {
                crate::intent_state::SELF_COACH_NONE
            };
        }
    }

    /// 公开投篮结果发生后更新相关球员的 `GameMemory`（射手热度与自身节奏）。
    pub(in crate::engine) fn record_shot_outcome_in_memory(
        &mut self,
        off_idx: usize,
        shooter_roster: u8,
        is_three: bool,
        made: bool,
    ) {
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let Some(shooter_pos) = lineup.iter().position(|&r| r == shooter_roster) else {
            return;
        };
        let shooter_slot = off_idx * 5 + shooter_pos;
        let sample = if made { 1.0f32 } else { 0.0f32 };

        // 1. 射手自身节奏 EMA（覆盖全部运动战出手：篮下/中投/三分）
        let own = &mut self.player_harnesses[shooter_slot]
            .memory
            .own_shot_rhythm_ema;
        let own_alpha = if is_three { 0.28f32 } else { 0.20f32 };
        *own = *own * (1.0 - own_alpha) + sample * own_alpha;

        // 2. 防守方全部 5 名球员公开目睹了这次投篮结果，按对方花名册索引（0..15）更新对应球员外线热度记忆（换人不串号）
        let def_idx = 1 - off_idx;
        let shooter_rank = usize::from(shooter_roster) % 15;
        let alpha = if is_three { 0.32f32 } else { 0.12f32 };
        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let hot = &mut self.player_harnesses[d_slot].memory.shooter_hot_ema[shooter_rank];
            *hot = *hot * (1.0 - alpha) + sample * alpha;
        }
    }

    /// 公开事件发生时（球权变化/传球/投篮），唤醒符合 `abort_mask` 的球员进行即时重评估。
    pub(in crate::engine) fn interrupt_harnesses_on_world_event(&mut self, event_mask: u16) {
        let tick = self.state.sim_tick;
        for h in &mut self.player_harnesses {
            if (h.intent.abort_mask & event_mask) != 0 {
                h.next_decision_tick = tick;
                h.intent.commit_ticks = 0;
            }
        }
    }

    /// 定向唤醒单个槽位（如抵达目标点、主防人失位让出通道、局部掩护接触）。
    pub(in crate::engine) fn interrupt_harness_slot_on_world_event(
        &mut self,
        slot: usize,
        event_mask: u16,
    ) {
        if let Some(h) = self.player_harnesses.get_mut(slot) {
            if (h.intent.abort_mask & event_mask) != 0 {
                h.next_decision_tick = self.state.sim_tick;
                h.intent.commit_ticks = 0;
            }
        }
    }
}

/// 连续一阶视觉速度追踪增益 α ∈ [0.18, 0.72]（每 0.1s 拍）：
/// 由视野偏心角（中心视场高增益、余光/转髋低增益）、观测距离与防守意识/球商连续决定。
#[inline]
pub(crate) fn visual_velocity_tracking_alpha(
    ang_err_rad: f64,
    half_fov_rad: f64,
    dist_m: f64,
    awareness_norm: f64,
) -> f64 {
    let ecc = (ang_err_rad / half_fov_rad.max(0.5)).clamp(0.0, 1.0);
    let ecc_factor = 1.0 - 0.56 * ecc * ecc;
    let dist_att = 1.0 - (dist_m / 24.0).clamp(0.0, 0.40);
    let base_alpha = 0.44 + 0.24 * awareness_norm.clamp(0.0, 1.0);
    (base_alpha * ecc_factor * dist_att).clamp(0.18, 0.72)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::engine::l3_cognition::harness::ActiveIntent;
    use crate::enums::GamePhase;
    use crate::model::NullSimSink;

    fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = crate::test_common::make_init_spec_with_ruleset(
            seed,
            RuleSet::nba_default(),
            "home",
            "away",
            12,
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine
    }

    #[test]
    fn public_cue_refreshes_in_fov_and_decays_after_4_stale_ticks_out_of_fov() {
        let mut engine = make_live_engine(42);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Place ball handler (slot 0) at (5.0, 0.0) calling for screen from slot 4.
        // Place observer teammate (slot 4) at (9.0, 0.0) facing directly toward slot 0 (PI rad).
        // Move all other players out of the line of sight so there is no occlusion.
        let coords_h = [
            (5.0, 0.0, 0.0),
            (6.0, 5.5, 0.0),
            (6.0, -5.5, 0.0),
            (11.0, 5.0, 0.0),
            (9.0, 0.0, core::f64::consts::PI),
        ];
        for (i, &(x, y, f)) in coords_h.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(h[i])];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = f;
        }
        for (i, &r) in a.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = 12.0;
            p.y_m = -5.5 + (i as f64) * 2.5;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = core::f64::consts::PI;
        }

        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.position_m = [5.0, 0.0, 1.0];
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::CallScreen,
            target_slot: 4,
            ..ActiveIntent::default()
        };

        // Tick 1: slot 4 faces slot 0 -> in FOV -> signal_cue & signal_target_slot refreshed.
        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();
        let b_in = engine.player_harnesses[4].belief.actors[0];
        assert!(
            b_in.visible,
            "handler must be visible when observer faces them"
        );
        assert_eq!(b_in.signal_cue, PublicCue::CallScreen as u8);
        assert_eq!(b_in.signal_target_slot, 4);
        assert_eq!(b_in.staleness_ticks, 0);

        // Turn observer (slot 4) 180 degrees away (facing 0.0 rad, away from slot 0 at x=5.0).
        engine.state.players[usize::from(h[4])].facing_rad = 0.0;

        // Ticks 2, 3, 4 -> staleness_ticks = 1, 2, 3 (< 4): cue still retained briefly.
        for t in 2..=4u32 {
            engine.state.sim_tick = t;
            engine.update_all_player_beliefs();
            let b = engine.player_harnesses[4].belief.actors[0];
            assert!(
                !b.visible,
                "handler must be out of FOV when observer turns away"
            );
            assert_eq!(b.staleness_ticks, (t - 1) as u16);
            assert_eq!(b.signal_cue, PublicCue::CallScreen as u8);
            assert_eq!(b.signal_target_slot, 4);
        }

        // Tick 5 -> staleness_ticks = 4 (0.4s): cue must decay/clear to None / 0xFF.
        engine.state.sim_tick = 5;
        engine.update_all_player_beliefs();
        let b_decayed = engine.player_harnesses[4].belief.actors[0];
        assert!(!b_decayed.visible);
        assert_eq!(b_decayed.staleness_ticks, 4);
        assert_eq!(b_decayed.signal_cue, PublicCue::None as u8);
        assert_eq!(b_decayed.signal_target_slot, 0xFF);
    }

    #[test]
    fn public_cue_not_leaked_on_fresh_belief_when_outside_fov() {
        let mut engine = make_live_engine(43);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;

        // Observer (slot 4) starts facing AWAY (0.0 rad) from handler (slot 0 at x=5.0).
        engine.state.players[usize::from(h[0])].x_m = 5.0;
        engine.state.players[usize::from(h[0])].y_m = 0.0;
        engine.state.players[usize::from(h[4])].x_m = 9.0;
        engine.state.players[usize::from(h[4])].y_m = 0.0;
        engine.state.players[usize::from(h[4])].facing_rad = 0.0;
        for &r in &a {
            engine.state.players[usize::from(r)].x_m = 12.0;
            engine.state.players[usize::from(r)].y_m = 5.0;
        }
        engine.state.ball.owner_slot = Some(0);
        // Visual-only cue (AttackRim) must NOT leak outside visual FOV
        engine.player_harnesses[0].intent = ActiveIntent {
            kind: IntentKind::Drive,
            target_slot: 0xFF,
            ..ActiveIntent::default()
        };
        engine.player_harnesses[4].belief.last_update_tick = 0;

        engine.state.sim_tick = 1;
        engine.update_all_player_beliefs();
        let b = engine.player_harnesses[4].belief.actors[0];
        assert!(!b.visible);
        assert_eq!(b.signal_cue, PublicCue::None as u8);
        assert_eq!(b.signal_target_slot, 0xFF);
    }

    #[test]
    fn m57_unified_ttl_decay_clears_gathered_action_and_ball_belief() {
        let mut slot = BeliefSlot {
            pos_xy: [5.0, 1.0],
            vel_xy: [2.0, 0.0],
            z_m: 0.0,
            vz_m_s: 0.0,
            facing_rad: 0.0,
            staleness_ticks: 5,
            visible: false,
            active: true,
            has_ball: true,
            dribble_gathered: true,
            action_cue: PlayerActionState::Drive as u8,
            signal_cue: PublicCue::AttackRim as u8,
            signal_target_slot: 2,
        };
        decay_out_of_fov_actor(&mut slot, false, 0xFF, 0);
        assert!(!slot.has_ball);
        assert_eq!(slot.signal_cue, PublicCue::None as u8);
        assert!(
            !slot.dribble_gathered,
            "dribble_gathered must decay at staleness >= 5"
        );
        assert_eq!(slot.action_cue, PlayerActionState::Drive as u8);

        slot.staleness_ticks = 6;
        decay_out_of_fov_actor(&mut slot, false, 0xFF, 0);
        assert_eq!(
            slot.action_cue,
            PlayerActionState::Jog as u8,
            "any non-neutral action_cue must decay to Jog at staleness >= 6"
        );

        let mut bb = BallBelief {
            pos_xy: [3.0, 0.0],
            vel_xy: [10.0, 0.0],
            owner_slot: 2,
            in_flight: true,
            is_shot: true,
            staleness_ticks: 5,
            visible: false,
        };
        decay_out_of_fov_ball(&mut bb);
        assert!(bb.vel_xy[0] < 9.0, "unseen ball velocity must damp");
        assert!(
            !bb.in_flight && !bb.is_shot,
            "unseen ball flight flags must decay at staleness >= 5"
        );
        assert_eq!(bb.owner_slot, 2);

        bb.staleness_ticks = 8;
        decay_out_of_fov_ball(&mut bb);
        assert_eq!(
            bb.owner_slot, 0xFF,
            "unseen ball owner_slot must decay at staleness >= 8"
        );
    }

    #[test]
    fn m57_court_audio_switch_call_heard_by_teammate_not_opponent() {
        let mut engine = make_live_engine(77);
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        engine.state.players[usize::from(h[0])].x_m = 4.0;
        engine.state.players[usize::from(h[0])].y_m = 0.0;
        engine.state.players[usize::from(a[0])].x_m = 5.0;
        engine.state.players[usize::from(a[0])].y_m = 0.0;
        engine.state.players[usize::from(a[4])].x_m = 9.0;
        engine.state.players[usize::from(a[4])].y_m = 0.0;
        engine.state.players[usize::from(a[4])].facing_rad = 0.0;
        engine.state.players[usize::from(h[4])].x_m = 9.0;
        engine.state.players[usize::from(h[4])].y_m = 1.0;
        engine.state.players[usize::from(h[4])].facing_rad = 0.0;
        engine.player_harnesses[5].intent = ActiveIntent {
            kind: IntentKind::SwitchAssign,
            target_slot: 0,
            ..ActiveIntent::default()
        };
        engine.state.sim_tick = 10;
        engine.update_all_player_beliefs();
        assert_eq!(
            engine.player_harnesses[9].belief.actors[5].signal_cue,
            PublicCue::SwitchCall as u8,
            "teammate defender within 16m must hear vocal SwitchCall even outside visual FOV"
        );
        assert_eq!(
            engine.player_harnesses[4].belief.actors[5].signal_cue,
            PublicCue::None as u8,
            "opponent outside visual FOV must NOT receive teammate vocal SwitchCall"
        );
    }

    #[test]
    fn m57_shooter_hot_ema_is_per_player_roster_indexed_and_tracks_ball_acquired_tick() {
        let mut engine = make_live_engine(88);
        let h = engine.state.team_states[0].active_lineup_slots;
        let shooter_r = h[0];
        let bench_r = (shooter_r + 6) % 15;
        engine.record_shot_outcome_in_memory(0, shooter_r, true, true);
        engine.record_shot_outcome_in_memory(0, shooter_r, true, true);
        let def_mem = engine.player_harnesses[5].memory;
        assert!(
            def_mem.shooter_hot_ema[usize::from(shooter_r) % 15] > 0.70,
            "shooter's own roster index must heat up"
        );
        assert!(
            (def_mem.shooter_hot_ema[usize::from(bench_r) % 15] - 0.50).abs() < 1e-5,
            "other roster player must remain neutral 0.50 on substitution"
        );

        engine.state.ball.owner_slot = None;
        engine.state.sim_tick = 20;
        engine.update_all_player_beliefs();
        assert_eq!(engine.player_harnesses[0].ball_acquired_tick, 0);
        engine.state.ball.owner_slot = Some(0);
        engine.state.sim_tick = 25;
        engine.update_all_player_beliefs();
        assert_eq!(engine.player_harnesses[0].ball_acquired_tick, 25);
        engine.state.sim_tick = 30;
        engine.update_all_player_beliefs();
        assert_eq!(engine.player_harnesses[0].ball_acquired_tick, 25);
    }
}
