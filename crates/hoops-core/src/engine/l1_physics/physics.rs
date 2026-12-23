// 物理模块：球员竖直运动学（精确抛体与物理着地）、动作计时器、各向异性速度转向、身体朝向惯性、
// 连续碰撞检测与前置接触力学，以及发球与抢篮板阶段的运动学推进。

use crate::canonical_le_bytes::quantize_mm;
use crate::execution_hooks;
use crate::model::{BALL_RADIUS_M, GRAVITY_M_S2};
use crate::physics::projectile::{
    advance_ball, advance_exact, advance_player_airborne, BallGroundParams,
};
use crate::physics::{
    run_swept_ccd_step, CcdActor, ContactPairs, PlayableBounds, SUSTAINED_CONTACT_MARGIN_M,
};
use crate::rng::RngBudgetExceeded;
use crate::rotation::{canonical_actor_id, player_fatigue};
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
    bounds: Option<PlayableBounds>,
}

impl NavigationVelocity {
    pub(in crate::engine) const STOP_BUFFER_M: f64 = 0.25;
    const REENTRY_DEPTH_M: f64 = 0.55;

    pub(in crate::engine) const UNRESTRICTED: Self = Self {
        min: (f64::NEG_INFINITY, f64::NEG_INFINITY),
        max: (f64::INFINITY, f64::INFINITY),
        bounds: None,
    };

