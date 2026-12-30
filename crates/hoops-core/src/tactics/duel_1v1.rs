//! Phase 2 pure 1v1 offense-defense duel kinematics and decision primitives.
//!
//! Strictly deterministic (`libm`), zero heap allocation, and bounded strictly to
//! public court observations (positions, velocities, body orientation, airborne state,
//! visible balance recovery, court geometry, and public physical/skill profiles).

use crate::config_ir::{AttrIdx, CompiledPlayerSnapshot};
use crate::physics::CourtGeometry;
use crate::state::PlayerRuntimeState;
use crate::tunables::EngineTunables;

const GRAVITY_M_S2: f64 = crate::world_physics::GRAVITY_M_S2;

/// Public kinematic snapshot of a player for 1v1 duel evaluation.
#[derive(Debug, Clone, Copy)]
pub struct DuelPlayerKinematics {
    pub x_m: f64,
    pub y_m: f64,
    pub vx_m_s: f64,
    pub vy_m_s: f64,
    pub facing_rad: f64,
    pub z_m: f64,
    pub vz_m_s: f64,
    pub max_speed_m_s: f64,
    pub max_accel_m_s2: f64,
    pub max_decel_m_s2: f64,
    pub turn_rate_rad_s: f64,
    pub lateral_cap: f64,
    pub backward_cap: f64,
    pub lateral_acc: f64,
    pub backward_acc: f64,
    pub recovery_penalty: f64,
    pub contact_recovery_ticks: u8,
    pub standing_reach_m: f64,
    pub wingspan_m: f64,
    pub vertical_attr: f64,
}

impl DuelPlayerKinematics {
    /// Constructs a public 1v1 kinematic snapshot from runtime state and player profile.
    #[inline]
    pub fn from_state(
        p: &PlayerRuntimeState,
        snap: &CompiledPlayerSnapshot,
        tunables: &EngineTunables,
        is_on_ball_defender: bool,
    ) -> Self {
        let lp = tunables.physics.locomotion_params;
        let base_lp = crate::world_physics::LOCOMOTION_PARAMS;
        let agi_attr = snap.attributes[AttrIdx::LateralAgility];
        let base_spd = crate::world_physics::offball_speed_mps_with_bounds(
            snap.attributes[AttrIdx::TopSpeed],
            tunables.physics.max_offball_speed_min_max_m_s,
        );
        let max_speed_m_s = if is_on_ball_defender {
            base_spd
        } else {
            base_spd * crate::world_physics::drive_speed_ratio(snap.attributes[AttrIdx::BallHandle])
        };
        let max_accel_m_s2 = crate::world_physics::ground_accel_mps2(
            snap.attributes[AttrIdx::Acceleration],
            snap.physical.weight_kg,
        );
        let max_decel_m_s2 = crate::world_physics::ground_decel_mps2(
            snap.attributes[AttrIdx::Acceleration],
            snap.physical.weight_kg,
        );
        let lat_cap =
            (crate::world_physics::lateral_cap_ratio(agi_attr) * (lp[0] / base_lp[0])).clamp(0.45, 0.95);
        let back_cap =
            (crate::world_physics::backward_cap_ratio(agi_attr) * (lp[1] / base_lp[1])).clamp(0.40, 0.85);
        let lat_acc =
            (crate::world_physics::lateral_acc_ratio(agi_attr) * (lp[2] / base_lp[2])).clamp(0.45, 0.95);
        let back_acc =
            (crate::world_physics::backward_acc_ratio(agi_attr) * (lp[3] / base_lp[3])).clamp(0.40, 0.85);
        let rec_pen = lp[5].clamp(0.25, 0.95);
        let rec_scale = if p.contact_recovery_ticks > 0 {
            rec_pen
        } else {
            1.0
        };
        let turn_rate_rad_s = crate::world_physics::turn_rate_rad_s(agi_attr, snap.physical.weight_kg) * (lp[4] / base_lp[4]) * rec_scale;
        Self {
            x_m: p.x_m,
            y_m: p.y_m,
            vx_m_s: p.vx_m_s,
            vy_m_s: p.vy_m_s,
            facing_rad: p.facing_rad,
            z_m: p.z_m,
            vz_m_s: p.vz_m_s,
            max_speed_m_s,
            max_accel_m_s2,
            max_decel_m_s2,
            turn_rate_rad_s: turn_rate_rad_s.max(1.5),
            lateral_cap: lat_cap,
            backward_cap: back_cap,
            lateral_acc: lat_acc,
            backward_acc: back_acc,
            recovery_penalty: rec_pen,
            contact_recovery_ticks: p.contact_recovery_ticks,
            standing_reach_m: (snap.physical.standing_reach_cm / 100.0).clamp(2.10, 3.10),
            wingspan_m: (snap.physical.wingspan_cm / 100.0).clamp(1.75, 2.55),
            vertical_attr: f64::from(snap.attributes[AttrIdx::Vertical]) / 99.0,
        }
    }
}

