//! L1 — Unified Physics/Rules Feasibility Shield.
//!
//! Pure geometric and kinematic feasibility helpers (0-alloc, deterministic `libm` math,
//! zero L3/L4 dependencies). Consumed by L1 kinematics/physics, L2 rules, and L3 cognition
//! to prevent physically unplayable out-of-bounds navigation, pass leads, and loose-ball chases.

use crate::physics::CourtGeometry;

/// Nominal planar deceleration (m/s^2) of a loose rolling/bouncing basketball
/// used for short-horizon inbounds playability projection.
const LOOSE_BALL_PLANAR_DECEL_MPS2: f64 = crate::world_physics::BALL_ROLL_DECEL_M_S2;

/// Safe baseline clearance (m) for legal pass reception without stepping OOB.
pub(in crate::engine) const PASS_CATCH_MARGIN_X_M: f64 = 0.55;

/// Safe sideline clearance (m) for legal pass reception (preserves NBA/FIBA corner 3s).
pub(in crate::engine) const PASS_CATCH_MARGIN_Y_M: f64 = 0.42;

/// Standard baseline navigation clearance (m) for inbounds player pathing (L1/L3 SSOT).
pub(in crate::engine) const NAV_MARGIN_X_M: f64 = crate::world_physics::NAV_MARGIN_X_M;

/// Standard sideline navigation clearance (m) for inbounds player pathing (L1/L3 SSOT).
pub(in crate::engine) const NAV_MARGIN_Y_M: f64 = crate::world_physics::NAV_MARGIN_Y_M;

/// Computes physical braking distance `d_stop = v^2 / (2 * a_dec)` along the player's
/// current velocity vector, checks if pursuing `raw_target_xy` would carry the player
/// past the safe inbounds box, and projects the target smoothly into the physically
/// stoppable inbounds region.
///
/// Returns `(projected_xy, was_clamped)`.
#[inline]
pub(in crate::engine) fn project_nav_target(
    geom: &CourtGeometry,
    cur_xy: [f64; 2],
    cur_vel: [f64; 2],
    raw_target_xy: [f64; 2],
    max_decel_mps2: f64,
    margin_x_m: f64,
    margin_y_m: f64,
) -> ([f64; 2], bool) {
    let safe_mx = if margin_x_m.is_finite() {
        margin_x_m.clamp(0.0, (geom.half_length_m - 0.05).max(0.0))
    } else {
        0.0
    };
    let safe_my = if margin_y_m.is_finite() {
        margin_y_m.clamp(0.0, (geom.half_width_m - 0.05).max(0.0))
    } else {
        0.0
    };
    let bounds = geom.inbounds_nav_bounds_xy(safe_mx, safe_my);
    let cur_finite = cur_xy[0].is_finite() && cur_xy[1].is_finite();
    let (raw_x, raw_y, mut clamped) =
        if raw_target_xy[0].is_finite() && raw_target_xy[1].is_finite() {
            (raw_target_xy[0], raw_target_xy[1], false)
        } else if cur_finite {
            (cur_xy[0], cur_xy[1], true)
        } else {
            (0.0, 0.0, true)
        };
    let (mut tx, mut ty) = bounds.clamp(raw_x, raw_y);
    if libm::fabs(tx - raw_x) > 1.0e-9 || libm::fabs(ty - raw_y) > 1.0e-9 {
        clamped = true;
    }

    let vel_finite = cur_vel[0].is_finite() && cur_vel[1].is_finite();
    let a_dec = if max_decel_mps2.is_finite() {
        max_decel_mps2.max(1.0)
    } else {
        1.0
    };
    let vx = cur_vel[0];
    let vy = cur_vel[1];
    let speed = if vel_finite { libm::hypot(vx, vy) } else { 0.0 };
    if cur_finite && vel_finite && speed.is_finite() && speed > 0.25 {
        let d_stop = (speed * speed) / (2.0 * a_dec);
        let dir_x = vx / speed;
        let dir_y = vy / speed;
        let stop_x = cur_xy[0] + dir_x * d_stop;
        let stop_y = cur_xy[1] + dir_y * d_stop;
        let d_stop_x = libm::fabs(dir_x) * d_stop;
        let d_stop_y = libm::fabs(dir_y) * d_stop;

        if vx > 0.0 && stop_x > bounds.max_x {
            let safe_max_x = (bounds.max_x - d_stop_x).clamp(bounds.min_x, bounds.max_x);
            if tx > safe_max_x {
                tx = safe_max_x;
                clamped = true;
            }
        } else if vx < 0.0 && stop_x < bounds.min_x {
            let safe_min_x = (bounds.min_x + d_stop_x).clamp(bounds.min_x, bounds.max_x);
            if tx < safe_min_x {
                tx = safe_min_x;
                clamped = true;
            }
        }

        if vy > 0.0 && stop_y > bounds.max_y {
            let safe_max_y = (bounds.max_y - d_stop_y).clamp(bounds.min_y, bounds.max_y);
            if ty > safe_max_y {
                ty = safe_max_y;
                clamped = true;
            }
        } else if vy < 0.0 && stop_y < bounds.min_y {
            let safe_min_y = (bounds.min_y + d_stop_y).clamp(bounds.min_y, bounds.max_y);
            if ty < safe_min_y {
                ty = safe_min_y;
                clamped = true;
            }
        }
    }

    ([tx, ty], clamped)
}

