// 物理模块：球员竖直运动学（精确抛体与物理着地）、动作计时器、各向异性速度转向、身体朝向惯性、
// 连续碰撞检测与前置接触力学，以及发球与抢篮板阶段的运动学推进。

use crate::canonical_le_bytes::quantize_mm;
use crate::execution_hooks;
use crate::model::{BALL_RADIUS_M, GRAVITY_M_S2};
use crate::physics::projectile::{
    advance_ball, advance_exact, advance_player_airborne, BallGroundParams,
};
use crate::physics::{run_swept_ccd_step, CcdActor, ContactPairs, PlayableBounds};
use crate::rng::RngBudgetExceeded;
use crate::rotation::canonical_actor_id;
use crate::{config_ir::*, enums::*, state::*, tunables::*};

use crate::engine::l1_physics::feasibility;
use crate::engine::SimulationEngine;

/// 滞空动作：仅由物理着地结束
const AIRBORNE_ACTIONS: [PlayerActionState; 5] = [
    PlayerActionState::ContestJump,
    PlayerActionState::ReboundJump,
    PlayerActionState::ShootJumper,
    PlayerActionState::Layup,
    PlayerActionState::Dunk,
];

/// 把角度归一到 (-π, π]
#[inline]
pub(in crate::engine) fn wrap_angle(rad: f64) -> f64 {
    let two_pi = 2.0 * core::f64::consts::PI;
    let mut r = rad % two_pi;
    if r <= -core::f64::consts::PI {
        r += two_pi;
    } else if r > core::f64::consts::PI {
        r -= two_pi;
    }
    r
}

/// 运动学各向异性参数：横移 / 后退相对前进的速度与加速度比例、恢复期转向惩罚
#[derive(Debug, Clone, Copy)]
pub(in crate::engine) struct LocomotionProfile {
    pub lateral_cap: f64,
    pub backward_cap: f64,
    pub lateral_acc: f64,
    pub backward_acc: f64,
    pub recovery_penalty: f64,
}

impl LocomotionProfile {
    pub(in crate::engine) fn from_tunables(t: &PhysicsTunables) -> Self {
        Self {
            lateral_cap: t.locomotion_params[0],
            backward_cap: t.locomotion_params[1],
            lateral_acc: t.locomotion_params[2],
            backward_acc: t.locomotion_params[3],
            recovery_penalty: t.locomotion_params[5],
        }
    }

    pub(in crate::engine) fn for_player(mut self, snap: &CompiledPlayerSnapshot) -> Self {
        let agility = f64::from(snap.attributes[AttrIdx::LateralAgility]) / 99.0;
        let speed = f64::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0;
        self.lateral_cap *= (0.7 + 0.3 * agility) / (0.7 + 0.3 * speed);
        self.lateral_acc *= 0.7 + 0.3 * agility;
        self
    }

    /// 按恢复时间降低转向和加速能力。
    #[inline]
    pub fn recovery_scale(&self, recovery_ticks: u8) -> f64 {
        1.0 - self.recovery_penalty * (f64::from(recovery_ticks.min(4))) / 4.0
    }
}

/// Limits on *intentional* outward speed, derived from the observed room to
/// stop. These are not collision walls or position constraints.
#[derive(Debug, Clone, Copy)]
pub(in crate::engine) struct NavigationVelocity {
    min: (f64, f64),
    max: (f64, f64),
}

impl NavigationVelocity {
    pub(in crate::engine) const STOP_BUFFER_M: f64 = 0.25;
    const REENTRY_DEPTH_M: f64 = 0.55;

    pub(in crate::engine) const UNRESTRICTED: Self = Self {
        min: (f64::NEG_INFINITY, f64::NEG_INFINITY),
        max: (f64::INFINITY, f64::INFINITY),
    };

    #[inline]
    pub(in crate::engine) fn is_near_boundary(
        &self,
        x_m: f64,
        y_m: f64,
        margin_x: f64,
        margin_y: f64,
    ) -> bool {
        (self.min.0.is_finite() && x_m <= self.min.0 + margin_x)
            || (self.max.0.is_finite() && x_m >= self.max.0 - margin_x)
            || (self.min.1.is_finite() && y_m <= self.min.1 + margin_y)
            || (self.max.1.is_finite() && y_m >= self.max.1 - margin_y)
    }

    pub(in crate::engine) fn for_player(
        p: &PlayerRuntimeState,
        court: PlayableBounds,
        max_acc: f64,
        profile: &LocomotionProfile,
    ) -> Self {
        if p.z_m > 0.0 || p.vz_m_s > 0.0 {
            return Self::UNRESTRICTED;
        }
        // One decision tick plus the braking distance v²/(2a). Allow for the
        // weaker lateral plant and recovery without pretending it is a wall.
        let a = max_acc * profile.recovery_scale(p.contact_recovery_ticks);
        let (sin, cos) = (libm::sin(p.facing_rad).abs(), libm::cos(p.facing_rad).abs());
        let axis_acc = |forward: f64, lateral: f64| {
            a * (forward + lateral * profile.lateral_acc.min(1.0)) / (forward + lateral)
        };
        let max_speed = |room: f64, decel: f64| {
            let one_tick = decel * 0.1;
            libm::sqrt(one_tick * one_tick + 2.0 * decel * room.max(0.0)) - one_tick
        };
        let ax = axis_acc(cos, sin);
        let ay = axis_acc(sin, cos);
        Self {
            min: (
                -max_speed(p.x_m - court.min_x, ax),
                -max_speed(p.y_m - court.min_y, ay),
            ),
            max: (
                max_speed(court.max_x - p.x_m, ax),
                max_speed(court.max_y - p.y_m, ay),
            ),
        }
    }

    /// A runner carried out by momentum or contact first regains a legal
    /// route via the nearby line, not by tracking a distant mark along the runoff.
    pub(in crate::engine) fn reentry_target(
        geom: &crate::physics::CourtGeometry,
        p: &PlayerRuntimeState,
    ) -> Option<(f64, f64)> {
        if p.z_m > 0.0
            || p.vz_m_s > 0.0
            || (!geom.is_out_of_bounds(p.x_m, p.y_m) && !p.oob_reentry_pending)
        {
            return None;
        }
        Some(
            geom.inbounds_nav_bounds(Self::REENTRY_DEPTH_M)
                .clamp(p.x_m, p.y_m),
        )
    }

    /// A player who leaves the ground cannot steer until landing, so takeoff is
    /// the last moment to see the line: cap outward horizontal speed so the
    /// analytic landing point (`2·vz/g` of flight from rest height) stays inside
    /// the stop buffer. Never adds speed toward the court.
    pub(in crate::engine) fn clamp_takeoff(p: &mut PlayerRuntimeState, court: PlayableBounds) {
        if p.z_m > 0.0 || p.vz_m_s <= 0.0 {
            return;
        }
        let flight_s = 2.0 * p.vz_m_s / GRAVITY_M_S2;
        p.vx_m_s = p.vx_m_s.clamp(
            -((p.x_m - court.min_x).max(0.0) / flight_s),
            (court.max_x - p.x_m).max(0.0) / flight_s,
        );
        p.vy_m_s = p.vy_m_s.clamp(
            -((p.y_m - court.min_y).max(0.0) / flight_s),
            (court.max_y - p.y_m).max(0.0) / flight_s,
        );
    }

    /// Don't let spacing corrections add outward speed beyond the safe
    /// envelope; if already sliding, they can help brake but cannot worsen it.
#[allow(dead_code)]
    pub(in crate::engine) fn spacing_delta(
        self,
        base: (f64, f64),
        delta: (f64, f64),
    ) -> (f64, f64) {
        let limit = |v: f64, d: f64, lo: f64, hi: f64| d.clamp(lo.min(v) - v, hi.max(v) - v);
        (
            limit(base.0, delta.0, self.min.0, self.max.0),
            limit(base.1, delta.1, self.min.1, self.max.1),
        )
    }

    fn steer(self, current: (f64, f64), desired: (f64, f64), budget: f64) -> (f64, f64) {
        let clamp = |v: (f64, f64)| {
            (
                v.0.clamp(self.min.0, self.max.0),
                v.1.clamp(self.min.1, self.max.1),
            )
        };
        let (cx, cy) = current;
        let (safe_x, safe_y) = clamp(current);
        let (tx, ty) = clamp(desired);
        if (cx, cy) == (safe_x, safe_y) {
            return approach_velocity(current, (tx, ty), budget);
        }
        // Spend the acceleration budget planting toward the court before
        // trying to accelerate along a new lane. Being airborne or physically
        // pushed can still carry a player out; nothing snaps them back.
        let braking = libm::hypot(safe_x - cx, safe_y - cy);
        if braking >= budget {
            return approach_velocity(current, (safe_x, safe_y), budget);
        }
        approach_velocity((safe_x, safe_y), (tx, ty), budget - braking)
    }
}

#[inline]
fn approach_velocity(from: (f64, f64), to: (f64, f64), budget: f64) -> (f64, f64) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let distance = libm::hypot(dx, dy);
    if distance > budget && distance > 1.0e-9 {
        let scale = budget / distance;
        (from.0 + dx * scale, from.1 + dy * scale)
    } else {
        to
    }
}

impl SimulationEngine {
    pub(in crate::engine) fn advance_ball_in_air(&mut self) {
        let ball = &mut self.state.ball;
        advance_exact(
            &mut ball.position_m,
            &mut ball.velocity_m_s,
            0.1,
            GRAVITY_M_S2,
        );
    }

    pub(in crate::engine) fn advance_ball_with_floor(&mut self) {
        let [restitution, tangential_keep, roll_decel_m_s2] =
            self.tunables.physics.ball_ground_params;
        let ball = &mut self.state.ball;
        advance_ball(
            &mut ball.position_m,
            &mut ball.velocity_m_s,
            0.1,
            BALL_RADIUS_M,
            GRAVITY_M_S2,
            BallGroundParams {
                restitution,
                tangential_keep,
                roll_decel_m_s2,
            },
        );
    }

