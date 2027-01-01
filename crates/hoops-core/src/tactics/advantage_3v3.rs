//! Phase 4 pure 3v3 advantage-transfer and off-ball sightline relocation module.
//!
//! Strictly adheres to the public information boundary:
//! - Reads ONLY publicly observable court geometry (positions, velocities, facing,
//!   action states, court landmarks) and public player skill attributes.
//! - NEVER reads opponent private `defense_plans`, `matchups`, `defense_intents`,
//!   `xout_timer_ds`, or future RNG.
//! - Zero heap allocation, deterministic `libm` floating-point math.

use crate::config_ir::{AttrIdx, CompiledPlayerSnapshot};
use crate::enums::PlayerActionState;
use crate::physics::CourtGeometry;
use crate::state::PlayerRuntimeState;

/// Minimum passing-lane perpendicular clearance (meters) required to qualify as a safe
/// advantage-transfer kickout or 0.5s extra pass (aligned with `epv_pass` interception radius).
pub const ADVANTAGE_MIN_LANE_CLEARANCE_M: f64 = 1.15;

/// Minimum passer sightline quality (`q_sight`) required to qualify for advantage-transfer
/// reads and 0.5s extra-pass windows (blocks blind behind-the-back passes).
pub const ADVANTAGE_MIN_SIGHT_QUALITY: f64 = 0.70;

/// Publicly observable snapshot of one on-court player for 3v3 advantage reads.
#[derive(Debug, Clone, Copy)]
pub struct Public3v3Player {
    pub roster_idx: u8,
    pub slot: u8,
    pub x_m: f64,
    pub y_m: f64,
    pub vx_m_s: f64,
    pub vy_m_s: f64,
    pub facing_rad: f64,
    pub action_state: PlayerActionState,
    pub three_point_attr: u8,
    pub catch_and_shoot_attr: u8,
    pub pass_vision_attr: u8,
}

impl Public3v3Player {
    #[inline]
    pub fn from_state(
        roster_idx: u8,
        slot: u8,
        p: &PlayerRuntimeState,
        snap: &CompiledPlayerSnapshot,
    ) -> Self {
        Self {
            roster_idx,
            slot,
            x_m: p.x_m,
            y_m: p.y_m,
            vx_m_s: p.vx_m_s,
            vy_m_s: p.vy_m_s,
            facing_rad: p.facing_rad,
            action_state: p.action_state,
            three_point_attr: snap.attributes[AttrIdx::ThreePoint],
            catch_and_shoot_attr: snap.attributes[AttrIdx::CatchAndShoot],
            pass_vision_attr: snap.attributes[AttrIdx::PassVision],
        }
    }
}

/// Per-teammate public 3v3 advantage-transfer read.
#[derive(Debug, Clone, Copy, Default)]
pub struct TeammateAdvantageRead {
    pub roster_idx: u8,
    pub slot: u8,
    pub nearest_def_dist_m: f64,
    pub help_vacated_openness_m: f64,
    pub lane_clearance_m: f64,
    pub lane_quality: f64,
    pub sight_quality: f64,
    pub kickout_pass_bonus: f64,
    pub extra_pass_bonus: f64,
    pub is_extra_pass_target: bool,
}

/// Full 3v3 public advantage-transfer read for the current ball handler.
#[derive(Debug, Clone, Copy, Default)]
pub struct Advantage3v3Read {
    /// Count of non-primary defenders visibly pulled off their assignment to help/tag.
    pub help_pull_count: u8,
    /// Net openness (cm) of the best help-vacated or rotation-lagged teammate with a safe lane.
    pub advantage_pass_target_open_cm: u16,
    /// True when freshly catching under closeout while an adjacent non-return teammate is clearly more open
    /// with a safe lane (`c_lane >= 1.15m`) and forward sightline (`q_sight >= 0.70`).
    pub extra_pass_window: bool,
    /// True when the extra-pass target also has a clean lane (`q_lane >= 0.45`) and clear sight (`q_sight >= 0.75`).
    pub extra_pass_clean_window: bool,
    /// True when the primary defender is visibly closing out or contesting tightly on the catch.
    pub facing_closeout: bool,
    /// Court slot of the highest-value advantage-transfer pass target, if any.
    pub best_target_slot: Option<u8>,
    pub teammates: [TeammateAdvantageRead; 5],
    pub teammate_count: u8,
}

