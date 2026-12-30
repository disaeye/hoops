//! L1 连续运动学规划、掩护导航与 10Hz CCD 刚体演员构建。
//! 严格禁止引用 L3/L4 决策路由与 `DecisionProvider`（由 `guard8` 门禁守卫）。
//!
//! Emergence v2：彻底移除双轨混合，L1 仅接收每个球员唯一的 `MotorCommand`
//! 并在真实动力学约束与 3 秒区规则边界下执行。

use crate::config_ir::AttrIdx;
#[cfg(any(test, feature = "baseline-probe"))]
use crate::engine::baseline_probe;
use crate::engine::l1_physics::{feasibility, physics};
use crate::engine::{
    fiba_active_legal_guarding_position, is_legal_guarding_position, OffBallScreen,
    SimulationEngine, MAX_CONCURRENT_OFFBALL_SCREENS,
};
use crate::enums::*;
use crate::physics::{CcdActor, MAX_CCD_ACTORS};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::state::PlayerRuntimeState;

/// Deciseconds per physical dribble bounce at 10Hz by movement rhythm (world_physics SSOT):
/// explosive drive / pressured speed (0.4s), normal jog/advance (0.6s), slow probe (0.8s).
pub(in crate::engine) const DRIBBLE_CADENCE_EXPLOSIVE_DS: u8 =
    crate::world_physics::DRIBBLE_CADENCE_EXPLOSIVE_DS;
pub(in crate::engine) const DRIBBLE_CADENCE_NORMAL_DS: u8 =
    crate::world_physics::DRIBBLE_CADENCE_NORMAL_DS;
pub(in crate::engine) const DRIBBLE_CADENCE_PROBE_DS: u8 =
    crate::world_physics::DRIBBLE_CADENCE_PROBE_DS;

/// L1 authoritative maximum off-ball ground speed (m/s) derived from frozen percentile anchors + `TopSpeed`.
#[inline]
pub(in crate::engine) fn player_max_offball_speed_mps(
    tunables: &crate::EngineTunables,
    snap: &crate::CompiledPlayerSnapshot,
) -> f64 {
    crate::world_physics::offball_speed_mps_with_bounds(
        snap.attributes[AttrIdx::TopSpeed],
        tunables.physics.max_offball_speed_min_max_m_s,
    )
}

/// Canonical dribble-hand sign from `dominant_hand`: `0` (right) -> `+1`, `1` (left) -> `-1`.
#[inline]
pub(in crate::engine) fn dominant_dribble_hand(dominant_hand: u8) -> i8 {
    if dominant_hand == 0 { 1 } else { -1 }
}

/// True when the player is actively dribbling with their non-dominant (off) hand.
#[inline]
pub(in crate::engine) fn is_off_hand_dribble(dominant_hand: u8, dribble_hand: i8) -> bool {
    dribble_hand != 0 && dribble_hand != dominant_dribble_hand(dominant_hand)
}

/// Biomechanical off-hand dribble speed retention factor (`<= 1.0`) scaled by `BallHandle`.
/// Elite ball-handlers (`95`) retain ~99.5%; weak ball-handlers (`35`) lose ~8% on their off hand.
#[inline]
pub(in crate::engine) fn off_hand_drive_speed_factor(ball_handle_attr: u8, is_off_hand: bool) -> f64 {
    if !is_off_hand {
        1.0
    } else {
        let handle_norm = (f64::from(ball_handle_attr) / 99.0).clamp(0.0, 1.0);
        1.0 - 0.12 * (1.0 - handle_norm)
    }
}

/// Pure geometric selection of the outside/shielded dribble hand (`-1` left, `+1` right)
/// in the handler's body frame (`right = (sin(facing), -cos(facing))`):
/// 1) When moving laterally (`|v_right| >= 0.85 m/s`), use the outside hand matching travel side;
/// 2) Otherwise when a close defender (`< 2.2m`) shades one hip, shield the ball on the opposite hand;
/// 3) Otherwise default to the player's dominant hand.
#[inline]
pub(in crate::engine) fn preferred_dribble_hand_for_geometry(
    dominant_hand: u8,
    facing_rad: f64,
    vel_xy: [f64; 2],
    handler_xy: [f64; 2],
    nearest_def_xy: Option<[f64; 2]>,
) -> i8 {
    let (cf, sf) = (libm::cos(facing_rad), libm::sin(facing_rad));
    let vel_right = vel_xy[0] * sf - vel_xy[1] * cf;
    if vel_right >= 0.85 {
        return 1;
    }
    if vel_right <= -0.85 {
        return -1;
    }
    if let Some(dxy) = nearest_def_xy {
        let dx = dxy[0] - handler_xy[0];
        let dy = dxy[1] - handler_xy[1];
        if libm::hypot(dx, dy) < 2.20 {
            let def_right = dx * sf - dy * cf;
            if def_right >= 0.25 {
                return -1;
            }
            if def_right <= -0.25 {
                return 1;
            }
        }
    }
    dominant_dribble_hand(dominant_hand)
}

/// L1 authoritative maximum on-ball driving speed (m/s) constrained by dribble cadence & `BallHandle`.
#[inline]
pub(in crate::engine) fn player_max_drive_speed_mps(
    tunables: &crate::EngineTunables,
    snap: &crate::CompiledPlayerSnapshot,
) -> f64 {
    let max_spd = player_max_offball_speed_mps(tunables, snap);
    max_spd * crate::world_physics::drive_speed_ratio(snap.attributes[AttrIdx::BallHandle])
}

/// L1 authoritative defensive closeout speed (m/s) combining off-ball top speed with lateral agility.
#[inline]
pub(in crate::engine) fn defender_closeout_speed_mps(
    tunables: &crate::EngineTunables,
    snap: &crate::CompiledPlayerSnapshot,
) -> f64 {
    let max_spd = player_max_offball_speed_mps(tunables, snap);
    let agility = f64::from(snap.attributes[AttrIdx::LateralAgility]) / 99.0;
    max_spd * (0.64 + 0.14 * agility)
}