/// First-order kinematic drive arrival-time advantage (`ΔT = T_def - T_atk`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DriveArrivalAdvantage {
    /// `T_def - T_atk` in seconds (`> 0` means attacker reaches the hip-bypass point first).
    pub delta_t_s: f64,
    /// Attacker arrival time to the hip-bypass interception point (seconds).
    pub t_atk_s: f64,
    /// Defender arrival time to intercept the hip-bypass point (seconds).
    pub t_def_s: f64,
    /// Defender radial closing speed toward the ball handler (`> 0` closing in, m/s).
    pub defender_closing_speed_m_s: f64,
    /// Whether the defender is carrying high closeout/overshoot momentum or recovery lag.
    pub defender_overshoot_risk: bool,
}

impl DriveArrivalAdvantage {
    /// Converts `delta_t_s` to milliseconds clamped to `i16` for diagnostics.
    #[inline]
    pub fn delta_t_ms(self) -> i16 {
        (self.delta_t_s * 1000.0)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
    }
}

/// Physical shot window assessment projected to ball release (`t_release`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ShotWindowAssessment {
    /// Projected horizontal separation between shooter and primary defender at release (meters).
    pub contest_at_release_m: f64,
    /// Projected horizontal separation at release in centimeters (for diagnostics).
    pub contest_at_release_cm: u16,
    /// Projected geometric contest intensity `[0.0, 1.0]` at release.
    pub projected_c_geom: f64,
    /// Whether the shooter has a physically clean shot window at release.
    pub shot_window_clear: bool,
    /// Defender radial closing speed toward shooter (`> 0` closing in, m/s).
    pub closing_speed_m_s: f64,
    /// Whether the primary defender is in a closeout overshoot, airborne fly-by, or recovery state.
    pub defender_closeout_overshoot: bool,
}

/// Pump fake / closeout duel assessment.
#[derive(Debug, Clone, Copy, Default)]
pub struct PumpFakeDuelAssessment {
    /// Estimated probability `[0.0, 1.0]` that the defender bites or hard-brakes on a fake.
    pub bait_prob: f64,
    /// EPV adjustment for `CandidateAction::PumpFake` (positive against aggressive closeout / tight seal,
    /// negative against sagging defense or when an open shot/drive already exists).
    pub duel_bonus: f64,
    /// Whether the defender is closing out aggressively enough to punish with a fake.
    pub is_aggressive_closeout: bool,
}

/// Returns the target endpoint of drive corridor `0..=3`, matching `EpvEvaluator`.
#[inline]
pub fn drive_corridor_endpoint(
    geom: &CourtGeometry,
    attack_dir: f64,
    hx: f64,
    hy: f64,
    corridor: u8,
) -> (f64, f64) {
    let (rim_x, rim_y) = geom.rim_xy(attack_dir);
    let _ = hx;
    match corridor {
        0 => (rim_x - attack_dir * 1.4, rim_y + 1.1),
        1 => (rim_x - attack_dir * 1.4, rim_y - 1.1),
        2 => (rim_x - attack_dir * 4.2, hy * 0.5),
        _ => (
            rim_x - attack_dir * (geom.three_arc_radius_m + 0.35),
            if hy >= 0.0 { 3.8 } else { -3.8 },
        ),
    }
}