impl Advantage3v3Read {
    #[inline]
    pub fn for_slot(&self, slot: u8) -> Option<&TeammateAdvantageRead> {
        let n = usize::from(self.teammate_count).min(self.teammates.len());
        self.teammates[..n].iter().find(|t| t.slot == slot)
    }
}

#[inline]
fn wrap_angle_rad(mut angle: f64) -> f64 {
    let pi = core::f64::consts::PI;
    let two_pi = 2.0 * pi;
    while angle > pi {
        angle -= two_pi;
    }
    while angle < -pi {
        angle += two_pi;
    }
    angle
}

/// Minimum perpendicular clearance from defenders along passing segment `a -> b`.
///
/// Uses absolute endpoint exclusion (`< 0.75m` from passer or receiver) rather than fractional
/// segment ratios so long skip passes have no near-end blind zones, while still counting
/// tight defenders standing directly inside the forward passing cone (`along >= 0.25m`, `perp <= 0.55m`)
/// or fronting in front of the receiver (`along < seg_len - 0.35m`).
#[inline]
fn passing_lane_clearance_m(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    defenders: &[Option<Public3v3Player>; 5],
) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let seg_len = libm::hypot(dx, dy);
    if seg_len <= 1.0e-3 {
        return 0.0;
    }
    let ux = dx / seg_len;
    let uy = dy / seg_len;
    let mut min_clear = 4.0_f64;
    for def_opt in defenders {
        let Some(d) = def_opt else {
            continue;
        };
        let rx = d.x_m - ax;
        let ry = d.y_m - ay;
        let along = rx * ux + ry * uy;
        if along <= 0.0 || along >= seg_len {
            continue;
        }
        let perp = libm::hypot(rx - along * ux, ry - along * uy);
        let d_passer = libm::hypot(rx, ry);
        if d_passer < 0.75 {
            // Exclude tight primary defender only when NOT directly blocking the forward pass ray.
            let in_forward_cone = along >= 0.25 && perp <= 0.55;
            if !in_forward_cone {
                continue;
            }
        }
        let d_recv = libm::hypot(d.x_m - bx, d.y_m - by);
        if d_recv < 0.75 && along >= seg_len - 0.35 {
            // Defender is beside/behind the receiver rather than fronting the passing lane.
            continue;
        }
        if perp < min_clear {
            min_clear = perp;
        }
    }
    min_clear
}