    pub(in crate::engine) fn player_control_is_in_frontcourt(
        &self,
        team_idx: usize,
        roster_idx: u8,
        ball_x_m: f64,
    ) -> bool {
        let player = &self.state.players[usize::from(roster_idx)];
        let player_radius = self.teams[team_idx].players[usize::from(roster_idx) % 15]
            .physical
            .collision_radius_m();
        self.geom.team_control_is_in_frontcourt(
            player.x_m,
            player.facing_rad,
            player_radius * 0.8,
            ball_x_m,
            crate::rules::attack_direction(self.state.quarter, team_idx),
        )
    }

    pub(in crate::engine) fn player_control_touches_backcourt(
        &self,
        team_idx: usize,
        roster_idx: u8,
        ball_x_m: f64,
    ) -> bool {
        let player = &self.state.players[usize::from(roster_idx)];
        let player_radius = self.teams[team_idx].players[usize::from(roster_idx) % 15]
            .physical
            .collision_radius_m();
        self.geom.team_control_touches_backcourt(
            player.x_m,
            player.facing_rad,
            player_radius * 0.8,
            ball_x_m,
            crate::rules::attack_direction(self.state.quarter, team_idx),
        )
    }

    /// 按解析触地时刻结束球员的竖直运动。
    pub(in crate::engine) fn step_player_vertical_kinematics(&mut self) {
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let p = &mut self.state.players[r as usize];
                if p.z_m <= 0.0 && p.vz_m_s <= 0.0 {
                    continue;
                }
                if p.z_m <= 0.0 {
                    // Still on the ground with upward speed: this is the takeoff tick.
                    NavigationVelocity::clamp_takeoff(
                        p,
                        self.geom
                            .inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M),
                    );
                }
                let (mut z, mut vz) = (p.z_m, p.vz_m_s);
                let landed = advance_player_airborne(&mut z, &mut vz, 0.1, GRAVITY_M_S2);
                p.z_m = z;
                p.vz_m_s = vz;
                if landed.is_some() {
                    Self::on_player_landed(p);
                }
            }
        }
    }

    /// 物理着地：滞空动作结束、进入 2 拍落地恢复；空中持球尚未出手时记录触地
    fn on_player_landed(p: &mut PlayerRuntimeState) {
        if p.footwork.dribble_status == DribbleStatus::AirborneWithBall
            && p.footwork.steps_since_gather == 1
            && p.footwork.release_tick.is_none()
            && !p.footwork.pivot_lifted_for_shot_or_pass
        {
            // 步1后起跳并双脚同时触地，落地姿势锁定中枢脚；允许再次起跳投篮或传球。
            p.footwork.dribble_status = DribbleStatus::Gathered;
            p.footwork.pivot_foot = PivotFoot::LockedBothFeetAfterStep1JumpStop;
            p.footwork.landed_simultaneously_after_step1 = true;
            p.footwork.foot_touched_down_while_lifted = false;
        } else if p.footwork.gather_on_air_catch && p.footwork.pivot_foot == PivotFoot::Unset {
            // 空中接球落地时以身体横向动量估计先落地脚，中枢脚随后保持不变。
            p.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
            p.footwork.pivot_foot =
                crate::tactics::landing_pivot_foot(p.facing_rad, p.vx_m_s, p.vy_m_s);
            p.footwork.steps_since_gather = 1;
            if let (Ok((x, _)), Ok((y, _))) = (quantize_mm(p.x_m), quantize_mm(p.y_m)) {
                p.footwork.pivot_pos_mm = Some((x, y));
            }
        } else if p.footwork.dribble_status == DribbleStatus::AirborneWithBall
            && p.footwork.release_tick.is_none()
        {
            // For an airborne shot/pass attempt neither foot may land before release.
            // A grounded gathered player with a lifted pivot can still use the non-pivot
            // foot for a remaining step; advance_footwork_step checks which foot moved.
            p.footwork.foot_touched_down_while_lifted = true;
        }
        if AIRBORNE_ACTIONS.contains(&p.action_state) {
            p.action_state = PlayerActionState::Idle;
            p.action_timer_ds = 0;
        }
        p.contact_recovery_ticks = p.contact_recovery_ticks.max(2);
    }

    pub(in crate::engine) fn tick_player_action_timers(&mut self) {
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let p = &mut self.state.players[r as usize];
                p.contact_recovery_ticks = p.contact_recovery_ticks.saturating_sub(1);
                if p.action_timer_ds > 0 {
                    p.action_timer_ds -= 1;
                    // 滞空动作由物理着地结束；地面上的同一动作（如罚球投篮）按计时器结束
                    if p.action_timer_ds == 0
                        && p.z_m <= 0.0
                        && p.vz_m_s <= 0.0
                        && AIRBORNE_ACTIONS.contains(&p.action_state)
                    {
                        p.action_state = PlayerActionState::Idle;
                    }
                }
            }
        }
    }

    /// 各向异性速度转向：期望速度相对身体朝向分解为前进 / 横移 / 后退分量，分别使用不同的速度与加速度上限；
    /// 平衡恢复期间加速能力按 `recovery_scale` 下降；近目标按制动距离线性减速
    #[inline]
    pub(in crate::engine) fn steer_player_velocity(
        p: &mut PlayerRuntimeState,
        dx: f64,
        dy: f64,
        cap_spd: f64,
        max_accel_m_s2: f64,
        profile: &LocomotionProfile,
        navigation: NavigationVelocity,
    ) -> f64 {
        let dist = libm::hypot(dx, dy);
        if p.z_m > 0.0 || p.vz_m_s > 0.0 {
            return dist;
        }
        let cur_spd = libm::hypot(p.vx_m_s, p.vy_m_s);
        let (cap_spd, max_accel_m_s2) = if dist > 1.0e-6 {
            let c = (dx / dist) * libm::cos(p.facing_rad) + (dy / dist) * libm::sin(p.facing_rad);
            let w_fwd = c.max(0.0);
            let w_back = (-c).max(0.0);
            let w_lat = libm::sqrt((1.0 - c * c).max(0.0));
            let w_sum = (w_fwd + w_lat + w_back).max(1.0e-9);
            let cap_scale =
                (w_fwd + w_lat * profile.lateral_cap + w_back * profile.backward_cap) / w_sum;
            let acc_scale = (w_fwd + w_lat * profile.lateral_acc + w_back * profile.backward_acc)
                / w_sum
                * profile.recovery_scale(p.contact_recovery_ticks);
            (cap_spd * cap_scale, max_accel_m_s2 * acc_scale)
        } else {
            (
                cap_spd,
                max_accel_m_s2 * profile.recovery_scale(p.contact_recovery_ticks),
            )
        };
        let brake_dist =
            ((cur_spd * cur_spd) / (2.0 * max_accel_m_s2.max(1.0e-6)) + 0.55).max(1.25);
        let desired_spd = if dist <= 0.22 {
            0.0
        } else if dist < brake_dist {
            cap_spd * libm::sqrt((dist / brake_dist).clamp(0.0, 1.0)).max(0.18)
        } else {
            cap_spd
        };
        let (mut dir_x, mut dir_y) = if dist > 1.0e-6 {
            (dx / dist, dy / dist)
        } else {
            (0.0, 0.0)
        };
        if cur_spd > 1.2 && dist > brake_dist && desired_spd > 0.5 {
            let cx = p.vx_m_s / cur_spd;
            let cy = p.vy_m_s / cur_spd;
            let bx = dir_x * 0.72 + cx * 0.28;
            let by = dir_y * 0.72 + cy * 0.28;
            let bn = libm::hypot(bx, by);
            if bn > 1.0e-5 {
                dir_x = bx / bn;
                dir_y = by / bn;
            }
        }
        let (dvx, dvy) = (dir_x * desired_spd, dir_y * desired_spd);
        let diff_x = dvx - p.vx_m_s;
        let diff_y = dvy - p.vy_m_s;
        let is_braking = diff_x * p.vx_m_s + diff_y * p.vy_m_s < 0.0;
        let vel_align = if cur_spd > 1.0e-5 && desired_spd > 1.0e-5 {
            (p.vx_m_s * dir_x + p.vy_m_s * dir_y) / cur_spd
        } else {
            1.0
        };
        let near_boundary = navigation.is_near_boundary(p.x_m, p.y_m, 0.90, 0.90);
        let hard_reversal =
            !near_boundary && cur_spd > 3.2 && desired_spd > 0.5 && vel_align < 0.20;
        let dv_lim = if hard_reversal && p.contact_recovery_ticks == 0 {
            max_accel_m_s2 * 0.80 * 0.1
        } else if is_braking {
            max_accel_m_s2 * 1.05 * 0.1
        } else {
            max_accel_m_s2 * 0.1
        };
        (p.vx_m_s, p.vy_m_s) = navigation.steer((p.vx_m_s, p.vy_m_s), (dvx, dvy), dv_lim);
        dist
    }

    /// 制动：速度按给定减速度在 0.1 s 内向零衰减（合球惯性、扑防收尾）
    #[inline]
    pub(in crate::engine) fn brake_player(p: &mut PlayerRuntimeState, decel_m_s2: f64) {
        let sp = libm::hypot(p.vx_m_s, p.vy_m_s);
        if sp <= 1.0e-9 {
            return;
        }
        let new_sp = (sp - decel_m_s2 * 0.1).max(0.0);
        let k = new_sp / sp;
        p.vx_m_s *= k;
        p.vy_m_s *= k;
    }

    /// 身体朝向惯性：以受限角速度转向目标朝向；返回本拍是否已对准
    #[inline]
    pub(in crate::engine) fn turn_facing_toward(
        p: &mut PlayerRuntimeState,
        target_rad: f64,
        turn_rate_rad_s: f64,
    ) -> bool {
        let diff = wrap_angle(target_rad - p.facing_rad);
        let max_step = turn_rate_rad_s * 0.1;
        if diff.abs() <= max_step {
            p.facing_rad = wrap_angle(target_rad);
            true
        } else {
            p.facing_rad = wrap_angle(p.facing_rad + if diff > 0.0 { max_step } else { -max_step });
            false
        }
    }

    /// 球员本拍的朝向角速度：基础角速度随横移敏捷属性缩放，平衡恢复期间下降
    #[inline]
    pub(in crate::engine) fn turn_rate_for(
        t: &PhysicsTunables,
        snap: &CompiledPlayerSnapshot,
        recovery_ticks: u8,
    ) -> f64 {
        let agility = f64::from(snap.attributes[AttrIdx::LateralAgility]) / 99.0;
        (t.locomotion_params[4] + 3.5 * agility)
            * LocomotionProfile::from_tunables(t).recovery_scale(recovery_ticks)
    }

    #[inline]