/// Computes the projected pass catch point `receiver_xy + receiver_vel * (flight_s * lead_factor)`
/// within safe inbounds catch margins (`PASS_CATCH_MARGIN_X_M`, `PASS_CATCH_MARGIN_Y_M`).
///
/// - If the extrapolated point lies outside safe inbounds, retracts smoothly along the
///   receiver's velocity segment toward `receiver_xy`.
/// - If `receiver_xy` is already out of bounds, or is hugging the line while moving out of bounds,
///   returns `None` so no unplayable OOB pass is emitted.
#[inline]
pub(in crate::engine) fn validate_pass_landing(
    geom: &CourtGeometry,
    passer_xy: [f64; 2],
    receiver_xy: [f64; 2],
    receiver_vel: [f64; 2],
    flight_s: f64,
    lead_factor: f64,
) -> Option<[f64; 2]> {
    if !passer_xy[0].is_finite()
        || !passer_xy[1].is_finite()
        || !receiver_xy[0].is_finite()
        || !receiver_xy[1].is_finite()
        || !receiver_vel[0].is_finite()
        || !receiver_vel[1].is_finite()
        || !flight_s.is_finite()
        || !lead_factor.is_finite()
    {
        return None;
    }

    if geom.is_out_of_bounds(receiver_xy[0], receiver_xy[1]) {
        return None;
    }

    let bounds = geom.inbounds_nav_bounds_xy(PASS_CATCH_MARGIN_X_M, PASS_CATCH_MARGIN_Y_M);
    let dt = (flight_s * lead_factor).max(0.0);
    let dx = receiver_vel[0] * dt;
    let dy = receiver_vel[1] * dt;
    let raw_x = receiver_xy[0] + dx;
    let raw_y = receiver_xy[1] + dy;

    let in_safe = |x: f64, y: f64| {
        x >= bounds.min_x && x <= bounds.max_x && y >= bounds.min_y && y <= bounds.max_y
    };

    if in_safe(raw_x, raw_y) {
        return Some([raw_x, raw_y]);
    }

    if in_safe(receiver_xy[0], receiver_xy[1]) {
        // Retract smoothly along the segment receiver_xy -> raw_xy to the safe boundary.
        let mut t_max = 1.0_f64;
        if dx > 1.0e-9 && raw_x > bounds.max_x {
            t_max = t_max.min((bounds.max_x - receiver_xy[0]) / dx);
        } else if dx < -1.0e-9 && raw_x < bounds.min_x {
            t_max = t_max.min((bounds.min_x - receiver_xy[0]) / dx);
        }
        if dy > 1.0e-9 && raw_y > bounds.max_y {
            t_max = t_max.min((bounds.max_y - receiver_xy[1]) / dy);
        } else if dy < -1.0e-9 && raw_y < bounds.min_y {
            t_max = t_max.min((bounds.min_y - receiver_xy[1]) / dy);
        }
        let t = t_max.clamp(0.0, 1.0);
        let (cx, cy) = bounds.clamp(receiver_xy[0] + dx * t, receiver_xy[1] + dy * t);
        return Some([cx, cy]);
    }

    // Receiver is inbounds, between the court line and the safe catch margin.
    // Reject if their velocity is carrying them out of bounds; otherwise pull catch point inside safe bounds.
    if geom.is_out_of_bounds(raw_x, raw_y) {
        return None;
    }
    let (cx, cy) = bounds.clamp(raw_x, raw_y);
    Some([cx, cy])
}