/// Evaluates 3v3 public help-pull, drive-and-kick openness, and 0.5-second extra-pass windows.
///
/// Strictly uses only public court geometry and public player attributes.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_advantage_3v3_read(
    handler: &Public3v3Player,
    teammates: &[Option<Public3v3Player>; 5],
    defenders: &[Option<Public3v3Player>; 5],
    geom: &CourtGeometry,
    attack_dir: f64,
    in_backcourt_phase: bool,
    pass_age: u32,
    handler_feet_ticks: u16,
    last_passer_opt: Option<u8>,
    defender_closeout_overshoot: bool,
) -> Advantage3v3Read {
    if in_backcourt_phase {
        return Advantage3v3Read::default();
    }

    let rim = geom.rim_xy(attack_dir);
    let handler_dist_rim = libm::hypot(handler.x_m - rim.0, handler.y_m - rim.1);
    let is_driving_or_paint =
        handler.action_state == PlayerActionState::Drive || handler_dist_rim <= 4.8;

    // 1. Identify publicly nearest defender to handler and check closeout dynamics.
    let mut primary_def_idx: Option<usize> = None;
    let mut s0 = f64::INFINITY;
    for (idx, def_opt) in defenders.iter().enumerate() {
        let Some(d) = def_opt else {
            continue;
        };
        let dist = libm::hypot(d.x_m - handler.x_m, d.y_m - handler.y_m);
        if dist < s0 {
            s0 = dist;
            primary_def_idx = Some(idx);
        }
    }
    let v_close = if let Some(pidx) = primary_def_idx {
        if let Some(d) = defenders[pidx] {
            let to_hx = handler.x_m - d.x_m;
            let to_hy = handler.y_m - d.y_m;
            let norm = libm::hypot(to_hx, to_hy).max(1.0e-4);
            (d.vx_m_s * to_hx + d.vy_m_s * to_hy) / norm
        } else {
            0.0
        }
    } else {
        0.0
    };

    let facing_closeout = defender_closeout_overshoot || (v_close >= 1.4 && s0 <= 3.4);

    // 2. Count non-primary defenders visibly pulled off off-ball assignments into help/tag.
    let mut help_pull_count: u8 = 0;
    for (idx, def_opt) in defenders.iter().enumerate() {
        if Some(idx) == primary_def_idx {
            continue;
        }
        let Some(d) = def_opt else {
            continue;
        };
        let d_ball = libm::hypot(d.x_m - handler.x_m, d.y_m - handler.y_m);
        let d_rim = libm::hypot(d.x_m - rim.0, d.y_m - rim.1);
        let mut d_off = f64::INFINITY;
        for tm_opt in teammates {
            let Some(tm) = tm_opt else {
                continue;
            };
            if tm.roster_idx == handler.roster_idx {
                continue;
            }
            let dist = libm::hypot(d.x_m - tm.x_m, d.y_m - tm.y_m);
            if dist < d_off {
                d_off = dist;
            }
        }
        if !d_off.is_finite() {
            continue;
        }
        let to_bx = handler.x_m - d.x_m;
        let to_by = handler.y_m - d.y_m;
        let v_to_ball = (d.vx_m_s * to_bx + d.vy_m_s * to_by) / d_ball.max(1.0e-4);
        let to_rx = rim.0 - d.x_m;
        let to_ry = rim.1 - d.y_m;
        let v_to_rim = (d.vx_m_s * to_rx + d.vy_m_s * to_ry) / d_rim.max(1.0e-4);
        let v_help = v_to_ball.max(v_to_rim);

        let low_man_paint_tag = d_rim <= 3.65 && d_off >= 1.95;
        let ball_side_help = d_ball <= 2.85 && d_off >= 1.80;
        let active_help_collapse = d_rim <= 4.60 && d_off >= 2.35 && v_help >= 1.10;
        if low_man_paint_tag || ball_side_help || active_help_collapse {
            help_pull_count = help_pull_count.saturating_add(1);
        }
    }

    // 3. Evaluate each off-ball teammate's help-vacated openness, kickout bonus, and 0.5s extra pass.
    let in_quick_catch = pass_age <= 5 || handler_feet_ticks <= 5;
    let pv_norm = ((f64::from(handler.pass_vision_attr) - 50.0) / 49.0).clamp(0.0, 1.0);
    let sight_cone_rad = 1.15 + 0.55 * pv_norm;

    let mut out = Advantage3v3Read {
        help_pull_count,
        advantage_pass_target_open_cm: 0,
        extra_pass_window: false,
        extra_pass_clean_window: false,
        facing_closeout,
        best_target_slot: None,
        teammates: [TeammateAdvantageRead::default(); 5],
        teammate_count: 0,
    };

    let mut best_open_m = 0.0_f64;
    let mut best_bonus = 0.0_f64;

    for tm_opt in teammates {
        let Some(tm) = tm_opt else {
            continue;
        };
        if tm.roster_idx == handler.roster_idx {
            continue;
        }
        if (tm.x_m * attack_dir) <= 0.2 {
            continue;
        }
        let mut d_t = f64::INFINITY;
        for def_opt in defenders {
            let Some(d) = def_opt else {
                continue;
            };
            let dist = libm::hypot(tm.x_m - d.x_m, tm.y_m - d.y_m);
            if dist < d_t {
                d_t = dist;
            }
        }
        if !d_t.is_finite() {
            d_t = 6.0;
        }

        let c_lane = passing_lane_clearance_m(handler.x_m, handler.y_m, tm.x_m, tm.y_m, defenders);
        let q_lane = ((c_lane - ADVANTAGE_MIN_LANE_CLEARANCE_M) / 1.35).clamp(0.0, 1.0);

        let dir_to_tm = libm::atan2(tm.y_m - handler.y_m, tm.x_m - handler.x_m);
        let abs_ang = libm::fabs(wrap_angle_rad(dir_to_tm - handler.facing_rad));
        let q_sight = if abs_ang <= sight_cone_rad {
            1.0
        } else {
            (1.0 - (abs_ang - sight_cone_rad) / 1.65).clamp(0.25, 1.0)
        };

        let f_shoot = ((0.55 * f64::from(tm.three_point_attr)
            + 0.45 * f64::from(tm.catch_and_shoot_attr)
            - 55.0)
            / 40.0)
            .clamp(0.0, 1.0);

        let is_recent_passer = last_passer_opt == Some(tm.roster_idx) && pass_age <= 14;
        let help_vacated_openness_m =
            if (help_pull_count > 0 || (facing_closeout && d_t > s0 + 0.65)) && d_t >= 1.85 {
                (d_t - 1.20).max(0.0)
            } else {
                0.0
            };

        let safe_lane_and_sight =
            c_lane >= ADVANTAGE_MIN_LANE_CLEARANCE_M && q_sight >= ADVANTAGE_MIN_SIGHT_QUALITY;

        if !is_recent_passer && safe_lane_and_sight && help_vacated_openness_m > best_open_m {
            best_open_m = help_vacated_openness_m;
        }

        let kickout_pass_bonus = if help_pull_count > 0
            && (is_driving_or_paint || help_pull_count >= 2)
            && d_t >= 2.15
            && safe_lane_and_sight
            && !is_recent_passer
        {
            let f_open = ((d_t - 1.85) / 2.20).clamp(0.0, 1.0);
            let k_pull = if help_pull_count >= 2 { 1.08 } else { 1.0 };
            ((0.20 + 0.30 * f_open)
                * (0.65 + 0.35 * f_shoot)
                * (0.45 + 0.55 * q_lane)
                * q_sight
                * k_pull)
                .clamp(0.0, 0.50)
        } else {
            0.0
        };

        let pass_dist = libm::hypot(tm.x_m - handler.x_m, tm.y_m - handler.y_m);
        let delta_open = d_t - s0;
        let (extra_pass_bonus, is_extra_pass_target) = if in_quick_catch
            && facing_closeout
            && !is_recent_passer
            && d_t >= 2.25
            && delta_open >= 0.75
            && safe_lane_and_sight
            && pass_dist <= 11.5
        {
            let f_do = ((delta_open - 0.75) / 1.85).clamp(0.0, 1.0);
            let bonus =
                ((0.20 + 0.22 * f_do) * (0.65 + 0.35 * f_shoot) * (0.45 + 0.55 * q_lane) * q_sight)
                    .clamp(0.0, 0.42);
            out.extra_pass_window = true;
            if q_lane >= 0.45 && q_sight >= 0.75 {
                out.extra_pass_clean_window = true;
            }
            (bonus, true)
        } else {
            (0.0, false)
        };

        let peak = kickout_pass_bonus.max(extra_pass_bonus);
        if peak > best_bonus {
            best_bonus = peak;
            out.best_target_slot = Some(tm.slot);
        }

        let idx = usize::from(out.teammate_count);
        if idx < out.teammates.len() {
            out.teammates[idx] = TeammateAdvantageRead {
                roster_idx: tm.roster_idx,
                slot: tm.slot,
                nearest_def_dist_m: d_t,
                help_vacated_openness_m,
                lane_clearance_m: c_lane,
                lane_quality: q_lane,
                sight_quality: q_sight,
                kickout_pass_bonus,
                extra_pass_bonus,
                is_extra_pass_target,
            };
            out.teammate_count += 1;
        }
    }

    out.advantage_pass_target_open_cm =
        libm::round((best_open_m * 100.0).clamp(0.0, f64::from(u16::MAX))) as u16;
    out
}