#[allow(dead_code)]
    pub(in crate::engine) fn point_to_segment_dist(
        px: f64,
        py: f64,
        ax: f64,
        ay: f64,
        bx: f64,
        by: f64,
    ) -> f64 {
        let vx = bx - ax;
        let vy = by - ay;
        let len_sq = vx * vx + vy * vy;
        if len_sq < 1.0e-8 {
            return libm::hypot(px - ax, py - ay);
        }
        let t = (((px - ax) * vx + (py - ay) * vy) / len_sq).clamp(0.0, 1.0);
        libm::hypot(px - (ax + t * vx), py - (ay + t * vy))
    }

    /// 接触力学前置：先按当前接触几何对本拍速度施加接触力（恢复拍数、掩护墙、骑髋截断、背身顶防、卡位扇区），
    /// 再由扫掠 CCD 统一推进位置；`actor_by_slot` 为槽位到演员下标的映射（不在场为 `usize::MAX`）
    pub(in crate::engine) fn run_ccd_on_actors(&mut self, actors: &mut [CcdActor]) -> ContactPairs {
        let mut actor_by_slot = [usize::MAX; 10];
        for (i, a) in actors.iter().enumerate() {
            if a.slot < 10 {
                actor_by_slot[a.slot] = i;
            }
        }
        self.body_screen_contacts = [0; 10];
        self.moving_screen_attempt = [false; 10];
        for actor in actors.iter() {
            let r = self.state.team_states[actor.slot / 5].active_lineup_slots[actor.slot % 5];
            if r != ROSTER_IDX_NONE
                && self.state.players[usize::from(r)].action_state == PlayerActionState::SetScreen
            {
                self.moving_screen_attempt[actor.slot] = libm::hypot(actor.vx, actor.vy) > 0.75;
            }
        }
        #[cfg(any(test, feature = "baseline-probe"))]
        for actor in actors.iter() {
            crate::engine::baseline_probe::record_pipeline(
                self.state.sim_tick,
                actor.slot as u8,
                4,
                actor.x,
                actor.y,
                actor.vx,
                actor.vy,
            );
        }
        self.apply_physical_body_contact_mechanics(&actor_by_slot, actors);
        #[cfg(any(test, feature = "baseline-probe"))]
        for actor in actors.iter() {
            crate::engine::baseline_probe::record_pipeline(
                self.state.sim_tick,
                actor.slot as u8,
                5,
                actor.x,
                actor.y,
                actor.vx,
                actor.vy,
            );
        }
        // Audit trajectories are opt-in diagnostics; normal engine ticks must not push
        // per-CCD segment vectors into the audit sink.
        self.transient_contact_closing_m_s = [0.0; 10];
        let mut contact_pairs = run_swept_ccd_step(
            actors,
            0.1,
            self.state.sim_tick,
            self.debug_ccd_hooks,
            &mut self.pending_audit,
            &mut self.transient_contact_closing_m_s,
        );
        for (s, bits) in self.body_screen_contacts.into_iter().enumerate() {
            for d in 0..5 {
                if bits & (1 << d) != 0 {
                    contact_pairs.push((s as u8, ((1 - s / 5) * 5 + d) as u8));
                }
            }
        }
        #[cfg(any(test, feature = "baseline-probe"))]
        for actor in actors.iter() {
            crate::engine::baseline_probe::record_pipeline(
                self.state.sim_tick,
                actor.slot as u8,
                6,
                actor.x,
                actor.y,
                actor.vx,
                actor.vy,
            );
        }
        for a in actors.iter() {
            let team_idx = a.slot / 5;
            let p_pos = a.slot % 5;
            let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
            if r != ROSTER_IDX_NONE {
                self.state.players[r as usize].x_m = a.x;
                self.state.players[r as usize].y_m = a.y;
                self.state.players[r as usize].vx_m_s = a.vx;
                self.state.players[r as usize].vy_m_s = a.vy;
            }
            #[cfg(any(test, feature = "baseline-probe"))]
            crate::engine::baseline_probe::record_pipeline(
                self.state.sim_tick,
                a.slot as u8,
                7,
                a.x,
                a.y,
                a.vx,
                a.vy,
            );
        }
        contact_pairs
    }

    /// 两名球员接触时的平衡恢复拍数：劣势方（力量 / 体重）恢复更久，上限为 `contact_params[0]`
    #[inline]
    fn contact_recovery_ticks(&self, advantage: f64) -> u8 {
        contact_recovery_ticks_for_advantage(advantage, self.tunables.physics.contact_params[0])
    }

    fn apply_physical_body_contact_mechanics(
        &mut self,
        actor_by_slot: &[usize; 10],
        actors: &mut [CcdActor],
    ) {
        let home_slots = self.state.team_states[0].active_lineup_slots;
        let away_slots = self.state.team_states[1].active_lineup_slots;
        let rim_home = self.geom.rim_xy(1.0);
        let rim_away = self.geom.rim_xy(-1.0);
        let mut riding = [false; 30];
        let (box_half_angle, anchor_scale, hip_ride_max, backdown_push) = (
            self.tunables.physics.contact_params[2],
            self.tunables.physics.contact_params[3],
            self.tunables.physics.contact_params[4],
            self.tunables.physics.contact_params[5],
        );

        for sa in 0..5 {
            let ia = actor_by_slot[sa];
            let ra = home_slots[sa];
            if ra == ROSTER_IDX_NONE || ia == usize::MAX {
                continue;
            }
            let Some(snap_a) = self.teams[0].players.get(ra as usize) else {
                continue;
            };
            for sb in 5..10 {
                let ib = actor_by_slot[sb];
                let rb = away_slots[sb - 5];
                if rb == ROSTER_IDX_NONE || ib == usize::MAX {
                    continue;
                }
                let Some(snap_b) = self.teams[1].players.get(rb as usize - 15) else {
                    continue;
                };

                let (ax, ay, bx, by) = (actors[ia].x, actors[ia].y, actors[ib].x, actors[ib].y);
                let dx = bx - ax;
                let dy = by - ay;
                let dist = libm::hypot(dx, dy);
                let touch_thresh = actors[ia].radius + actors[ib].radius + 0.18;
                if dist > touch_thresh + 2.0 * self.tunables.physics.contact_params[1] {
                    continue;
                }
                let pa = self.state.players[ra as usize];
                let pb = self.state.players[rb as usize];
                let inv_d = 1.0 / dist.max(0.05);
                let (nx, ny) = (dx * inv_d, dy * inv_d);
                let shoulder_extension = |p: &PlayerRuntimeState,
                                          snap: &CompiledPlayerSnapshot,
                                          radius: f64| {
                    if !matches!(
                        p.action_state,
                        PlayerActionState::SetScreen | PlayerActionState::BoxOut
                    ) {
                        return 0.0;
                    }
                    let alignment = -libm::sin(p.facing_rad) * nx + libm::cos(p.facing_rad) * ny;
                    (snap.physical.screen_half_width_m() - radius)
                        .clamp(0.0, self.tunables.physics.contact_params[1])
                        * alignment.abs()
                };
                let extension = shoulder_extension(&pa, snap_a, actors[ia].radius)
                    + shoulder_extension(&pb, snap_b, actors[ib].radius);
                if dist > touch_thresh + extension {
                    continue;
                }
                let str_diff = (f64::from(snap_a.attributes[AttrIdx::Strength])
                    - f64::from(snap_b.attributes[AttrIdx::Strength]))
                    / 99.0;
                let wt_diff = (snap_a.physical.weight_kg - snap_b.physical.weight_kg) / 40.0;
                let adv_a = str_diff * 0.55 + wt_diff * 0.45;
                let str_a = f64::from(snap_a.attributes[AttrIdx::Strength]) / 99.0;
                let str_b = f64::from(snap_b.attributes[AttrIdx::Strength]) / 99.0;

                self.state.slot_contact_timer_ds[sa] = self.state.slot_contact_timer_ds[sa].max(3);
                self.state.slot_contact_timer_ds[sb] = self.state.slot_contact_timer_ds[sb].max(3);
                let (rec_a, rec_b) = (
                    self.contact_recovery_ticks(adv_a),
                    self.contact_recovery_ticks(-adv_a),
                );

                // Hard Screen Body Wall：掩护者以肩宽单圆立定，撞上的防守人沿法向弹开并进入恢复
                let a_screens = pa.action_state == PlayerActionState::SetScreen;
                let b_screens = pb.action_state == PlayerActionState::SetScreen;
                let a_hits_screen = a_screens
                    && matches!(
                        pb.action_state,
                        PlayerActionState::NavScreen
                            | PlayerActionState::DefSlide
                            | PlayerActionState::Sprint
                            | PlayerActionState::Closeout
                            | PlayerActionState::Jog
                    );
                let b_hits_screen = b_screens
                    && matches!(
                        pa.action_state,
                        PlayerActionState::NavScreen
                            | PlayerActionState::DefSlide
                            | PlayerActionState::Sprint
                            | PlayerActionState::Closeout
                            | PlayerActionState::Jog
                    );
                if a_hits_screen || b_hits_screen {
                    let (screen, runner, setter, navigator, sign) = if a_hits_screen {
                        (ia, ib, snap_a, snap_b, 1.0)
                    } else {
                        (ib, ia, snap_b, snap_a, -1.0)
                    };
                    let setting = f64::from(setter.attributes[AttrIdx::ScreenSetting]) / 99.0;
                    let navigation =
                        f64::from(navigator.attributes[AttrIdx::ScreenNavigation]) / 99.0;
                    let (tx, ty) = (-ny, nx);
                    let tangent = actors[runner].vx * tx + actors[runner].vy * ty;
                    let normal = actors[runner].vx * nx * sign + actors[runner].vy * ny * sign;
                    if normal <= 0.15 {
                        let (setter_slot, defender_slot) =
                            if a_hits_screen { (sa, sb) } else { (sb, sa) };
                        self.body_screen_contacts[setter_slot] |= 1 << (defender_slot % 5);
                    }
                    let slide = tangent * (0.65 + 0.35 * navigation);
                    let rebound = normal.max(0.0) + (-normal).max(0.0) * (0.08 + 0.15 * setting);
                    actors[runner].vx = tx * slide + nx * rebound * sign;
                    actors[runner].vy = ty * slide + ny * rebound * sign;
                    actors[screen].vx *= 0.45 - 0.25 * setting;
                    actors[screen].vy *= 0.45 - 0.25 * setting;
                    self.state.slot_contact_timer_ds[sa] = 4;
                    self.state.slot_contact_timer_ds[sb] = 4;
                }

                // Drive Hip-Ride：防守人骑髋跟随，推力随骑髋拍数增长，达到上限后被截断甩开
                if pa.action_state == PlayerActionState::Drive
                    || pb.action_state == PlayerActionState::Drive
                {
                    let handler_is_a = pa.action_state == PlayerActionState::Drive;
                    let (ride_r, ride_rec, h_adv) = if handler_is_a {
                        (rb as usize, rec_b, adv_a)
                    } else {
                        (ra as usize, rec_a, -adv_a)
                    };
                    let ride = self.state.players[ride_r].hip_ride_ticks;
                    let first_contact = !riding[ride_r];
                    riding[ride_r] = true;
                    let mut bump = 0.55 + h_adv.max(0.0) * 0.90 + f64::from(ride) * 0.06;
                    let mut rec = ride_rec.max(2);
                    if first_contact {
                        if f64::from(ride) >= hip_ride_max {
                            bump *= 1.6;
                            rec = rec.max(4);
                            self.state.players[ride_r].hip_ride_ticks = 0;
                        } else {
                            self.state.players[ride_r].hip_ride_ticks = ride.saturating_add(1);
                        }
                    }
                    let inv_a = actors[ia].inv_mass;
                    let inv_b = actors[ib].inv_mass;
                    let inv_sum = (inv_a + inv_b).max(1.0e-6);
                    let dv_a = bump * (2.0 * inv_a / inv_sum);
                    let dv_b = bump * (2.0 * inv_b / inv_sum);
                    actors[ib].vx += nx * dv_b;
                    actors[ib].vy += ny * dv_b;
                    actors[ia].vx -= nx * dv_a;
                    actors[ia].vy -= ny * dv_a;
                    self.state.players[ride_r].contact_recovery_ticks =
                        self.state.players[ride_r].contact_recovery_ticks.max(rec);
                    let (h_ia, h_adv_now) = if handler_is_a {
                        (ia, adv_a)
                    } else {
                        (ib, -adv_a)
                    };
                    if h_adv_now < -0.10 {
                        actors[h_ia].vx *= 0.74;
                        actors[h_ia].vy *= 0.74;
                        let h_r = if handler_is_a {
                            ra as usize
                        } else {
                            rb as usize
                        };
                        self.state.players[h_r].burst_energy =
                            (self.state.players[h_r].burst_energy - 0.8).max(0.0);
                    }
                }

                // Post Backdown：每拍背打；防守人在持球人与篮筐之间站稳时锚定（更难推动）并按力量抵消推力
                let post_by_a = pa.action_state == PlayerActionState::PostBackdown;
                let post_by_b = pb.action_state == PlayerActionState::PostBackdown;
                if post_by_a || post_by_b {
                    let (post_ia, post_ib, post_r, def_r, def_str, adv, rim) = if post_by_a {
                        (ia, ib, ra as usize, rb as usize, str_b, adv_a, rim_home)
                    } else {
                        (ib, ia, rb as usize, ra as usize, str_a, -adv_a, rim_away)
                    };
                    let (px, py) = (actors[post_ia].x, actors[post_ia].y);
                    let (rx, ry) = (rim.0 - px, rim.1 - py);
                    let rn = libm::hypot(rx, ry).max(0.2);
                    // 防守人位于背打者与篮筐之间（夹角 ≤ 45°）且已站定、面向背打者时成为锚点
                    let def_to_post = (px - actors[post_ib].x, py - actors[post_ib].y);
                    let dtp_n = libm::hypot(def_to_post.0, def_to_post.1).max(0.05);
                    let facing_cos = libm::cos(self.state.players[def_r].facing_rad)
                        * (def_to_post.0 / dtp_n)
                        + libm::sin(self.state.players[def_r].facing_rad) * (def_to_post.1 / dtp_n);
                    let def_toward_rim = (-def_to_post.0 * rx - def_to_post.1 * ry) / (dtp_n * rn);
                    let anchored = libm::hypot(actors[post_ib].vx, actors[post_ib].vy) < 1.5
                        && facing_cos >= 0.5
                        && def_toward_rim >= core::f64::consts::FRAC_1_SQRT_2;
                    if anchored {
                        actors[post_ib].inv_mass *= anchor_scale;
                    }
                    let post_snap = if post_by_a { snap_a } else { snap_b };
                    let control = f64::from(post_snap.attributes[AttrIdx::PostControl]) / 99.0;
                    let mut push = (backdown_push * (0.65 + 0.70 * control) + adv * 0.28).max(0.0);
                    if anchored {
                        push *= 1.0 - 0.4 * def_str;
                    }
                    actors[post_ib].vx += (rx / rn) * push;
                    actors[post_ib].vy += (ry / rn) * push;
                    self.state.players[def_r].contact_recovery_ticks = self.state.players[def_r]
                        .contact_recovery_ticks
                        .max(rec_for_post(adv));
                    debug_assert_ne!(post_r, def_r);
                }

                // Box-Out Seal：仅在卡位者面向对手的扇区内封锁，对手从扇区外可以绕出
                let box_by_a = pa.action_state == PlayerActionState::BoxOut
                    && self.state.game_phase != GamePhase::FreeThrows;
                let box_by_b = pb.action_state == PlayerActionState::BoxOut
                    && self.state.game_phase != GamePhase::FreeThrows;
                if box_by_a || box_by_b {
                    let (box_r, box_xy, opp_xy, opp_i, sign, box_attr) = if box_by_a {
                        (ra as usize, (ax, ay), (bx, by), ib, 1.0, str_a)
                    } else {
                        (rb as usize, (bx, by), (ax, ay), ia, -1.0, str_b)
                    };
                    let (ox, oy) = (opp_xy.0 - box_xy.0, opp_xy.1 - box_xy.1);
                    let on = libm::hypot(ox, oy).max(0.05);
                    let facing = self.state.players[box_r].facing_rad;
                    let cos_ang = libm::cos(facing) * (ox / on) + libm::sin(facing) * (oy / on);
                    if cos_ang >= libm::cos(box_half_angle) {
                        let seal_damp = (0.35 + 0.30 * box_attr).clamp(0.0, 0.85);
                        let seal_push_m_s = 0.45 + 0.40 * box_attr;
                        actors[opp_i].vx =
                            actors[opp_i].vx * (1.0 - seal_damp) + nx * seal_push_m_s * sign;
                        actors[opp_i].vy =
                            actors[opp_i].vy * (1.0 - seal_damp) + ny * seal_push_m_s * sign;
                    }
                }

                // 接触后的平衡恢复：劣势方恢复更久
                self.state.players[ra as usize].contact_recovery_ticks = self.state.players
                    [ra as usize]
                    .contact_recovery_ticks
                    .max(rec_a);
                self.state.players[rb as usize].contact_recovery_ticks = self.state.players
                    [rb as usize]
                    .contact_recovery_ticks
                    .max(rec_b);
            }
        }
        for (player, riding) in self.state.players.iter_mut().zip(riding) {
            if !riding {
                player.hip_ride_ticks = 0;
            }
        }
    }

    /// 技术台侧己方替补席边线坐标：主队位于左半场，客队位于右半场，5 人沿边线排开。
    pub(in crate::engine) fn bench_spot_xy(&self, team_idx: usize, p_pos: usize) -> (f64, f64) {
        let side_sign = if team_idx == 0 { -1.0 } else { 1.0 };
        let x = side_sign * (4.2 + (p_pos.min(4) as f64) * 1.15);
        let y = -(self.geom.half_width_m + 0.55);
        (
            x.clamp(
                -(self.geom.half_length_m - 1.2),
                self.geom.half_length_m - 1.2,
            ),
            y,
        )
    }

    /// 零堆分配死球走位运动学（用于暂停走向替补席/聚集、罚球落位等）：
    /// 返回场上全部 10 名球员是否均已到达目标点 0.45m 范围内。
    pub(in crate::engine) fn step_deadball_walk_kinematics(
        &mut self,
        targets: [(f64, f64); 10],
        face_targets: [(f64, f64); 10],
        max_speed_m_s: f64,
        allow_outside_sideline: bool,
    ) -> bool {
        self.tick_player_action_timers();
        let mut cur_xy = [(0.0_f64, 0.0_f64); 10];
        let mut rosters = [ROSTER_IDX_NONE; 10];
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let slot = team_idx * 5 + p_pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                rosters[slot] = r;
                if r != ROSTER_IDX_NONE {
                    let p = &self.state.players[usize::from(r)];
                    cur_xy[slot] = (p.x_m, p.y_m);
                }
            }
        }

        let nav_bounds = self.geom.inbounds_nav_bounds(0.45);
        let max_x = self.geom.half_length_m + 0.85;
        let max_y = self.geom.half_width_m + 0.95;
        let dt = 0.1_f64;
        let mut all_arrived = true;

        for slot in 0..10 {
            let r = rosters[slot];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let (tx, ty) = targets[slot];
            self.transient_target_xy[slot] = (tx, ty);
            let (cx, cy) = cur_xy[slot];
            let dx = tx - cx;
            let dy = ty - cy;
            let dist = libm::hypot(dx, dy);

            let (mut vx, mut vy, arrived) = if dist <= 0.28 {
                (0.0, 0.0, true)
            } else {
                let speed = (dist * 3.2).clamp(1.2, max_speed_m_s);
                let step_speed = speed.min(dist / dt);
                (dx / dist * step_speed, dy / dist * step_speed, dist <= 0.45)
            };
            if !arrived {
                all_arrived = false;
            }

            // 轻微避障排斥，防止走位或替补席聚集时球员互相穿模重叠
            if !arrived {
                for other in 0..10 {
                    if other == slot || rosters[other] == ROSTER_IDX_NONE {
                        continue;
                    }
                    let ox = cx - cur_xy[other].0;
                    let oy = cy - cur_xy[other].1;
                    let od = libm::hypot(ox, oy);
                    if od > 1e-4 && od < 0.72 {
                        let push = (0.72 - od) * 2.2;
                        vx += (ox / od) * push;
                        vy += (oy / od) * push;
                    }
                }
                let sp = libm::hypot(vx, vy);
                if sp > max_speed_m_s {
                    let scale = max_speed_m_s / sp;
                    vx *= scale;
                    vy *= scale;
                }
            }

            let raw_nx = cx + vx * dt;
            let raw_ny = cy + vy * dt;
            let (nx, ny) = if allow_outside_sideline {
                (raw_nx.clamp(-max_x, max_x), raw_ny.clamp(-max_y, max_y))
            } else {
                nav_bounds.clamp(raw_nx, raw_ny)
            };

            let (fx, fy) = face_targets[slot];
            let p = &mut self.state.players[usize::from(r)];
            p.x_m = nx;
            p.y_m = ny;
            p.vx_m_s = vx;
            p.vy_m_s = vy;
            p.facing_rad = if !arrived && libm::hypot(vx, vy) > 0.35 {
                libm::atan2(vy, vx)
            } else {
                libm::atan2(fy - ny, fx - nx)
            };
            p.action_state = if arrived {
                PlayerActionState::Idle
            } else {
                PlayerActionState::Jog
            };
            p.action_timer_ds = 0;
        }

        // Deterministic pairwise body-radius projection so dead-ball walking never penetrates.
        let mut radii = [0.30_f64; 10];
        for slot in 0..10 {
            let r = rosters[slot];
            if r != ROSTER_IDX_NONE {
                let team_idx = slot / 5;
                let rank = (usize::from(r)).saturating_sub(team_idx * 15);
                radii[slot] = self.teams[team_idx]
                    .players
                    .get(rank)
                    .map_or(0.30, |snap| snap.physical.collision_radius_m());
            }
        }
        for _ in 0..5 {
            for i in 0..10 {
                let ri = rosters[i];
                if ri == ROSTER_IDX_NONE {
                    continue;
                }
                for j in (i + 1)..10 {
                    let rj = rosters[j];
                    if rj == ROSTER_IDX_NONE {
                        continue;
                    }
                    let (xi, yi) = {
                        let pi = &self.state.players[usize::from(ri)];
                        (pi.x_m, pi.y_m)
                    };
                    let (xj, yj) = {
                        let pj = &self.state.players[usize::from(rj)];
                        (pj.x_m, pj.y_m)
                    };
                    let dx = xi - xj;
                    let dy = yi - yj;
                    let d = libm::hypot(dx, dy);
                    let min_sep = radii[i] + radii[j] + 0.02;
                    if d < min_sep {
                        let (nx, ny) = if d > 1e-5 {
                            (dx / d, dy / d)
                        } else {
                            (1.0, 0.0)
                        };
                        let push = (min_sep - d) * 0.5;
                        let (nxi, nyi) = if allow_outside_sideline {
                            (
                                (xi + nx * push).clamp(-max_x, max_x),
                                (yi + ny * push).clamp(-max_y, max_y),
                            )
                        } else {
                            nav_bounds.clamp(xi + nx * push, yi + ny * push)
                        };
                        let (nxj, nyj) = if allow_outside_sideline {
                            (
                                (xj - nx * push).clamp(-max_x, max_x),
                                (yj - ny * push).clamp(-max_y, max_y),
                            )
                        } else {
                            nav_bounds.clamp(xj - nx * push, yj - ny * push)
                        };
                        self.state.players[usize::from(ri)].x_m = nxi;
                        self.state.players[usize::from(ri)].y_m = nyi;
                        self.state.players[usize::from(rj)].x_m = nxj;
                        self.state.players[usize::from(rj)].y_m = nyj;
                    }
                }
            }
        }
        all_arrived
    }

    pub(in crate::engine) fn step_inbound_approach_kinematics(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        inb_xy: (f64, f64),
        recv_xy: (f64, f64),
        inbounder_pos: usize,
        receiver_pos: usize,
    ) -> Result<ContactPairs, RngBudgetExceeded> {
        self.tick_player_action_timers();
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let nav_b = self.geom.inbounds_nav_bounds(0.55);
        let stop_bounds = self
            .geom
            .inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        let actor_bounds = self.geom.playable_bounds(0.0);
        let mut actors = [CcdActor::placeholder(actor_bounds); crate::physics::MAX_CCD_ACTORS];
        let mut actor_count = 0usize;

        // 发球阵型落位按当前纵向位置排序分配，避免队友跑向阵型时交叉
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let mut spot_for = [usize::MAX; 5];
        let mut elig = [0usize; 5];
        let mut n_elig = 0usize;
        for (p_pos, &roster) in lineup.iter().enumerate() {
            if p_pos != inbounder_pos && p_pos != receiver_pos && roster != ROSTER_IDX_NONE {
                elig[n_elig] = p_pos;
                n_elig += 1;
            }
        }
        let y_of = |p_pos: usize| self.state.players[usize::from(lineup[p_pos])].y_m;
        for i in 1..n_elig {
            let mut j = i;
            while j > 0 && (y_of(elig[j - 1]), elig[j - 1]) > (y_of(elig[j]), elig[j]) {
                elig.swap(j - 1, j);
                j -= 1;
            }
        }
        let mut spots = [0usize; 5];
        let mut m = 0usize;
        for s in 0..5 {
            if s != inbounder_pos && s != receiver_pos {
                spots[m] = s;
                m += 1;
            }
        }
        for i in 0..n_elig {
            spot_for[elig[i]] = spots[i.min(m - 1)];
        }

        for team_idx in 0..2 {
            let is_off = team_idx == off_idx;
            #[allow(clippy::needless_range_loop)]
            for p_pos in 0..5 {
                let slot = team_idx * 5 + p_pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = (r as usize) - team_idx * 15;
                let snap = &self.teams[team_idx].players[rank];
                let (tx, ty) = if is_off {
                    if p_pos == inbounder_pos {
                        inb_xy
                    } else if p_pos == receiver_pos {
                        nav_b.clamp(recv_xy.0, recv_xy.1)
                    } else {
                        let si = spot_for[p_pos].min(4) as f64;
                        nav_b.clamp(-attack_dir * 2.5 + attack_dir * si * 1.4, (si - 2.5) * 2.4)
                    }
                } else {
                    let opp_pos =
                        (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
                    let opp_r = self.state.team_states[off_idx].active_lineup_slots[opp_pos];
                    if opp_r != ROSTER_IDX_NONE {
                        let mx = self.state.players[opp_r as usize].x_m;
                        let my = self.state.players[opp_r as usize].y_m;
                        nav_b.clamp(mx * 0.55 + (attack_dir * 4.0) * 0.45, my * 0.85)
                    } else {
                        nav_b.clamp(attack_dir * 3.5, 0.0)
                    }
                };
                self.transient_target_xy[slot] = (tx, ty);
                let cap_spd = if is_off && p_pos == inbounder_pos {
                    7.4
                } else {
                    6.4
                };
                let (airborne, rec_ticks, px, py) = {
                    let p = &self.state.players[r as usize];
                    (
                        p.z_m > 0.0 || p.vz_m_s > 0.0,
                        p.contact_recovery_ticks,
                        p.x_m,
                        p.y_m,
                    )
                };
                let turn_rate = Self::turn_rate_for(&self.tunables.physics, snap, rec_ticks);
                let profile =
                    LocomotionProfile::from_tunables(&self.tunables.physics).for_player(snap);
                let navigation = if is_off && p_pos == inbounder_pos {
                    NavigationVelocity::UNRESTRICTED
                } else {
                    NavigationVelocity::for_player(
                        &self.state.players[r as usize],
                        stop_bounds,
                        9.2,
                        &profile,
                    )
                };
                let dist = Self::steer_player_velocity(
                    &mut self.state.players[r as usize],
                    tx - px,
                    ty - py,
                    cap_spd,
                    9.2,
                    &profile,
                    navigation,
                );
                let p = &mut self.state.players[r as usize];
                let dx = tx - p.x_m;
                let dy = ty - p.y_m;
                if airborne {
                    // 滞空保留朝向
                } else if dist > 0.2 {
                    Self::turn_facing_toward(p, libm::atan2(dy, dx), turn_rate);
                } else {
                    Self::turn_facing_toward(
                        p,
                        libm::atan2(rim_xy.1 - p.y_m, rim_xy.0 - p.x_m),
                        turn_rate,
                    );
                }
                if p.action_timer_ds == 0 && p.action_state != PlayerActionState::Pass && !airborne
                {
                    p.action_state = if dist > 1.2 {
                        PlayerActionState::Jog
                    } else {
                        PlayerActionState::Idle
                    };
                }
                let rad = snap.physical.collision_radius_m();
                actors[actor_count] = CcdActor {
                    slot,
                    canonical_actor_id: canonical_actor_id(self.canonical_team_ids[team_idx], rank),
                    x: p.x_m,
                    y: p.y_m,
                    vx: p.vx_m_s,
                    vy: p.vy_m_s,
                    radius: rad,
                    inv_mass: 1.0 / snap.physical.weight_kg.max(55.0),
                    bounds: self.geom.playable_bounds(rad),
                };
                actor_count += 1;
            }
        }

        Ok(self.run_ccd_on_actors(&mut actors[..actor_count]))
    }

    pub(in crate::engine) fn step_shot_or_rebound_kinematics(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        during_shot_flight: bool,
    ) -> Result<(), RngBudgetExceeded> {
        self.tick_player_action_timers();
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let ball_pos = self.state.ball.position_m;
        let ball_velocity = self.state.ball.velocity_m_s;
        let ball_xy = (ball_pos[0], ball_pos[1]);
        let rebound_landing_xy = if during_shot_flight {
            ball_xy
        } else {
            predict_first_rebound_landing(ball_pos, ball_velocity)
        };
        let can_jump_for_rebound = !during_shot_flight
            && !matches!(
                self.state.scramble_origin,
                Some(ScrambleOrigin::FromLoosePass { .. })
            );
        let nav_b = self.geom.inbounds_nav_bounds(0.45);
        let stop_bounds = self
            .geom
            .inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        let crash_cnt = (self.teams[off_idx].tactics.orb_crash_count as usize).min(3);
        let mut ranked_crashers = [(usize::MAX, f64::NEG_INFINITY); 5];
        for (slot, &roster) in self.state.team_states[off_idx]
            .active_lineup_slots
            .iter()
            .enumerate()
        {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let snap = &self.teams[off_idx].players[usize::from(roster) % 15];
            let player = &self.state.players[usize::from(roster)];
            let distance = libm::hypot(player.x_m - rim_xy.0, player.y_m - rim_xy.1);
            let priority = snap.tendencies.crash_orb
                + f64::from(snap.attributes[AttrIdx::OffensiveRebound]) / 99.0
                - 0.08 * distance;
            ranked_crashers[slot] = (slot, priority);
        }
        ranked_crashers.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut default_crash = [false; 5];
        let mut l3_crash_count = 0usize;
        for &(p_pos, _) in &ranked_crashers {
            if p_pos == usize::MAX || l3_crash_count >= crash_cnt {
                continue;
            }
            let h_slot = off_idx * 5 + p_pos;
            if self.player_harnesses[h_slot].motor.crash_board {
                default_crash[p_pos] = true;
                l3_crash_count += 1;
            }
        }
        if l3_crash_count < crash_cnt {
            for &(slot, _) in &ranked_crashers {
                if l3_crash_count >= crash_cnt {
                    break;
                }
                if slot != usize::MAX && !default_crash[slot] {
                    default_crash[slot] = true;
                    l3_crash_count += 1;
                }
            }
        }
        let team = self.team_policy_observation(off_idx);
        let observation = execution_hooks::CrashObservation {
            team,
            max_crashers: crash_cnt as u8,
            shot_in_flight: during_shot_flight,
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::CrashAssignments>(team.side),
            &observation,
            &[],
            &default_crash,
            |defaults| Some(*defaults),
            |mask| {
                mask.iter().filter(|&&assigned| assigned).count() <= crash_cnt
                    && mask
                        .iter()
                        .zip(team.lineup)
                        .all(|(&assigned, r)| !assigned || r.is_some())
            },
        );
        let crash = self
            .accept_policy::<execution_hooks::CrashAssignments>(off_idx, proposed)
            .unwrap_or(default_crash);
        let actor_bounds = self.geom.playable_bounds(0.0);
        let mut actors = [CcdActor::placeholder(actor_bounds); crate::physics::MAX_CCD_ACTORS];
        let mut actor_count = 0usize;
        let mut facing_jobs: [(u8, f64, f64); 10] = [(ROSTER_IDX_NONE, 0.0, 0.0); 10];

        for team_idx in 0..2 {
            let is_off = team_idx == off_idx;
            for (p_pos, &is_crashing) in crash.iter().enumerate() {
                let slot = team_idx * 5 + p_pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = (r as usize) - team_idx * 15;
                let snap = &self.teams[team_idx].players[rank];
                let mut box_target = ROSTER_IDX_NONE;
                let (raw_tx, raw_ty) = if during_shot_flight {
                    if is_off {
                        if is_crashing {
                            let m = self.player_harnesses[slot].motor;
                            if m.crash_board {
                                (m.target_xy[0], m.target_xy[1])
                            } else {
                                let side_off = if p_pos % 2 == 1 { -1.55 } else { 1.55 };
                                (rim_xy.0 - attack_dir * 1.65, side_off)
                            }
                        } else {
                            // Perimeter safety balance prevents unrealistic 5-man glass crashes
                            (rim_xy.0 - attack_dir * 7.2, ((p_pos as f64) - 1.0) * 2.8)
                        }
                    } else if self.ruleset.clocks.defensive_3sec_enabled
                        && self.state.players[r as usize].paint_timer_ds >= 18
                        && self.player_harnesses[slot].motor.active
                        && self.player_harnesses[slot].intent.kind
                            == crate::engine::l3_cognition::IntentKind::StuntRecover
                    {
                        // 投篮飞行期也遵守防守三秒计时器，尊重 L3 认知层的 tap-out 清退指令
                        let m = self.player_harnesses[slot].motor;
                        (m.target_xy[0], m.target_xy[1])
                    } else {
                        // Defenders box out matchups between opponent and rim
                        let opp_pos =
                            (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
                        let opp_r = self.state.team_states[off_idx].active_lineup_slots[opp_pos];
                        let (mx, my) = if opp_r != ROSTER_IDX_NONE {
                            (
                                self.state.players[opp_r as usize].x_m,
                                self.state.players[opp_r as usize].y_m,
                            )
                        } else {
                            (rim_xy.0 - attack_dir * 2.5, 0.0)
                        };
                        box_target = opp_r;
                        // 卡位必须发生在对手与篮筐之间、且比对手更靠近篮筐：
                        // 防守人站到对手与篮筐连线上、距篮圈约 0.9 m 处。
                        // 此前防守人停在距篮圈 1.65 m 处，反而比冲抢前场板的进攻球员
                        // 离球更远，导致进攻方垄断前场板（实测 ORB% 达 0.45，NBA 约 0.25）。
                        let vx = rim_xy.0 - mx;
                        let vy = rim_xy.1 - my;
                        let vn = libm::hypot(vx, vy).max(0.4);
                        let (m_wt, r_wt) = if vn > 5.0 { (0.34, 0.66) } else { (0.25, 0.75) };
                        let box_x =
                            (mx + (vx / vn) * 0.80) * m_wt + (rim_xy.0 - attack_dir * 0.92) * r_wt;
                        let box_y = (my + (vy / vn) * 0.85) * m_wt;
                        (box_x, box_y)
                    }
                } else if is_off && crash[p_pos] {
                    // Offensive crashers attack the predicted first landing point; defensive
                    // box-outs keep their existing assignment and react to the live ball.
                    rebound_landing_xy
                } else if !is_off {
                    ball_xy
                } else {
                    (rim_xy.0 - attack_dir * 6.5, ((p_pos as f64) - 1.5) * 2.6)
                };
                let max_spd = self.tunables.physics.max_offball_speed_min_max_m_s[0]
                    + (f64::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0)
                        * (self.tunables.physics.max_offball_speed_min_max_m_s[1]
                            - self.tunables.physics.max_offball_speed_min_max_m_s[0]);
                let max_acc =
                    6.5 + (f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0) * 2.8;
                let (raw_tx, raw_ty) = if !during_shot_flight {
                    let p_cur = &self.state.players[r as usize];
                    let d_ball = libm::hypot(ball_xy.0 - p_cur.x_m, ball_xy.1 - p_cur.y_m);
                    let est_intercept_s = (d_ball / max_spd.max(4.0)).clamp(0.15, 0.90);
                    let opp_last_touch = self
                        .state
                        .ball
                        .last_touched_by_slot
                        .is_some_and(|s| usize::from(s) / 5 != team_idx);
                    let playable = feasibility::is_loose_ball_playable_inbounds(
                        &self.geom,
                        [ball_pos[0], ball_pos[1]],
                        [ball_velocity[0], ball_velocity[1]],
                        est_intercept_s,
                        0.25,
                    );
                    if !playable && opp_last_touch {
                        // Let an unplayable loose ball last touched by the opponent go OOB.
                        nav_b.clamp(p_cur.x_m, p_cur.y_m)
                    } else {
                        (raw_tx, raw_ty)
                    }
                } else {
                    (raw_tx, raw_ty)
                };
                let ([tx, ty], _) = {
                    let p_cur = &self.state.players[r as usize];
                    feasibility::project_nav_target(
                        &self.geom,
                        [p_cur.x_m, p_cur.y_m],
                        [p_cur.vx_m_s, p_cur.vy_m_s],
                        [raw_tx, raw_ty],
                        max_acc,
                        0.45,
                        0.45,
                    )
                };
                let reb_spd_scale = if !during_shot_flight {
                    if !is_off {
                        0.92
                    } else if is_crashing {
                        0.90
                    } else {
                        0.80
                    }
                } else if is_off && is_crashing {
                    0.88
                } else if !is_off {
                    0.90
                } else {
                    0.82
                };
                let player = self.player_policy_observation(team_idx, r);
                let observation = execution_hooks::ReboundObservation {
                    player,
                    ball_position_m: ball_pos,
                    shot_in_flight: during_shot_flight,
                    assigned_to_crash: is_off && crash[p_pos],
                };
                let defaults = execution_hooks::MovementChoice {
                    target_m: [tx, ty],
                    tempo: reb_spd_scale,
                    action: None,
                    cut: None,
                };
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at_player::<execution_hooks::ReboundTarget>(
                        player,
                        self.player_policy_slot(player.roster),
                    ),
                    &observation,
                    &[],
                    &defaults,
                    |value| Some(*value),
                    |movement| {
                        let [x, y] = movement.target_m;
                        x.is_finite()
                            && y.is_finite()
                            && nav_b.clamp(x, y) == (x, y)
                            && (0.0..=1.0).contains(&movement.tempo)
                            && movement.action.is_none()
                            && movement.cut.is_none()
                    },
                );
                let movement = Self::accept_policy_at::<execution_hooks::ReboundTarget>(
                    &mut self.first_policy_rejection,
                    self.state.sim_tick,
                    team_idx,
                    proposed,
                )
                .unwrap_or(execution_hooks::MovementChoice {
                    target_m: player.position_m,
                    tempo: 0.0,
                    action: None,
                    cut: None,
                });
                let [mut tx, mut ty] = movement.target_m;
                let mut reb_spd_scale = movement.tempo;
                if let Some((rx, ry)) = NavigationVelocity::reentry_target(
                    &self.geom,
                    &self.state.players[r as usize],
                ) {
                    tx = rx;
                    ty = ry;
                    reb_spd_scale = reb_spd_scale.max(0.98);
                }
                self.transient_target_xy[slot] = (tx, ty);
                let (rec_ticks, box_xy, px, py) = {
                    let p = &self.state.players[r as usize];
                    let b = if box_target != ROSTER_IDX_NONE {
                        let o = &self.state.players[box_target as usize];
                        Some((o.x_m, o.y_m))
                    } else {
                        None
                    };
                    (p.contact_recovery_ticks, b, p.x_m, p.y_m)
                };
                let turn_rate = Self::turn_rate_for(&self.tunables.physics, snap, rec_ticks);
                let profile =
                    LocomotionProfile::from_tunables(&self.tunables.physics).for_player(snap);
                let navigation = NavigationVelocity::for_player(
                    &self.state.players[r as usize],
                    stop_bounds,
                    max_acc,
                    &profile,
                );
                let dist_to_nav_target = Self::steer_player_velocity(
                    &mut self.state.players[r as usize],
                    tx - px,
                    ty - py,
                    max_spd * reb_spd_scale,
                    max_acc,
                    &profile,
                    navigation,
                );
                let p = &mut self.state.players[r as usize];
                let airborne = p.z_m > 0.0 || p.vz_m_s > 0.0;
                // 朝向：卡位者面向被卡位的对手，其余面向篮筐或球
                let facing_target = if let Some((ox, oy)) = box_xy {
                    libm::atan2(oy - p.y_m, ox - p.x_m)
                } else if during_shot_flight
                    && libm::hypot(rim_xy.0 - p.x_m, rim_xy.1 - p.y_m) > 0.2
                {
                    libm::atan2(rim_xy.1 - p.y_m, rim_xy.0 - p.x_m)
                } else if libm::hypot(ball_xy.0 - p.x_m, ball_xy.1 - p.y_m) > 0.2 {
                    libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                } else {
                    p.facing_rad
                };
                facing_jobs[slot] = (r, facing_target, turn_rate);
                if p.action_timer_ds == 0
                    && !airborne
                    && !matches!(
                        p.action_state,
                        PlayerActionState::ShootJumper
                            | PlayerActionState::Layup
                            | PlayerActionState::Dunk
                            | PlayerActionState::ContestJump
                    )
                {
                    let vert = f64::from(snap.attributes[AttrIdx::Vertical]);
                    let jump_vz = 2.1 + (vert / 99.0) * 1.1;
                    let reachable = can_jump_for_rebound
                        && !p.oob_reentry_pending
                        && !self.geom.is_out_of_bounds(p.x_m, p.y_m)
                        && rebound_jump_can_reach(
                            p,
                            ball_pos,
                            ball_velocity,
                            snap.physical.standing_reach_cm / 100.0,
                            jump_vz,
                        );
                    let jump = if reachable {
                        use execution_hooks::Reaction::{Jump, StayDown};
                        let proposed = execution_hooks::decide_without_rng(
                            self.policies.at_player::<execution_hooks::ReboundJump>(
                                player,
                                p.on_court_slot.map(|slot| slot % 5),
                            ),
                            &player,
                            &[StayDown, Jump],
                            &(),
                            |_| Some(Jump),
                            |_| true,
                        );
                        Self::accept_policy_at::<execution_hooks::ReboundJump>(
                            &mut self.first_policy_rejection,
                            self.state.sim_tick,
                            team_idx,
                            proposed,
                        ) == Some(Jump)
                    } else {
                        false
                    };
                    p.action_state = if jump {
                        p.vz_m_s = jump_vz;
                        NavigationVelocity::clamp_takeoff(p, stop_bounds);
                        PlayerActionState::ReboundJump
                    } else if !is_off && dist_to_nav_target < 2.2 {
                        PlayerActionState::BoxOut
                    } else if dist_to_nav_target > 0.6 {
                        PlayerActionState::Jog
                    } else {
                        PlayerActionState::Idle
                    };
                }
                let rad = snap.physical.collision_radius_m();
                actors[actor_count] = CcdActor {
                    slot,
                    canonical_actor_id: canonical_actor_id(self.canonical_team_ids[team_idx], rank),
                    x: p.x_m,
                    y: p.y_m,
                    vx: p.vx_m_s,
                    vy: p.vy_m_s,
                    radius: rad,
                    inv_mass: 1.0 / snap.physical.weight_kg.max(55.0),
                    bounds: self.geom.playable_bounds(rad),
                };
                actor_count += 1;
            }
        }
        for (r, target, rate) in facing_jobs {
            if r != ROSTER_IDX_NONE {
                let p = &mut self.state.players[r as usize];
                if p.z_m <= 0.0 && p.vz_m_s <= 0.0 {
                    Self::turn_facing_toward(p, target, rate);
                }
            }
        }
        let _ = self.run_ccd_on_actors(&mut actors[..actor_count]);
        Ok(())
    }
}