/// First-order 1D kinematic arrival time from `(x, y, vx, vy, facing)` to a target point
/// `(tx, ty)` with effective stop/intercept radius `intercept_radius_m`.
fn kinematic_arrival_time_s(
    p: &DuelPlayerKinematics,
    tx: f64,
    ty: f64,
    intercept_radius_m: f64,
) -> f64 {
    let dx = tx - p.x_m;
    let dy = ty - p.y_m;
    let raw_dist = libm::hypot(dx, dy);
    let dist = (raw_dist - intercept_radius_m).max(0.0);

    // Airborne hang time + landing stabilization before ground push-off.
    let t_air = if p.z_m > 0.02 || p.vz_m_s > 0.05 {
        let disc = (p.vz_m_s * p.vz_m_s + 2.0 * GRAVITY_M_S2 * p.z_m.max(0.0)).max(0.0);
        (p.vz_m_s + libm::sqrt(disc)) / GRAVITY_M_S2 + 0.18
    } else {
        0.0
    };
    let t_rec = 0.075 * f64::from(p.contact_recovery_ticks);

    if dist <= 1.0e-4 {
        return t_air + t_rec;
    }

    let wx = dx / raw_dist.max(1.0e-6);
    let wy = dy / raw_dist.max(1.0e-6);

    // Facing anisotropy along desired travel vector.
    let cos_face = (wx * libm::cos(p.facing_rad) + wy * libm::sin(p.facing_rad)).clamp(-1.0, 1.0);
    let w_fwd = cos_face.max(0.0);
    let w_back = (-cos_face).max(0.0);
    let w_lat = libm::sqrt((1.0 - cos_face * cos_face).max(0.0));
    let w_sum = (w_fwd + w_lat + w_back).max(1.0e-9);
    let cap_scale = (w_fwd + w_lat * p.lateral_cap + w_back * p.backward_cap) / w_sum;
    let rec_scale = if p.contact_recovery_ticks > 0 {
        p.recovery_penalty
    } else {
        1.0
    };
    let acc_scale = (w_fwd + w_lat * p.lateral_acc + w_back * p.backward_acc) / w_sum * rec_scale;

    let v_eff = (p.max_speed_m_s * cap_scale).max(1.5);
    let a_eff = (p.max_accel_m_s2 * acc_scale).max(2.0);
    let a_brake = (p.max_decel_m_s2 * rec_scale).max(2.5);

    // Turn lag when body is turned sharply away from the target travel axis.
    let face_angle = libm::acos(cos_face);
    let t_turn = ((face_angle - 0.35).max(0.0) / p.turn_rate_rad_s) * 0.45;

    // Velocity projected onto target direction: negative means moving away (must brake & reverse).
    let v_along = p.vx_m_s * wx + p.vy_m_s * wy;
    let (t_brake, d_eff, v0_pos) = if v_along < 0.0 {
        let v_rev = -v_along;
        let tb = v_rev / a_brake;
        let d_over = (v_rev * v_rev) / (2.0 * a_brake);
        (tb, dist + d_over, 0.0)
    } else {
        (0.0, dist, v_along.min(v_eff))
    };

    // Also penalize strong perpendicular momentum that must be redirected.
    let v_perp = libm::fabs(-p.vx_m_s * wy + p.vy_m_s * wx);
    let t_redirect = if v_perp > 1.8 {
        ((v_perp - 1.8) / a_brake) * 0.35
    } else {
        0.0
    };

    let d_acc = ((v_eff * v_eff - v0_pos * v0_pos) / (2.0 * a_eff)).max(0.0);
    let t_run = if d_eff <= d_acc {
        (libm::sqrt((v0_pos * v0_pos + 2.0 * a_eff * d_eff).max(0.0)) - v0_pos) / a_eff
    } else {
        (v_eff - v0_pos) / a_eff + (d_eff - d_acc) / v_eff
    };

    t_air + t_rec + t_turn + t_brake + t_redirect + t_run
}