/// Solves a 1-2 iteration fixed-point physical pass intercept point ahead of a moving receiver,
/// clamping pass flight time to realistic bounds `[0.12, 1.10]`s and validating inbounds landing
/// via [`validate_pass_landing`].
///
/// Pure 0-alloc, deterministic (`libm`), and NaN-safe.
#[inline]
pub(in crate::engine) fn solve_intercept_xy(
    geom: &CourtGeometry,
    passer_xy: [f64; 2],
    receiver_xy: [f64; 2],
    receiver_vel: [f64; 2],
    pass_speed_mps: f64,
    lead_factor: f64,
) -> Option<[f64; 2]> {
    if !passer_xy[0].is_finite()
        || !passer_xy[1].is_finite()
        || !receiver_xy[0].is_finite()
        || !receiver_xy[1].is_finite()
        || !receiver_vel[0].is_finite()
        || !receiver_vel[1].is_finite()
        || !pass_speed_mps.is_finite()
        || !lead_factor.is_finite()
        || pass_speed_mps <= 1.0e-3
    {
        return None;
    }

    let lead = lead_factor.clamp(0.0, 1.0);
    let r_speed = libm::hypot(receiver_vel[0], receiver_vel[1]);
    let d0 = libm::hypot(receiver_xy[0] - passer_xy[0], receiver_xy[1] - passer_xy[1]);
    let mut t_f = (d0 / pass_speed_mps).clamp(0.12, 1.10);

    if r_speed < 1.0e-6 || lead <= 1.0e-9 {
        return validate_pass_landing(geom, passer_xy, receiver_xy, receiver_vel, t_f, 0.0);
    }

    let mut lead_xy = validate_pass_landing(geom, passer_xy, receiver_xy, receiver_vel, t_f, lead)?;
    for _ in 0..2 {
        let d = libm::hypot(lead_xy[0] - passer_xy[0], lead_xy[1] - passer_xy[1]);
        let next_t = (d / pass_speed_mps).clamp(0.12, 1.10);
        if libm::fabs(next_t - t_f) < 1.0e-4 {
            break;
        }
        t_f = next_t;
        lead_xy = validate_pass_landing(geom, passer_xy, receiver_xy, receiver_vel, t_f, lead)?;
    }
    Some(lead_xy)
}