/// Project the first floor-contact point using the committed carom velocity.
/// The ball dynamics are unchanged; this only chooses the assigned crasher's movement target.
fn predict_first_rebound_landing(ball: [f64; 3], velocity: [f64; 3]) -> (f64, f64) {
    let time =
        crate::physics::projectile::time_to_land(ball[2], velocity[2], BALL_RADIUS_M, GRAVITY_M_S2);
    (ball[0] + velocity[0] * time, ball[1] + velocity[1] * time)
}

/// Short descending-ball forecast, independent of the navigation target.
/// A perimeter safety may still contest a long carom that reaches their lane.
fn rebound_jump_can_reach(
    player: &PlayerRuntimeState,
    ball: [f64; 3],
    ball_velocity: [f64; 3],
    standing_reach_m: f64,
    jump_vz: f64,
) -> bool {
    const MIN_JUMP_BALL_HEIGHT_M: f64 = 1.75;
    const REBOUND_REACH_M: f64 = 1.8;
    if ball[2] <= MIN_JUMP_BALL_HEIGHT_M {
        return false;
    }
    [0.1, 0.2, 0.3].into_iter().any(|dt| {
        let gravity_drop = 0.5 * GRAVITY_M_S2 * dt * dt;
        let ball_z = ball[2] + ball_velocity[2] * dt - gravity_drop;
        let jump_height = jump_vz * dt - gravity_drop;
        if ball_velocity[2] - GRAVITY_M_S2 * dt > 0.0
            || ball_z <= MIN_JUMP_BALL_HEIGHT_M
            || ball_z > standing_reach_m + jump_height + BALL_RADIUS_M
        {
            return false;
        }
        let dx = ball[0] - player.x_m + (ball_velocity[0] - player.vx_m_s) * dt;
        let dy = ball[1] - player.y_m + (ball_velocity[1] - player.vy_m_s) * dt;
        dx * dx + dy * dy < REBOUND_REACH_M * REBOUND_REACH_M
    })
}