/// Physically modulated dribble bounce cadence (in deciseconds at 10Hz) from action,
/// horizontal speed, and immediate defensive pressure.
#[inline]
pub(in crate::engine) fn dribble_bounce_cadence_ds(
    action_state: PlayerActionState,
    speed_m_s: f64,
    under_pressure: bool,
) -> u8 {
    if action_state == PlayerActionState::Drive
        || speed_m_s >= 4.4
        || (under_pressure && speed_m_s >= 2.0)
    {
        DRIBBLE_CADENCE_EXPLOSIVE_DS
    } else if speed_m_s < 1.35 && !under_pressure {
        DRIBBLE_CADENCE_PROBE_DS
    } else {
        DRIBBLE_CADENCE_NORMAL_DS
    }
}

/// Transition a ball handler from `LiveTripleThreat` into active `Dribbling`,
/// recording physical dribble bounce #1 and resetting the bounce phase counter.
#[inline]
pub(in crate::engine) fn begin_live_dribble(p: &mut PlayerRuntimeState) {
    if p.footwork.dribble_status == DribbleStatus::LiveTripleThreat {
        p.footwork.dribble_status = DribbleStatus::Dribbling;
        p.dribbles_since_catch = p.dribbles_since_catch.saturating_add(1);
        p.dribble_cycle_ds = 0;
    }
}

/// Advance the ball handler's physical dribble bounce cadence (10Hz).
/// Only increments `dribbles_since_catch` on completed physical bounces while
/// `DribbleStatus::Dribbling` and moving; never increments while `Gathered`
/// or `AirborneWithBall`.
#[inline]
pub(in crate::engine) fn advance_dribble_cadence(
    p: &mut PlayerRuntimeState,
    ball_state: BallState,
    speed_m_s: f64,
    under_pressure: bool,
) {
    if p.footwork.dribble_status != DribbleStatus::Dribbling {
        p.dribble_cycle_ds = 0;
        p.dribble_hand = 0;
        p.dribble_switch_ticks = 0;
        return;
    }
    let counts_active_dribble = ball_state == BallState::Dribble
        && (SimulationEngine::dribble_movement_counts(ball_state, speed_m_s, p.action_state)
            || p.action_state == PlayerActionState::Dribble);
    if !counts_active_dribble {
        return;
    }
    if p.dribbles_since_catch == 0 {
        p.dribbles_since_catch = 1;
        p.dribble_cycle_ds = 0;
        return;
    }
    let cadence_ds = dribble_bounce_cadence_ds(p.action_state, speed_m_s, under_pressure);
    p.dribble_cycle_ds = p.dribble_cycle_ds.saturating_add(1);
    if p.dribble_cycle_ds >= cadence_ds {
        p.dribbles_since_catch = p.dribbles_since_catch.saturating_add(1);
        p.dribble_cycle_ds = 0;
    }
}

/// L1 单球员运动学计划（具名结构体，严格区分冲刺标志与真实持球主防身份）。
#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct KinematicTargetPlan {
    pub(in crate::engine) target_x_m: f64,
    pub(in crate::engine) target_y_m: f64,
    pub(in crate::engine) action_override: Option<PlayerActionState>,
    pub(in crate::engine) speed_scale: f64,
    pub(in crate::engine) sprint_flag: bool,
}

pub(in crate::engine) struct KinematicScreenContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_pos_opt: Option<usize>,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) handler_perim_ok: bool,
    pub(in crate::engine) off_active: &'a [bool; 5],
}

pub(in crate::engine) struct ResolvedScreens {
    pub(in crate::engine) active_ball_screen: Option<(usize, usize)>,
    pub(in crate::engine) offball_screens_buf: [OffBallScreen; MAX_CONCURRENT_OFFBALL_SCREENS],
    pub(in crate::engine) offball_screen_count: usize,
    #[allow(dead_code)]
    pub(in crate::engine) nearby_screen: Option<(usize, usize)>,
}

pub(in crate::engine) struct KinematicPlanContext {
    pub(in crate::engine) off_idx: usize,
}

pub(in crate::engine) struct KinematicPlans {
    pub(in crate::engine) plans: [Option<KinematicTargetPlan>; 10],
}

pub(in crate::engine) struct CcdBuildContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) owner_slot_opt: Option<u8>,
    pub(in crate::engine) ball_xy: (f64, f64),
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) plans: &'a [Option<KinematicTargetPlan>; 10],
}

pub(in crate::engine) struct CcdActorBatch {
    pub(in crate::engine) actors: [CcdActor; MAX_CCD_ACTORS],
    pub(in crate::engine) actor_count: usize,
    #[allow(dead_code)]
    pub(in crate::engine) off_actor_idx: [usize; 5],
    #[allow(dead_code)]
    pub(in crate::engine) off_caps: [f64; 5],
    #[allow(dead_code)]
    pub(in crate::engine) off_holding_screen: [bool; 5],
    #[allow(dead_code)]
    pub(in crate::engine) off_navigation: [physics::NavigationVelocity; 5],
}