/// Projects the loose ball's planar position over `intercept_time_s` (accounting for
/// simple planar deceleration) and checks whether the ball remains playable inside
/// the court with `margin_m` clearance.
#[inline]
pub(in crate::engine) fn is_loose_ball_playable_inbounds(
    geom: &CourtGeometry,
    ball_xy: [f64; 2],
    ball_vel_xy: [f64; 2],
    intercept_time_s: f64,
    margin_m: f64,
) -> bool {
    if !ball_xy[0].is_finite()
        || !ball_xy[1].is_finite()
        || !ball_vel_xy[0].is_finite()
        || !ball_vel_xy[1].is_finite()
        || !intercept_time_s.is_finite()
        || !margin_m.is_finite()
    {
        return false;
    }

    let t = intercept_time_s.max(0.0);
    let vx = ball_vel_xy[0];
    let vy = ball_vel_xy[1];
    let speed = libm::hypot(vx, vy);
    let (proj_x, proj_y) = if speed > 1.0e-6 {
        let t_eff = t.min(speed / LOOSE_BALL_PLANAR_DECEL_MPS2);
        let disp = speed * t_eff - 0.5 * LOOSE_BALL_PLANAR_DECEL_MPS2 * t_eff * t_eff;
        (
            ball_xy[0] + (vx / speed) * disp,
            ball_xy[1] + (vy / speed) * disp,
        )
    } else {
        (ball_xy[0], ball_xy[1])
    };

    let m = margin_m.max(0.0);
    let bounds = geom.inbounds_nav_bounds(m);
    proj_x >= bounds.min_x
        && proj_x <= bounds.max_x
        && proj_y >= bounds.min_y
        && proj_y <= bounds.max_y
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nba_geom() -> CourtGeometry {
        CourtGeometry::from_rules(&crate::RuleSet::nba_default().court)
    }

    #[test]
    fn project_nav_target_preserves_safe_interior_target() {
        let geom = nba_geom();
        let (proj, clamped) =
            project_nav_target(&geom, [5.0, 2.0], [3.0, 0.0], [8.0, 2.0], 8.0, 0.85, 0.42);
        assert!(!clamped);
        assert!((proj[0] - 8.0).abs() < 1.0e-9);
        assert!((proj[1] - 2.0).abs() < 1.0e-9);
    }

    #[test]
    fn project_nav_target_clamps_static_oob_target() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let (proj, clamped) = project_nav_target(
            &geom,
            [10.0, 5.0],
            [0.0, 0.0],
            [geom.half_length_m + 2.0, geom.half_width_m + 1.0],
            8.0,
            0.85,
            0.42,
        );
        assert!(clamped);
        assert!((proj[0] - bounds.max_x).abs() < 1.0e-9);
        assert!((proj[1] - bounds.max_y).abs() < 1.0e-9);
    }

    #[test]
    fn project_nav_target_retracts_when_braking_distance_breaches_boundary() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        // Player at bounds.max_x - 0.8m sprinting at 6.0 m/s toward baseline;
        // d_stop = 36 / (2 * 8) = 2.25m > 0.8m -> must pull target strictly inward of cur_xy.
        let cur_x = bounds.max_x - 0.8;
        let (proj, clamped) = project_nav_target(
            &geom,
            [cur_x, 0.0],
            [6.0, 0.0],
            [bounds.max_x - 0.1, 0.0],
            8.0,
            0.85,
            0.42,
        );
        assert!(clamped);
        assert!(
            proj[0] < cur_x,
            "expected braking projection inward of cur_x={cur_x}, got {}",
            proj[0]
        );
    }

    #[test]
    fn project_nav_target_does_not_clamp_already_inward_target() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let cur_x = bounds.max_x - 0.8;
        let (proj, clamped) =
            project_nav_target(&geom, [cur_x, 0.0], [6.0, 0.0], [5.0, 0.0], 8.0, 0.85, 0.42);
        assert!(!clamped);
        assert!((proj[0] - 5.0).abs() < 1.0e-9);
    }

    #[test]
    fn validate_pass_landing_retracts_sideline_overshoot_and_rejects_oob() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(PASS_CATCH_MARGIN_X_M, PASS_CATCH_MARGIN_Y_M);

        // 1. Cutter inside safe bounds sprinting toward sideline -> retracted smoothly onto bounds.max_y.
        let retracted = validate_pass_landing(
            &geom,
            [5.0, 0.0],
            [8.0, bounds.max_y - 0.5],
            [0.0, 6.0],
            0.5,
            0.6,
        )
        .expect("inbounds cutter should get retracted catch point");
        assert!((retracted[0] - 8.0).abs() < 1.0e-9);
        assert!((retracted[1] - bounds.max_y).abs() < 1.0e-9);

        // 2. Stationary corner-3 shooter remains valid.
        let corner = validate_pass_landing(
            &geom,
            [6.0, 1.0],
            [12.5, geom.half_width_m - 0.70],
            [0.0, 0.0],
            0.4,
            0.55,
        );
        assert!(corner.is_some());

        // 3. Receiver already out of bounds -> None.
        let oob = validate_pass_landing(
            &geom,
            [5.0, 0.0],
            [8.0, geom.half_width_m + 0.1],
            [0.0, 0.0],
            0.4,
            0.55,
        );
        assert!(oob.is_none());

        // 4. Receiver hugging sideline (between safe margin and line) and sprinting OOB -> None.
        let stepping_oob = validate_pass_landing(
            &geom,
            [5.0, 0.0],
            [8.0, geom.half_width_m - 0.15],
            [0.0, 4.0],
            0.4,
            0.55,
        );
        assert!(stepping_oob.is_none());
    }

    #[test]
    fn is_loose_ball_playable_inbounds_distinguishes_inbounds_vs_oob_trajectories() {
        let geom = nba_geom();
        // Ball near sideline rolling fast outward -> crosses OOB within 0.6s.
        assert!(!is_loose_ball_playable_inbounds(
            &geom,
            [5.0, geom.half_width_m - 0.8],
            [0.0, 4.5],
            0.6,
            0.25,
        ));
        // Same ball rolling gently inward -> stays playable inbounds.
        assert!(is_loose_ball_playable_inbounds(
            &geom,
            [5.0, geom.half_width_m - 0.8],
            [0.0, -2.0],
            0.6,
            0.25,
        ));
        // Stationary loose ball in the paint -> playable.
        assert!(is_loose_ball_playable_inbounds(
            &geom,
            [10.0, 0.5],
            [0.0, 0.0],
            0.5,
            0.25,
        ));
    }

    #[test]
    fn project_nav_target_handles_nan_inf_and_oversized_margins_safely() {
        let geom = nba_geom();
        // NaN raw target falls back to clamped cur_xy with clamped=true.
        let (proj, clamped) = project_nav_target(
            &geom,
            [3.0, -2.0],
            [f64::NAN, f64::INFINITY],
            [f64::NAN, 1.0],
            f64::NAN,
            0.85,
            0.42,
        );
        assert!(clamped);
        assert!(proj[0].is_finite() && proj[1].is_finite());
        assert!((proj[0] - 3.0).abs() < 1.0e-9 && (proj[1] + 2.0).abs() < 1.0e-9);

        // Non-finite cur_xy + Inf raw target falls back to origin.
        let (proj0, clamped0) = project_nav_target(
            &geom,
            [f64::INFINITY, f64::NEG_INFINITY],
            [0.0, 0.0],
            [f64::INFINITY, 0.0],
            8.0,
            f64::NAN,
            f64::INFINITY,
        );
        assert!(clamped0);
        assert!((proj0[0]).abs() < 1.0e-9 && (proj0[1]).abs() < 1.0e-9);

        // Oversized margins (> half_dim) never panic with inverted bounds.
        let (proj_m, clamped_m) = project_nav_target(
            &geom,
            [1.0, 1.0],
            [4.0, 4.0],
            [5.0, 5.0],
            8.0,
            geom.half_length_m + 5.0,
            geom.half_width_m + 5.0,
        );
        assert!(clamped_m);
        assert!(proj_m[0].is_finite() && proj_m[1].is_finite());
        assert!(proj_m[0].abs() <= 0.05 + 1.0e-9 && proj_m[1].abs() <= 0.05 + 1.0e-9);
    }

    #[test]
    fn solve_intercept_xy_leads_moving_cutter_ahead_of_receiver() {
        let geom = nba_geom();
        // Passer at [4.0, 0.0], cutter at [7.0, 2.0] running toward rim [+5.0, -1.5] m/s.
        let passer = [4.0, 0.0];
        let receiver = [7.0, 2.0];
        let vel = [5.0, -1.5];
        let lead = solve_intercept_xy(&geom, passer, receiver, vel, 15.0, 0.80)
            .expect("moving inbounds cutter must have valid intercept");
        // Intercept must be strictly ahead of receiver along velocity vector.
        assert!(
            lead[0] > receiver[0] + 0.6,
            "expected x lead > 0.6m, got {:?}",
            lead
        );
        assert!(
            lead[1] < receiver[1] - 0.15,
            "expected y lead < -0.15m, got {:?}",
            lead
        );
        // Fixed-point consistency: lead ≈ receiver + vel * t_f * 0.80 with t_f = dist(passer, lead) / 15.0
        let dist = libm::hypot(lead[0] - passer[0], lead[1] - passer[1]);
        let t_f = (dist / 15.0).clamp(0.12, 1.10);
        let expected_x = receiver[0] + vel[0] * t_f * 0.80;
        let expected_y = receiver[1] + vel[1] * t_f * 0.80;
        assert!(
            (lead[0] - expected_x).abs() < 0.02,
            "x mismatch: {} vs {}",
            lead[0],
            expected_x
        );
        assert!(
            (lead[1] - expected_y).abs() < 0.02,
            "y mismatch: {} vs {}",
            lead[1],
            expected_y
        );
    }

    #[test]
    fn solve_intercept_xy_stationary_shooter_has_zero_lead() {
        let geom = nba_geom();
        let receiver = [11.0, 4.5];
        let lead = solve_intercept_xy(&geom, [5.0, 0.0], receiver, [0.0, 0.0], 15.0, 0.80)
            .expect("stationary shooter must have valid catch point");
        assert!((lead[0] - receiver[0]).abs() < 1.0e-9);
        assert!((lead[1] - receiver[1]).abs() < 1.0e-9);

        // Even with non-zero velocity, lead_factor=0.0 produces zero overshoot.
        let zero_lead = solve_intercept_xy(&geom, [5.0, 0.0], receiver, [0.8, 0.4], 15.0, 0.0)
            .expect("zero lead_factor must return receiver pocket");
        assert!((zero_lead[0] - receiver[0]).abs() < 1.0e-9);
        assert!((zero_lead[1] - receiver[1]).abs() < 1.0e-9);
    }

    #[test]
    fn solve_intercept_xy_retracts_oob_and_rejects_invalid_inputs() {
        let geom = nba_geom();
        let bounds = geom.inbounds_nav_bounds_xy(PASS_CATCH_MARGIN_X_M, PASS_CATCH_MARGIN_Y_M);

        // Inbounds cutter sprinting toward sideline -> smoothly retracted onto safe sideline bound.
        let retracted = solve_intercept_xy(
            &geom,
            [5.0, 0.0],
            [8.0, bounds.max_y - 0.3],
            [0.0, 6.0],
            14.0,
            0.80,
        )
        .expect("inbounds cutter should retract smoothly");
        assert!((retracted[0] - 8.0).abs() < 1.0e-9);
        assert!((retracted[1] - bounds.max_y).abs() < 1.0e-9);

        // Receiver already OOB -> None.
        assert!(solve_intercept_xy(
            &geom,
            [5.0, 0.0],
            [8.0, geom.half_width_m + 0.1],
            [0.0, 0.0],
            14.0,
            0.80,
        )
        .is_none());

        // Receiver hugging sideline and sprinting OOB -> None.
        assert!(solve_intercept_xy(
            &geom,
            [5.0, 0.0],
            [8.0, geom.half_width_m - 0.12],
            [0.0, 4.5],
            14.0,
            0.80,
        )
        .is_none());

        // NaN / Inf / non-positive pass speed -> None.
        assert!(
            solve_intercept_xy(&geom, [f64::NAN, 0.0], [8.0, 0.0], [1.0, 0.0], 14.0, 0.8).is_none()
        );
        assert!(solve_intercept_xy(
            &geom,
            [5.0, 0.0],
            [8.0, 0.0],
            [f64::INFINITY, 0.0],
            14.0,
            0.8
        )
        .is_none());
        assert!(solve_intercept_xy(&geom, [5.0, 0.0], [8.0, 0.0], [1.0, 0.0], 0.0, 0.8).is_none());
        assert!(solve_intercept_xy(&geom, [5.0, 0.0], [8.0, 0.0], [1.0, 0.0], -5.0, 0.8).is_none());
        assert!(
            solve_intercept_xy(&geom, [5.0, 0.0], [8.0, 0.0], [1.0, 0.0], 14.0, f64::NAN).is_none()
        );
    }
}