#[inline]
fn contact_recovery_ticks_for_advantage(advantage: f64, max_ticks: f64) -> u8 {
    let base = 2.0 + (-advantage).max(0.0) * 2.5;
    base.min(max_ticks).round() as u8
}

/// 背打接触中防守人的恢复拍数：力量劣势越大恢复越久
#[inline]
fn rec_for_post(adv: f64) -> u8 {
    (2.0 + adv.max(0.0) * 2.0).min(5.0) as u8
}

#[cfg(test)]
mod footwork_landing_tests {
    use super::*;
    use crate::tactics::CandidateAction;

    #[test]
    fn grounded_runner_reenters_nearby_without_relocating_an_airborne_player() {
        let geom = crate::physics::CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let mut p = PlayerRuntimeState {
            x_m: 2.0,
            y_m: geom.half_width_m + 1.0,
            ..PlayerRuntimeState::default()
        };
        assert_eq!(
            NavigationVelocity::reentry_target(&geom, &p),
            Some((2.0, geom.half_width_m - 0.55))
        );
        p.z_m = 0.2;
        assert_eq!(NavigationVelocity::reentry_target(&geom, &p), None);
        // Inside the 5cm hysteresis band with oob_reentry_pending=true: must still guide back inbounds.
        p.z_m = 0.0;
        p.y_m = geom.half_width_m - 0.02;
        p.oob_reentry_pending = true;
        assert_eq!(
            NavigationVelocity::reentry_target(&geom, &p),
            Some((2.0, geom.half_width_m - 0.55))
        );
        p.oob_reentry_pending = false;
        assert_eq!(NavigationVelocity::reentry_target(&geom, &p), None);
    }