/// Evaluates first-order kinematic drive arrival-time advantage (`ΔT = T_def - T_atk`)
/// for attacking `corridor` (`0..=3`) against a primary defender.
pub fn evaluate_drive_arrival_advantage(
    geom: &CourtGeometry,
    attack_dir: f64,
    corridor: u8,
    atk: &DuelPlayerKinematics,
    def: Option<&DuelPlayerKinematics>,
) -> DriveArrivalAdvantage {
    let (end_x, end_y) = drive_corridor_endpoint(geom, attack_dir, atk.x_m, atk.y_m, corridor);
    let lane_dx = end_x - atk.x_m;
    let lane_dy = end_y - atk.y_m;
    let lane_len = libm::hypot(lane_dx, lane_dy);
    if lane_len <= 0.35 {
        return DriveArrivalAdvantage::default();
    }
    let ux = lane_dx / lane_len;
    let uy = lane_dy / lane_len;

    let Some(def) = def else {
        let t_atk = kinematic_arrival_time_s(atk, atk.x_m + ux * 1.8, atk.y_m + uy * 1.8, 0.0);
        return DriveArrivalAdvantage {
            delta_t_s: 0.75,
            t_atk_s: t_atk,
            t_def_s: t_atk + 0.75,
            defender_closing_speed_m_s: 0.0,
            defender_overshoot_risk: false,
        };
    };

    let rel_x = def.x_m - atk.x_m;
    let rel_y = def.y_m - atk.y_m;
    let sep = libm::hypot(rel_x, rel_y).max(1.0e-6);
    // Radial closing speed of defender toward ball handler (> 0 means closing in).
    let closing_speed = (def.vx_m_s * (-rel_x) + def.vy_m_s * (-rel_y)) / sep;

    // Hip-bypass interception point along the chosen drive corridor.
    let s_parallel = rel_x * ux + rel_y * uy;
    let max_hip = lane_len.clamp(1.10, 3.20);
    let hip_dist = (s_parallel + 0.55).clamp(1.10, max_hip);
    let hip_x = atk.x_m + ux * hip_dist;
    let hip_y = atk.y_m + uy * hip_dist;

    let t_atk_s = kinematic_arrival_time_s(atk, hip_x, hip_y, 0.0);
    // Defender intercepts once within body-block reach (~0.55m) of the hip-bypass point.
    let t_def_s = kinematic_arrival_time_s(def, hip_x, hip_y, 0.55);
    let delta_t_s = (t_def_s - t_atk_s).clamp(-1.5, 1.5);

    let defender_overshoot_risk = def.z_m > 0.02
        || def.vz_m_s > 0.05
        || def.contact_recovery_ticks >= 2
        || (closing_speed >= 2.6 && sep <= 3.0);

    DriveArrivalAdvantage {
        delta_t_s,
        t_atk_s,
        t_def_s,
        defender_closing_speed_m_s: closing_speed,
        defender_overshoot_risk,
    }
}