impl SimulationEngine {
    /// 从球员真实的 `MotorCommand.holding_screen` 识别本拍物理掩护（无剧本硬绑定）。
    pub(in crate::engine) fn resolve_kinematic_screens(
        &self,
        ctx: &KinematicScreenContext<'_>,
    ) -> ResolvedScreens {
        let &KinematicScreenContext {
            off_idx,
            in_frontcourt,
            handler_pos_opt,
            handler_pos_idx,
            handler_perim_ok,
            off_active,
        } = ctx;
        let mut active_ball_screen: Option<(usize, usize)> = None;
        let mut offball_screens_buf = [OffBallScreen {
            screener_pos: 0,
            cutter_pos: 0,
            screener_xy: (0.0, 0.0),
        }; MAX_CONCURRENT_OFFBALL_SCREENS];
        let mut offball_screen_count = 0usize;
        let has_live_handler =
            handler_perim_ok && self.screen_has_live_handler(off_idx, handler_pos_idx);
        let handler_slot_opt = handler_pos_opt.map(|hp| (off_idx * 5 + hp) as u8);
        let handler_xy_opt = handler_pos_opt.and_then(|hp| {
            let hr = self.state.team_states[off_idx].active_lineup_slots[hp];
            (hr != ROSTER_IDX_NONE).then(|| {
                let p = &self.state.players[usize::from(hr)];
                (p.x_m, p.y_m)
            })
        });
        if in_frontcourt {
            for (pos, &active) in off_active.iter().enumerate() {
                if !active || handler_pos_opt == Some(pos) {
                    continue;
                }
                let slot = off_idx * 5 + pos;
                let h = &self.player_harnesses[slot];
                let is_screen_intent =
                    h.intent.kind == crate::engine::l3_cognition::harness::IntentKind::SetScreen;
                let is_screening_motor = h.motor.holding_screen
                    || h.motor.action_override == Some(PlayerActionState::SetScreen);
                if !is_screen_intent && !is_screening_motor {
                    continue;
                }
                let sr = self.state.team_states[off_idx].active_lineup_slots[pos];
                if sr == ROSTER_IDX_NONE {
                    continue;
                }
                let sp = &self.state.players[usize::from(sr)];
                let tgt_slot = h.intent.target_slot;
                let targets_handler = handler_slot_opt.is_some_and(|hs| tgt_slot == hs);
                let near_handler = handler_xy_opt
                    .is_some_and(|(hx, hy)| libm::hypot(sp.x_m - hx, sp.y_m - hy) <= 3.6);
                let targets_offball = usize::from(tgt_slot) < 10
                    && usize::from(tgt_slot) / 5 == off_idx
                    && usize::from(tgt_slot) % 5 != pos
                    && !targets_handler;
                if has_live_handler
                    && active_ball_screen.is_none()
                    && (targets_handler || (!targets_offball && near_handler))
                {
                    active_ball_screen = Some((pos, handler_pos_idx));
                } else if targets_offball && offball_screen_count < MAX_CONCURRENT_OFFBALL_SCREENS {
                    let cutter_pos = usize::from(tgt_slot) % 5;
                    if off_active[cutter_pos] {
                        offball_screens_buf[offball_screen_count] = OffBallScreen {
                            screener_pos: pos,
                            cutter_pos,
                            screener_xy: (sp.x_m, sp.y_m),
                        };
                        offball_screen_count += 1;
                    }
                }
            }
        }
        ResolvedScreens {
            active_ball_screen,
            offball_screens_buf,
            offball_screen_count,
            nearby_screen: active_ball_screen,
        }
    }

    /// 单一通道运动学规划：直接消费每个球员唯一的 `PlayerHarness.motor`（0 双轨混合）。
    pub(in crate::engine) fn compute_kinematic_plans(
        &mut self,
        ctx: KinematicPlanContext,
    ) -> KinematicPlans {
        let KinematicPlanContext { off_idx } = ctx;
        let mut plans: [Option<KinematicTargetPlan>; 10] = [None; 10];

        for team_idx in 0..2 {
            let is_off = team_idx == off_idx;
            #[allow(clippy::needless_range_loop)]
            for p_pos in 0..5 {
                let slot_idx = team_idx * 5 + p_pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let motor = self.player_harnesses[slot_idx].motor;
                let player_ref = &self.state.players[usize::from(r)];
                let max_decel = {
                    let rank = usize::from(r).saturating_sub(team_idx * 15);
                    let snap = &self.teams[team_idx].players[rank];
                    crate::world_physics::ground_decel_mps2(
                        snap.attributes[AttrIdx::Acceleration],
                        snap.physical.weight_kg,
                    )
                };
                // 唯一控制通道：严格消费 L3 MotorCommand（迎球、三秒、半场边界均由 L3 认知决定，L1 绝不越权劫持）
                let (tx, ty) = if motor.active {
                    let ([px, py], _) = feasibility::project_nav_target(
                        &self.geom,
                        [player_ref.x_m, player_ref.y_m],
                        [player_ref.vx_m_s, player_ref.vy_m_s],
                        motor.target_xy,
                        max_decel,
                        feasibility::NAV_MARGIN_X_M,
                        feasibility::NAV_MARGIN_Y_M,
                    );
                    (px, py)
                } else {
                    (player_ref.x_m, player_ref.y_m)
                };
                let act_ov = motor.action_override;
                let spd_scale = motor.speed_mode.tempo_scale();

                #[cfg(any(test, feature = "baseline-probe"))]
                if is_off {
                    baseline_probe::record_pipeline(
                        self.state.sim_tick,
                        slot_idx as u8,
                        baseline_probe::stage::PRE_TARGET_SEP,
                        tx,
                        ty,
                        player_ref.vx_m_s,
                        player_ref.vy_m_s,
                    );
                    baseline_probe::record_pipeline(
                        self.state.sim_tick,
                        slot_idx as u8,
                        baseline_probe::stage::POST_TARGET_SEP,
                        tx,
                        ty,
                        player_ref.vx_m_s,
                        player_ref.vy_m_s,
                    );
                }
                let _ = is_off;
                #[cfg(test)]
                {
                    self.transient_target_xy[slot_idx] = (tx, ty);
                }
                plans[slot_idx] = Some(KinematicTargetPlan {
                    target_x_m: tx,
                    target_y_m: ty,
                    action_override: act_ov,
                    speed_scale: spd_scale,
                    sprint_flag: spd_scale >= 0.92,
                });
            }
        }
        KinematicPlans { plans }
    }