    #[test]
    fn takeoff_near_the_line_caps_outward_speed_so_the_landing_stays_in() {
        let geom = crate::physics::CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let court = geom.inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        // 0.3 m from the stop edge, jumping with vz = 2.5 (0.51 s of flight) while
        // drifting toward the line at 3 m/s: the landing would be 1.2 m beyond.
        let mut p = PlayerRuntimeState {
            x_m: court.max_x - 0.3,
            vx_m_s: 3.0,
            vy_m_s: -1.0,
            vz_m_s: 2.5,
            ..PlayerRuntimeState::default()
        };
        NavigationVelocity::clamp_takeoff(&mut p, court);
        let flight = 2.0 * 2.5 / GRAVITY_M_S2;
        assert!(p.x_m + p.vx_m_s * flight <= court.max_x + 1.0e-9);
        assert!(
            p.vx_m_s > 0.0 && p.vx_m_s < 0.7,
            "only the excess is removed: {}",
            p.vx_m_s
        );
        assert_eq!(p.vy_m_s, -1.0, "inward motion is untouched");
        // Already beyond the edge: no outward speed at all, never a shove back.
        let mut outside = PlayerRuntimeState {
            x_m: court.max_x + 0.2,
            vx_m_s: 1.5,
            vz_m_s: 2.0,
            ..PlayerRuntimeState::default()
        };
        NavigationVelocity::clamp_takeoff(&mut outside, court);
        assert_eq!(outside.vx_m_s, 0.0);
        // Mid-court jumps and grounded players are left alone.
        let mut mid = PlayerRuntimeState {
            x_m: 0.0,
            vx_m_s: 6.0,
            vz_m_s: 3.0,
            ..PlayerRuntimeState::default()
        };
        NavigationVelocity::clamp_takeoff(&mut mid, court);
        assert_eq!(mid.vx_m_s, 6.0);
        let mut grounded = PlayerRuntimeState {
            x_m: court.max_x - 0.1,
            vx_m_s: 3.0,
            ..PlayerRuntimeState::default()
        };
        NavigationVelocity::clamp_takeoff(&mut grounded, court);
        assert_eq!(grounded.vx_m_s, 3.0);
    }