/// Evaluates the physical shot window projected to ball release (`t_release`),
/// accounting for defender closing velocity, body orientation, recovery state,
/// and vertical reach vs shooter release height.
pub fn evaluate_shot_window_at_release(
    atk: &DuelPlayerKinematics,
    def: Option<&DuelPlayerKinematics>,
    release_height_m: f64,
    windup_ticks: u8,
) -> ShotWindowAssessment {
    let Some(def) = def else {
        return ShotWindowAssessment {
            contest_at_release_m: 6.0,
            contest_at_release_cm: 600,
            projected_c_geom: 0.0,
            shot_window_clear: true,
            closing_speed_m_s: 0.0,
            defender_closeout_overshoot: false,
        };
    };

    let t_rel = (f64::from(windup_ticks) * 0.1).clamp(0.15, 0.60);
    let dx = atk.x_m - def.x_m;
    let dy = atk.y_m - def.y_m;
    let d0 = libm::hypot(dx, dy);
    let (to_x, to_y) = if d0 > 1.0e-6 {
        (dx / d0, dy / d0)
    } else {
        (1.0, 0.0)
    };

    let closing_speed = def.vx_m_s * to_x + def.vy_m_s * to_y;
    let face_cos =
        (to_x * libm::cos(def.facing_rad) + to_y * libm::sin(def.facing_rad)).clamp(-1.0, 1.0);
    let airborne = def.z_m > 0.02 || def.vz_m_s > 0.05;
    let rec_scale = if def.contact_recovery_ticks > 0 {
        def.recovery_penalty
    } else {
        1.0
    };

    // Defender's horizontal closing displacement during `t_rel`.
    let close_dist = if airborne {
        // Airborne defender travels ballistically along existing velocity only (no ground push).
        (closing_speed * t_rel).clamp(-0.6, 1.4)
    } else {
        let face_factor = if face_cos >= 0.35 {
            1.0
        } else if face_cos >= -0.15 {
            0.55
        } else {
            0.20
        };
        let a_close = def.max_accel_m_s2 * 0.50 * face_factor * rec_scale;
        let v_init = closing_speed.max(0.0);
        let t_acc = (t_rel - 0.14).max(0.0);
        let raw_close = v_init * t_rel + 0.5 * a_close * t_acc * t_acc;
        let cap_close = def.max_speed_m_s * t_rel * face_factor.max(0.35);
        raw_close.min(cap_close)
    };

    // If defender is flying past at high speed from very close range while airborne, they overshoot.
    let flyby_overshoot = airborne && d0 < 1.35 && closing_speed > 2.2;
    let d_rel = if flyby_overshoot {
        (d0 + 0.45).min(3.5)
    } else {
        (d0 - close_dist).max(0.0)
    };

    // Vertical contest reachability at release.
    let jump_reach = if airborne {
        def.z_m + (def.vz_m_s * t_rel - 0.5 * GRAVITY_M_S2 * t_rel * t_rel).max(0.0)
    } else if face_cos > 0.2 && def.contact_recovery_ticks == 0 {
        let max_jump = crate::world_physics::no_step_vert_m((def.vertical_attr * 99.0).round().clamp(0.0, 99.0) as u8);
        // Achievable vertical rise within `t_rel`.
        let react_t = (t_rel - 0.08).max(0.0);
        (max_jump * (react_t / 0.28).clamp(0.0, 1.0)).min(max_jump)
    } else {
        0.10
    };
    let wingspan_bonus = ((def.wingspan_m - 2.05) * 0.18).clamp(-0.08, 0.14);
    let def_reach_m = def.standing_reach_m + jump_reach + wingspan_bonus;
    let vertical_gap = (release_height_m - def_reach_m).max(0.0);
    let vertical_factor = (1.0 - 0.55 * vertical_gap).clamp(0.45, 1.12);

    let align_factor = if face_cos >= 0.25 {
        1.0
    } else if face_cos >= -0.25 {
        0.72
    } else {
        0.42
    };
    let overshoot_factor = if flyby_overshoot {
        0.55
    } else if def.contact_recovery_ticks >= 3 {
        0.78
    } else {
        1.0
    };

    let projected_c_geom =
        ((1.0 - d_rel / 2.6).clamp(0.0, 1.0) * align_factor * vertical_factor * overshoot_factor)
            .clamp(0.0, 1.0);
    let shot_window_clear = d_rel >= 1.55 && projected_c_geom < 0.34;
    let defender_closeout_overshoot =
        flyby_overshoot || def.contact_recovery_ticks >= 2 || (closing_speed >= 2.6 && d0 <= 2.8);

    ShotWindowAssessment {
        contest_at_release_m: d_rel,
        contest_at_release_cm: (d_rel * 100.0).round().clamp(0.0, f64::from(u16::MAX)) as u16,
        projected_c_geom,
        shot_window_clear,
        closing_speed_m_s: closing_speed,
        defender_closeout_overshoot,
    }
}