    pub(in crate::engine) fn build_ccd_actors(
        &mut self,
        ctx: CcdBuildContext<'_>,
    ) -> CcdActorBatch {
        let CcdBuildContext {
            off_idx,
            owner_slot_opt,
            ball_xy,
            rim_xy,
            plans,
        } = ctx;
        let actor_bounds = self.geom.playable_bounds(0.0);
        let mut actors = [CcdActor::placeholder(actor_bounds); MAX_CCD_ACTORS];
        let mut actor_count = 0usize;
        let mut off_actor_idx = [usize::MAX; 5];
        let mut off_caps = [0.0_f64; 5];
        let mut off_holding_screen = [false; 5];
        let mut off_navigation = [physics::NavigationVelocity::UNRESTRICTED; 5];
        let stop_bounds = self
            .geom
            .inbounds_nav_bounds(physics::NavigationVelocity::STOP_BUFFER_M);
        let locomotion = physics::LocomotionProfile::from_tunables(&self.tunables.physics);
        let mut pending_crossover_hit: Option<(u8, u8)> = None;
        for team_idx in 0..2 {
            let offset = team_idx * 15;
            let is_off = team_idx == off_idx;
            #[allow(clippy::needless_range_loop)]
            for p_pos in 0..5 {
                let slot_idx = team_idx * 5 + p_pos;
                let Some(KinematicTargetPlan {
                    target_x_m: tx,
                    target_y_m: ty,
                    action_override: desired_action,
                    speed_scale,
                    sprint_flag,
                }) = plans[slot_idx]
                else {
                    continue;
                };
                #[cfg(test)]
                if !is_off {
                    self.transient_target_xy[slot_idx] = (tx, ty);
                }
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                let rank = (r as usize).saturating_sub(offset);
                let snap = &self.teams[team_idx].players[rank];
                let is_handler = is_off && owner_slot_opt == Some(slot_idx as u8);
                let mut eff_tx = tx;
                let mut eff_ty = ty;
                let mut eff_speed_scale = speed_scale;
                let mut eff_sprint_flag = sprint_flag;
                {
                    let p = &mut self.state.players[r as usize];
                    if !is_off {
                        // L3 已统一承载感知过期与 HelpDefenseIq 认知节拍，L1 仅记录已提交坐标且不再叠加二次冻结延迟
                        p.help_committed_xy = [eff_tx, eff_ty];
                        p.help_target_valid = true;
                        p.help_reaction_timer_ds = 0;
                    }
                }
                // 队友避让单一真值归属 L3 `apply_local_potential_field`，物理不穿透归属 CCD，L1 不再叠加二次排斥。
                #[cfg(any(test, feature = "baseline-probe"))]
                if is_off {
                    let cur = self.state.players[r as usize];
                    baseline_probe::record_pipeline(
                        self.state.sim_tick,
                        slot_idx as u8,
                        baseline_probe::stage::POST_LOCAL_AVOIDANCE,
                        eff_tx,
                        eff_ty,
                        cur.vx_m_s,
                        cur.vy_m_s,
                    );
                }
                let reentry = if !is_handler {
                    physics::NavigationVelocity::reentry_target(
                        &self.geom,
                        &self.state.players[r as usize],
                    )
                } else {
                    None
                };
                if let Some(target) = reentry {
                    (eff_tx, eff_ty) = target;
                    eff_speed_scale = eff_speed_scale.max(0.98);
                    eff_sprint_flag = true;
                }
                self.transient_target_xy[slot_idx] = (eff_tx, eff_ty);

                let last_pass_tick = self.state.ball.last_pass_completed_tick;
                let pass_age = self.state.sim_tick.saturating_sub(last_pass_tick);
                let has_last_passer = self.state.ball.last_passer_roster_idx.is_some();
                let is_shot_ground_prep = self.is_player_in_shot_ground_prep(r);
                let nearest_onball_def_l1: Option<(u8, [f64; 2], [f64; 2], u8)> = if is_handler {
                    let opp_idx = 1 - team_idx;
                    let hx = self.state.players[r as usize].x_m;
                    let hy = self.state.players[r as usize].y_m;
                    let mut best: Option<(u8, [f64; 2], [f64; 2], u8, f64)> = None;
                    for &dr in &self.state.team_states[opp_idx].active_lineup_slots {
                        if dr == ROSTER_IDX_NONE {
                            continue;
                        }
                        let dp = &self.state.players[usize::from(dr)];
                        if dp.z_m > 0.05 {
                            continue;
                        }
                        let d = libm::hypot(dp.x_m - hx, dp.y_m - hy);
                        if best.is_none_or(|b| d < b.4) {
                            let d_agil = self.teams[opp_idx].players[usize::from(dr) % 15]
                                .attributes[AttrIdx::LateralAgility];
                            best = Some((dr, [dp.x_m, dp.y_m], [dp.vx_m_s, dp.vy_m_s], d_agil, d));
                        }
                    }
                    best.map(|(dr, xy, vel, agil, _)| (dr, xy, vel, agil))
                } else {
                    None
                };
                let p = &mut self.state.players[r as usize];
                let p_action = p.action_state;
                let p_timer = p.action_timer_ds;
                if p.exiting_paint_grace_ticks > 0 {
                    p.exiting_paint_grace_ticks -= 1;
                }
                if p.contact_recovery_ticks > 0 {
                    p.contact_recovery_ticks -= 1;
                }
                if p.action_timer_ds > 0
                    && !(p_action == PlayerActionState::Catch
                        && p.footwork.gather_tick == Some(self.state.sim_tick))
                {
                    p.action_timer_ds -= 1;
                }
                let faking = p.pump_fake_ticks > 0;
                p.pump_fake_ticks = p.pump_fake_ticks.saturating_sub(1);
                let airborne = p.z_m > 0.0
                    || p.vz_m_s > 0.0
                    || ((self.transient_airborne_tick_mask & (1_u32 << r)) != 0);
                let is_grounded_shot_prep = is_handler && !airborne && is_shot_ground_prep;
                let dx = eff_tx - p.x_m;
                let dy = eff_ty - p.y_m;
                let max_spd = player_max_offball_speed_mps(&self.tunables, snap);
                let is_gathered_handler =
                    is_handler && p.footwork.dribble_status == DribbleStatus::Gathered;
                // Keep residual catch motion separate from the decision to start a
                // dribble. Moving receivers still follow their adjustment trajectory;
                // only an already planted receiver preserves its stance for the read.
                let direct_catch = is_handler
                    && reentry.is_none()
                    && p_action == PlayerActionState::Catch
                    && has_last_passer
                    && p.footwork.gather_tick == Some(last_pass_tick)
                    && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat;
                let suppress_residual_dribble = direct_catch && pass_age <= 1;
                if is_grounded_shot_prep {
                    self.transient_target_xy[slot_idx] = (p.x_m, p.y_m);
                }
                let use_skc_ground_prep = is_grounded_shot_prep && self.shot_kinematics.is_some();
                if let Some(skc) = self
                    .shot_kinematics
                    .as_ref()
                    .filter(|_| use_skc_ground_prep)
                {
                    let pos_xy = (p.x_m, p.y_m);
                    crate::physics::step_ground_prep_kinematics(
                        &mut p.vx_m_s,
                        &mut p.vy_m_s,
                        &mut p.facing_rad,
                        pos_xy,
                        rim_xy,
                        skc,
                        0.1,
                    );
                } else if !airborne && (is_gathered_handler || faking || is_grounded_shot_prep) {
                    Self::brake_player(p, self.tunables.physics.shot_windup_params[4]);
                }
                let cur_v = libm::hypot(p.vx_m_s, p.vy_m_s);
                let fatigue = player_fatigue(p, &self.tunables);

                // 第一性原理 L1 地面速度上限：
                // - 运球时（全场一致，不分前场/后场或动作标签）受拍球步频与控球几何约束；
                // - 空手移动享有完整 max_spd * eff_speed_scale；
                // - 横移/后撤减速完全交由 LocomotionProfile 各向异性包络单一承担。
                let cap_spd = if use_skc_ground_prep {
                    cur_v
                } else if is_gathered_handler || is_grounded_shot_prep {
                    0.0
                } else if is_handler {
                    let off_hand = is_off_hand_dribble(snap.physical.dominant_hand, p.dribble_hand);
                    let hand_spd_scale =
                        off_hand_drive_speed_factor(snap.attributes[AttrIdx::BallHandle], off_hand);
                    player_max_drive_speed_mps(&self.tunables, snap)
                        * hand_spd_scale
                        * eff_speed_scale
                } else {
                    max_spd * eff_speed_scale
                };
                // 角色无关的统一地面推进加速度：由分位锚点加速度、体重惯性与疲劳决定
                let max_acc = crate::world_physics::ground_accel_mps2(
                    snap.attributes[AttrIdx::Acceleration],
                    snap.physical.weight_kg,
                ) * (1.0 - 0.18 * fatigue);
                let mut profile = locomotion.for_player(snap);
                profile.lateral_cap *= 1.0 - 0.22 * fatigue;
                profile.lateral_acc *= 1.0 - 0.22 * fatigue;
                // L1 仅使用球场统一物理边界；半场回线属 L2 规则与 L3 认知，绝不建立隐形中线墙
                let navigation =
                    physics::NavigationVelocity::for_player(p, stop_bounds, max_acc, &profile);
                let dist = if airborne || is_gathered_handler || faking || is_grounded_shot_prep {
                    libm::hypot(dx, dy)
                } else {
                    Self::steer_player_velocity_inner(p, dx, dy, cap_spd, max_acc, &profile, navigation, reentry.is_some())
                };
                #[cfg(any(test, feature = "baseline-probe"))]
                if is_off {
                    baseline_probe::record_pipeline(
                        self.state.sim_tick,
                        slot_idx as u8,
                        baseline_probe::stage::POST_STEERING,
                        p.x_m,
                        p.y_m,
                        p.vx_m_s,
                        p.vy_m_s,
                    );
                    baseline_probe::record_pipeline(
                        self.state.sim_tick,
                        slot_idx as u8,
                        baseline_probe::stage::VEL_SEP_DELTA,
                        p.x_m,
                        p.y_m,
                        p.vx_m_s,
                        p.vy_m_s,
                    );
                }
                let cur_spd = libm::hypot(p.vx_m_s, p.vy_m_s);

                if is_handler
                    && cur_spd > 0.75
                    && !faking
                    && !is_grounded_shot_prep
                    && !suppress_residual_dribble
                    && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat
                {
                    begin_live_dribble(p);
                }
                if is_handler
                    && !airborne
                    && !faking
                    && !is_grounded_shot_prep
                    && p.footwork.dribble_status == DribbleStatus::Dribbling
                {
                    if p.dribble_switch_ticks > 0 {
                        p.dribble_switch_ticks -= 1;
                    }
                    let tgt_hand = preferred_dribble_hand_for_geometry(
                        snap.physical.dominant_hand,
                        p.facing_rad,
                        [p.vx_m_s, p.vy_m_s],
                        [p.x_m, p.y_m],
                        nearest_onball_def_l1.map(|(_, xy, _, _)| xy),
                    );
                    if p.dribble_hand == 0 {
                        p.dribble_hand = tgt_hand;
                    } else if tgt_hand != p.dribble_hand && p.dribble_switch_ticks == 0 {
                        p.dribble_hand = tgt_hand;
                        p.dribble_switch_ticks = 2;
                        // 变向换手瞬间受控球属性约束的速度惯性保持（高控球几乎无损，低控球略降速）
                        let handle_norm =
                            (f64::from(snap.attributes[AttrIdx::BallHandle]) / 99.0).clamp(0.0, 1.0);
                        let keep = 0.90 + 0.08 * handle_norm;
                        p.vx_m_s *= keep;
                        p.vy_m_s *= keep;
                        // 纯动力学重心错位：若近身主防人正朝反方向高速横滑/扑防（重心过冲），换手变向迫使其产生 1~2 拍重心回稳代价
                        if let Some((dr, dxy, dvel, d_agil)) = nearest_onball_def_l1 {
                            let d_def = libm::hypot(dxy[0] - p.x_m, dxy[1] - p.y_m);
                            if d_def < 2.25 && cur_spd >= 1.8 {
                                let (cf, sf) = (libm::cos(p.facing_rad), libm::sin(p.facing_rad));
                                let new_lat_sign = f64::from(tgt_hand);
                                // 防守人在持球人横向轴上的速度分量：与新变向方向相反且高速移动代表重心被晃偏
                                let def_right_v = dvel[0] * sf - dvel[1] * cf;
                                let opposite_momentum = -def_right_v * new_lat_sign;
                                let def_inbounds_safe =
                                    libm::fabs(dxy[0]) < self.geom.half_length_m - 0.90
                                        && libm::fabs(dxy[1]) < self.geom.half_width_m - 0.90;
                                if def_inbounds_safe && opposite_momentum >= 2.20 {
                                    let skill_gap =
                                        i16::from(snap.attributes[AttrIdx::BallHandle])
                                            - i16::from(d_agil);
                                    let rec_ticks = if opposite_momentum >= 3.2 && skill_gap >= 12 {
                                        2u8
                                    } else if skill_gap >= -4 {
                                        1u8
                                    } else {
                                        0u8
                                    };
                                    if rec_ticks > 0 {
                                        pending_crossover_hit = Some((dr, rec_ticks));
                                    }
                                }
                            }
                        }
                    }
                } else if !is_handler || p.footwork.dribble_status != DribbleStatus::Dribbling {
                    p.dribble_hand = 0;
                    p.dribble_switch_ticks = 0;
                }
                let motor_cmd = self.player_harnesses[slot_idx].motor;
                let facing_target = if is_handler
                    && (p_action == PlayerActionState::PostBackdown
                        || desired_action == Some(PlayerActionState::PostBackdown))
                {
                    // 背身单打时背对篮筐
                    libm::atan2(p.y_m - rim_xy.1, p.x_m - rim_xy.0)
                } else if motor_cmd.active && motor_cmd.facing_rad.is_finite() {
                    // 唯一朝向通道（含 SetScreen 面向追防者）：严格消费 L3 MotorCommand.facing_rad
                    motor_cmd.facing_rad
                } else if is_handler {
                    if cur_spd > 0.75 && !faking && !is_grounded_shot_prep {
                        libm::atan2(p.vy_m_s, p.vx_m_s)
                    } else {
                        libm::atan2(rim_xy.1 - p.y_m, rim_xy.0 - p.x_m)
                    }
                } else if !is_off {
                    if cur_spd > max_spd * 0.7 {
                        libm::atan2(p.vy_m_s, p.vx_m_s)
                    } else {
                        libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                    }
                } else if dist > 0.35 && cur_spd > 0.4 {
                    libm::atan2(p.vy_m_s, p.vx_m_s)
                } else {
                    libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                };
                if !airborne && !use_skc_ground_prep {
                    let turn_rate = Self::turn_rate_for(&self.tunables.physics, snap);
                    Self::turn_facing_toward(p, facing_target, turn_rate);
                }

                // Update defender Legal Guarding Position (LGP)
                if !is_off {
                    let bx_d = ball_xy.0 - p.x_m;
                    let by_d = ball_xy.1 - p.y_m;
                    let bd = libm::hypot(bx_d, by_d).max(1.0e-5);
                    let facing_cos = libm::cos(p.facing_rad) * (bx_d / bd)
                        + libm::sin(p.facing_rad) * (by_d / bd);
                    let grounded = p.z_m <= 0.02 && p.vz_m_s <= 0.0;
                    let vertical_contest_airborne = p.lgp_established_tick.is_some()
                        && p.action_state == PlayerActionState::ContestJump
                        && (p.z_m > 0.02 || p.vz_m_s > 0.05)
                        && cur_spd <= 0.75;
                    if is_legal_guarding_position(cur_spd, facing_cos, grounded) {
                        if p.lgp_established_tick.is_none() {
                            p.lgp_established_tick = Some(self.state.sim_tick);
                        }
                    } else if !fiba_active_legal_guarding_position(
                        p.lgp_established_tick.is_some(),
                        cur_spd,
                        facing_cos,
                        grounded,
                        vertical_contest_airborne,
                    ) {
                        p.lgp_established_tick = None;
                    }
                } else {
                    p.lgp_established_tick = None;
                }

                if !airborne
                    && !faking
                    && !is_grounded_shot_prep
                    && !(is_handler
                        && p_timer > 0
                        && matches!(
                            p_action,
                            PlayerActionState::Catch | PlayerActionState::Drive
                        ))
                {
                    p.action_state = if let Some(act_ov) = desired_action {
                        act_ov
                    } else if is_handler {
                        if cur_spd > 0.6 || p.footwork.dribble_status == DribbleStatus::Dribbling {
                            PlayerActionState::Dribble
                        } else {
                            PlayerActionState::Idle
                        }
                    } else if (eff_sprint_flag && cur_spd > max_spd * 0.72)
                        || cur_spd > max_spd * 0.80
                    {
                        PlayerActionState::Sprint
                    } else if cur_spd > 0.55 {
                        if is_off {
                            PlayerActionState::Jog
                        } else {
                            PlayerActionState::DefSlide
                        }
                    } else {
                        PlayerActionState::Idle
                    };
                }

                let holding_screen = is_off && desired_action == Some(PlayerActionState::SetScreen);
                let rad = snap.physical.collision_radius_m();
                // Sideline is a rule line, not a physical wall: ball-handler and off-ball
                // players share the exact same arena runoff bounds; L2 rules adjudicate OOB.
                let bounds = self.geom.playable_bounds(rad);
                let cid = canonical_actor_id(self.canonical_team_ids[team_idx], rank);
                if is_off {
                    if !airborne && reentry.is_none() {
                        off_actor_idx[p_pos] = actor_count;
                        off_caps[p_pos] = cap_spd;
                        off_navigation[p_pos] = navigation;
                    }
                    off_holding_screen[p_pos] = holding_screen;
                }
                let (front_half_m, side_half_m) = crate::physics::actor_body_half_extents(
                    &snap.physical,
                    p.action_state,
                    p.z_m <= 0.02 && p.vz_m_s <= 0.0,
                    libm::hypot(p.vx_m_s, p.vy_m_s),
                );
                actors[actor_count] = CcdActor {
                    slot: slot_idx,
                    canonical_actor_id: cid,
                    x: p.x_m,
                    y: p.y_m,
                    vx: p.vx_m_s,
                    vy: p.vy_m_s,
                    radius: rad,
                    facing_x: libm::cos(p.facing_rad),
                    facing_y: libm::sin(p.facing_rad),
                    front_half_m,
                    side_half_m,
                    inv_mass: 1.0 / snap.physical.weight_kg.max(55.0),
                    bounds,
                };
                actor_count += 1;
            }
        }
        if let Some((dr, rec_ticks)) = pending_crossover_hit {
            let dp = &mut self.state.players[usize::from(dr)];
            if dp.contact_recovery_ticks < rec_ticks {
                dp.contact_recovery_ticks = rec_ticks;
            }
        }
        CcdActorBatch {
            actors,
            actor_count,
            off_actor_idx,
            off_caps,
            off_holding_screen,
            off_navigation,
        }
    }
}