    #[test]
    fn sideline_braking_starts_before_crossing_and_keeps_tangential_movement() {
        let profile = LocomotionProfile::from_tunables(&PhysicsTunables::default());
        let geom = crate::physics::CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = geom.inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        for side in [-1.0, 1.0] {
            let mut p = PlayerRuntimeState {
                y_m: side * (geom.half_width_m - 1.2),
                vx_m_s: 2.0,
                vy_m_s: side * 4.7,
                ..PlayerRuntimeState::default()
            };
            let y0 = p.y_m;
            let navigation = NavigationVelocity::for_player(&p, bounds, 8.0, &profile);
            SimulationEngine::steer_player_velocity(
                &mut p,
                15.0,
                -side * 0.3,
                7.5,
                8.0,
                &profile,
                navigation,
            );
            assert_eq!(p.y_m, y0, "steering cannot edit position");
            assert_eq!(
                p.vx_m_s, 2.0,
                "plant first without killing tangential momentum"
            );
            assert!(p.vy_m_s * side < 4.7 && p.vy_m_s * side > 3.7);

            p.z_m = 0.3;
            let before = (p.vx_m_s, p.vy_m_s);
            let airborne = NavigationVelocity::for_player(&p, bounds, 8.0, &profile);
            SimulationEngine::steer_player_velocity(
                &mut p,
                15.0,
                -side * 0.3,
                7.5,
                8.0,
                &profile,
                airborne,
            );
            assert_eq!(
                (p.vx_m_s, p.vy_m_s),
                before,
                "a legal airborne save keeps its momentum"
            );
        }
    }