    /// Returns the shortest inward clearance (in meters) from `(x_m, y_m)` to the
    /// navigation bounds, or `f64::INFINITY` when unrestricted.
    #[inline]
    pub(in crate::engine) fn boundary_clearance_m(&self, x_m: f64, y_m: f64) -> f64 {
        let Some(b) = self.bounds else {
            return f64::INFINITY;
        };
        (x_m - b.min_x)
            .min(b.max_x - x_m)
            .min(y_m - b.min_y)
            .min(b.max_y - y_m)
            .max(0.0)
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
            bounds: Some(court),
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

    /// Advances ball kinematics with floor bounce/roll and returns the exact
    /// `[x, y]` coordinate of the first mid-tick floor contact, if any.
    pub(in crate::engine) fn advance_ball_with_floor(&mut self) -> Option<[f64; 2]> {
        let [restitution, tangential_keep, roll_decel_m_s2] =
            self.tunables.physics.ball_ground_params;
        let ball = &mut self.state.ball;
        let x0 = ball.position_m[0];
        let y0 = ball.position_m[1];
        let vx0 = ball.velocity_m_s[0];
        let vy0 = ball.velocity_m_s[1];
        let out = advance_ball(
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
        out.land_time_s
            .map(|t_land| [x0 + vx0 * t_land, y0 + vy0 * t_land])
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

    /// True when the player is currently airborne OR started this tick airborne (so a mid-tick
    /// landing does not grant premature full-tick ground braking/steering during horizontal CCD).
    #[inline]
    pub(in crate::engine) fn is_airborne_during_tick(&self, roster_idx: usize) -> bool {
        let p = &self.state.players[roster_idx];
        p.z_m > 0.0
            || p.vz_m_s > 0.0
            || ((self.transient_airborne_tick_mask & (1_u32 << roster_idx)) != 0)
    }

    /// 按解析触地时刻结束球员的竖直运动。
    pub(in crate::engine) fn step_player_vertical_kinematics(&mut self) {
        self.transient_airborne_tick_mask = 0;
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
                self.transient_airborne_tick_mask |= 1_u32 << usize::from(r);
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
        // M28 第一性原理木地板运动学约束（遵循鞋底-木地板摩擦圆 μg 上限，无冰面滑行亦无超人瞬停）：
        // 1) 精确离散到达速度包络：直接以有效加速度 a_max 计算单步无过冲到达速度，
        //    移除人为 1.25m 伪制动区与旧速度方向 28% 混合（低速漂移根因）。
        // 2) 低/中速受控姿态（<= 3.2 m/s，常规防守滑步与走位）享有 100% 木地板摩擦圆加速/制动能力，
        //    干脆利落且受真实牛顿 Δv = a·Δt 约束；
        //    仅在高速冲刺（> 3.2 m/s）时，随超速二次项 sprint_load 与转向需求 turn_demand 叠加前倾重心回正代价，
        //    连同牛顿 v^2/(2a) 自然产生真实冲刺过冲。
        let a_brake = max_accel_m_s2.max(1.0e-6);
        let dist_eff = (dist - 0.10).max(0.0);
        let desired_spd = if dist_eff <= 0.0 {
            0.0
        } else {
            let one_tick = a_brake * 0.1;
            let arrival_spd = libm::sqrt(one_tick * one_tick + 2.0 * a_brake * dist_eff) - one_tick;
            cap_spd.min(arrival_spd)
        };
        let (dir_x, dir_y) = if dist > 1.0e-6 {
            (dx / dist, dy / dist)
        } else {
            (0.0, 0.0)
        };
        let (dvx, dvy) = (dir_x * desired_spd, dir_y * desired_spd);
        let vel_align = if cur_spd > 1.0e-5 && desired_spd > 1.0e-5 {
            (p.vx_m_s * dir_x + p.vy_m_s * dir_y) / cur_spd
        } else {
            1.0
        };
        let interior_w = (navigation.boundary_clearance_m(p.x_m, p.y_m) / 0.90).clamp(0.0, 1.0);
        let redirect_spd_w = (desired_spd / 0.70).clamp(0.0, 1.0);
        let turn_demand = ((1.0 - vel_align) * 0.5).clamp(0.0, 1.0);
        let sprint_excess = ((cur_spd - 3.2).max(0.0) / 3.4).clamp(0.0, 1.0);
        let sprint_load = sprint_excess * sprint_excess;
        let redirect_pen = 1.0 - 0.38 * sprint_load * turn_demand * interior_w * redirect_spd_w;
        let dv_lim = max_accel_m_s2 * redirect_pen * 0.1;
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
                self.moving_screen_attempt[actor.slot] =
                    !crate::engine::l1_physics::screens::is_screen_legally_planted_speed(
                        actor.vx, actor.vy,
                    );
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
        // Wire every swept-CCD / screen contact pair into slot_contact_timer_ds so
        // public_flags (0x40) accurately reflects active opposing body contact.
        for &(sa, sb) in contact_pairs.as_slice() {
            if usize::from(sa) < 10 {
                self.state.slot_contact_timer_ds[usize::from(sa)] =
                    self.state.slot_contact_timer_ds[usize::from(sa)].max(2);
            }
            if usize::from(sb) < 10 {
                self.state.slot_contact_timer_ds[usize::from(sb)] =
                    self.state.slot_contact_timer_ds[usize::from(sb)].max(2);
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

    /// Public entry point for zero-AI verification of L1 two-ledger body-contact mechanics.
    /// Keeps every actor's real mass (`inv_mass`) invariant, applies strictly equal-and-opposite
    /// internal contact impulses, and returns the explicitly bounded external ground-reaction
    /// support impulse `(Jx, Jy)` in N·s for each actor index.
    pub fn resolve_body_contact_mechanics(
        &mut self,
        actors: &mut [CcdActor],
    ) -> [(f64, f64); crate::physics::MAX_CCD_ACTORS] {
        let mut actor_by_slot = [usize::MAX; 10];
        for (i, a) in actors.iter().enumerate() {
            if a.slot < 10 {
                actor_by_slot[a.slot] = i;
            }
        }
        self.apply_physical_body_contact_mechanics(&actor_by_slot, actors)
    }

    fn apply_physical_body_contact_mechanics(
        &mut self,
        actor_by_slot: &[usize; 10],
        actors: &mut [CcdActor],
    ) -> [(f64, f64); crate::physics::MAX_CCD_ACTORS] {
        const DT_S: f64 = 0.1;
        const GRAVITY: f64 = crate::model::GRAVITY_M_S2;
        const MAX_MU_FLOOR: f64 = 1.35;

        let home_slots = self.state.team_states[0].active_lineup_slots;
        let away_slots = self.state.team_states[1].active_lineup_slots;
        let rim_home = self
            .geom
            .rim_xy(crate::rules::attack_direction(self.state.quarter, 0));
        let rim_away = self
            .geom
            .rim_xy(crate::rules::attack_direction(self.state.quarter, 1));
        let mut riding = [false; 30];
        let mut orig_hip_ride = [0_u8; 30];
        for (dst, p) in orig_hip_ride.iter_mut().zip(self.state.players.iter()) {
            *dst = p.hip_ride_ticks;
        }

        let mut orig_v = [(0.0_f64, 0.0_f64); crate::physics::MAX_CCD_ACTORS];
        let mut grounded = [false; crate::physics::MAX_CCD_ACTORS];
        let mut j_int = [(0.0_f64, 0.0_f64); crate::physics::MAX_CCD_ACTORS];
        let mut j_ground = [(0.0_f64, 0.0_f64); crate::physics::MAX_CCD_ACTORS];
        let mut mu_floor = [0.0_f64; crate::physics::MAX_CCD_ACTORS];
        let mut brace_ratio = [0.0_f64; crate::physics::MAX_CCD_ACTORS];
        let mut plant_brake = [0.0_f64; crate::physics::MAX_CCD_ACTORS];

        for (i, a) in actors.iter().enumerate() {
            orig_v[i] = (a.vx, a.vy);
            if a.slot < 10 {
                let r = self.state.team_states[a.slot / 5].active_lineup_slots[a.slot % 5];
                if r != ROSTER_IDX_NONE {
                    let p = &self.state.players[usize::from(r)];
                    grounded[i] = p.z_m <= 0.02
                        && p.vz_m_s <= 0.0
                        && (self.transient_airborne_tick_mask & (1_u32 << usize::from(r))) == 0;
                }
            }
        }

        let (box_half_angle, anchor_scale, hip_ride_max, backdown_push) = (
            self.tunables.physics.contact_params[2],
            self.tunables.physics.contact_params[3],
            self.tunables.physics.contact_params[4],
            self.tunables.physics.contact_params[5],
        );
        // Translate legacy anchor_scale (<1.0 means stronger anchor) into physical floor grip bonus.
        let anchor_grip_bonus = ((1.0 - anchor_scale).clamp(0.0, 0.7)) * 0.55;

        #[inline]
        fn add_internal_pair_impulse(
            j_int: &mut [(f64, f64); crate::physics::MAX_CCD_ACTORS],
            i: usize,
            j: usize,
            jx_on_j: f64,
            jy_on_j: f64,
        ) {
            j_int[i].0 -= jx_on_j;
            j_int[i].1 -= jy_on_j;
            j_int[j].0 += jx_on_j;
            j_int[j].1 += jy_on_j;
        }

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
                let max_broad_thresh = actors[ia].max_half_extent()
                    + actors[ib].max_half_extent()
                    + SUSTAINED_CONTACT_MARGIN_M
                    + 0.02
                    + 2.0 * self.tunables.physics.contact_params[1];
                if dist > max_broad_thresh {
                    continue;
                }
                let pa = self.state.players[ra as usize];
                let pb = self.state.players[rb as usize];
                let (nx, ny) = if dist > 1.0e-6 {
                    (dx / dist, dy / dist)
                } else {
                    let dvx = orig_v[ib].0 - orig_v[ia].0;
                    let dvy = orig_v[ib].1 - orig_v[ia].1;
                    let dvn = libm::hypot(dvx, dvy);
                    if dvn > 1.0e-6 {
                        (dvx / dvn, dvy / dvn)
                    } else {
                        let dfx = actors[ib].facing_x - actors[ia].facing_x;
                        let dfy = actors[ib].facing_y - actors[ia].facing_y;
                        let dfn = libm::hypot(dfx, dfy);
                        if dfn > 1.0e-6 {
                            (dfx / dfn, dfy / dfn)
                        } else {
                            (1.0, 0.0)
                        }
                    }
                };
                let (tx, ty) = (-ny, nx);
                let aniso_sep = actors[ia].effective_radius_along(nx, ny)
                    + actors[ib].effective_radius_along(nx, ny);
                let base_contact_thresh = aniso_sep + SUSTAINED_CONTACT_MARGIN_M;
                let touch_thresh = base_contact_thresh + 0.02;
                if dist > touch_thresh {
                    continue;
                }
                let in_sustained_envelope = dist <= base_contact_thresh;
                let overlap_factor =
                    ((base_contact_thresh - dist) / SUSTAINED_CONTACT_MARGIN_M).clamp(0.15, 1.0);
                let str_diff = (f64::from(snap_a.attributes[AttrIdx::Strength])
                    - f64::from(snap_b.attributes[AttrIdx::Strength]))
                    / 99.0;
                let wt_diff = (snap_a.physical.weight_kg - snap_b.physical.weight_kg) / 40.0;
                let adv_a = str_diff * 0.55 + wt_diff * 0.45;
                let str_a = f64::from(snap_a.attributes[AttrIdx::Strength]) / 99.0;
                let str_b = f64::from(snap_b.attributes[AttrIdx::Strength]) / 99.0;
                let allow_boxout = self.state.game_phase != GamePhase::FreeThrows;

                // Real physical masses are NEVER mutated (`actors[i].inv_mass` stays invariant).
                let inv_a = actors[ia].inv_mass.max(1.0e-9);
                let inv_b = actors[ib].inv_mass.max(1.0e-9);
                let m_eff = 1.0 / (inv_a + inv_b);

                let stance_leverage = |p: &PlayerRuntimeState,
                                       snap: &CompiledPlayerSnapshot,
                                       v_xy: (f64, f64),
                                       is_grounded: bool| {
                    let str_n = f64::from(snap.attributes[AttrIdx::Strength]) / 99.0;
                    let mass_n = (snap.physical.weight_kg / 100.0).clamp(0.65, 1.45);
                    let spd = libm::hypot(v_xy.0, v_xy.1);
                    let braced_mult = if !is_grounded {
                        0.85
                    } else if p.action_state == PlayerActionState::SetScreen && spd <= 0.90 {
                        1.55 + 0.35 * (f64::from(snap.attributes[AttrIdx::ScreenSetting]) / 99.0)
                    } else if allow_boxout && p.action_state == PlayerActionState::BoxOut {
                        1.45 + 0.30 * str_n
                    } else if p.lgp_established_tick.is_some() {
                        1.22 + 0.18 * (f64::from(snap.attributes[AttrIdx::PerimeterDefense]) / 99.0)
                    } else if p.action_state == PlayerActionState::PostBackdown {
                        1.20 + 0.20 * (f64::from(snap.attributes[AttrIdx::PostControl]) / 99.0)
                    } else {
                        1.0
                    };
                    (0.55 * str_n + 0.45 * mass_n) * braced_mult
                };
                let lev_a = stance_leverage(&pa, snap_a, orig_v[ia], grounded[ia]);
                let lev_b = stance_leverage(&pb, snap_b, orig_v[ib], grounded[ib]);

                self.state.slot_contact_timer_ds[sa] = self.state.slot_contact_timer_ds[sa].max(3);
                self.state.slot_contact_timer_ds[sb] = self.state.slot_contact_timer_ds[sb].max(3);
                let (rec_a, rec_b) = (
                    self.contact_recovery_ticks(adv_a),
                    self.contact_recovery_ticks(-adv_a),
                );
                let mut tangential_friction_applied = false;

                // 1. Hard Screen Body Wall + Screen Grind (equal-and-opposite internal impulse + floor brace)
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
                let mut apply_screen_contact =
                    |screen: usize,
                     runner: usize,
                     setter: &CompiledPlayerSnapshot,
                     navigator: &CompiledPlayerSnapshot,
                     setter_slot: usize,
                     defender_slot: usize,
                     sign: f64| {
                        let setting = f64::from(setter.attributes[AttrIdx::ScreenSetting]) / 99.0;
                        let setter_str = f64::from(setter.attributes[AttrIdx::Strength]) / 99.0;
                        let navigation =
                            f64::from(navigator.attributes[AttrIdx::ScreenNavigation]) / 99.0;
                        // Normal pointing from screen -> runner is (nx*sign, ny*sign).
                        let n_sr_x = nx * sign;
                        let n_sr_y = ny * sign;
                        let rvx_rel = orig_v[runner].0 - orig_v[screen].0;
                        let rvy_rel = orig_v[runner].1 - orig_v[screen].1;
                        let v_n_rel = rvx_rel * n_sr_x + rvy_rel * n_sr_y;
                        let v_t_rel = rvx_rel * tx + rvy_rel * ty;
                        let runner_n = orig_v[runner].0 * n_sr_x + orig_v[runner].1 * n_sr_y;
                        if runner_n <= 0.15 {
                            self.body_screen_contacts[setter_slot] |= 1 << (defender_slot % 5);
                        }
                        // Internal normal impulse (equal and opposite on runner & screener).
                        let jn = if v_n_rel < 0.0 {
                            m_eff * (1.0 + 0.08 + 0.15 * setting) * (-v_n_rel)
                        } else {
                            0.0
                        };
                        // Internal tangential Coulomb friction impulse.
                        let tang_keep = (0.56 + 0.34 * navigation
                            - 0.14 * setter_str * overlap_factor)
                            .clamp(0.38, 0.90);
                        let jt = -m_eff * v_t_rel * (1.0 - tang_keep);
                        let jx_on_runner = n_sr_x * jn + tx * jt;
                        let jy_on_runner = n_sr_y * jn + ty * jt;
                        add_internal_pair_impulse(
                            &mut j_int,
                            screen,
                            runner,
                            jx_on_runner,
                            jy_on_runner,
                        );
                        // Planted screener resists via shoe-floor ground reaction (if grounded).
                        if grounded[screen] {
                            mu_floor[screen] =
                                mu_floor[screen].max((1.00 + 0.30 * setting).min(MAX_MU_FLOOR));
                            brace_ratio[screen] = brace_ratio[screen].max(0.95);
                            plant_brake[screen] = plant_brake[screen].max(0.55 + 0.25 * setting);
                        }
                        self.state.slot_contact_timer_ds[sa] =
                            self.state.slot_contact_timer_ds[sa].max(4);
                        self.state.slot_contact_timer_ds[sb] =
                            self.state.slot_contact_timer_ds[sb].max(4);
                        tangential_friction_applied = true;
                    };
                if a_hits_screen {
                    apply_screen_contact(ia, ib, snap_a, snap_b, sa, sb, 1.0);
                }
                if b_hits_screen {
                    apply_screen_contact(ib, ia, snap_b, snap_a, sb, sa, -1.0);
                }

                // 2. Drive / Dribble Hip-Ride + Tangential Friction (two-ledger Newtonian)
                let drive_a = pa.action_state == PlayerActionState::Drive;
                let drive_b = pb.action_state == PlayerActionState::Drive;
                let drive_or_dribble_a = matches!(
                    pa.action_state,
                    PlayerActionState::Drive | PlayerActionState::Dribble
                );
                let drive_or_dribble_b = matches!(
                    pb.action_state,
                    PlayerActionState::Drive | PlayerActionState::Dribble
                );
                let mut apply_drive_contact =
                    |h_ia: usize,
                     d_ia: usize,
                     h_r: usize,
                     ride_r: usize,
                     h_snap: &CompiledPlayerSnapshot,
                     d_snap: &CompiledPlayerSnapshot,
                     ride_rec: u8,
                     h_adv: f64,
                     sign: f64| {
                        let ride = orig_hip_ride[ride_r];
                        let first_contact = !riding[ride_r];
                        riding[ride_r] = true;
                        if first_contact {
                            let max_ride = (hip_ride_max.round().clamp(1.0, 20.0)) as u8;
                            self.state.players[ride_r].hip_ride_ticks =
                                ride.saturating_add(1).min(max_ride);
                        }
                        let (h_lev, d_lev) = if h_ia == ia {
                            (lev_a, lev_b)
                        } else {
                            (lev_b, lev_a)
                        };
                        let def_share = (d_lev / (h_lev + d_lev).max(1.0e-4)).clamp(0.28, 0.78);
                        // Normal from handler -> defender.
                        let n_hx = nx * sign;
                        let n_hy = ny * sign;
                        let v_inward = (orig_v[h_ia].0 - orig_v[d_ia].0) * n_hx
                            + (orig_v[h_ia].1 - orig_v[d_ia].1) * n_hy;
                        let def_facing_cos = libm::cos(self.state.players[ride_r].facing_rad)
                            * (-n_hx)
                            + libm::sin(self.state.players[ride_r].facing_rad) * (-n_hy);
                        let def_spd_sq =
                            orig_v[d_ia].0 * orig_v[d_ia].0 + orig_v[d_ia].1 * orig_v[d_ia].1;
                        let def_lat_spd = libm::fabs(orig_v[d_ia].0 * tx + orig_v[d_ia].1 * ty);
                        let def_spd_brace =
                            1.0 - 0.20 * ((def_spd_sq - 9.0) / 16.0).clamp(0.0, 1.0);
                        let def_stance_brace = ((def_facing_cos + 0.15) / 1.15).clamp(0.18, 1.0)
                            * (1.0 - (def_lat_spd / 5.5).clamp(0.0, 0.55))
                            * def_spd_brace;
                        let front_lgp = self.state.players[ride_r].lgp_established_tick.is_some()
                            && def_facing_cos >= 0.65;
                        let eff_def_share = def_share * def_stance_brace;

                        // Internal normal impulse (applied equally & oppositely on handler and defender).
                        let mut jn_on_def = 0.0;
                        if v_inward > 0.05 {
                            let def_perim =
                                f64::from(d_snap.attributes[AttrIdx::PerimeterDefense]) / 99.0;
                            let wall_stop = if front_lgp {
                                (0.62 + 0.30 * eff_def_share + 0.12 * def_perim * def_stance_brace)
                                    .clamp(0.65, 1.0)
                            } else {
                                (0.30 + 0.45 * eff_def_share + 0.14 * def_perim * def_stance_brace)
                                    .clamp(0.32, 0.90)
                            };
                            jn_on_def += m_eff * v_inward * wall_stop * overlap_factor;
                            let burst_drain = if front_lgp {
                                2.5 + 3.5 * eff_def_share
                            } else {
                                0.5 + 0.9 * eff_def_share
                            };
                            self.state.players[h_r].burst_energy =
                                (self.state.players[h_r].burst_energy - burst_drain).max(0.0);
                        }
                        let bump = (0.36 + h_adv.max(0.0) * 0.62) * overlap_factor;
                        jn_on_def += m_eff * bump;

                        // Internal tangential friction impulse (equal & opposite).
                        let mut jt_on_def = 0.0;
                        if in_sustained_envelope {
                            let def_fric = 0.45
                                * (f64::from(d_snap.attributes[AttrIdx::Strength]) / 99.0)
                                + 0.55
                                    * (f64::from(d_snap.attributes[AttrIdx::PerimeterDefense])
                                        / 99.0);
                            let att_slip = 0.45
                                * (f64::from(h_snap.attributes[AttrIdx::Strength]) / 99.0)
                                + 0.55 * (f64::from(h_snap.attributes[AttrIdx::BallHandle]) / 99.0);
                            let mu_t = (0.28 + 0.34 * def_fric - 0.14 * att_slip).clamp(0.16, 0.56)
                                * overlap_factor;
                            let rel_vt_att = (orig_v[h_ia].0 - orig_v[d_ia].0) * tx
                                + (orig_v[h_ia].1 - orig_v[d_ia].1) * ty;
                            jt_on_def = m_eff * rel_vt_att * mu_t;
                            tangential_friction_applied = true;
                        }

                        add_internal_pair_impulse(
                            &mut j_int,
                            h_ia,
                            d_ia,
                            n_hx * jn_on_def + tx * jt_on_def,
                            n_hy * jn_on_def + ty * jt_on_def,
                        );

                        // Ground-reaction support for grounded defender (bracing against handler impact).
                        if grounded[d_ia] {
                            let def_mu = if front_lgp {
                                (1.00 + 0.25 * def_stance_brace).min(MAX_MU_FLOOR)
                            } else {
                                (0.50 + 0.45 * def_stance_brace).min(MAX_MU_FLOOR)
                            };
                            mu_floor[d_ia] = mu_floor[d_ia].max(def_mu);
                            brace_ratio[d_ia] = brace_ratio[d_ia].max(if front_lgp {
                                0.92
                            } else {
                                0.55 * def_stance_brace
                            });
                        }
                        if grounded[h_ia] && h_adv < -0.10 {
                            mu_floor[h_ia] = mu_floor[h_ia].max(0.55);
                            plant_brake[h_ia] = plant_brake[h_ia].max(0.22);
                            self.state.players[h_r].burst_energy =
                                (self.state.players[h_r].burst_energy - 0.9).max(0.0);
                        }

                        if front_lgp && h_adv <= 0.12 {
                            self.state.players[h_r].contact_recovery_ticks =
                                self.state.players[h_r].contact_recovery_ticks.max(3);
                        } else if h_adv > 0.04 || (v_inward > 1.2 && def_stance_brace < 0.58) {
                            self.state.players[ride_r].contact_recovery_ticks = self.state.players
                                [ride_r]
                                .contact_recovery_ticks
                                .max(ride_rec.max(2));
                        } else {
                            self.state.players[h_r].contact_recovery_ticks =
                                self.state.players[h_r].contact_recovery_ticks.max(2);
                            if h_adv < -0.10 {
                                self.state.players[h_r].contact_recovery_ticks =
                                    self.state.players[h_r].contact_recovery_ticks.max(3);
                            }
                        }
                    };
                if drive_a || drive_b {
                    if drive_a {
                        apply_drive_contact(
                            ia,
                            ib,
                            ra as usize,
                            rb as usize,
                            snap_a,
                            snap_b,
                            rec_b,
                            adv_a,
                            1.0,
                        );
                    }
                    if drive_b {
                        apply_drive_contact(
                            ib,
                            ia,
                            rb as usize,
                            ra as usize,
                            snap_b,
                            snap_a,
                            rec_a,
                            -adv_a,
                            -1.0,
                        );
                    }
                } else if in_sustained_envelope && (drive_or_dribble_a ^ drive_or_dribble_b) {
                    let (h_ia, d_ia, h_snap, d_snap) = if drive_or_dribble_a {
                        (ia, ib, snap_a, snap_b)
                    } else {
                        (ib, ia, snap_b, snap_a)
                    };
                    let def_fric = 0.45 * (f64::from(d_snap.attributes[AttrIdx::Strength]) / 99.0)
                        + 0.55 * (f64::from(d_snap.attributes[AttrIdx::PerimeterDefense]) / 99.0);
                    let att_slip = 0.45 * (f64::from(h_snap.attributes[AttrIdx::Strength]) / 99.0)
                        + 0.55 * (f64::from(h_snap.attributes[AttrIdx::BallHandle]) / 99.0);
                    let mu_t = (0.16 + 0.24 * def_fric - 0.12 * att_slip).clamp(0.08, 0.36)
                        * overlap_factor;
                    let rel_vt_att = (orig_v[h_ia].0 - orig_v[d_ia].0) * tx
                        + (orig_v[h_ia].1 - orig_v[d_ia].1) * ty;
                    let jt_on_def = m_eff * rel_vt_att * mu_t;
                    add_internal_pair_impulse(&mut j_int, h_ia, d_ia, tx * jt_on_def, ty * jt_on_def);
                    if grounded[d_ia] {
                        mu_floor[d_ia] = mu_floor[d_ia].max(0.65);
                        brace_ratio[d_ia] = brace_ratio[d_ia].max(0.60);
                    }
                    tangential_friction_applied = true;
                }

                // 3. Post Backdown (equal-and-opposite internal push + grounded shoe-floor reaction)
                let post_by_a = pa.action_state == PlayerActionState::PostBackdown;
                let post_by_b = pb.action_state == PlayerActionState::PostBackdown;
                let mut apply_post_contact =
                    |post_ia: usize,
                     post_ib: usize,
                     post_r: usize,
                     def_r: usize,
                     post_snap: &CompiledPlayerSnapshot,
                     def_str: f64,
                     adv: f64,
                     rim: (f64, f64)| {
                        let (px, py) = (actors[post_ia].x, actors[post_ia].y);
                        let (rx, ry) = (rim.0 - px, rim.1 - py);
                        let rn = libm::hypot(rx, ry).max(0.2);
                        let def_to_post = (px - actors[post_ib].x, py - actors[post_ib].y);
                        let dtp_n = libm::hypot(def_to_post.0, def_to_post.1).max(0.05);
                        let facing_cos = libm::cos(self.state.players[def_r].facing_rad)
                            * (def_to_post.0 / dtp_n)
                            + libm::sin(self.state.players[def_r].facing_rad)
                                * (def_to_post.1 / dtp_n);
                        let def_toward_rim =
                            (-def_to_post.0 * rx - def_to_post.1 * ry) / (dtp_n * rn);
                        let anchored = grounded[post_ib]
                            && libm::hypot(orig_v[post_ib].0, orig_v[post_ib].1) < 1.5
                            && facing_cos >= 0.5
                            && def_toward_rim >= core::f64::consts::FRAC_1_SQRT_2;
                        let control = f64::from(post_snap.attributes[AttrIdx::PostControl]) / 99.0;
                        let mut push_dv =
                            (backdown_push * (0.65 + 0.70 * control) + adv * 0.28).max(0.0);
                        if anchored {
                            push_dv *= 1.0 - 0.35 * def_str;
                        }
                        let def_mass = 1.0 / actors[post_ib].inv_mass.max(1.0e-9);
                        let j_push = def_mass * push_dv;
                        add_internal_pair_impulse(
                            &mut j_int,
                            post_ia,
                            post_ib,
                            (rx / rn) * j_push,
                            (ry / rn) * j_push,
                        );
                        if grounded[post_ia] {
                            mu_floor[post_ia] =
                                mu_floor[post_ia].max((0.90 + 0.25 * control).min(MAX_MU_FLOOR));
                            brace_ratio[post_ia] = brace_ratio[post_ia].max(0.90);
                        }
                        if anchored {
                            mu_floor[post_ib] = mu_floor[post_ib]
                                .max((0.75 + 0.30 * def_str + anchor_grip_bonus).min(MAX_MU_FLOOR));
                            brace_ratio[post_ib] = brace_ratio[post_ib].max(0.55 + 0.20 * def_str);
                        }
                        self.state.players[def_r].contact_recovery_ticks = self.state.players
                            [def_r]
                            .contact_recovery_ticks
                            .max(rec_for_post(adv));
                        debug_assert_ne!(post_r, def_r);
                    };
                if post_by_a {
                    apply_post_contact(
                        ia,
                        ib,
                        ra as usize,
                        rb as usize,
                        snap_a,
                        str_b,
                        adv_a,
                        rim_home,
                    );
                }
                if post_by_b {
                    apply_post_contact(
                        ib,
                        ia,
                        rb as usize,
                        ra as usize,
                        snap_b,
                        str_a,
                        -adv_a,
                        rim_away,
                    );
                }

                // 4. Box-Out Seal (equal-and-opposite internal impulse + planted floor grip)
                let box_by_a = pa.action_state == PlayerActionState::BoxOut && allow_boxout;
                let box_by_b = pb.action_state == PlayerActionState::BoxOut && allow_boxout;
                let mut apply_boxout_contact =
                    |box_r: usize,
                     box_i: usize,
                     box_xy: (f64, f64),
                     opp_xy: (f64, f64),
                     opp_i: usize,
                     sign: f64,
                     box_str: f64,
                     box_lev: f64,
                     opp_lev: f64| {
                        let (ox, oy) = (opp_xy.0 - box_xy.0, opp_xy.1 - box_xy.1);
                        let on = libm::hypot(ox, oy).max(0.05);
                        let facing = self.state.players[box_r].facing_rad;
                        let cos_ang = libm::cos(facing) * (ox / on) + libm::sin(facing) * (oy / on);
                        let leverage_ratio =
                            (box_lev / (box_lev + opp_lev).max(1.0e-6)).clamp(0.25, 0.85);
                        let n_bo_x = nx * sign;
                        let n_bo_y = ny * sign;
                        if cos_ang >= libm::cos(box_half_angle) {
                            let v_crash_in = (orig_v[box_i].0 - orig_v[opp_i].0) * n_bo_x
                                + (orig_v[box_i].1 - orig_v[opp_i].1) * n_bo_y;
                            let opp_mass = 1.0 / actors[opp_i].inv_mass.max(1.0e-9);
                            let box_mass = 1.0 / actors[box_i].inv_mass.max(1.0e-9);
                            let mu_box = if grounded[box_i] {
                                (1.05 + 0.30 * box_str).min(MAX_MU_FLOOR)
                            } else {
                                0.0
                            };
                            let j_ground_cap = mu_box * box_mass * GRAVITY_M_S2 * DT_S;
                            let j_block = if v_crash_in > 0.0 {
                                let mass_share = opp_mass / (box_mass + opp_mass).max(1.0e-9);
                                (m_eff * v_crash_in + mass_share * j_ground_cap)
                                    * (0.72 + 0.56 * leverage_ratio).min(1.0)
                            } else {
                                0.0
                            };
                            let j_seal = if v_crash_in <= 0.25 {
                                m_eff * (0.20 + 0.35 * leverage_ratio)
                            } else {
                                0.0
                            };
                            let jn_on_opp = j_block + j_seal;
                            add_internal_pair_impulse(
                                &mut j_int,
                                box_i,
                                opp_i,
                                n_bo_x * jn_on_opp,
                                n_bo_y * jn_on_opp,
                            );
                            if grounded[box_i] {
                                mu_floor[box_i] = mu_floor[box_i].max(mu_box);
                                brace_ratio[box_i] = brace_ratio[box_i].max(1.0);
                                plant_brake[box_i] = plant_brake[box_i].max(0.35);
                            }
                            tangential_friction_applied = true;
                        } else if cos_ang >= 0.0 && in_sustained_envelope {
                            let mu_flank = (0.24 + 0.28 * leverage_ratio) * overlap_factor;
                            let rel_vt_opp = (orig_v[opp_i].0 - orig_v[box_i].0) * tx
                                + (orig_v[opp_i].1 - orig_v[box_i].1) * ty;
                            let jt_on_box = m_eff * rel_vt_opp * mu_flank;
                            add_internal_pair_impulse(
                                &mut j_int,
                                opp_i,
                                box_i,
                                tx * jt_on_box,
                                ty * jt_on_box,
                            );
                            if grounded[box_i] {
                                mu_floor[box_i] =
                                    mu_floor[box_i].max((0.85 + 0.25 * box_str).min(MAX_MU_FLOOR));
                                brace_ratio[box_i] = brace_ratio[box_i].max(0.80);
                            }
                            tangential_friction_applied = true;
                        }
                    };
                if box_by_a {
                    apply_boxout_contact(
                        ra as usize,
                        ia,
                        (ax, ay),
                        (bx, by),
                        ib,
                        1.0,
                        str_a,
                        lev_a,
                        lev_b,
                    );
                }
                if box_by_b {
                    apply_boxout_contact(
                        rb as usize,
                        ib,
                        (bx, by),
                        (ax, ay),
                        ia,
                        -1.0,
                        str_b,
                        lev_b,
                        lev_a,
                    );
                }

                // 5. Off-Ball Chuck / Seal / Swim-Through (equal-and-opposite internal impulse + floor brace)
                let mut heavy_offball_contact = false;
                if self.state.game_phase == GamePhase::LiveBall
                    && in_sustained_envelope
                    && !tangential_friction_applied
                    && grounded[ia]
                    && grounded[ib]
                {
                    let owner_slot_u8 = self.state.ball.owner_slot;
                    let off_team_opt = if self.state.ball.shot_ctx.is_none() {
                        self.state.possession_side.and_then(|s| s.team_index())
                    } else {
                        None
                    };
                    let neither_is_owner =
                        owner_slot_u8 != Some(sa as u8) && owner_slot_u8 != Some(sb as u8);
                    let (va_x, va_y) = orig_v[ia];
                    let (vb_x, vb_y) = orig_v[ib];
                    let rel_vn = (va_x - vb_x) * nx + (va_y - vb_y) * ny;
                    let rel_vt = (va_x - vb_x) * tx + (va_y - vb_y) * ty;
                    if let Some(off_team) = off_team_opt
                        .filter(|&ot| neither_is_owner && (((sa / 5) == ot) ^ ((sb / 5) == ot)))
                    {
                        let a_is_off = (sa / 5) == off_team;
                        let (o_i, d_i, o_r, d_r, o_snap, d_snap, o_lev, d_lev, sign_o_to_d) =
                            if a_is_off {
                                (
                                    ia,
                                    ib,
                                    ra as usize,
                                    rb as usize,
                                    snap_a,
                                    snap_b,
                                    lev_a,
                                    lev_b,
                                    1.0,
                                )
                            } else {
                                (
                                    ib,
                                    ia,
                                    rb as usize,
                                    ra as usize,
                                    snap_b,
                                    snap_a,
                                    lev_b,
                                    lev_a,
                                    -1.0,
                                )
                            };
                        let n_od_x = nx * sign_o_to_d;
                        let n_od_y = ny * sign_o_to_d;
                        let v_cut_inward = (orig_v[o_i].0 - orig_v[d_i].0) * n_od_x
                            + (orig_v[o_i].1 - orig_v[d_i].1) * n_od_y;
                        let d_facing = self.state.players[d_r].facing_rad;
                        let d_facing_cos =
                            libm::cos(d_facing) * (-n_od_x) + libm::sin(d_facing) * (-n_od_y);
                        let def_braced = d_facing_cos >= 0.30
                            || self.state.players[d_r].lgp_established_tick.is_some();
                        let def_share = (d_lev / (o_lev + d_lev).max(1.0e-6)).clamp(0.25, 0.78);
                        let mut jn_on_def = 0.0;
                        if v_cut_inward > 0.15 {
                            let chuck_wall = if def_braced {
                                (0.34 + 0.42 * def_share).clamp(0.32, 0.80)
                            } else {
                                (0.20 + 0.26 * def_share).clamp(0.20, 0.50)
                            };
                            jn_on_def = m_eff * v_cut_inward * chuck_wall * overlap_factor;
                            if def_braced && v_cut_inward > 1.2 {
                                self.state.players[o_r].burst_energy =
                                    (self.state.players[o_r].burst_energy - 0.35 * def_share)
                                        .max(0.0);
                                heavy_offball_contact = true;
                            }
                        }
                        let def_str = f64::from(d_snap.attributes[AttrIdx::Strength]) / 99.0;
                        let def_perim =
                            f64::from(d_snap.attributes[AttrIdx::PerimeterDefense]) / 99.0;
                        let att_agi = f64::from(o_snap.attributes[AttrIdx::LateralAgility]) / 99.0;
                        let mu_offball = (0.18 + 0.16 * def_str + 0.14 * def_perim
                            - 0.12 * att_agi)
                            .clamp(0.12, 0.40)
                            * overlap_factor;
                        let rel_vt_o = (orig_v[o_i].0 - orig_v[d_i].0) * tx
                            + (orig_v[o_i].1 - orig_v[d_i].1) * ty;
                        let jt_on_def = m_eff * rel_vt_o * mu_offball;
                        add_internal_pair_impulse(
                            &mut j_int,
                            o_i,
                            d_i,
                            n_od_x * jn_on_def + tx * jt_on_def,
                            n_od_y * jn_on_def + ty * jt_on_def,
                        );
                        if def_braced {
                            mu_floor[d_i] =
                                mu_floor[d_i].max((0.75 + 0.25 * def_str).min(MAX_MU_FLOOR));
                            brace_ratio[d_i] = brace_ratio[d_i].max(0.70);
                        }
                        if overlap_factor >= 0.55 || v_cut_inward > 1.25 {
                            heavy_offball_contact = true;
                        }
                    } else {
                        let mu_base = 0.16 * overlap_factor;
                        let jt_on_b = m_eff * rel_vt * mu_base;
                        add_internal_pair_impulse(&mut j_int, ia, ib, tx * jt_on_b, ty * jt_on_b);
                        if rel_vn.abs() > 1.4 || overlap_factor >= 0.65 {
                            heavy_offball_contact = true;
                        }
                    }
                }

                // 接触后的平衡恢复：仅实质对抗写入恢复帧
                if tangential_friction_applied
                    || post_by_a
                    || post_by_b
                    || box_by_a
                    || box_by_b
                    || heavy_offball_contact
                {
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
        }

        // Ledger 2: Explicitly bounded external ground-reaction impulse (0 when airborne).
        for i in 0..actors.len() {
            let inv_m = actors[i].inv_mass.max(1.0e-9);
            let mass_i = 1.0 / inv_m;
            if grounded[i] && mu_floor[i] > 0.0 {
                let max_j_ground = mu_floor[i] * mass_i * GRAVITY * DT_S;
                let des_x = -brace_ratio[i] * j_int[i].0 - plant_brake[i] * mass_i * orig_v[i].0;
                let des_y = -brace_ratio[i] * j_int[i].1 - plant_brake[i] * mass_i * orig_v[i].1;
                let des_norm = libm::hypot(des_x, des_y);
                if des_norm > max_j_ground && des_norm > 1.0e-12 {
                    let scale = max_j_ground / des_norm;
                    j_ground[i] = (des_x * scale, des_y * scale);
                } else {
                    j_ground[i] = (des_x, des_y);
                }
            }
            actors[i].vx = orig_v[i].0 + (j_int[i].0 + j_ground[i].0) * inv_m;
            actors[i].vy = orig_v[i].1 + (j_int[i].1 + j_ground[i].1) * inv_m;
        }
        for (player, riding) in self.state.players.iter_mut().zip(riding) {
            if !riding {
                player.hip_ride_ticks = 0;
            }
        }
        j_ground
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
                    let fcp_active = self.coach_intents[def_idx].ball_pressure_zone
                        == crate::engine::l4_coach::coach_intent::BallPressureZone::FullCourtPress;
                    let backcourt_inbound = inb_xy.0 * attack_dir < 0.0;
                    let opp_pos =
                        (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
                    let opp_r = self.state.team_states[off_idx].active_lineup_slots[opp_pos];
                    if fcp_active && backcourt_inbound {
                        let matchups = self.state.defense_plans[def_idx].matchups();
                        let deep_safety_pos = (0..5)
                            .rev()
                            .find(|&dp| {
                                let mp = usize::from(matchups[dp]).min(4);
                                mp != inbounder_pos && mp != receiver_pos
                            })
                            .unwrap_or(4);
                        if p_pos == deep_safety_pos
                            && opp_pos != inbounder_pos
                            && opp_pos != receiver_pos
                        {
                            // 全场紧逼深位安全卫（绝不放空发球人或接球人）：坐镇中场偏本方半场，防止一传长甩直接空篮
                            nav_b.clamp(attack_dir * 2.5, 0.0)
                        } else if opp_pos == inbounder_pos {
                            // 干扰发球人视野与出球角度（紧贴底线内侧 1.15m）
                            nav_b.clamp(inb_xy.0 + attack_dir * 1.15, inb_xy.1 * 0.85)
                        } else if opp_pos == receiver_pos {
                            // 贴身拒接球：紧贴接球目标篮筐侧 0.95m
                            nav_b.clamp(recv_xy.0 + attack_dir * 0.95, recv_xy.1)
                        } else if opp_r != ROSTER_IDX_NONE {
                            let mx = self.state.players[opp_r as usize].x_m;
                            let my = self.state.players[opp_r as usize].y_m;
                            nav_b.clamp(mx + attack_dir * 1.05, my)
                        } else {
                            nav_b.clamp(-attack_dir * 3.0, (p_pos as f64 - 2.0) * 2.2 * attack_dir)
                        }
                    } else if opp_r != ROSTER_IDX_NONE {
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
                let airborne = self.is_airborne_during_tick(r as usize);
                let (rec_ticks, px, py) = {
                    let p = &self.state.players[r as usize];
                    (p.contact_recovery_ticks, p.x_m, p.y_m)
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
                let dist = if airborne {
                    libm::hypot(tx - px, ty - py)
                } else {
                    Self::steer_player_velocity(
                        &mut self.state.players[r as usize],
                        tx - px,
                        ty - py,
                        cap_spd,
                        9.2,
                        &profile,
                        navigation,
                    )
                };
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
                let (front_half_m, side_half_m) = crate::physics::actor_body_half_extents(
                    &snap.physical,
                    p.action_state,
                    p.z_m <= 0.02 && p.vz_m_s <= 0.0,
                    libm::hypot(p.vx_m_s, p.vy_m_s),
                );
                actors[actor_count] = CcdActor {
                    slot,
                    canonical_actor_id: canonical_actor_id(self.canonical_team_ids[team_idx], rank),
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
        let nav_b = self.geom.inbounds_nav_bounds(0.45);
        let carom_active = !during_shot_flight
            || self.state.ball.rim_touched_this_shot
            || self.state.ball.backboard_contact_this_shot != BackboardContact::None;
        let [ground_restitution, ground_tangential_keep, ground_roll_decel] =
            self.tunables.physics.ball_ground_params;
        let rebound_intercept_xy = if carom_active {
            predict_rebound_intercept(
                ball_pos,
                ball_velocity,
                2.55,
                BallGroundParams {
                    restitution: ground_restitution,
                    tangential_keep: ground_tangential_keep,
                    roll_decel_m_s2: ground_roll_decel,
                },
                nav_b,
            )
        } else {
            ball_xy
        };
        let can_jump_for_rebound = !during_shot_flight
            && !matches!(
                self.state.scramble_origin,
                Some(ScrambleOrigin::FromLoosePass { .. })
            );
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
        // Rank defenders by distance to the projected rebound intercept so only the
        // nearest 1-2 defenders break immediately for the carom while remaining defenders
        // maintain box-out / zone discipline (0-alloc, 180-deg Home/Away symmetric).
        let mut ranked_defenders = [(usize::MAX, f64::INFINITY); 5];
        for (p_pos, &roster) in self.state.team_states[def_idx]
            .active_lineup_slots
            .iter()
            .enumerate()
        {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let p = &self.state.players[usize::from(roster)];
            let d = libm::hypot(
                rebound_intercept_xy.0 - p.x_m,
                rebound_intercept_xy.1 - p.y_m,
            );
            ranked_defenders[p_pos] = (p_pos, d);
        }
        ranked_defenders.sort_unstable_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let mut def_pursue_intercept = [false; 5];
        let max_def_pursuers = if during_shot_flight { 2 } else { 3 };
        for &(p_pos, _) in ranked_defenders.iter().take(max_def_pursuers) {
            if p_pos == usize::MAX {
                break;
            }
            def_pursue_intercept[p_pos] = true;
        }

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
                let mut def_holding_boxout = false;
                let (raw_tx, raw_ty) = if during_shot_flight && !carom_active {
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
                    // Offensive crashers attack the projected ballistic intercept point.
                    rebound_intercept_xy
                } else if !is_off {
                    if def_pursue_intercept[p_pos] {
                        // Nearest defenders pursue the early ballistic intercept point.
                        rebound_intercept_xy
                    } else {
                        // Secondary defenders hold box-out discipline against nearby matchups
                        // rather than all 5 defenders swarming the exact carom landing spot.
                        let opp_pos =
                            (self.state.defense_plans[def_idx].matchups()[p_pos] as usize).min(4);
                        let opp_r = self.state.team_states[off_idx].active_lineup_slots[opp_pos];
                        let p_cur = &self.state.players[r as usize];
                        let d_self_to_int = libm::hypot(
                            rebound_intercept_xy.0 - p_cur.x_m,
                            rebound_intercept_xy.1 - p_cur.y_m,
                        );
                        if opp_r != ROSTER_IDX_NONE {
                            let opp = &self.state.players[opp_r as usize];
                            let d_self_to_opp =
                                libm::hypot(opp.x_m - p_cur.x_m, opp.y_m - p_cur.y_m);
                            let d_opp_to_int = libm::hypot(
                                rebound_intercept_xy.0 - opp.x_m,
                                rebound_intercept_xy.1 - opp.y_m,
                            );
                            if during_shot_flight || (d_self_to_opp <= 2.4 && d_opp_to_int <= 4.5) {
                                box_target = opp_r;
                                def_holding_boxout = true;
                                let vx = rebound_intercept_xy.0 - opp.x_m;
                                let vy = rebound_intercept_xy.1 - opp.y_m;
                                let vn = libm::hypot(vx, vy).max(0.4);
                                (opp.x_m + (vx / vn) * 0.85, opp.y_m + (vy / vn) * 0.85)
                            } else if d_self_to_int <= 3.8 {
                                rebound_intercept_xy
                            } else {
                                def_holding_boxout = true;
                                (
                                    (rebound_intercept_xy.0 + rim_xy.0) * 0.5,
                                    (rebound_intercept_xy.1 + p_cur.y_m) * 0.5,
                                )
                            }
                        } else {
                            rebound_intercept_xy
                        }
                    }
                } else {
                    // Non-crashing perimeter safety players pursue long caroms entering their zone;
                    // otherwise they maintain transition safety balance.
                    let p_cur = &self.state.players[r as usize];
                    let dist_to_intercept = libm::hypot(
                        rebound_intercept_xy.0 - p_cur.x_m,
                        rebound_intercept_xy.1 - p_cur.y_m,
                    );
                    if !during_shot_flight && dist_to_intercept <= 4.2 {
                        rebound_intercept_xy
                    } else {
                        (rim_xy.0 - attack_dir * 6.5, ((p_pos as f64) - 1.5) * 2.6)
                    }
                };
                let max_spd = self.tunables.physics.max_offball_speed_min_max_m_s[0]
                    + (f64::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0)
                        * (self.tunables.physics.max_offball_speed_min_max_m_s[1]
                            - self.tunables.physics.max_offball_speed_min_max_m_s[0]);
                let max_acc =
                    6.5 + (f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0) * 2.8;
                let (raw_tx, raw_ty) = if !during_shot_flight {
                    let p_cur = &self.state.players[r as usize];
                    let d_ball = libm::hypot(
                        rebound_intercept_xy.0 - p_cur.x_m,
                        rebound_intercept_xy.1 - p_cur.y_m,
                    );
                    let est_intercept_s =
                        ((d_ball - 1.25).max(0.0) / max_spd.max(4.0)).clamp(0.10, 0.75);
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
                        if def_holding_boxout {
                            0.78
                        } else {
                            0.90
                        }
                    } else if is_crashing {
                        0.90
                    } else {
                        0.80
                    }
                } else if is_off && is_crashing {
                    0.88
                } else if !is_off {
                    if carom_active && def_pursue_intercept[p_pos] {
                        0.90
                    } else {
                        0.84
                    }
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
                if let Some((rx, ry)) =
                    NavigationVelocity::reentry_target(&self.geom, &self.state.players[r as usize])
                {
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
                let airborne = self.is_airborne_during_tick(r as usize);
                let dist_to_nav_target = if airborne {
                    libm::hypot(tx - px, ty - py)
                } else {
                    Self::steer_player_velocity(
                        &mut self.state.players[r as usize],
                        tx - px,
                        ty - py,
                        max_spd * reb_spd_scale,
                        max_acc,
                        &profile,
                        navigation,
                    )
                };
                let p = &mut self.state.players[r as usize];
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
                let rad = snap.physical.collision_radius_m();
                let (wedged_behind_boxout, in_opposing_contact) = if can_jump_for_rebound {
                    let opp_team = 1 - team_idx;
                    let me_xy = (p.x_m, p.y_m);
                    let mut wedged = false;
                    let mut in_contact = self.state.slot_contact_timer_ds[slot] > 0;
                    for &opp_r in &self.state.team_states[opp_team].active_lineup_slots {
                        if opp_r == ROSTER_IDX_NONE {
                            continue;
                        }
                        let opp_p = &self.state.players[usize::from(opp_r)];
                        let opp_rank = usize::from(opp_r).saturating_sub(opp_team * 15);
                        let opp_rad = self.teams[opp_team]
                            .players
                            .get(opp_rank)
                            .map_or(0.30, |s| s.physical.collision_radius_m());
                        let d_opp = libm::hypot(opp_p.x_m - me_xy.0, opp_p.y_m - me_xy.1);
                        if d_opp <= rad + opp_rad + SUSTAINED_CONTACT_MARGIN_M {
                            in_contact = true;
                        }
                        if crate::physics::shot::wedged_between_ball_and_rebounder(
                            me_xy,
                            (opp_p.x_m, opp_p.y_m),
                            ball_xy,
                        ) {
                            wedged = true;
                        }
                    }
                    (wedged, in_contact)
                } else {
                    (false, false)
                };
                let p = &mut self.state.players[r as usize];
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
                    let to_ball_x = ball_pos[0] - p.x_m;
                    let to_ball_y = ball_pos[1] - p.y_m;
                    let d_ball = libm::hypot(to_ball_x, to_ball_y);
                    let approach_spd = if d_ball > 0.1 {
                        (p.vx_m_s * to_ball_x + p.vy_m_s * to_ball_y) / d_ball
                    } else {
                        0.0
                    };
                    let fatigue = player_fatigue(p, &self.tunables);
                    let jump_vz = compute_rebound_jump_takeoff_vz(
                        snap.attributes[AttrIdx::Vertical],
                        fatigue,
                        approach_spd,
                        wedged_behind_boxout,
                        in_opposing_contact,
                    );
                    let standing_reach_m = snap.physical.standing_reach_cm / 100.0;
                    let t_apex = (jump_vz / GRAVITY_M_S2).clamp(0.1, 0.35);
                    let gravity_drop_apex = 0.5 * GRAVITY_M_S2 * t_apex * t_apex;
                    let ball_z_apex = ball_pos[2] + ball_velocity[2] * t_apex - gravity_drop_apex;
                    let jump_h_apex = jump_vz * t_apex - gravity_drop_apex;
                    let dx_apex = ball_pos[0] - p.x_m + (ball_velocity[0] - p.vx_m_s) * t_apex;
                    let dy_apex = ball_pos[1] - p.y_m + (ball_velocity[1] - p.vy_m_s) * t_apex;
                    let in_aerial_contest_window = ball_pos[2] >= 1.80
                        && ball_pos[2] <= 3.70
                        && ball_velocity[2] <= 0.35
                        && ball_z_apex >= 1.75
                        && ball_z_apex <= standing_reach_m + jump_h_apex + 0.35
                        && dx_apex * dx_apex + dy_apex * dy_apex <= 1.65 * 1.65;
                    let reachable = can_jump_for_rebound
                        && !p.oob_reentry_pending
                        && !self.geom.is_out_of_bounds(p.x_m, p.y_m)
                        && (in_aerial_contest_window
                            || rebound_jump_can_reach(
                                p,
                                ball_pos,
                                ball_velocity,
                                standing_reach_m,
                                jump_vz,
                            ));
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
                        PlayerActionState::ReboundJump
                    } else if !is_off && dist_to_nav_target < 2.2 {
                        PlayerActionState::BoxOut
                    } else if dist_to_nav_target > 0.6 {
                        PlayerActionState::Jog
                    } else {
                        PlayerActionState::Idle
                    };
                }
                let (front_half_m, side_half_m) = crate::physics::actor_body_half_extents(
                    &snap.physical,
                    p.action_state,
                    p.z_m <= 0.02 && p.vz_m_s <= 0.0,
                    libm::hypot(p.vx_m_s, p.vy_m_s),
                );
                actors[actor_count] = CcdActor {
                    slot,
                    canonical_actor_id: canonical_actor_id(self.canonical_team_ids[team_idx], rank),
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

/// Compute physical vertical takeoff velocity (`m/s`) for a `ReboundJump` from
/// `Vertical` attribute, fatigue, horizontal approach momentum, and opposing box-out/body-contact suppression.
#[inline]
pub(in crate::engine) fn compute_rebound_jump_takeoff_vz(
    vertical_attr: u8,
    fatigue: f64,
    approach_speed_toward_ball_m_s: f64,
    wedged_behind_boxout: bool,
    in_opposing_contact: bool,
) -> f64 {
    let base_vz = 2.40 + (f64::from(vertical_attr) / 99.0) * 1.15;
    let approach_bonus = (approach_speed_toward_ball_m_s.clamp(0.0, 4.5) / 4.5) * 0.20;
    let fatigue_scale = (1.0 - 0.16 * fatigue.clamp(0.0, 1.0)).clamp(0.80, 1.0);
    let raw_vz = (base_vz + approach_bonus) * fatigue_scale;
    let suppression = match (wedged_behind_boxout, in_opposing_contact) {
        (true, true) => 0.58,
        (true, false) => 0.66,
        (false, true) => 0.78,
        (false, false) => 1.0,
    };
    raw_vz * suppression
}

/// Project the ball's early ballistic intercept point to catchable height or first damped floor
/// bounce, clamped inside court navigation bounds so rebounders cut off long caroms in-bounds.
pub(in crate::engine) fn predict_rebound_intercept(
    ball: [f64; 3],
    velocity: [f64; 3],
    catch_z_m: f64,
    ground: BallGroundParams,
    nav_bounds: crate::physics::PlayableBounds,
) -> (f64, f64) {
    let disc = velocity[2] * velocity[2] + 2.0 * GRAVITY_M_S2 * (ball[2] - catch_z_m);
    let (raw_x, raw_y) = if (ball[2] > catch_z_m || velocity[2] > 0.0) && disc >= 0.0 {
        let t_catch = ((velocity[2] + libm::sqrt(disc)) / GRAVITY_M_S2).clamp(0.0, 0.85);
        (
            ball[0] + velocity[0] * t_catch,
            ball[1] + velocity[1] * t_catch,
        )
    } else {
        let t_land = crate::physics::projectile::time_to_land(
            ball[2],
            velocity[2],
            BALL_RADIUS_M,
            GRAVITY_M_S2,
        );
        let t_horizon = 0.45_f64;
        if t_land >= t_horizon {
            (
                ball[0] + velocity[0] * t_horizon,
                ball[1] + velocity[1] * t_horizon,
            )
        } else {
            let t_after = (t_horizon - t_land).max(0.0);
            let vz_land = velocity[2] - GRAVITY_M_S2 * t_land;
            let keep = if vz_land < -0.5 {
                ground.tangential_keep
            } else {
                1.0
            };
            (
                ball[0] + velocity[0] * (t_land + keep * t_after),
                ball[1] + velocity[1] * (t_land + keep * t_after),
            )
        }
    };
    nav_bounds.clamp(raw_x, raw_y)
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
    fn takeoff_near_the_line_preserves_horizontal_velocity() {
        let mut eng = super::wave_b_tests::make_engine(711);
        let r = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
        eng.state.players[r].x_m = eng.geom.half_length_m - 0.3;
        eng.state.players[r].y_m = 0.0;
        eng.state.players[r].vx_m_s = 3.0;
        eng.state.players[r].vy_m_s = -1.0;
        eng.state.players[r].z_m = 0.0;
        eng.state.players[r].vz_m_s = 2.5;
        eng.step_player_vertical_kinematics();
        let p = &eng.state.players[r];
        assert_eq!(p.vx_m_s, 3.0, "takeoff must not artificially clamp outward vx");
        assert_eq!(p.vy_m_s, -1.0, "takeoff must preserve tangential vy");
        assert!(p.z_m > 0.0, "player must lift off");
        assert!(eng.is_airborne_during_tick(r));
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

#[cfg(test)]
mod wave_b_tests {
    use super::*;
    use crate::test_common::make_init_spec_with_ruleset;

    pub(super) fn make_engine(seed: u64) -> SimulationEngine {
        let spec = make_init_spec_with_ruleset(seed, RuleSet::nba_default(), "home", "away", 12);
        SimulationEngine::new(&spec, &mut crate::NullSimSink).expect("init engine")
    }

    #[test]
    fn sustained_boxout_and_hip_ride_contact_impede_movement_and_set_public_flag_symmetrically() {
        let run_boxout_case = |home_boxes_out: bool| {
            let mut eng = make_engine(701);
            eng.state.game_phase = GamePhase::ReboundScramble;
            eng.state.possession_side = Some(if home_boxes_out {
                CommandSide::Away
            } else {
                CommandSide::Home
            });
            // Spread unrelated players far away so only slot 0 and slot 5 interact.
            for team_idx in 0..2 {
                for pos in 1..5 {
                    let r = eng.state.team_states[team_idx].active_lineup_slots[pos] as usize;
                    eng.state.players[r].x_m = if team_idx == 0 { -10.0 } else { 10.0 };
                    eng.state.players[r].y_m = (pos as f64 - 2.5) * 2.5;
                }
            }
            let r_home = eng.state.team_states[0].active_lineup_slots[0] as usize;
            let r_away = eng.state.team_states[1].active_lineup_slots[0] as usize;
            let (box_r, opp_r, sign) = if home_boxes_out {
                (r_home, r_away, 1.0_f64)
            } else {
                (r_away, r_home, -1.0_f64)
            };
            // Position boxer at (0,0) facing opponent at (0.62*sign, 0), opponent crashing toward boxer.
            eng.state.players[box_r].x_m = 0.0;
            eng.state.players[box_r].y_m = 0.0;
            eng.state.players[box_r].vx_m_s = 0.0;
            eng.state.players[box_r].vy_m_s = 0.0;
            eng.state.players[box_r].facing_rad = if sign > 0.0 {
                0.0
            } else {
                core::f64::consts::PI
            };
            eng.state.players[box_r].action_state = PlayerActionState::BoxOut;

            eng.state.players[opp_r].x_m = 0.62 * sign;
            eng.state.players[opp_r].y_m = 0.0;
            eng.state.players[opp_r].vx_m_s = -4.0 * sign;
            eng.state.players[opp_r].vy_m_s = 0.0;
            eng.state.players[opp_r].action_state = PlayerActionState::Sprint;

            let bounds = eng.geom.playable_bounds(0.30);
            let mut actors = [
                CcdActor {
                    slot: 0,
                    canonical_actor_id: 0,
                    x: eng.state.players[r_home].x_m,
                    y: eng.state.players[r_home].y_m,
                    vx: eng.state.players[r_home].vx_m_s,
                    vy: eng.state.players[r_home].vy_m_s,
                    radius: 0.30,
                    facing_x: 1.0,
                    facing_y: 0.0,
                    front_half_m: 0.30,
                    side_half_m: 0.30,
                    inv_mass: 1.0 / 95.0,
                    bounds,
                },
                CcdActor {
                    slot: 5,
                    canonical_actor_id: 15,
                    x: eng.state.players[r_away].x_m,
                    y: eng.state.players[r_away].y_m,
                    vx: eng.state.players[r_away].vx_m_s,
                    vy: eng.state.players[r_away].vy_m_s,
                    radius: 0.30,
                    facing_x: 1.0,
                    facing_y: 0.0,
                    front_half_m: 0.30,
                    side_half_m: 0.30,
                    inv_mass: 1.0 / 95.0,
                    bounds,
                },
            ];
            let _ = eng.run_ccd_on_actors(&mut actors);
            let frame = eng.build_frames(eng.state.sim_tick).0;
            let opp_vx_signed = eng.state.players[opp_r].vx_m_s * (-sign);
            let box_disp = libm::hypot(eng.state.players[box_r].x_m, eng.state.players[box_r].y_m);
            (
                opp_vx_signed,
                box_disp,
                frame.players[0].public_flags & 0x40,
                frame.players[5].public_flags & 0x40,
            )
        };

        let (opp_v_h, box_d_h, f0_h, f5_h) = run_boxout_case(true);
        let (opp_v_a, box_d_a, f0_a, f5_a) = run_boxout_case(false);

        // Crashing opponent's inward speed (initially 4.0 m/s) is heavily impeded by the braced BoxOut seal.
        assert!(
            opp_v_h < 2.2,
            "Home BoxOut must impede Away crasher, got inward speed {opp_v_h}"
        );
        assert!(
            opp_v_a < 2.2,
            "Away BoxOut must impede Home crasher, got inward speed {opp_v_a}"
        );
        assert!(
            box_d_h < 0.15 && box_d_a < 0.15,
            "braced BoxOut must hold ground"
        );
        // Exact 180° Home/Away symmetry.
        assert!(
            (opp_v_h - opp_v_a).abs() < 1.0e-6,
            "Home/Away BoxOut seal must be symmetric: home={opp_v_h}, away={opp_v_a}"
        );
        // Active opposing contact lights up public_flags 0x40 for both players.
        assert_eq!(f0_h, 0x40);
        assert_eq!(f5_h, 0x40);
        assert_eq!(f0_a, 0x40);
        assert_eq!(f5_a, 0x40);

        // Tangential hip-ride friction: Drive sliding tangentially past contacting defender loses tangential speed.
        let mut eng = make_engine(702);
        eng.state.game_phase = GamePhase::LiveBall;
        let r_h = eng.state.team_states[0].active_lineup_slots[0] as usize;
        let r_d = eng.state.team_states[1].active_lineup_slots[0] as usize;
        eng.state.players[r_h].action_state = PlayerActionState::Drive;
        eng.state.players[r_d].action_state = PlayerActionState::DefSlide;
        let bounds = eng.geom.playable_bounds(0.30);
        let mut actors = [
            CcdActor {
                slot: 0,
                canonical_actor_id: 0,
                x: 0.0,
                y: 0.0,
                vx: 0.0,
                vy: 5.0, // purely tangential to normal along +x
                radius: 0.30,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.30,
                side_half_m: 0.30,
                inv_mass: 1.0 / 90.0,
                bounds,
            },
            CcdActor {
                slot: 5,
                canonical_actor_id: 15,
                x: 0.66, // within r_a + r_b + 0.16 = 0.76m sustained contact envelope
                y: 0.0,
                vx: 0.0,
                vy: 0.0,
                radius: 0.30,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.30,
                side_half_m: 0.30,
                inv_mass: 1.0 / 95.0,
                bounds,
            },
        ];
        let _ = eng.run_ccd_on_actors(&mut actors);
        assert!(
            eng.state.players[r_h].vy_m_s < 4.75,
            "tangential hip-ride friction must damp driving handler's tangential speed, got {}",
            eng.state.players[r_h].vy_m_s
        );
    }

    #[test]
    fn boxout_and_contact_physically_suppress_rebound_jump_takeoff_and_reach_before_capture() {
        // 1. Unit check on physical takeoff formula
        let vz_open = compute_rebound_jump_takeoff_vz(85, 0.0, 2.5, false, false);
        let vz_contact = compute_rebound_jump_takeoff_vz(85, 0.0, 2.5, false, true);
        let vz_wedged = compute_rebound_jump_takeoff_vz(85, 0.0, 2.5, true, false);
        let vz_both = compute_rebound_jump_takeoff_vz(85, 0.0, 2.5, true, true);
        assert!(
            (2.4..=3.8).contains(&vz_open),
            "realistic takeoff vz: {vz_open}"
        );
        assert!(vz_open > vz_contact && vz_contact > vz_wedged && vz_wedged > vz_both);

        // 2. Engine behavioral check: pre-capture ReboundJump & box-out vertical suppression
        let setup_scramble = |with_boxout_defender: bool| {
            let mut eng = make_engine(703);
            eng.state.game_phase = GamePhase::ReboundScramble;
            eng.state.possession_side = Some(CommandSide::Home);
            eng.state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
                prior_offense: CommandSide::Home,
            });
            eng.state.scramble_ticks = 4;
            // Descending ball in aerial contest range (3.15m, above standing reach -> not captured on takeoff tick)
            eng.state.ball.position_m = [10.0, 0.0, 3.15];
            eng.state.ball.velocity_m_s = [0.0, 0.0, -0.8];

            for team_idx in 0..2 {
                for pos in 0..5 {
                    let r = eng.state.team_states[team_idx].active_lineup_slots[pos] as usize;
                    eng.state.players[r].x_m = -8.0;
                    eng.state.players[r].y_m = (team_idx as f64 * 5.0 + pos as f64 - 4.5) * 1.1;
                    eng.state.players[r].vx_m_s = 0.0;
                    eng.state.players[r].vy_m_s = 0.0;
                    eng.state.players[r].z_m = 0.0;
                    eng.state.players[r].vz_m_s = 0.0;
                    eng.state.players[r].action_timer_ds = 0;
                }
            }
            // Offensive rebounder (Home slot 4) positioned 1.2m from ball
            let reb_r = eng.state.team_states[0].active_lineup_slots[4] as usize;
            eng.state.players[reb_r].x_m = 8.8;
            eng.state.players[reb_r].y_m = 0.0;
            eng.state.players[reb_r].vx_m_s = 2.0;
            eng.state.players[reb_r].action_state = PlayerActionState::Jog;

            if with_boxout_defender {
                // Opposing BoxOut defender wedged between ball (10.0, 0) and rebounder (8.8, 0) within contact envelope
                let def_r = eng.state.team_states[1].active_lineup_slots[4] as usize;
                eng.state.players[def_r].x_m = 9.45;
                eng.state.players[def_r].y_m = 0.0;
                eng.state.players[def_r].facing_rad = core::f64::consts::PI;
                eng.state.players[def_r].action_state = PlayerActionState::BoxOut;
            }

            eng.step_shot_or_rebound_kinematics(0, 1, false).unwrap();
            let takeoff_vz = eng.state.players[reb_r].vz_m_s;
            let action_after = eng.state.players[reb_r].action_state;
            // Advance 2 vertical ticks (0.2s) to measure actual physical aerial height reached.
            eng.step_player_vertical_kinematics();
            eng.step_player_vertical_kinematics();
            let z_after_2_ticks = eng.state.players[reb_r].z_m;
            (
                takeoff_vz,
                action_after,
                z_after_2_ticks,
                eng.state.game_phase,
            )
        };

        let (open_vz, open_act, open_z, open_phase) = setup_scramble(false);
        let (boxed_vz, _boxed_act, boxed_z, _boxed_phase) = setup_scramble(true);

        assert_eq!(open_phase, GamePhase::ReboundScramble);
        assert_eq!(open_act, PlayerActionState::ReboundJump);
        assert!(
            open_vz >= 2.3,
            "uncontested rebounder must jump before capture, vz={open_vz}"
        );
        assert!(
            boxed_vz < open_vz * 0.80,
            "BoxOut/contact must physically suppress ReboundJump vz: boxed={boxed_vz} vs open={open_vz}"
        );
        assert!(
            boxed_z < open_z,
            "suppressed takeoff must yield lower aerial reach: boxed_z={boxed_z} vs open_z={open_z}"
        );
    }

    #[test]
    fn defensive_hip_flip_inertia_triggers_on_sharp_lateral_reversal() {
        let mut eng = make_engine(704);
        eng.state.game_phase = GamePhase::LiveBall;
        eng.state.possession_side = Some(CommandSide::Home);
        eng.state.ball.owner_slot = Some(0);
        eng.state.ball.ball_state = BallState::Dribble;
        eng.state.ball.position_m = [4.0, -2.5, 0.9];

        let def_r = eng.state.team_states[1].active_lineup_slots[0] as usize;
        eng.state.players[def_r].x_m = 5.2;
        eng.state.players[def_r].y_m = 0.0;
        eng.state.players[def_r].vx_m_s = 0.0;
        eng.state.players[def_r].vy_m_s = 3.6; // sliding fast toward +y
        eng.state.players[def_r].facing_rad = core::f64::consts::FRAC_PI_2;
        eng.state.players[def_r].contact_recovery_ticks = 0;

        // Suddenly target -y (crossover reversal)
        eng.player_harnesses[5].motor.active = true;
        eng.player_harnesses[5].motor.target_xy = [5.2, -3.5];
        eng.player_harnesses[5].motor.speed_mode =
            crate::engine::l3_cognition::harness::SpeedMode::DefSlide;

        let plans = eng.compute_kinematic_plans(
            crate::engine::l1_physics::kinematics::KinematicPlanContext {
                off_idx: 0,
                def_idx: 1,
                in_frontcourt: true,
                owner_slot_opt: Some(0),
                receiver_pos: None,
                attack_dir: 1.0,
                rim_xy: eng.geom.rim_xy(1.0),
            },
        );
        let off_xy = [(4.0, -2.5); 5];
        let off_active = [true; 5];
        let is_screen_or_dho = [false; 5];
        let _ = eng.build_ccd_actors(crate::engine::l1_physics::kinematics::CcdBuildContext {
            off_idx: 0,
            def_idx: 1,
            in_frontcourt: true,
            handler_is_driving: true,
            owner_slot_opt: Some(0),
            receiver_pos: None,
            ball_xy: (4.0, -2.5),
            attack_dir: 1.0,
            rim_xy: eng.geom.rim_xy(1.0),
            is_man_to_man: true,
            off_xy: &off_xy,
            off_active: &off_active,
            plans: &plans.plans,
            immediate_lane_exit: &plans.immediate_lane_exit,
            must_exit_paint: &plans.must_exit_paint,
            is_screen_or_dho: &is_screen_or_dho,
        });

        // M25: 无硬编码 hip_lag 计时器，急停反跑的动量过冲完全由连续摩擦圆与质心动量自然涌现
        assert_eq!(
            eng.state.players[def_r].contact_recovery_ticks, 0,
            "continuous momentum redirection must not inject hardcoded contact_recovery_ticks"
        );
        assert!(
            eng.state.players[def_r].vy_m_s > 2.8 && eng.state.players[def_r].vy_m_s < 3.3,
            "Newtonian braking from 3.6 m/s slide must carry natural momentum without ice-skating, vy={}",
            eng.state.players[def_r].vy_m_s
        );

        // Normal backpedal drop-step (facing ball-handler while already moving toward target) must NOT false-trigger hip-flip.
        let mut eng_drop = make_engine(705);
        eng_drop.state.game_phase = GamePhase::LiveBall;
        eng_drop.state.possession_side = Some(CommandSide::Home);
        eng_drop.state.ball.owner_slot = Some(0);
        eng_drop.state.ball.ball_state = BallState::Dribble;
        eng_drop.state.ball.position_m = [2.0, 0.0, 0.9];
        let def_r2 = eng_drop.state.team_states[1].active_lineup_slots[0] as usize;
        eng_drop.state.players[def_r2].x_m = 4.0;
        eng_drop.state.players[def_r2].y_m = 0.0;
        eng_drop.state.players[def_r2].vx_m_s = 3.0; // backpedaling toward +x
        eng_drop.state.players[def_r2].vy_m_s = 0.0;
        eng_drop.state.players[def_r2].facing_rad = core::f64::consts::PI; // facing handler at -x
        eng_drop.state.players[def_r2].contact_recovery_ticks = 0;
        eng_drop.player_harnesses[5].motor.active = true;
        eng_drop.player_harnesses[5].motor.target_xy = [8.0, 0.0]; // target is in +x (vel_target_cos = +1.0)
        eng_drop.player_harnesses[5].motor.speed_mode =
            crate::engine::l3_cognition::harness::SpeedMode::DefSlide;

        let plans2 = eng_drop.compute_kinematic_plans(
            crate::engine::l1_physics::kinematics::KinematicPlanContext {
                off_idx: 0,
                def_idx: 1,
                in_frontcourt: true,
                owner_slot_opt: Some(0),
                receiver_pos: None,
                attack_dir: 1.0,
                rim_xy: eng_drop.geom.rim_xy(1.0),
            },
        );
        let off_xy2 = [(2.0, 0.0); 5];
        let _ = eng_drop.build_ccd_actors(crate::engine::l1_physics::kinematics::CcdBuildContext {
            off_idx: 0,
            def_idx: 1,
            in_frontcourt: true,
            handler_is_driving: false,
            owner_slot_opt: Some(0),
            receiver_pos: None,
            ball_xy: (2.0, 0.0),
            attack_dir: 1.0,
            rim_xy: eng_drop.geom.rim_xy(1.0),
            is_man_to_man: true,
            off_xy: &off_xy2,
            off_active: &off_active,
            plans: &plans2.plans,
            immediate_lane_exit: &plans2.immediate_lane_exit,
            must_exit_paint: &plans2.must_exit_paint,
            is_screen_or_dho: &is_screen_or_dho,
        });
        assert_eq!(
            eng_drop.state.players[def_r2].contact_recovery_ticks, 0,
            "normal backpedal drop-step must not false-trigger hip-flip"
        );
    }

    #[test]
    fn contact_solver_is_exact_180_symmetric_on_dual_boxout_and_multi_pair_cluster() {
        // 1. Dual-BoxOut: both Home and Away actively BoxOut face-to-face.
        let mut eng = make_engine(706);
        eng.state.game_phase = GamePhase::ReboundScramble;
        let r_h = eng.state.team_states[0].active_lineup_slots[0] as usize;
        let r_a = eng.state.team_states[1].active_lineup_slots[0] as usize;
        // Make physical attributes identical for exact mirror check
        eng.teams[1].players[0] = eng.teams[0].players[0].clone();
        eng.state.players[r_h].action_state = PlayerActionState::BoxOut;
        eng.state.players[r_a].action_state = PlayerActionState::BoxOut;
        eng.state.players[r_h].facing_rad = 0.0;
        eng.state.players[r_a].facing_rad = core::f64::consts::PI;
        let bounds = eng.geom.playable_bounds(0.30);
        let mut actors = [
            CcdActor {
                slot: 0,
                canonical_actor_id: 0,
                x: -0.34,
                y: 0.0,
                vx: 2.0,
                vy: 0.5,
                radius: 0.30,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.30,
                side_half_m: 0.30,
                inv_mass: 1.0 / 95.0,
                bounds,
            },
            CcdActor {
                slot: 5,
                canonical_actor_id: 15,
                x: 0.34,
                y: 0.0,
                vx: -2.0,
                vy: -0.5,
                radius: 0.30,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.30,
                side_half_m: 0.30,
                inv_mass: 1.0 / 95.0,
                bounds,
            },
        ];
        let mut actor_by_slot = [usize::MAX; 10];
        actor_by_slot[0] = 0;
        actor_by_slot[5] = 1;
        eng.apply_physical_body_contact_mechanics(&actor_by_slot, &mut actors);
        assert!(
            (actors[0].vx + actors[1].vx).abs() < 1.0e-12
                && (actors[0].vy + actors[1].vy).abs() < 1.0e-12,
            "dual BoxOut must be exact 180° symmetric: home=({}, {}), away=({}, {})",
            actors[0].vx,
            actors[0].vy,
            actors[1].vx,
            actors[1].vy
        );

        // 2. Multi-pair cluster: 1 driver contacting 2 defenders vs 180°-mirrored Home/Away swap.
        let run_cluster = |home_is_driver: bool| {
            let mut e = make_engine(707);
            e.state.game_phase = GamePhase::LiveBall;
            e.teams[1].players[0] = e.teams[0].players[0].clone();
            e.teams[1].players[1] = e.teams[0].players[0].clone();
            e.teams[0].players[1] = e.teams[0].players[0].clone();
            let b = e.geom.playable_bounds(0.30);
            let sign = if home_is_driver { 1.0 } else { -1.0 };
            let (drv_slot, d1_slot, d2_slot) = if home_is_driver {
                (0usize, 5usize, 6usize)
            } else {
                (5usize, 0usize, 1usize)
            };
            let drv_r = if home_is_driver {
                e.state.team_states[0].active_lineup_slots[0] as usize
            } else {
                e.state.team_states[1].active_lineup_slots[0] as usize
            };
            let d1_r = if home_is_driver {
                e.state.team_states[1].active_lineup_slots[0] as usize
            } else {
                e.state.team_states[0].active_lineup_slots[0] as usize
            };
            let d2_r = if home_is_driver {
                e.state.team_states[1].active_lineup_slots[1] as usize
            } else {
                e.state.team_states[0].active_lineup_slots[1] as usize
            };
            e.state.players[drv_r].action_state = PlayerActionState::Drive;
            e.state.players[d1_r].action_state = PlayerActionState::BoxOut;
            e.state.players[d2_r].action_state = PlayerActionState::DefSlide;
            e.state.players[d1_r].facing_rad = if home_is_driver {
                core::f64::consts::PI
            } else {
                0.0
            };
            let mut cl_actors = [
                CcdActor {
                    slot: drv_slot,
                    canonical_actor_id: drv_slot as u8,
                    x: 0.0,
                    y: 0.0,
                    vx: 3.0 * sign,
                    vy: 1.5 * sign,
                    radius: 0.30,
                    facing_x: 1.0,
                    facing_y: 0.0,
                    front_half_m: 0.30,
                    side_half_m: 0.30,
                    inv_mass: 1.0 / 95.0,
                    bounds: b,
                },
                CcdActor {
                    slot: d1_slot,
                    canonical_actor_id: d1_slot as u8,
                    x: 0.65 * sign,
                    y: 0.0,
                    vx: -0.5 * sign,
                    vy: 0.0,
                    radius: 0.30,
                    facing_x: 1.0,
                    facing_y: 0.0,
                    front_half_m: 0.30,
                    side_half_m: 0.30,
                    inv_mass: 1.0 / 95.0,
                    bounds: b,
                },
                CcdActor {
                    slot: d2_slot,
                    canonical_actor_id: d2_slot as u8,
                    x: 0.0,
                    y: 0.65 * sign,
                    vx: 0.0,
                    vy: -0.5 * sign,
                    radius: 0.30,
                    facing_x: 1.0,
                    facing_y: 0.0,
                    front_half_m: 0.30,
                    side_half_m: 0.30,
                    inv_mass: 1.0 / 95.0,
                    bounds: b,
                },
            ];
            let mut by_slot = [usize::MAX; 10];
            by_slot[drv_slot] = 0;
            by_slot[d1_slot] = 1;
            by_slot[d2_slot] = 2;
            e.apply_physical_body_contact_mechanics(&by_slot, &mut cl_actors);
            (
                cl_actors[0].vx * sign,
                cl_actors[0].vy * sign,
                cl_actors[1].vx * sign,
                cl_actors[1].vy * sign,
                cl_actors[2].vx * sign,
                cl_actors[2].vy * sign,
            )
        };
        let h_res = run_cluster(true);
        let a_res = run_cluster(false);
        assert!(
            (h_res.0 - a_res.0).abs() < 1.0e-12
                && (h_res.1 - a_res.1).abs() < 1.0e-12
                && (h_res.2 - a_res.2).abs() < 1.0e-12
                && (h_res.3 - a_res.3).abs() < 1.0e-12
                && (h_res.4 - a_res.4).abs() < 1.0e-12
                && (h_res.5 - a_res.5).abs() < 1.0e-12,
            "multi-pair contact cluster must be exact 180° symmetric: home={h_res:?} vs away={a_res:?}"
        );
    }

    #[test]
    fn non_contact_recovery_does_not_suppress_rebound_jump_and_fast_carom_does_not_lock_airborne() {
        // 1. Non-contact contact_recovery_ticks (e.g. from hip-flip) must NOT suppress ReboundJump takeoff.
        let run_reb = |recovery_ticks: u8, ball_vel: [f64; 3]| {
            let mut eng = make_engine(708);
            eng.state.game_phase = GamePhase::ReboundScramble;
            eng.state.possession_side = Some(CommandSide::Home);
            eng.state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
                prior_offense: CommandSide::Home,
            });
            eng.state.scramble_ticks = 4;
            eng.state.ball.position_m = [10.0, 0.0, 3.10];
            eng.state.ball.velocity_m_s = ball_vel;
            for team_idx in 0..2 {
                for pos in 0..5 {
                    let r = eng.state.team_states[team_idx].active_lineup_slots[pos] as usize;
                    eng.state.players[r].x_m = -8.0;
                    eng.state.players[r].y_m = (team_idx as f64 * 5.0 + pos as f64 - 4.5) * 1.1;
                    eng.state.players[r].vx_m_s = 0.0;
                    eng.state.players[r].vy_m_s = 0.0;
                    eng.state.players[r].z_m = 0.0;
                    eng.state.players[r].vz_m_s = 0.0;
                    eng.state.players[r].action_timer_ds = 0;
                    eng.state.players[r].contact_recovery_ticks = 0;
                }
            }
            let reb_r = eng.state.team_states[0].active_lineup_slots[4] as usize;
            eng.state.players[reb_r].x_m = 8.9;
            eng.state.players[reb_r].y_m = 0.0;
            eng.state.players[reb_r].vx_m_s = 0.0;
            eng.state.players[reb_r].action_state = PlayerActionState::Jog;
            eng.state.players[reb_r].contact_recovery_ticks = recovery_ticks;
            eng.state.slot_contact_timer_ds[4] = 0;
            eng.step_shot_or_rebound_kinematics(0, 1, false).unwrap();
            (
                eng.state.players[reb_r].action_state,
                eng.state.players[reb_r].vz_m_s,
            )
        };

        let (act0, vz0) = run_reb(0, [0.0, 0.0, -0.6]);
        let (act_rec, vz_rec) = run_reb(3, [0.0, 0.0, -0.6]);
        assert_eq!(act0, PlayerActionState::ReboundJump);
        assert_eq!(act_rec, PlayerActionState::ReboundJump);
        // No 0.78x opposing-contact vertical suppression (only tiny horizontal approach_bonus delta < 0.05 m/s).
        assert!(
            vz_rec > vz0 * 0.95,
            "non-contact contact_recovery_ticks must not apply opposing-contact suppression to ReboundJump: vz0={vz0} vs vz_rec={vz_rec}"
        );

        // 2. Fast horizontal carom flying away from player must NOT prematurely lock player airborne.
        let (act_carom, vz_carom) = run_reb(0, [9.5, 0.0, -0.4]);
        assert_ne!(
            act_carom,
            PlayerActionState::ReboundJump,
            "fast horizontal carom must not trigger premature ReboundJump (vz={vz_carom})"
        );
        assert_eq!(vz_carom, 0.0);

        // 3. Strongly rising ball must NOT prematurely lock player airborne.
        let (act_rise, vz_rise) = run_reb(0, [0.0, 0.0, 3.2]);
        assert_ne!(
            act_rise,
            PlayerActionState::ReboundJump,
            "rising ball must not trigger premature ReboundJump (vz={vz_rise})"
        );
        assert_eq!(vz_rise, 0.0);
    }

    #[test]
    fn predict_rebound_intercept_projects_ballistic_path_with_symmetry_and_clamping() {
        let geom = crate::physics::CourtGeometry::from_rules(&crate::RuleSet::nba_default().court);
        let nav = geom.inbounds_nav_bounds(0.45);
        let ground = BallGroundParams {
            restitution: 0.62,
            tangential_keep: 0.80,
            roll_decel_m_s2: 4.0,
        };

        // 1. High descending carom: projects to catchable height with exact 180-deg symmetry.
        let pos_p = [11.0, 2.0, 3.8];
        let vel_p = [-3.5, 2.2, 1.0];
        let pos_n = [-11.0, -2.0, 3.8];
        let vel_n = [3.5, -2.2, 1.0];
        let p_int = predict_rebound_intercept(pos_p, vel_p, 2.55, ground, nav);
        let n_int = predict_rebound_intercept(pos_n, vel_n, 2.55, ground, nav);
        assert!(p_int.0 < pos_p[0] && p_int.1 > pos_p[1]);
        assert!((p_int.0 + n_int.0).abs() < 1.0e-9);
        assert!((p_int.1 + n_int.1).abs() < 1.0e-9);

        // 2. Fast sideline-bound carom: intercept target is clamped inside court nav bounds.
        let fast_int = predict_rebound_intercept(
            [12.0, geom.half_width_m - 0.8, 1.4],
            [1.0, 6.0, -1.5],
            2.55,
            ground,
            nav,
        );
        assert_eq!(nav.clamp(fast_int.0, fast_int.1), fast_int);
        assert!(fast_int.1 <= nav.max_y + 1.0e-9);
    }

    #[test]
    fn m24_halftime_post_contact_pushes_toward_swapped_q3_basket() {
        let mut eng = make_engine(2401);
        eng.state.quarter = 3; // Halftime swapped: Home attacks -x, Away attacks +x
        eng.state.game_phase = GamePhase::LiveBall;
        eng.state.possession_side = Some(CommandSide::Home);
        let hr = usize::from(eng.state.team_states[0].active_lineup_slots[4]);
        let ar = usize::from(eng.state.team_states[1].active_lineup_slots[4]);
        let bounds = eng.geom.playable_bounds(0.30);
        eng.state.players[hr].x_m = -8.0;
        eng.state.players[hr].y_m = 0.0;
        eng.state.players[hr].vx_m_s = -1.5;
        eng.state.players[hr].vy_m_s = 0.0;
        eng.state.players[hr].action_state = PlayerActionState::PostBackdown;
        eng.state.players[ar].x_m = -8.55;
        eng.state.players[ar].y_m = 0.0;
        eng.state.players[ar].vx_m_s = 0.0;
        eng.state.players[ar].vy_m_s = 0.0;
        eng.state.players[ar].action_state = PlayerActionState::DefSlide;
        eng.state.ball.owner_slot = Some(4);
        let mut actors = vec![
            CcdActor {
                slot: 4,
                canonical_actor_id: hr as u8,
                x: -8.0,
                y: 0.0,
                vx: -1.5,
                vy: 0.0,
                radius: 0.32,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.30,
                side_half_m: 0.36,
                inv_mass: 1.0 / 110.0,
                bounds,
            },
            CcdActor {
                slot: 9,
                canonical_actor_id: ar as u8,
                x: -8.55,
                y: 0.0,
                vx: 0.0,
                vy: 0.0,
                radius: 0.32,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.30,
                side_half_m: 0.36,
                inv_mass: 1.0 / 105.0,
                bounds,
            },
        ];
        let mut actor_by_slot = [usize::MAX; 10];
        actor_by_slot[4] = 0;
        actor_by_slot[9] = 1;
        eng.apply_physical_body_contact_mechanics(&actor_by_slot, &mut actors);
        assert!(
            actors[1].vx < -0.1,
            "Q3 Home post backdown must push defender toward -x rim, got vx={}",
            actors[1].vx
        );
    }

    #[test]
    fn m24_offball_chuck_slows_cutter_symmetrically_in_liveball_only() {
        let run_case = |phase: GamePhase, flip: f64| -> (f64, f64) {
            let mut eng = make_engine(2402);
            eng.state.game_phase = phase;
            eng.state.possession_side = Some(CommandSide::Home);
            eng.teams[1].players[2] = eng.teams[0].players[2].clone();
            eng.state.ball.owner_slot = Some(0);
            let ro = usize::from(eng.state.team_states[0].active_lineup_slots[2]);
            let rd = usize::from(eng.state.team_states[1].active_lineup_slots[2]);
            eng.state.players[ro].facing_rad = if flip > 0.0 {
                0.0
            } else {
                std::f64::consts::PI
            };
            eng.state.players[ro].action_state = PlayerActionState::Sprint;
            eng.state.players[rd].facing_rad = if flip > 0.0 {
                std::f64::consts::PI
            } else {
                0.0
            };
            eng.state.players[rd].action_state = PlayerActionState::DefSlide;
            let bounds = eng.geom.playable_bounds(0.30);
            let mut actors = vec![
                CcdActor {
                    slot: 2,
                    canonical_actor_id: ro as u8,
                    x: 4.0 * flip,
                    y: 1.0 * flip,
                    vx: 4.0 * flip,
                    vy: 0.0,
                    radius: 0.30,
                    facing_x: flip,
                    facing_y: 0.0,
                    front_half_m: 0.27,
                    side_half_m: 0.33,
                    inv_mass: 1.0 / 95.0,
                    bounds,
                },
                CcdActor {
                    slot: 7,
                    canonical_actor_id: rd as u8,
                    x: 4.55 * flip,
                    y: 1.0 * flip,
                    vx: 0.0,
                    vy: 0.0,
                    radius: 0.30,
                    facing_x: -flip,
                    facing_y: 0.0,
                    front_half_m: 0.27,
                    side_half_m: 0.33,
                    inv_mass: 1.0 / 95.0,
                    bounds,
                },
            ];
            let mut actor_by_slot = [usize::MAX; 10];
            actor_by_slot[2] = 0;
            actor_by_slot[7] = 1;
            eng.apply_physical_body_contact_mechanics(&actor_by_slot, &mut actors);
            (actors[0].vx, actors[1].vx)
        };
        let (vo_live_p, vd_live_p) = run_case(GamePhase::LiveBall, 1.0);
        let (vo_live_n, vd_live_n) = run_case(GamePhase::LiveBall, -1.0);
        let (vo_dead, _) = run_case(GamePhase::InboundSetup, 1.0);
        assert!(
            vo_live_p < vo_dead - 0.3,
            "LiveBall off-ball chuck must slow cutter more than InboundSetup: live={vo_live_p}, dead={vo_dead}"
        );
        assert!(
            (vo_live_p + vo_live_n).abs() < 1.0e-9 && (vd_live_p + vd_live_n).abs() < 1.0e-9,
            "off-ball chuck must be 180-deg symmetric: +({vo_live_p},{vd_live_p}) vs -({vo_live_n},{vd_live_n})"
        );
    }

    #[test]
    fn m25_continuous_visual_velocity_filter_lags_reversal_and_respects_fov_eccentricity() {
        use crate::engine::l3_cognition::perception::visual_velocity_tracking_alpha;

        let half_fov = 1.85;
        let alpha_fovea = visual_velocity_tracking_alpha(0.0, half_fov, 1.5, 0.85);
        let alpha_periph = visual_velocity_tracking_alpha(1.4, half_fov, 1.5, 0.85);
        let alpha_far = visual_velocity_tracking_alpha(0.0, half_fov, 12.0, 0.85);
        let alpha_low_iq = visual_velocity_tracking_alpha(0.0, half_fov, 1.5, 0.35);

        assert!(
            alpha_fovea > alpha_periph + 0.10,
            "foveal tracking gain ({alpha_fovea}) must exceed peripheral/hip-turned gain ({alpha_periph})"
        );
        assert!(
            alpha_fovea > alpha_far,
            "closer target must track faster than far target"
        );
        assert!(
            alpha_fovea > alpha_low_iq,
            "higher awareness must track faster"
        );

        // Constant velocity: zero steady-state error
        let mut v_hat = [0.0_f64, 0.0_f64];
        for _ in 0..40 {
            v_hat[0] += alpha_fovea * (5.0 - v_hat[0]);
        }
        assert!(
            (v_hat[0] - 5.0).abs() < 1e-4,
            "constant velocity must converge to zero steady-state error"
        );

        // Instant 180° crossover (+5 m/s -> -5 m/s): natural continuous phase lag without ring buffer
        let mut v_fovea = 5.0_f64;
        let mut v_periph = 5.0_f64;
        v_fovea += alpha_fovea * (-5.0 - v_fovea);
        v_periph += alpha_periph * (-5.0 - v_periph);
        assert!(
            v_fovea > -2.5 && v_fovea < 1.5,
            "foveal 1-tick response to 180° crossover must show continuous phase lag, got {v_fovea}"
        );
        assert!(
            v_periph > v_fovea + 1.0,
            "hip-turned/peripheral observer must lag further behind reversal: periph={v_periph}, fovea={v_fovea}"
        );
    }

    #[test]
    fn m28_low_speed_crisp_braking_vs_sprint_com_inertia_and_symmetry() {
        let profile =
            LocomotionProfile::from_tunables(&crate::tunables::PhysicsTunables::default());
        let bounds = crate::engine::l1_physics::physics::PlayableBounds {
            min_x: -14.0,
            max_x: 14.0,
            min_y: -7.5,
            max_y: 7.5,
        };

        // 1) Controlled speed (2.0 m/s): eccentric hardwood braking is crisp (no ice-skating penalty)
        let mut p_low_fwd = PlayerRuntimeState {
            x_m: 0.0,
            y_m: 0.0,
            vx_m_s: 2.0,
            vy_m_s: 0.0,
            facing_rad: 0.0,
            ..Default::default()
        };
        let mut p_low_rev = p_low_fwd;
        let mut p_low_rev_180 = p_low_fwd;
        p_low_rev_180.vx_m_s = -2.0;
        p_low_rev_180.facing_rad = core::f64::consts::PI;

        let nav_lf = NavigationVelocity::for_player(&p_low_fwd, bounds, 9.0, &profile);
        let nav_lr = NavigationVelocity::for_player(&p_low_rev, bounds, 9.0, &profile);
        let nav_lr180 = NavigationVelocity::for_player(&p_low_rev_180, bounds, 9.0, &profile);

        SimulationEngine::steer_player_velocity(
            &mut p_low_fwd,
            5.0,
            0.0,
            7.0,
            9.0,
            &profile,
            nav_lf,
        );
        SimulationEngine::steer_player_velocity(
            &mut p_low_rev,
            -5.0,
            0.0,
            7.0,
            9.0,
            &profile,
            nav_lr,
        );
        SimulationEngine::steer_player_velocity(
            &mut p_low_rev_180,
            5.0,
            0.0,
            7.0,
            9.0,
            &profile,
            nav_lr180,
        );

        let dv_low_fwd = (p_low_fwd.vx_m_s - 2.0).abs();
        let dv_low_rev = (p_low_rev.vx_m_s - 2.0).abs();
        assert!(
            dv_low_rev >= dv_low_fwd * profile.backward_acc * 0.99,
            "controlled-speed 2.0 m/s reversal must use full friction circle without low-speed ice penalty: dv_low_rev={dv_low_rev}, dv_low_fwd={dv_low_fwd}"
        );
        assert!(
            (p_low_rev.vx_m_s + p_low_rev_180.vx_m_s).abs() < 1e-9,
            "low-speed 180° mirrored braking must be exact symmetric: {} vs {}",
            p_low_rev.vx_m_s,
            p_low_rev_180.vx_m_s
        );

        // 2) High-speed sprint (6.4 m/s): upright sprint COM redirection incurs real inertia overshoot
        let mut p_spr_fwd = PlayerRuntimeState {
            x_m: 0.0,
            y_m: 0.0,
            vx_m_s: 6.4,
            vy_m_s: 0.0,
            facing_rad: 0.0,
            ..Default::default()
        };
        let mut p_spr_rev = p_spr_fwd;
        let mut p_spr_rev_180 = p_spr_fwd;
        p_spr_rev_180.vx_m_s = -6.4;
        p_spr_rev_180.facing_rad = core::f64::consts::PI;

        let nav_sf = NavigationVelocity::for_player(&p_spr_fwd, bounds, 9.0, &profile);
        let nav_sr = NavigationVelocity::for_player(&p_spr_rev, bounds, 9.0, &profile);
        let nav_sr180 = NavigationVelocity::for_player(&p_spr_rev_180, bounds, 9.0, &profile);

        SimulationEngine::steer_player_velocity(
            &mut p_spr_fwd,
            8.0,
            0.0,
            8.0,
            9.0,
            &profile,
            nav_sf,
        );
        SimulationEngine::steer_player_velocity(
            &mut p_spr_rev,
            -8.0,
            0.0,
            8.0,
            9.0,
            &profile,
            nav_sr,
        );
        SimulationEngine::steer_player_velocity(
            &mut p_spr_rev_180,
            8.0,
            0.0,
            8.0,
            9.0,
            &profile,
            nav_sr180,
        );

        let dv_spr_rev = (p_spr_rev.vx_m_s - 6.4).abs();
        assert!(
            dv_spr_rev < dv_low_rev * 0.75,
            "sprint reversal at 6.4 m/s must incur strong sprint COM redirection cost vs controlled 2.0 m/s stop: dv_spr_rev={dv_spr_rev}, dv_low_rev={dv_low_rev}"
        );
        assert!(
            p_spr_rev.vx_m_s > 5.5,
            "full sprint reversal must carry strong physical momentum overshoot after 0.1s: vx={}",
            p_spr_rev.vx_m_s
        );
        assert!(
            (p_spr_rev.vx_m_s + p_spr_rev_180.vx_m_s).abs() < 1e-9,
            "sprint 180° mirrored COM redirection must be exact symmetric: {} vs {}",
            p_spr_rev.vx_m_s,
            p_spr_rev_180.vx_m_s
        );

        // 3) Interior court coordinates (x=10.0m, y=5.0m) have full clearance (>= 0.90m);
        //    baseline/sideline edges ramp smoothly toward full boundary-save braking, and UNRESTRICTED has infinite clearance.
        let mut p_wing = PlayerRuntimeState {
            x_m: 10.0,
            y_m: 5.0,
            vx_m_s: 6.4,
            vy_m_s: 0.0,
            facing_rad: 0.0,
            ..Default::default()
        };
        let nav_wing = NavigationVelocity::for_player(&p_wing, bounds, 9.0, &profile);
        assert!(
            nav_wing.boundary_clearance_m(p_wing.x_m, p_wing.y_m) >= 0.90,
            "interior wing (10.0, 5.0) must have full interior clearance"
        );
        SimulationEngine::steer_player_velocity(
            &mut p_wing,
            -8.0,
            0.0,
            8.0,
            9.0,
            &profile,
            nav_wing,
        );
        assert!(
            (p_wing.vx_m_s - p_spr_rev.vx_m_s).abs() < 1e-9,
            "interior wing sprint reversal must match center-court sprint inertia: {} vs {}",
            p_wing.vx_m_s,
            p_spr_rev.vx_m_s
        );

        let mut p_edge = PlayerRuntimeState {
            x_m: 13.5,
            y_m: 0.0,
            vx_m_s: 6.4,
            vy_m_s: 0.0,
            facing_rad: 0.0,
            ..Default::default()
        };
        let nav_edge = NavigationVelocity::for_player(&p_edge, bounds, 9.0, &profile);
        assert!(
            (nav_edge.boundary_clearance_m(p_edge.x_m, p_edge.y_m) - 0.5).abs() < 1e-9,
            "baseline edge (13.5, 0.0) must report 0.5m clearance to 14.0m"
        );
        assert!(
            (nav_edge.boundary_clearance_m(0.0, 7.1) - 0.4).abs() < 1e-9,
            "sideline edge (0.0, 7.1) must report 0.4m clearance to 7.5m"
        );
        assert!(
            NavigationVelocity::UNRESTRICTED
                .boundary_clearance_m(13.9, 7.4)
                .is_infinite(),
            "UNRESTRICTED navigation must report infinite boundary clearance"
        );
        SimulationEngine::steer_player_velocity(
            &mut p_edge,
            -8.0,
            0.0,
            8.0,
            9.0,
            &profile,
            nav_edge,
        );
        assert!(
            p_edge.vx_m_s < p_spr_rev.vx_m_s,
            "near-boundary sprint braking must relieve redirect penalty for sideline/baseline safety: {} vs {}",
            p_edge.vx_m_s,
            p_spr_rev.vx_m_s
        );
    }

    #[test]
    fn m25_on_ball_crossover_creates_separation_against_equal_defender() {
        let mut eng = make_engine(725);
        eng.state.game_phase = GamePhase::LiveBall;
        eng.state.possession_side = Some(CommandSide::Home);
        eng.state.ball.owner_slot = Some(0);
        eng.state.ball.ball_state = BallState::Dribble;

        let off_r = eng.state.team_states[0].active_lineup_slots[0] as usize;
        let def_r = eng.state.team_states[1].active_lineup_slots[0] as usize;
        // Equalize key physical attributes by cloning off player's attributes into def player
        let off_snap = eng.teams[0].players[off_r % 15].clone();
        eng.teams[1].players[def_r % 15].attributes = off_snap.attributes;

        // Place handler at (5.0, 0.0) driving right (+y) then crossing over left (-y)
        // Defender starts directly in front at (6.2, 0.0) sliding +y at 2.8 m/s (committed to initial jab)
        eng.state.players[off_r].x_m = 5.0;
        eng.state.players[off_r].y_m = 0.0;
        eng.state.players[off_r].vx_m_s = 1.5;
        eng.state.players[off_r].vy_m_s = -1.2; // already planted and exploding left (-y)
        eng.state.players[off_r].facing_rad = libm::atan2(-1.2, 1.5);
        eng.state.players[off_r].action_state = PlayerActionState::Drive;
        eng.state.players[off_r].action_timer_ds = 6;
        eng.state.players[off_r].burst_energy = 100.0;

        eng.state.players[def_r].x_m = 6.2;
        eng.state.players[def_r].y_m = 0.1;
        eng.state.players[def_r].vx_m_s = 0.2;
        eng.state.players[def_r].vy_m_s = 2.8; // defender sliding right (+y)
        eng.state.players[def_r].facing_rad = core::f64::consts::PI;
        eng.state.players[def_r].action_state = PlayerActionState::DefSlide;
        eng.state.players[def_r].burst_energy = 100.0;

        eng.state.ball.position_m = [5.0, 0.0, 0.9];
        // Pre-seed defender belief with handler's previous +y velocity (just before crossover)
        eng.player_harnesses[5].belief.last_update_tick = 10;
        eng.player_harnesses[5].belief.actors[0].active = true;
        eng.player_harnesses[5].belief.actors[0].vel_xy = [1.5, 2.8];

        let mut max_lat_sep = 0.0_f64;
        for step in 0..5 {
            eng.state.sim_tick = 11 + step;
            eng.player_harnesses[0].motor.active = true;
            eng.player_harnesses[0].motor.target_xy = [10.0, -3.0];
            eng.player_harnesses[0].motor.speed_mode =
                crate::engine::l3_cognition::harness::SpeedMode::Sprint;
            eng.player_harnesses[0].motor.action_override = Some(PlayerActionState::Drive);

            eng.update_all_player_beliefs();
            // Defender tracks filtered velocity lead toward handler's predicted position
            let h_b = eng.player_harnesses[5].belief.actors[0];
            eng.player_harnesses[5].motor.active = true;
            eng.player_harnesses[5].motor.target_xy = [
                h_b.pos_xy[0] + h_b.vel_xy[0] * 0.18 + 0.9,
                h_b.pos_xy[1] + h_b.vel_xy[1] * 0.18,
            ];
            eng.player_harnesses[5].motor.speed_mode =
                crate::engine::l3_cognition::harness::SpeedMode::DefSlide;
            eng.player_harnesses[5].motor.action_override = Some(PlayerActionState::DefSlide);

            let plans = eng.compute_kinematic_plans(
                crate::engine::l1_physics::kinematics::KinematicPlanContext {
                    off_idx: 0,
                    def_idx: 1,
                    in_frontcourt: true,
                    owner_slot_opt: Some(0),
                    receiver_pos: None,
                    attack_dir: 1.0,
                    rim_xy: eng.geom.rim_xy(1.0),
                },
            );
            let off_xy = [(eng.state.players[off_r].x_m, eng.state.players[off_r].y_m); 5];
            let off_active = [true; 5];
            let is_screen_or_dho = [false; 5];
            let _ = eng.build_ccd_actors(crate::engine::l1_physics::kinematics::CcdBuildContext {
                off_idx: 0,
                def_idx: 1,
                in_frontcourt: true,
                handler_is_driving: true,
                owner_slot_opt: Some(0),
                receiver_pos: None,
                ball_xy: (eng.state.players[off_r].x_m, eng.state.players[off_r].y_m),
                attack_dir: 1.0,
                rim_xy: eng.geom.rim_xy(1.0),
                is_man_to_man: true,
                off_xy: &off_xy,
                off_active: &off_active,
                plans: &plans.plans,
                immediate_lane_exit: &plans.immediate_lane_exit,
                must_exit_paint: &plans.must_exit_paint,
                is_screen_or_dho: &is_screen_or_dho,
            });
            // Integrate positions 0.1s
            eng.state.players[off_r].x_m += eng.state.players[off_r].vx_m_s * 0.1;
            eng.state.players[off_r].y_m += eng.state.players[off_r].vy_m_s * 0.1;
            eng.state.players[def_r].x_m += eng.state.players[def_r].vx_m_s * 0.1;
            eng.state.players[def_r].y_m += eng.state.players[def_r].vy_m_s * 0.1;
            eng.state.ball.position_m = [
                eng.state.players[off_r].x_m,
                eng.state.players[off_r].y_m,
                0.9,
            ];
            let lat_sep = (eng.state.players[def_r].y_m - eng.state.players[off_r].y_m).abs();
            max_lat_sep = max_lat_sep.max(lat_sep);
        }
        assert!(
            max_lat_sep >= 0.75,
            "equal-attribute crossover must generate >= 0.75m lateral separation within 0.5s, got {max_lat_sep:.3}m"
        );
    }
}