/// Evaluates the tactical value of a pump fake in the current 1v1 closeout/tight-guard duel.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_pump_fake_duel(
    dist_rim_m: f64,
    shooter_three_attr: f64,
    shooter_mid_attr: f64,
    feet_set_ticks: u16,
    sc_ds: u16,
    just_faked: bool,
    atk: &DuelPlayerKinematics,
    def: Option<&DuelPlayerKinematics>,
    shot_window: &ShotWindowAssessment,
    best_drive_delta_t_s: f64,
) -> PumpFakeDuelAssessment {
    let Some(def) = def else {
        return PumpFakeDuelAssessment {
            bait_prob: 0.0,
            duel_bonus: -0.35,
            is_aggressive_closeout: false,
        };
    };

    // Cannot sell a fake out of shooting range, in clock crunch, right after another fake,
    // or when the defender is already airborne / off-balance.
    let def_airborne = def.z_m > 0.02 || def.vz_m_s > 0.05;
    let dx = atk.x_m - def.x_m;
    let dy = atk.y_m - def.y_m;
    let d0 = libm::hypot(dx, dy).max(1.0e-6);
    let face_cos = ((dx / d0) * libm::cos(def.facing_rad) + (dy / d0) * libm::sin(def.facing_rad))
        .clamp(-1.0, 1.0);
    let v_close = shot_window.closing_speed_m_s;
    let def_already_beaten = def.contact_recovery_ticks >= 2 && v_close < 1.5;

    if dist_rim_m > 8.6
        || sc_ds <= 35
        || just_faked
        || def_airborne
        || def_already_beaten
        || face_cos < 0.25
    {
        return PumpFakeDuelAssessment {
            bait_prob: 0.0,
            duel_bonus: -0.38,
            is_aggressive_closeout: false,
        };
    }

    // Shooting threat credibility scales how strongly the defender respects the fake.
    let threat = if dist_rim_m >= 6.4 {
        ((shooter_three_attr - 60.0) / 35.0).clamp(0.15, 1.0)
    } else {
        ((shooter_mid_attr.max(shooter_three_attr) - 58.0) / 35.0).clamp(0.20, 1.0)
    };

    // Aggressive closeout: defender sprinting at shooter within effective closeout reaction zone.
    let is_aggressive_closeout = v_close >= 1.65 && (0.85..=2.95).contains(&d0);
    // Tight contest with blocked shot window and sealed drive lane.
    let is_tight_seal = d0 <= 1.48 && !shot_window.shot_window_clear && best_drive_delta_t_s < 0.12;
    // Sagging / conservative drop defense: far away and not closing fast.
    let is_sagging = d0 >= 1.75 && v_close < 0.85;

    if is_sagging || (shot_window.shot_window_clear && !is_aggressive_closeout) {
        return PumpFakeDuelAssessment {
            bait_prob: 0.05 * threat,
            duel_bonus: -0.34,
            is_aggressive_closeout: false,
        };
    }

    // Set feet help sell the shot fake (fresh catch / triple-threat).
    let feet_sell = if feet_set_ticks <= 16 { 1.0 } else { 0.70 };

    let bait_prob = if is_aggressive_closeout {
        let speed_term = ((v_close - 1.2) / 3.2).clamp(0.15, 1.0);
        let dist_term = (1.0 - (d0 - 1.1).abs() / 2.2).clamp(0.25, 1.0);
        (0.32 + 0.56 * speed_term * dist_term) * threat * feet_sell
    } else if is_tight_seal {
        let close_term = (1.0 - d0 / 1.75).clamp(0.20, 1.0);
        (0.24 + 0.34 * close_term) * threat * feet_sell
    } else {
        0.10 * threat
    }
    .clamp(0.0, 0.92);

    // Value of baiting the defender: larger when the shot window is currently contested
    // and the drive lane is not yet wide open (`best_drive_delta_t_s` low).
    let drive_already_open_pen = if best_drive_delta_t_s > 0.28 {
        -0.24 * ((best_drive_delta_t_s - 0.28) / 0.35).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let duel_bonus = if is_aggressive_closeout {
        0.18 + 0.38 * bait_prob + drive_already_open_pen
    } else if is_tight_seal {
        0.08 + 0.26 * bait_prob + drive_already_open_pen
    } else {
        -0.22
    };

    PumpFakeDuelAssessment {
        bait_prob,
        duel_bonus,
        is_aggressive_closeout,
    }
}