    #[test]
    fn locomotion_tunables_change_lateral_speed_and_contact_recovery_acceleration() {
        let mut slow_lateral = EngineTunables::default();
        slow_lateral.physics.locomotion_params[0] = 0.2;
        let fast_lateral = EngineTunables::default();
        let mut lateral_player = PlayerRuntimeState {
            vy_m_s: 5.0,
            ..PlayerRuntimeState::default()
        };
        let slow_profile = LocomotionProfile::from_tunables(&slow_lateral.physics);
        let fast_profile = LocomotionProfile::from_tunables(&fast_lateral.physics);
        SimulationEngine::steer_player_velocity(
            &mut lateral_player,
            0.0,
            20.0,
            8.0,
            50.0,
            &slow_profile,
            NavigationVelocity::UNRESTRICTED,
        );
        let slow_lateral_speed = lateral_player.vy_m_s;
        lateral_player.vy_m_s = 5.0;
        SimulationEngine::steer_player_velocity(
            &mut lateral_player,
            0.0,
            20.0,
            8.0,
            50.0,
            &fast_profile,
            NavigationVelocity::UNRESTRICTED,
        );
        let fast_lateral_speed = lateral_player.vy_m_s;
        assert!((slow_lateral_speed - 1.6).abs() < 1.0e-12);
        assert!(fast_lateral_speed > slow_lateral_speed);

        let mut fresh = PlayerRuntimeState::default();
        let mut recovering = PlayerRuntimeState {
            contact_recovery_ticks: 4,
            ..PlayerRuntimeState::default()
        };
        SimulationEngine::steer_player_velocity(
            &mut fresh,
            20.0,
            0.0,
            8.0,
            10.0,
            &fast_profile,
            NavigationVelocity::UNRESTRICTED,
        );
        SimulationEngine::steer_player_velocity(
            &mut recovering,
            20.0,
            0.0,
            8.0,
            10.0,
            &fast_profile,
            NavigationVelocity::UNRESTRICTED,
        );
        assert!(recovering.vx_m_s < fresh.vx_m_s);
        assert!((recovering.vx_m_s - 0.35).abs() < 1.0e-12);
    }

    #[test]
    fn contact_recovery_tunable_caps_the_physical_recovery_window() {
        let uncapped = super::contact_recovery_ticks_for_advantage(-2.0, 6.0);
        let capped = super::contact_recovery_ticks_for_advantage(-2.0, 3.0);
        assert_eq!(uncapped, 6);
        assert_eq!(capped, 3);
        assert_eq!(super::contact_recovery_ticks_for_advantage(1.0, 6.0), 2);
    }

    #[test]
    fn body_facing_has_a_per_tick_angular_limit() {
        let mut player = PlayerRuntimeState::default();
        let aligned = SimulationEngine::turn_facing_toward(&mut player, core::f64::consts::PI, 1.0);
        assert!(!aligned);
        assert!((player.facing_rad - 0.1).abs() < 1.0e-12);
    }

    #[test]
    fn gather_jump_stop_locks_pivot_and_restricts_the_next_actions() {
        let mut player = PlayerRuntimeState {
            z_m: 0.1,
            vz_m_s: -1.0,
            action_state: PlayerActionState::ShootJumper,
            ..PlayerRuntimeState::default()
        };
        player.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        player.footwork.pivot_foot = PivotFoot::Left;
        player.footwork.steps_since_gather = 1;
        SimulationEngine::on_player_landed(&mut player);
        assert_eq!(player.footwork.dribble_status, DribbleStatus::Gathered);
        assert_eq!(
            player.footwork.pivot_foot,
            PivotFoot::LockedBothFeetAfterStep1JumpStop
        );
        assert!(player.footwork.landed_simultaneously_after_step1);
        assert!(!player.footwork.foot_touched_down_while_lifted);
        assert!(crate::tactics::violates_double_dribble(
            &player.footwork,
            PlayerActionState::Drive,
        ));
        let actions = crate::tactics::legal_actions_for_holder(&player.footwork, &[(1, 1)], false);
        assert!(actions
            .iter()
            .any(|action| matches!(action, CandidateAction::Shoot)));
        assert!(actions
            .iter()
            .any(|action| matches!(action, CandidateAction::Pass { .. })));
        assert!(!actions
            .iter()
            .any(|action| matches!(action, CandidateAction::Pivot { .. })));
        assert!(!crate::tactics::violates_double_dribble(
            &player.footwork,
            PlayerActionState::ShootJumper,
        ));
    }

    #[test]
    fn pivot_lift_landing_before_release_records_travel() {
        let mut gathered = PlayerRuntimeState {
            z_m: 0.1,
            vz_m_s: -1.0,
            ..PlayerRuntimeState::default()
        };
        gathered.footwork.dribble_status = DribbleStatus::Gathered;
        gathered.footwork.pivot_foot = PivotFoot::Left;
        gathered.footwork.steps_since_gather = 1;
        gathered.footwork.pivot_lifted_for_shot_or_pass = true;
        SimulationEngine::on_player_landed(&mut gathered);
        assert!(!gathered.footwork.foot_touched_down_while_lifted);

        let mut player = PlayerRuntimeState {
            z_m: 0.1,
            vz_m_s: -1.0,
            action_state: PlayerActionState::Layup,
            ..PlayerRuntimeState::default()
        };
        player.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        player.footwork.pivot_foot = PivotFoot::Left;
        player.footwork.pivot_lifted_for_shot_or_pass = true;
        SimulationEngine::on_player_landed(&mut player);
        assert!(player.footwork.foot_touched_down_while_lifted);
        assert!(!crate::tactics::release_clears_pivot_lift(&player.footwork));

        // Once the shot/pass has left the hand, a later landing no longer triggers travel.
        let mut released = PlayerRuntimeState {
            z_m: 0.1,
            vz_m_s: -1.0,
            action_state: PlayerActionState::Layup,
            ..PlayerRuntimeState::default()
        };
        released.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        released.footwork.pivot_foot = PivotFoot::Left;
        released.footwork.pivot_lifted_for_shot_or_pass = true;
        released.footwork.release_tick = Some(9);
        SimulationEngine::on_player_landed(&mut released);
        assert!(!released.footwork.foot_touched_down_while_lifted);
        assert!(crate::tactics::release_clears_pivot_lift(
            &released.footwork
        ));
    }

    #[test]
    fn air_catch_landing_establishes_one_pivot_step() {
        let mut player = PlayerRuntimeState {
            facing_rad: 0.0,
            vx_m_s: 0.0,
            vy_m_s: 1.0,
            x_m: 2.5,
            y_m: 1.0,
            footwork: crate::engine::frames::footwork_for_catch(true, 10, 300),
            ..PlayerRuntimeState::default()
        };
        SimulationEngine::on_player_landed(&mut player);
        assert_eq!(
            player.footwork.dribble_status,
            DribbleStatus::LiveTripleThreat
        );
        assert_eq!(player.footwork.pivot_foot, PivotFoot::Left);
        assert_eq!(player.footwork.pivot_pos_mm, Some((2500, 1000)));
        assert_eq!(player.footwork.steps_since_gather, 1);
        assert!(player.footwork.gather_on_air_catch);
    }
}