#[inline]
fn point_to_segment_dist(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1.0e-6 {
        return libm::hypot(px - ax, py - ay);
    }
    let u = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    libm::hypot(px - (ax + u * dx), py - (ay + u * dy))
}

#[inline]
fn sightline_min_clearance_xy(
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    defenders_xy: &[Option<(f64, f64)>; 5],
) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let seg_len = libm::hypot(dx, dy);
    if seg_len <= 1.0e-3 {
        return 0.0;
    }
    let ux = dx / seg_len;
    let uy = dy / seg_len;
    let mut min_c = 4.0_f64;
    for def_opt in defenders_xy {
        let Some((dx_m, dy_m)) = def_opt else {
            continue;
        };
        let rx = dx_m - ax;
        let ry = dy_m - ay;
        let along = rx * ux + ry * uy;
        if along <= 0.0 || along >= seg_len {
            continue;
        }
        let perp = libm::hypot(rx - along * ux, ry - along * uy);
        let d_passer = libm::hypot(rx, ry);
        if d_passer < 0.75 && !(along >= 0.25 && perp <= 0.55) {
            continue;
        }
        let d_recv = libm::hypot(dx_m - bx, dy_m - by);
        if d_recv < 0.75 && along >= seg_len - 0.35 {
            continue;
        }
        if perp < min_c {
            min_c = perp;
        }
    }
    min_c
}