impl SimulationEngine {
    /// Zero-AI single-tick L1 kinematics + swept CCD step consuming existing `player_harnesses[slot].motor`.
    /// Intended for isolated ground-locomotion physics axiom tests without invoking L3/L4 cognition.
    pub fn step_l1_kinematics_only(&mut self) {
        let off_idx = self
            .state
            .possession_side
            .map(|s| {
                if s == CommandSide::Home {
                    0usize
                } else {
                    1usize
                }
            })
            .unwrap_or(0);
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let owner_slot_opt = self.state.ball.owner_slot;
        let ball_xy = (self.state.ball.position_m[0], self.state.ball.position_m[1]);
        let plans = self.compute_kinematic_plans(KinematicPlanContext { off_idx });
        let mut batch = self.build_ccd_actors(CcdBuildContext {
            off_idx,
            owner_slot_opt,
            ball_xy,
            rim_xy,
            plans: &plans.plans,
        });
        let _ = self.run_ccd_on_actors(&mut batch.actors[..batch.actor_count]);
        for a in &batch.actors[..batch.actor_count] {
            let r = self.state.team_states[a.slot / 5].active_lineup_slots[a.slot % 5];
            if r != ROSTER_IDX_NONE {
                let p = &mut self.state.players[usize::from(r)];
                p.x_m = a.x;
                p.y_m = a.y;
                p.vx_m_s = a.vx;
                p.vy_m_s = a.vy;
            }
        }
    }
}

