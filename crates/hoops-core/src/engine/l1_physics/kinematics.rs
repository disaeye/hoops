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
use crate::physics::{CcdActor, CourtGeometry, MAX_CCD_ACTORS};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::state::PlayerRuntimeState;

/// Deciseconds per physical dribble bounce at 10Hz by movement rhythm:
/// explosive drive / pressured speed (0.3s), normal jog/advance (0.5s), slow probe (0.7s).
pub(in crate::engine) const DRIBBLE_CADENCE_EXPLOSIVE_DS: u8 = 3;
pub(in crate::engine) const DRIBBLE_CADENCE_NORMAL_DS: u8 = 5;
pub(in crate::engine) const DRIBBLE_CADENCE_PROBE_DS: u8 = 7;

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
    pub(in crate::engine) is_on_ball_def_slot: bool,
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
    pub(in crate::engine) def_idx: usize,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) owner_slot_opt: Option<u8>,
    pub(in crate::engine) receiver_pos: Option<usize>,
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
}

pub(in crate::engine) struct KinematicPlans {
    pub(in crate::engine) plans: [Option<KinematicTargetPlan>; 10],
    pub(in crate::engine) immediate_lane_exit: [bool; 10],
    pub(in crate::engine) must_exit_paint: [bool; 5],
}