/// Refines an off-ball perimeter relocation target so the shooter clears both the
/// handler's drive lane and any help defender obstructing the passing sightline.
///
/// Purely geometric and strictly public-information-only.
#[allow(clippy::too_many_arguments)]
pub fn compute_offball_sightline_relocation(
    base_target: (f64, f64),
    base_speed: f64,
    handler_xy: (f64, f64),
    drive_target_xy: (f64, f64),
    defenders_xy: &[Option<(f64, f64)>; 5],
    attack_dir: f64,
    geom: &CourtGeometry,
) -> (f64, f64, f64) {
    let base_sight = sightline_min_clearance_xy(
        handler_xy.0,
        handler_xy.1,
        base_target.0,
        base_target.1,
        defenders_xy,
    );
    let base_drive_clear = point_to_segment_dist(
        base_target.0,
        base_target.1,
        handler_xy.0,
        handler_xy.1,
        drive_target_xy.0,
        drive_target_xy.1,
    );
    if base_sight >= 0.95 && base_drive_clear >= 2.20 {
        return (base_target.0, base_target.1, base_speed);
    }

    let rim = geom.rim_xy(attack_dir);
    let rx = base_target.0 - rim.0;
    let ry = base_target.1 - rim.1;
    let r_dist = libm::hypot(rx, ry).max(0.5);
    // Unit tangent along the 3pt arc around the rim.
    let tx = -ry / r_dist;
    let ty = rx / r_dist;
    let bounds = geom.inbounds_nav_bounds(0.65);
    let base_is_three = geom.is_three_pointer(base_target.0, base_target.1, attack_dir);

    let mut best = (base_target.0, base_target.1);
    let mut best_score = base_sight.min(2.5) + 0.6 * base_drive_clear.min(3.5);

    for sign in [-1.0_f64, 1.0_f64] {
        let mut cx = base_target.0 + sign * tx * 1.25;
        let mut cy = base_target.1 + sign * ty * 1.25;
        // Keep a perimeter shooter behind the 3pt arc if the base target was a 3pt spot.
        if base_is_three && !geom.is_three_pointer(cx, cy, attack_dir) {
            let ux = (cx - rim.0) / libm::hypot(cx - rim.0, cy - rim.1).max(0.5);
            let uy = (cy - rim.1) / libm::hypot(cx - rim.0, cy - rim.1).max(0.5);
            cx = rim.0 + ux * (geom.three_arc_radius_m + 0.35);
            cy = rim.1 + uy * (geom.three_arc_radius_m + 0.35);
        }
        let (clamped_x, clamped_y) = bounds.clamp(cx, cy);
        let sight = sightline_min_clearance_xy(
            handler_xy.0,
            handler_xy.1,
            clamped_x,
            clamped_y,
            defenders_xy,
        );
        let drive_clear = point_to_segment_dist(
            clamped_x,
            clamped_y,
            handler_xy.0,
            handler_xy.1,
            drive_target_xy.0,
            drive_target_xy.1,
        );
        let score = sight.min(2.5) + 0.6 * drive_clear.min(3.5);
        if score > best_score + 0.12 {
            best_score = score;
            best = (clamped_x, clamped_y);
        }
    }

    (best.0, best.1, base_speed.max(0.84))
}