#[cfg(test)]
mod dribble_cadence_tests {
    use super::*;

    #[test]
    fn dribble_hand_selects_outside_and_shielded_hand_symmetrically() {
        // Right-handed player facing +x (0 rad): body-right is -y, body-left is +y.
        // Moving toward -y (body-right) -> right hand (+1); moving toward +y (body-left) -> left hand (-1).
        assert_eq!(
            preferred_dribble_hand_for_geometry(0, 0.0, [2.0, -1.5], [0.0, 0.0], None),
            1
        );
        assert_eq!(
            preferred_dribble_hand_for_geometry(0, 0.0, [2.0, 1.5], [0.0, 0.0], None),
            -1
        );
        // 180° rotated (facing -x = PI rad): body-right is +y, body-left is -y.
        assert_eq!(
            preferred_dribble_hand_for_geometry(0, core::f64::consts::PI, [-2.0, 1.5], [0.0, 0.0], None),
            1
        );
        assert_eq!(
            preferred_dribble_hand_for_geometry(0, core::f64::consts::PI, [-2.0, -1.5], [0.0, 0.0], None),
            -1
        );
        // Stationary facing +x with close defender on body-right (-y) -> shields to left hand (-1).
        assert_eq!(
            preferred_dribble_hand_for_geometry(0, 0.0, [0.0, 0.0], [0.0, 0.0], Some([0.8, -0.6])),
            -1
        );
        // Close defender on body-left (+y) -> shields to right hand (+1).
        assert_eq!(
            preferred_dribble_hand_for_geometry(0, 0.0, [0.0, 0.0], [0.0, 0.0], Some([0.8, 0.6])),
            1
        );
        // No lateral drive & no close defender -> dominant hand (0=right->+1, 1=left->-1).
        assert_eq!(
            preferred_dribble_hand_for_geometry(0, 0.0, [0.0, 0.0], [0.0, 0.0], None),
            1
        );
        assert_eq!(
            preferred_dribble_hand_for_geometry(1, 0.0, [0.0, 0.0], [0.0, 0.0], None),
            -1
        );
    }