pub(in crate::engine) struct CcdBuildContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) def_idx: usize,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) owner_slot_opt: Option<u8>,
    pub(in crate::engine) receiver_pos: Option<usize>,
    pub(in crate::engine) ball_xy: (f64, f64),
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) is_man_to_man: bool,
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) plans: &'a [Option<KinematicTargetPlan>; 10],
    pub(in crate::engine) immediate_lane_exit: &'a [bool; 10],
    pub(in crate::engine) must_exit_paint: &'a [bool; 5],
    pub(in crate::engine) is_screen_or_dho: &'a [bool; 5],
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
    /// 纯几何三秒区最近退出点（进攻 3 秒区安全边界）。
    pub(in crate::engine) fn nearest_paint_exit_target(
        geom: &CourtGeometry,
        x_m: f64,
        y_m: f64,
        attack_dir: f64,
        _rim_x: f64,
    ) -> (f64, f64) {
        let half_w = geom.paint_width_m * 0.5 + 0.55;
        let top_x = attack_dir * (geom.half_length_m - geom.paint_length_m - 0.55);
        let side_y = if y_m >= 0.0 { half_w } else { -half_w };
        let d_side = libm::fabs(side_y - y_m);
        let d_top = libm::fabs(top_x - x_m);
        if d_side <= d_top {
            (
                x_m.clamp(-geom.half_length_m + 0.8, geom.half_length_m - 0.8),
                side_y,
            )
        } else {
            (
                top_x,
                y_m.clamp(-geom.half_width_m + 0.8, geom.half_width_m - 0.8),
            )
        }
    }

    /// 防守 3 秒安全退出覆盖（NBA 规则边界）。
    fn paint_tap_out_override(
        &self,
        def_idx: usize,
        roster: u8,
        in_frontcourt: bool,
        plan: KinematicTargetPlan,
    ) -> (KinematicTargetPlan, bool) {
        if !self.ruleset.clocks.defensive_3sec_enabled
            || !in_frontcourt
            || roster == ROSTER_IDX_NONE
        {
            return (plan, false);
        }
        let p = &self.state.players[usize::from(roster)];
        if p.paint_timer_ds < 18 {
            return (plan, false);
        }
        let off_idx = 1 - def_idx;
        let closely_guarding_any = self.state.team_states[off_idx]
            .active_lineup_slots
            .iter()
            .any(|&or_idx| {
                or_idx != ROSTER_IDX_NONE
                    && libm::hypot(
                        self.state.players[usize::from(or_idx)].x_m - p.x_m,
                        self.state.players[usize::from(or_idx)].y_m - p.y_m,
                    ) <= 1.05
            });
        if closely_guarding_any {
            return (plan, false);
        }
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let (ex, ey) =
            Self::nearest_paint_exit_target(&self.geom, p.x_m, p.y_m, attack_dir, rim_xy.0);
        (
            KinematicTargetPlan {
                target_x_m: ex,
                target_y_m: ey,
                action_override: Some(PlayerActionState::Sprint),
                speed_scale: 0.95,
                sprint_flag: true,
                is_on_ball_def_slot: plan.is_on_ball_def_slot,
            },
            true,
        )
    }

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
        let KinematicPlanContext {
            off_idx,
            def_idx,
            in_frontcourt,
            owner_slot_opt,
            receiver_pos,
            attack_dir,
            rim_xy,
        } = ctx;
        let mut plans: [Option<KinematicTargetPlan>; 10] = [None; 10];
        let mut immediate_lane_exit = [false; 10];
        let mut must_exit_paint = [false; 5];
        // 严格识别真实持球主防者：优先对位持球人的防守者，若发生换防或联防则取物理最近防守者。
        let on_ball_def_pos: Option<usize> = owner_slot_opt
            .filter(|&slot| usize::from(slot) / 5 == off_idx)
            .and_then(|slot| {
                let h_pos = usize::from(slot) % 5;
                let h_roster = self.state.team_states[off_idx].active_lineup_slots[h_pos];
                if h_roster == ROSTER_IDX_NONE {
                    return None;
                }
                let hp = &self.state.players[usize::from(h_roster)];
                let matchups = self.state.defense_plans[def_idx].matchups();
                let mut matched_pos = None;
                let mut matched_d = f64::INFINITY;
                let mut nearest_pos = None;
                let mut nearest_d = f64::INFINITY;
                for (dp, &matched_off) in matchups.iter().enumerate() {
                    let dr = self.state.team_states[def_idx].active_lineup_slots[dp];
                    if dr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let dp_ref = &self.state.players[usize::from(dr)];
                    let d = libm::hypot(dp_ref.x_m - hp.x_m, dp_ref.y_m - hp.y_m);
                    if d < nearest_d {
                        nearest_d = d;
                        nearest_pos = Some(dp);
                    }
                    if usize::from(matched_off) == h_pos && d < matched_d {
                        matched_d = d;
                        matched_pos = Some(dp);
                    }
                }
                match (matched_pos, nearest_pos) {
                    (Some(mp), Some(np)) if np != mp && nearest_d + 1.0 < matched_d => Some(np),
                    (Some(mp), _) => Some(mp),
                    (None, np) => np,
                }
            });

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
                    6.5 + (f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0) * 2.8
                };
                let (mut tx, mut ty) = if motor.active {
                    let ([px, py], _) = feasibility::project_nav_target(
                        &self.geom,
                        [player_ref.x_m, player_ref.y_m],
                        [player_ref.vx_m_s, player_ref.vy_m_s],
                        motor.target_xy,
                        max_decel,
                        0.85,
                        0.42,
                    );
                    (px, py)
                } else {
                    (player_ref.x_m, player_ref.y_m)
                };
                let mut act_ov = motor.action_override;
                let mut spd_scale = motor.speed_mode.tempo_scale();

                if is_off {
                    let is_handler = owner_slot_opt == Some(slot_idx as u8);
                    let receiving = receiver_pos == Some(p_pos);
                    // 接球者内核接球点优先
                    if receiving {
                        if let Some(pass) = self.state.ball.pass_ctx {
                            let ([rx, ry], _) = feasibility::project_nav_target(
                                &self.geom,
                                [player_ref.x_m, player_ref.y_m],
                                [player_ref.vx_m_s, player_ref.vy_m_s],
                                [pass.target_pos_m[0], pass.target_pos_m[1]],
                                max_decel,
                                feasibility::PASS_CATCH_MARGIN_X_M,
                                feasibility::PASS_CATCH_MARGIN_Y_M,
                            );
                            tx = rx;
                            ty = ry;
                            spd_scale = 0.96;
                            act_ov = Some(PlayerActionState::Sprint);
                        }
                    }
                    if is_handler && in_frontcourt {
                        let clamped_tx = if attack_dir > 0.0 {
                            tx.max(1.35)
                        } else {
                            tx.min(-1.35)
                        };
                        if (clamped_tx - tx).abs() > 1.0e-6 {
                            tx = clamped_tx;
                            spd_scale = spd_scale.max(0.65);
                        }
                    }
                    // 进攻 3 秒规则安全边界
                    let handler_needs_exit = is_handler
                        && player_ref.paint_timer_ds >= 16
                        && !(player_ref.action_state == PlayerActionState::Drive
                            && player_ref.action_timer_ds > 0
                            && player_ref.vx_m_s * attack_dir > 0.0)
                        && player_ref.shot_windup_ticks == 0
                        && !self.player_has_pending_shot(r)
                        && player_ref.footwork.dribble_status != DribbleStatus::Gathered;
                    let offball_needs_exit =
                        !is_handler && !receiving && player_ref.paint_timer_ds >= 15;
                    if in_frontcourt && (offball_needs_exit || handler_needs_exit) {
                        let (ex, ey) = Self::nearest_paint_exit_target(
                            &self.geom,
                            player_ref.x_m,
                            player_ref.y_m,
                            attack_dir,
                            rim_xy.0,
                        );
                        tx = ex;
                        ty = ey;
                        act_ov = None;
                        spd_scale = spd_scale.max(0.88);
                        must_exit_paint[p_pos] = true;
                    }
                    #[cfg(any(test, feature = "baseline-probe"))]
                    {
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
                        is_on_ball_def_slot: false,
                    });
                } else {
                    let base_plan = KinematicTargetPlan {
                        target_x_m: tx,
                        target_y_m: ty,
                        action_override: act_ov,
                        speed_scale: spd_scale,
                        sprint_flag: spd_scale >= 0.92,
                        is_on_ball_def_slot: on_ball_def_pos == Some(p_pos),
                    };
                    let (plan, exit) =
                        self.paint_tap_out_override(def_idx, r, in_frontcourt, base_plan);
                    #[cfg(test)]
                    {
                        self.transient_target_xy[slot_idx] = (plan.target_x_m, plan.target_y_m);
                    }
                    plans[slot_idx] = Some(plan);
                    immediate_lane_exit[slot_idx] = exit;
                }
            }
        }
        KinematicPlans {
            plans,
            immediate_lane_exit,
            must_exit_paint,
        }
    }

    pub(in crate::engine) fn build_ccd_actors(
        &mut self,
        ctx: CcdBuildContext<'_>,
    ) -> CcdActorBatch {
        let CcdBuildContext {
            off_idx,
            def_idx,
            in_frontcourt,
            handler_is_driving,
            owner_slot_opt,
            receiver_pos,
            ball_xy,
            attack_dir,
            rim_xy,
            is_man_to_man,
            off_xy,
            off_active,
            plans,
            immediate_lane_exit,
            must_exit_paint,
            is_screen_or_dho,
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
        for team_idx in 0..2 {
            let offset = team_idx * 15;
            let is_off = team_idx == off_idx;
            #[allow(clippy::needless_range_loop)]
            for p_pos in 0..5 {
                let slot_idx = team_idx * 5 + p_pos;
                let Some(KinematicTargetPlan {
                    target_x_m: tx,
                    target_y_m: ty,
                    action_override: mut desired_action,
                    speed_scale,
                    sprint_flag,
                    is_on_ball_def_slot,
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
                let strict_offball_actor = false;
                let mut eff_tx = tx;
                let mut eff_ty = ty;
                let mut eff_speed_scale = speed_scale;
                let mut lane_exit_override = immediate_lane_exit[slot_idx];
                // Final defensive 3-second lane tap-out safety barrier right before steering.
                let mut eff_sprint_flag = sprint_flag;
                if !is_off && in_frontcourt && r != crate::ROSTER_IDX_NONE {
                    let (overridden, exit) = self.paint_tap_out_override(
                        def_idx,
                        r,
                        in_frontcourt,
                        KinematicTargetPlan {
                            target_x_m: eff_tx,
                            target_y_m: eff_ty,
                            action_override: desired_action,
                            speed_scale: eff_speed_scale,
                            sprint_flag: eff_sprint_flag,
                            is_on_ball_def_slot,
                        },
                    );
                    eff_tx = overridden.target_x_m;
                    eff_ty = overridden.target_y_m;
                    desired_action = overridden.action_override;
                    eff_speed_scale = overridden.speed_scale;
                    eff_sprint_flag = overridden.sprint_flag;
                    lane_exit_override = lane_exit_override || exit;
                }
                let base_tx = eff_tx;
                let base_ty = eff_ty;
                {
                    let p = &mut self.state.players[r as usize];
                    if !is_off && in_frontcourt && !is_on_ball_def_slot && is_man_to_man {
                        let urgent_lane_exit =
                            self.ruleset.clocks.defensive_3sec_enabled && p.paint_timer_ds >= 23u16;
                        if lane_exit_override
                            || urgent_lane_exit
                            || eff_sprint_flag
                            || desired_action == Some(PlayerActionState::NavScreen)
                            || !p.help_target_valid
                        {
                            p.help_committed_xy = [base_tx, base_ty];
                            p.help_target_valid = true;
                            p.help_reaction_timer_ds = 0;
                        } else if libm::hypot(
                            base_tx - p.help_committed_xy[0],
                            base_ty - p.help_committed_xy[1],
                        ) > 0.75
                        {
                            if p.help_reaction_timer_ds == 0 {
                                let help_iq =
                                    f64::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
                                let [min_d, max_d] =
                                    self.tunables.physics.help_reaction_delay_min_max_ds;
                                let d_ticks = ((max_d as f64)
                                    - help_iq * ((max_d.saturating_sub(min_d)) as f64))
                                    .round()
                                    .clamp(1.0, 4.0)
                                    as u8;
                                p.help_reaction_timer_ds = d_ticks;
                            }
                            if p.help_reaction_timer_ds > 0 {
                                p.help_reaction_timer_ds -= 1;
                                if p.help_reaction_timer_ds > 0 {
                                    eff_tx = p.help_committed_xy[0];
                                    eff_ty = p.help_committed_xy[1];
                                } else {
                                    p.help_committed_xy = [base_tx, base_ty];
                                }
                            }
                        } else {
                            p.help_committed_xy = [base_tx, base_ty];
                            p.help_reaction_timer_ds = 0;
                        }
                    } else if !is_off {
                        p.help_committed_xy = [base_tx, base_ty];
                        p.help_target_valid = true;
                        p.help_reaction_timer_ds = 0;
                    }
                }

                if is_off
                    && (!is_handler || !in_frontcourt)
                    && receiver_pos != Some(p_pos)
                    && desired_action != Some(PlayerActionState::SetScreen)
                    && !self.player_harnesses[slot_idx].motor.avoidance_exempt
                {
                    let me_p = &self.state.players[r as usize];
                    let px = me_p.x_m;
                    let py = me_p.y_m;
                    let pvx = me_p.vx_m_s;
                    let pvy = me_p.vy_m_s;
                    let mut avoid_x = 0.0_f64;
                    let mut avoid_y = 0.0_f64;
                    let mut min_mate_d = 99.0_f64;
                    for k in 0..5 {
                        if k == p_pos || !off_active[k] {
                            continue;
                        }
                        let kr = self.state.team_states[off_idx].active_lineup_slots[k];
                        let (kvx, kvy) = if kr != ROSTER_IDX_NONE {
                            let kp = &self.state.players[usize::from(kr)];
                            (kp.vx_m_s, kp.vy_m_s)
                        } else {
                            (0.0, 0.0)
                        };
                        let dx_now = px - off_xy[k].0;
                        let dy_now = py - off_xy[k].1;
                        let d_now = libm::hypot(dx_now, dy_now);
                        // 0.25s + 0.50s 双窗口运动前瞻：提前预判并平滑绕开即将交汇的队友
                        let dx_f1 = (px + pvx * 0.25) - (off_xy[k].0 + kvx * 0.25);
                        let dy_f1 = (py + pvy * 0.25) - (off_xy[k].1 + kvy * 0.25);
                        let d_f1 = libm::hypot(dx_f1, dy_f1);
                        let dx_f2 = (px + pvx * 0.50) - (off_xy[k].0 + kvx * 0.50);
                        let dy_f2 = (py + pvy * 0.50) - (off_xy[k].1 + kvy * 0.50);
                        let d_f2 = libm::hypot(dx_f2, dy_f2);
                        let (dx_m, dy_m, d_m) = if d_f1 <= d_now && d_f1 <= d_f2 {
                            (dx_f1, dy_f1, d_f1)
                        } else if d_f2 < d_now {
                            (dx_f2, dy_f2, d_f2)
                        } else {
                            (dx_now, dy_now, d_now)
                        };
                        if d_m < min_mate_d {
                            min_mate_d = d_m;
                        }
                        // 纯物理个人空间/防贴死尺度（<= 1.45m）；球场 Spacing 100% 由 L3 连续空间效用决定
                        let screen_pair = is_screen_or_dho[p_pos] && is_screen_or_dho[k];
                        let sep_r = if screen_pair {
                            0.95
                        } else if is_handler {
                            1.25
                        } else {
                            1.45
                        };
                        let sideline_thresh = (self.geom.half_width_m - 2.6).max(1.5);
                        let baseline_thresh = (self.geom.half_length_m - 2.5).max(3.0);
                        if d_m < sep_r {
                            let (mut ux, mut uy) = if d_m > 0.05 {
                                (dx_m / d_m, dy_m / d_m)
                            } else {
                                (0.0, if p_pos > k { 1.0 } else { -1.0 })
                            };
                            // 边线/底线/底角防卡墙：阈值由 self.geom 动态派生，兼容 NBA/FIBA
                            let near_sideline = (py > sideline_thresh && uy > 0.15)
                                || (py < -sideline_thresh && uy < -0.15);
                            let near_baseline = (px > baseline_thresh && ux > 0.15)
                                || (px < -baseline_thresh && ux < -0.15);
                            if near_sideline && near_baseline {
                                ux = if px > 0.0 { -0.707 } else { 0.707 };
                                uy = if py > 0.0 { -0.707 } else { 0.707 };
                            } else if near_sideline {
                                let inward_y = if py > 0.0 { -0.48 } else { 0.48 };
                                let tang_x = if dx_m.abs() > 0.12 {
                                    dx_m.signum()
                                } else if p_pos > k {
                                    1.0
                                } else {
                                    -1.0
                                };
                                if px.abs() > baseline_thresh && px * tang_x > 0.0 {
                                    ux = if px > 0.0 { -0.707 } else { 0.707 };
                                    uy = if py > 0.0 { -0.707 } else { 0.707 };
                                } else {
                                    ux = tang_x * 0.90;
                                    uy = inward_y;
                                }
                            } else if near_baseline {
                                let inward_x = if px > 0.0 { -0.48 } else { 0.48 };
                                let tang_y = if dy_m.abs() > 0.12 {
                                    dy_m.signum()
                                } else if p_pos > k {
                                    1.0
                                } else {
                                    -1.0
                                };
                                if py.abs() > sideline_thresh && py * tang_y > 0.0 {
                                    ux = if px > 0.0 { -0.707 } else { 0.707 };
                                    uy = if py > 0.0 { -0.707 } else { 0.707 };
                                } else {
                                    ux = inward_x;
                                    uy = tang_y * 0.90;
                                }
                            }
                            let w = (sep_r - d_m) / sep_r;
                            let gain = if is_handler { 1.35 } else { 1.65 };
                            let push = gain * w;
                            avoid_x += ux * push;
                            avoid_y += uy * push;
                        }
                    }
                    let avoid_mag = libm::hypot(avoid_x, avoid_y);
                    if avoid_mag > 0.05 {
                        let raw_ax = eff_tx + avoid_x;
                        let raw_ay = eff_ty + avoid_y;
                        let (adj_x, adj_y) = if !is_handler && min_mate_d < 1.15 {
                            (
                                px + (raw_ax - px) * 0.35 + avoid_x * 0.85,
                                py + (raw_ay - py) * 0.35 + avoid_y * 0.85,
                            )
                        } else {
                            (raw_ax, raw_ay)
                        };
                        let avoid_decel =
                            6.5 + (f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0) * 2.8;
                        let ([mut cx, cy], _) = feasibility::project_nav_target(
                            &self.geom,
                            [px, py],
                            [pvx, pvy],
                            [adj_x, adj_y],
                            avoid_decel,
                            0.85,
                            0.42,
                        );
                        if in_frontcourt && (px * attack_dir) > 0.8 {
                            cx = if attack_dir > 0.0 {
                                cx.max(1.0)
                            } else {
                                cx.min(-1.0)
                            };
                        }
                        if !must_exit_paint[p_pos]
                            || !self
                                .geom
                                .footprint_intersects_paint(cx, cy, attack_dir, 0.0, 0.40)
                        {
                            eff_tx = cx;
                            eff_ty = cy;
                        }
                        let pen = ((1.45 - min_mate_d) / 0.65).clamp(0.0, 1.0);
                        if pen > 0.0 {
                            eff_speed_scale = eff_speed_scale.max(0.60 + 0.25 * pen);
                        }
                    }
                }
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
                let screen_face_target =
                    if is_off && desired_action == Some(PlayerActionState::SetScreen) {
                        // Prefer facing the defender nearest to the ball handler (chase defender)
                        // using only public court positions; fall back to screener position if no owner.
                        let sp = &self.state.players[r as usize];
                        let ref_xy = self
                            .state
                            .ball
                            .owner_slot
                            .and_then(|s| {
                                self.state.team_states[off_idx]
                                    .active_lineup_slots
                                    .get(usize::from(s) % 5)
                                    .copied()
                            })
                            .filter(|&hr| hr != ROSTER_IDX_NONE)
                            .map_or((sp.x_m, sp.y_m), |hr| {
                                let hp = &self.state.players[usize::from(hr)];
                                (hp.x_m, hp.y_m)
                            });
                        let mut best_d = f64::INFINITY;
                        let mut best_xy: Option<(f64, f64)> = None;
                        for &dr in &self.state.team_states[def_idx].active_lineup_slots {
                            if dr == ROSTER_IDX_NONE {
                                continue;
                            }
                            let dp = &self.state.players[usize::from(dr)];
                            let d = libm::hypot(dp.x_m - ref_xy.0, dp.y_m - ref_xy.1);
                            if d < best_d {
                                best_d = d;
                                best_xy = Some((dp.x_m, dp.y_m));
                            }
                        }
                        best_xy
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
                let airborne = p.z_m > 0.0 || p.vz_m_s > 0.0;
                let is_grounded_shot_prep = is_handler && !airborne && is_shot_ground_prep;
                let dx = eff_tx - p.x_m;
                let dy = eff_ty - p.y_m;
                let max_spd = self.tunables.physics.max_offball_speed_min_max_m_s[0]
                    + (f64::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0)
                        * (self.tunables.physics.max_offball_speed_min_max_m_s[1]
                            - self.tunables.physics.max_offball_speed_min_max_m_s[0]);
                let is_gathered_handler =
                    is_handler && p.footwork.dribble_status == DribbleStatus::Gathered;
                // Keep residual catch motion separate from the decision to start a
                // dribble. Moving receivers still follow their adjustment trajectory;
                // only an already planted receiver preserves its stance for the read.
                let direct_catch = is_handler
                    && in_frontcourt
                    && !must_exit_paint[p_pos]
                    && reentry.is_none()
                    && p_action == PlayerActionState::Catch
                    && has_last_passer
                    && p.footwork.gather_tick == Some(last_pass_tick)
                    && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat;
                let hold_plant =
                    direct_catch && pass_age <= 7 && u32::from(p_timer) + pass_age == 9;
                let suppress_residual_dribble = direct_catch && (pass_age <= 2 || hold_plant);
                if hold_plant || is_grounded_shot_prep {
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
                } else if !airborne
                    && (is_gathered_handler || hold_plant || faking || is_grounded_shot_prep)
                {
                    Self::brake_player(p, self.tunables.physics.shot_windup_params[4]);
                }
                let cur_v = libm::hypot(p.vx_m_s, p.vy_m_s);
                let fatigue = player_fatigue(p, &self.tunables);
                let is_drive = is_handler && p_action == PlayerActionState::Drive && p_timer > 0;
                let is_handler_probe = is_handler
                    && !is_drive
                    && in_frontcourt
                    && !eff_sprint_flag
                    && !must_exit_paint[p_pos]
                    && reentry.is_none();
                let cap_spd = if use_skc_ground_prep {
                    cur_v
                } else if is_gathered_handler || is_grounded_shot_prep {
                    0.0
                } else if is_drive {
                    max_spd * 0.965
                } else if is_handler_probe {
                    max_spd * eff_speed_scale.min(0.60)
                } else if is_on_ball_def_slot {
                    if handler_is_driving {
                        max_spd * 0.95 * eff_speed_scale.max(0.92)
                    } else {
                        max_spd * 0.96 * eff_speed_scale
                    }
                } else {
                    max_spd * eff_speed_scale
                };
                let acceleration = f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0;
                let ball_handle = f64::from(snap.attributes[AttrIdx::BallHandle]) / 99.0;
                let def_agility = f64::from(snap.attributes[AttrIdx::LateralAgility]) / 99.0;
                let drive_first_step_burst = is_drive
                    && p.burst_energy > 10.0
                    && (cur_v < max_spd * 0.76
                        || self.state.play_screen_contact_ds[off_idx] > 0
                        || self.state.screen_ready_ticks[off_idx] > 0);
                let max_acc = if drive_first_step_burst {
                    (9.0 + acceleration * 3.2 + ball_handle * 1.6) * (1.0 - 0.18 * fatigue)
                } else if is_handler_probe {
                    5.6 + acceleration * 2.2
                } else if is_on_ball_def_slot && handler_is_driving {
                    (9.2 + acceleration * 3.2 + def_agility * 1.4) * (1.0 - 0.18 * fatigue)
                } else if is_on_ball_def_slot || eff_sprint_flag {
                    8.5 + acceleration * 3.0
                } else {
                    6.4 + acceleration * 3.0
                };
                let is_closeout = !is_off
                    && (p_action == PlayerActionState::Closeout
                        || desired_action == Some(PlayerActionState::Closeout));
                let to_ball_x = ball_xy.0 - p.x_m;
                let to_ball_y = ball_xy.1 - p.y_m;
                let dist_to_ball = libm::hypot(to_ball_x, to_ball_y);
                let closing_ball_spd = if dist_to_ball > 1.0e-5 {
                    (p.vx_m_s * to_ball_x + p.vy_m_s * to_ball_y) / dist_to_ball
                } else {
                    0.0
                };
                let desired_norm = libm::hypot(dx, dy);
                let vel_target_cos = if cur_v > 1.0e-5 && desired_norm > 1.0e-5 {
                    (p.vx_m_s * dx + p.vy_m_s * dy) / (cur_v * desired_norm)
                } else {
                    1.0
                };
                let facing_target_cos = if desired_norm > 1.0e-5 {
                    (libm::cos(p.facing_rad) * dx + libm::sin(p.facing_rad) * dy) / desired_norm
                } else {
                    1.0
                };
                let closing_target_spd = if desired_norm > 1.0e-5 {
                    (p.vx_m_s * dx + p.vy_m_s * dy) / desired_norm
                } else {
                    0.0
                };
                let closeout_slide = !is_off
                    && ((is_closeout
                        && desired_norm <= 2.15
                        && cur_v > 3.3
                        && closing_target_spd > 2.4)
                        || (is_on_ball_def_slot
                            && dist_to_ball <= 2.30
                            && cur_v > 3.2
                            && closing_ball_spd > 2.6
                            && vel_target_cos < 0.25));
                let mut profile = locomotion.for_player(snap);
                profile.lateral_cap *= 1.0 - 0.22 * fatigue;
                profile.lateral_acc *= 1.0 - 0.22 * fatigue;
                let mut player_nav_bounds = stop_bounds;
                if is_handler && in_frontcourt && !airborne && (p.x_m * attack_dir) >= 0.85 {
                    if attack_dir > 0.0 {
                        player_nav_bounds.min_x = player_nav_bounds.min_x.max(0.85);
                    } else {
                        player_nav_bounds.max_x = player_nav_bounds.max_x.min(-0.85);
                    }
                }
                // Defensive hip-flip / lateral momentum lag: genuine sharp direction reversal
                // while moving fast induces physical lateral + turning inertia scaled by LateralAgility.
                // Evaluated before NavigationVelocity::for_player so boundary stopping distance
                // reflects the reduced lateral acceleration, and hip_lag >= 2 prevents consecutive-tick chaining.
                let near_nav_boundary = p.x_m <= player_nav_bounds.min_x + 0.90
                    || p.x_m >= player_nav_bounds.max_x - 0.90
                    || p.y_m <= player_nav_bounds.min_y + 0.90
                    || p.y_m >= player_nav_bounds.max_y - 0.90;
                let def_hip_flip = !is_off
                    && !airborne
                    && !lane_exit_override
                    && reentry.is_none()
                    && !closeout_slide
                    && p.contact_recovery_ticks == 0
                    && !near_nav_boundary
                    && desired_norm > 0.35
                    && ((cur_v > 2.6 && vel_target_cos < -0.15)
                        || (cur_v > 2.6 && facing_target_cos < -0.15 && vel_target_cos < 0.0));
                if def_hip_flip {
                    let agility = f64::from(snap.attributes[AttrIdx::LateralAgility]) / 99.0;
                    let hip_lag: u8 = if cur_v > 3.8 && agility < 0.72 { 3 } else { 2 };
                    p.contact_recovery_ticks = p.contact_recovery_ticks.max(hip_lag);
                    profile.lateral_acc *= 0.62 + 0.22 * agility;
                    profile.lateral_cap *= 0.76 + 0.16 * agility;
                }
                let navigation = physics::NavigationVelocity::for_player(
                    p,
                    player_nav_bounds,
                    max_acc,
                    &profile,
                );
                let dist = if airborne
                    || is_gathered_handler
                    || hold_plant
                    || faking
                    || is_grounded_shot_prep
                {
                    libm::hypot(dx, dy)
                } else if closeout_slide {
                    Self::brake_player(p, max_acc * 0.78);
                    if p.contact_recovery_ticks == 0 {
                        p.contact_recovery_ticks = if cur_v > 4.4 { 4 } else { 3 };
                    }
                    libm::hypot(dx, dy)
                } else {
                    Self::steer_player_velocity(p, dx, dy, cap_spd, max_acc, &profile, navigation)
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

                // A strict off-ball actor only turns toward the ball it can
                // actually see from where it stands; the authoritative position
                // stays an execution input, never a facing cue.
                let local_ball = !(strict_offball_actor
                    && !crate::perception::sight_line_clear(
                        [p.x_m, p.y_m],
                        p.facing_rad,
                        [ball_xy.0, ball_xy.1],
                    ));
                if is_handler
                    && cur_spd > 0.75
                    && !faking
                    && !hold_plant
                    && !is_grounded_shot_prep
                    && !suppress_residual_dribble
                    && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat
                {
                    begin_live_dribble(p);
                }
                let motor_cmd = self.player_harnesses[slot_idx].motor;
                let facing_target = if desired_action == Some(PlayerActionState::SetScreen) {
                    if local_ball {
                        if let Some((dx_f, dy_f)) = screen_face_target {
                            libm::atan2(dy_f - p.y_m, dx_f - p.x_m)
                        } else {
                            libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                        }
                    } else {
                        p.facing_rad
                    }
                } else if is_handler
                    && (p_action == PlayerActionState::PostBackdown
                        || desired_action == Some(PlayerActionState::PostBackdown))
                {
                    // 背身单打时背对篮筐
                    libm::atan2(p.y_m - rim_xy.1, p.x_m - rim_xy.0)
                } else if motor_cmd.active && motor_cmd.facing_rad.is_finite() {
                    // 优先消费 L3 下发的 MotorCommand.facing_rad，在物理转向角速度限制下平滑转向
                    motor_cmd.facing_rad
                } else if is_handler {
                    if cur_spd > 0.75 && !faking && !hold_plant && !is_grounded_shot_prep {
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
                } else if local_ball {
                    libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                } else {
                    p.facing_rad
                };
                if !airborne && !use_skc_ground_prep {
                    let turn_rate =
                        Self::turn_rate_for(&self.tunables.physics, snap, p.contact_recovery_ticks);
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
                    p.action_state = if hold_plant {
                        PlayerActionState::Idle
                    } else if let Some(act_ov) = desired_action {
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
                let is_grounded_ball_handler = self.state.ball.owner_slot == Some(slot_idx as u8)
                    && p.z_m <= 0.02
                    && p.vz_m_s <= 0.0
                    && !p.oob_reentry_pending
                    && !self.geom.is_out_of_bounds(p.x_m, p.y_m);
                let bounds = if is_grounded_ball_handler {
                    self.geom.inbounds_nav_bounds(rad)
                } else {
                    self.geom.playable_bounds(rad)
                };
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

#[cfg(test)]
mod dribble_cadence_tests {
    use super::*;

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

        // 10 ticks of normal-jog moving dribble (1.0s, cadence = 5 ds) completes 2 additional bounces -> total 3.
        for _ in 0..10 {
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

        // Stationary slow-probe live dribbling (speed = 0.2, unpressured) uses 7 ds cadence:
        // 14 ticks completes 2 additional bounces -> total 3.
        for _ in 0..14 {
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

        let run_15_ticks = |action: PlayerActionState, speed: f64, pressured: bool| {
            let mut p = PlayerRuntimeState::default();
            p.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
            p.action_state = action;
            begin_live_dribble(&mut p);
            for _ in 0..15 {
                advance_dribble_cadence(&mut p, BallState::Dribble, speed, pressured);
            }
            p.dribbles_since_catch
        };
        let drive_bounces = run_15_ticks(PlayerActionState::Drive, 5.0, false);
        let jog_bounces = run_15_ticks(PlayerActionState::Dribble, 3.0, false);
        let probe_bounces = run_15_ticks(PlayerActionState::Dribble, 0.8, false);
        assert_eq!(drive_bounces, 6); // 1 + 15/3
        assert_eq!(jog_bounces, 4); // 1 + 15/5
        assert_eq!(probe_bounces, 3); // 1 + 15/7
        assert!(drive_bounces > jog_bounces && jog_bounces > probe_bounces);
    }
}