    #[test]
    fn off_hand_speed_factor_scales_monotonically_with_ball_handle() {
        assert!((off_hand_drive_speed_factor(40, false) - 1.0).abs() < 1e-12);
        let low = off_hand_drive_speed_factor(35, true);
        let mid = off_hand_drive_speed_factor(65, true);
        let elite = off_hand_drive_speed_factor(95, true);
        assert!(low < mid && mid < elite && elite < 1.0);
        assert!(low > 0.90 && elite > 0.99);
    }

    #[test]
    fn one_dribble_then_gather_preserves_single_bounce_over_14_ticks() {
        let mut p = PlayerRuntimeState::default();
        p.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
        p.action_state = PlayerActionState::Drive;

        // Tick 0: LiveTripleThreat -> Dribbling counts bounce #1.
        begin_live_dribble(&mut p);
        assert_eq!(p.dribbles_since_catch, 1);
        assert_eq!(p.dribble_cycle_ds, 0);

        // Ticks 0..2 (0.2s of explosive Drive before gather, cadence = 3 ds): still 1 physical bounce.
        for _ in 0..2 {
            advance_dribble_cadence(&mut p, BallState::Dribble, 4.5, false);
        }
        assert_eq!(p.dribbles_since_catch, 1);

        // Gather + 2 steps + layup windup for 10 more ticks:
        // Gathered / AirborneWithBall must NEVER increment dribbles_since_catch.
        p.footwork.dribble_status = DribbleStatus::Gathered;
        for _ in 0..6 {
            advance_dribble_cadence(&mut p, BallState::Held, 4.0, false);
        }
        p.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        for _ in 0..4 {
            advance_dribble_cadence(&mut p, BallState::Held, 3.5, false);
        }
        assert_eq!(p.dribbles_since_catch, 1);
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), p.dribbles_since_catch, 14, 0),
            Some(3)
        );
    }

    #[test]
    fn three_plus_dribbles_iso_exceeds_assist_limit() {
        let mut p = PlayerRuntimeState::default();
        p.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
        p.action_state = PlayerActionState::Dribble;

        begin_live_dribble(&mut p);
        assert_eq!(p.dribbles_since_catch, 1);

        // 14 ticks of normal-jog moving dribble (1.4s, cadence = 7 ds) completes 2 additional bounces -> total 3.
        for _ in 0..14 {
            advance_dribble_cadence(&mut p, BallState::Dribble, 3.2, false);
        }
        assert_eq!(p.dribbles_since_catch, 3);
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), p.dribbles_since_catch, 12, 0),
            None
        );
    }

    #[test]
    fn stationary_live_dribbling_advances_bounce_cadence_while_idle_does_not() {
        let mut p = PlayerRuntimeState::default();
        p.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
        p.action_state = PlayerActionState::Dribble;

        begin_live_dribble(&mut p);
        assert_eq!(p.dribbles_since_catch, 1);

        // Stationary slow-probe live dribbling (speed = 0.2, unpressured) uses 9 ds cadence:
        // 18 ticks completes 2 additional bounces -> total 3.
        for _ in 0..18 {
            advance_dribble_cadence(&mut p, BallState::Dribble, 0.2, false);
        }
        assert_eq!(p.dribbles_since_catch, 3);

        // Idle pose at low speed does not count as an active dribble bounce.
        p.action_state = PlayerActionState::Idle;
        for _ in 0..14 {
            advance_dribble_cadence(&mut p, BallState::Dribble, 0.1, false);
        }
        assert_eq!(p.dribbles_since_catch, 3);
    }

    #[test]
    fn dynamic_dribble_cadence_modulates_across_drive_jog_and_slow_probe() {
        assert_eq!(
            dribble_bounce_cadence_ds(PlayerActionState::Drive, 5.2, false),
            DRIBBLE_CADENCE_EXPLOSIVE_DS
        );
        assert_eq!(
            dribble_bounce_cadence_ds(PlayerActionState::Dribble, 3.0, false),
            DRIBBLE_CADENCE_NORMAL_DS
        );
        assert_eq!(
            dribble_bounce_cadence_ds(PlayerActionState::Dribble, 0.8, false),
            DRIBBLE_CADENCE_PROBE_DS
        );
        assert_eq!(
            dribble_bounce_cadence_ds(PlayerActionState::Dribble, 2.4, true),
            DRIBBLE_CADENCE_EXPLOSIVE_DS
        );

        let run_24_ticks = |action: PlayerActionState, speed: f64, pressured: bool| {
            let mut p = PlayerRuntimeState::default();
            p.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
            p.action_state = action;
            begin_live_dribble(&mut p);
            for _ in 0..24 {
                advance_dribble_cadence(&mut p, BallState::Dribble, speed, pressured);
            }
            p.dribbles_since_catch
        };
        let drive_bounces = run_24_ticks(PlayerActionState::Drive, 5.0, false);
        let jog_bounces = run_24_ticks(PlayerActionState::Dribble, 3.0, false);
        let probe_bounces = run_24_ticks(PlayerActionState::Dribble, 0.8, false);
        assert_eq!(drive_bounces, 1 + 24 / DRIBBLE_CADENCE_EXPLOSIVE_DS); // 1 + 24/4 = 7
        assert_eq!(jog_bounces, 1 + 24 / DRIBBLE_CADENCE_NORMAL_DS); // 1 + 24/6 = 5
        assert_eq!(probe_bounces, 1 + 24 / DRIBBLE_CADENCE_PROBE_DS); // 1 + 24/8 = 4
        assert!(drive_bounces > jog_bounces && jog_bounces > probe_bounces);
    }
}
