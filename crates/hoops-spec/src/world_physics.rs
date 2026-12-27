//! Frozen real-world basketball physics & biomechanics constants (Single Source of Truth).
//!
//! Governance:
//! - Class A (Rules & Equipment): derived from NBA/FIBA official rules and equipment specs.
//! - Class B (Athlete Biomechanics): anchored to NBA Draft Combine + SportVU tracking percentiles
//!   (P5 = attr 35, P50 = attr 65, P99 = attr 95) with natural body-mass inertia coupling.
//! - Frozen: never tuned during G3 calibration; changes require bumping `WORLD_PHYSICS_VERSION`.

/// Monotonic version of the frozen world-physics specification.
pub const WORLD_PHYSICS_VERSION: u16 = 1;

// ---------------------------------------------------------------------------
// Class A: World, Court & Equipment Constants (NBA/FIBA Official)
// ---------------------------------------------------------------------------

/// Standard gravitational acceleration (m/s^2).
pub const GRAVITY_M_S2: f64 = 9.80665;

/// Backboard lower edge offset relative to rim plane (m). NBA/FIBA: ~6 in (0.152 m) below rim.
pub const BOARD_BOTTOM_OFFSET_M: f64 = -0.15;

/// Backboard upper edge offset relative to rim plane (m).
/// NBA/FIBA standard 3.5 ft (1.067 m) backboard: 6 in below rim, 36 in (0.914 m) above rim.
pub const BOARD_TOP_OFFSET_M: f64 = 0.914;

/// Normal coefficient of restitution for a regulation basketball on hardwood.
/// NBA/FIBA: dropped from 1.80 m rebounds to 1.24-1.37 m => height ratio ~0.71 => e = sqrt(0.71) ~= 0.84.
pub const BALL_GROUND_RESTITUTION: f64 = 0.84;

/// Tangential speed retention ratio on hardwood bounce.
pub const BALL_GROUND_TANGENTIAL_KEEP: f64 = 0.85;

/// Planar rolling deceleration (m/s^2) of a basketball on dry maple hardwood (mu_r ~= 0.07).
/// Unified SSOT shared by L1 ball integration and feasibility loose-ball projection.
pub const BALL_ROLL_DECEL_M_S2: f64 = 0.70;

/// Packed `[restitution, tangential_keep, roll_decel_m_s2]` for `PhysicsTunables::ball_ground_params`.
pub const BALL_GROUND_PARAMS: [f64; 3] = [
    BALL_GROUND_RESTITUTION,
    BALL_GROUND_TANGENTIAL_KEEP,
    BALL_ROLL_DECEL_M_S2,
];

// ---------------------------------------------------------------------------
// Class B: Biomechanics, Locomotion, Contact & Execution Constants
// ---------------------------------------------------------------------------

/// Peak static friction coefficient between basketball shoes and dry maple hardwood.
pub const MAX_MU_FLOOR: f64 = 1.05;

/// Maximum horizontal speed (m/s) for a legally planted stationary screen (L1/L2/L3 SSOT).
pub const SCREEN_PLANTED_MAX_SPEED_M_S: f64 = 0.45;

/// Physical dribble bounce cadence at 10 Hz (deciseconds):
/// explosive drive (0.4s), normal advance (0.6s), slow probe (0.8s).
pub const DRIBBLE_CADENCE_EXPLOSIVE_DS: u8 = 4;
pub const DRIBBLE_CADENCE_NORMAL_DS: u8 = 6;
pub const DRIBBLE_CADENCE_PROBE_DS: u8 = 8;

/// Base pass speed envelope `[min, max]` (m/s) for half-court chest/skip passes.
pub const PASS_SPEED_MIN_MAX: [f64; 2] = [11.0, 18.5];

/// Full-court outlet / baseball pass speed envelope `[min, max]` (m/s).
pub const PASS_OUTLET_SPEED_MIN_MAX: [f64; 2] = [12.0, 20.0];

/// Pass intercept half-cone angle (rad).
pub const PASS_INTERCEPT_CONE_RAD: f64 = 0.26;

/// Additional horizontal reach allowance (m) beyond `reach_radius_m` for aerial rebound takeoff trigger.
pub const REBOUND_REACH_EXTRA_M: f64 = 0.35;

/// Standard baseline & sideline navigation clearance (m) for inbounds player pathing (L1/L3 SSOT).
pub const NAV_MARGIN_X_M: f64 = 0.55;
pub const NAV_MARGIN_Y_M: f64 = 0.42;

/// Help-defense reaction latency window `[min, max]` (deciseconds at 10 Hz).
pub const HELP_REACTION_DELAY_MIN_MAX_DS: [u16; 2] = [2, 5];

/// Shot release duration (deciseconds at 10 Hz).
pub const SHOT_RELEASE_DURATION_DS: u16 = 3;

/// Legacy compatibility pivot duration (deciseconds at 10 Hz).
pub const PIVOT_ACTION_DURATION_DS: u16 = 3;

/// Nominal off-ball sprint speed bounds `[P5, P99]` (m/s) stored in `PhysicsTunables`.
pub const MAX_OFFBALL_SPEED_MIN_MAX_M_S: [f64; 2] = [6.60, 8.90];

/// Frozen P50 locomotion anisotropy baseline:
/// `[lateral_cap, backward_cap, lateral_acc, backward_acc, base_turn_rate_rad_s, recovery_turn_pen]`.
pub const LOCOMOTION_PARAMS: [f64; 6] = [0.62, 0.56, 0.72, 0.58, 6.0, 0.65];

/// Frozen contact mechanics parameters:
/// `[max_recovery_ticks, shoulder_widen_m, boxout_half_angle_rad, post_anchor_inv_mass_ratio, hip_ride_max_ticks, post_push_m_s]`.
pub const CONTACT_PARAMS: [f64; 6] = [6.0, 0.14, 1.15, 0.55, 8.0, 0.30];

/// Frozen shot wind-up & gather braking parameters:
/// `[layup_windup_ds, dunk_windup_ds, pump_fake_ds, contest_jump_dist_m, gather_brake_decel_m_s2]`.
pub const SHOT_WINDUP_PARAMS: [f64; 5] = [2.0, 3.0, 3.0, 1.30, 9.0];

// ---------------------------------------------------------------------------
// Athlete Percentile Mapping (NBA Combine + SportVU Anchors)
// ---------------------------------------------------------------------------

/// Three-anchor piecewise-linear mapping from `[0..99]` rating to real-world physical units:
/// - `attr = 35` -> `p5`  (NBA heavy-center / floor baseline)
/// - `attr = 65` -> `p50` (NBA median starter/wing)
/// - `attr = 95` -> `p99` (NBA elite outlier)
/// Extrapolated gently outside `[35, 95]` and clamped to `[floor, ceil]`.
#[inline]
pub fn map_attr_percentile(
    attr: u8,
    p5: f64,
    p50: f64,
    p99: f64,
    floor: f64,
    ceil: f64,
) -> f64 {
    let a = f64::from(attr);
    let raw = if a <= 65.0 {
        p5 + (p50 - p5) * ((a - 35.0) / 30.0)
    } else {
        p50 + (p99 - p50) * ((a - 65.0) / 30.0)
    };
    raw.clamp(floor, ceil)
}

/// Natural rotational/linear inertia scaling from player body mass (baseline 98 kg).
/// Heavier frames accelerate and flip hips slightly slower; lighter frames are slightly nimbler.
#[inline]
pub fn body_inertia_scale(weight_kg: f64) -> f64 {
    let mass_ratio = (weight_kg / 98.0).clamp(0.78, 1.35);
    (1.0 / mass_ratio.powf(0.18)).clamp(0.92, 1.05)
}

/// Authoritative off-ball sprint speed (m/s) from `TopSpeed` rating.
#[inline]
pub fn offball_speed_mps(top_speed_attr: u8) -> f64 {
    map_attr_percentile(top_speed_attr, 6.60, 7.70, 8.90, 6.20, 9.20)
}

/// Off-ball sprint speed honoring an optional custom `[min, max]` override in unit tests,
/// while returning exact percentile-anchored speeds under the frozen `[6.60, 8.90]` bounds.
#[inline]
pub fn offball_speed_mps_with_bounds(top_speed_attr: u8, bounds: [f64; 2]) -> f64 {
    let min_v = bounds[0];
    let max_v = bounds[1];
    if (min_v - MAX_OFFBALL_SPEED_MIN_MAX_M_S[0]).abs() < 1.0e-9
        && (max_v - MAX_OFFBALL_SPEED_MIN_MAX_M_S[1]).abs() < 1.0e-9
    {
        offball_speed_mps(top_speed_attr)
    } else {
        let mid_v = min_v + (max_v - min_v) * ((7.70 - 6.60) / (8.90 - 6.60));
        let floor_v = (min_v - 0.40).max(0.5);
        let ceil_v = max_v + 0.30;
        map_attr_percentile(top_speed_attr, min_v, mid_v, max_v, floor_v, ceil_v)
    }
}

/// On-ball dribble drive speed ratio (`× offball_speed`) from `BallHandle` rating.
#[inline]
pub fn drive_speed_ratio(ball_handle_attr: u8) -> f64 {
    map_attr_percentile(ball_handle_attr, 0.72, 0.77, 0.83, 0.68, 0.86)
}

/// Authoritative on-ball driving speed (m/s) from `TopSpeed` and `BallHandle`.
#[inline]
pub fn drive_speed_mps(top_speed_attr: u8, ball_handle_attr: u8) -> f64 {
    offball_speed_mps(top_speed_attr) * drive_speed_ratio(ball_handle_attr)
}

/// Ground propulsion acceleration (m/s^2) from `Acceleration` rating and body weight (kg).
#[inline]
pub fn ground_accel_mps2(accel_attr: u8, weight_kg: f64) -> f64 {
    let base = map_attr_percentile(accel_attr, 5.50, 6.80, 8.40, 5.00, 8.80);
    base * body_inertia_scale(weight_kg)
}

/// Eccentric hardwood braking deceleration (m/s^2), ~1.18x forward acceleration and capped by
/// floor friction (`MAX_MU_FLOOR * GRAVITY_M_S2`).
#[inline]
pub fn ground_decel_mps2(accel_attr: u8, weight_kg: f64) -> f64 {
    (ground_accel_mps2(accel_attr, weight_kg) * 1.18).min(MAX_MU_FLOOR * GRAVITY_M_S2)
}

/// Defensive lateral shuffle speed ratio (`× offball_speed`) from `LateralAgility` rating.
#[inline]
pub fn lateral_cap_ratio(agility_attr: u8) -> f64 {
    map_attr_percentile(agility_attr, 0.56, 0.62, 0.68, 0.52, 0.71)
}

/// Backpedal speed ratio (`× offball_speed`) from `LateralAgility` rating.
#[inline]
pub fn backward_cap_ratio(agility_attr: u8) -> f64 {
    map_attr_percentile(agility_attr, 0.52, 0.56, 0.62, 0.48, 0.65)
}

/// Lateral acceleration ratio (`× ground_accel`) from `LateralAgility` rating.
#[inline]
pub fn lateral_acc_ratio(agility_attr: u8) -> f64 {
    map_attr_percentile(agility_attr, 0.64, 0.72, 0.80, 0.58, 0.84)
}

/// Backward acceleration ratio (`× ground_accel`) from `LateralAgility` rating.
#[inline]
pub fn backward_acc_ratio(agility_attr: u8) -> f64 {
    map_attr_percentile(agility_attr, 0.52, 0.58, 0.64, 0.48, 0.68)
}

/// Hip-flip / facing yaw angular rate (rad/s) from `LateralAgility` and body weight (kg).
#[inline]
pub fn turn_rate_rad_s(agility_attr: u8, weight_kg: f64) -> f64 {
    let base = map_attr_percentile(agility_attr, 4.60, 6.00, 8.20, 4.20, 8.60);
    base * body_inertia_scale(weight_kg)
}

/// Standing (no-step) vertical jump height (m) from `Vertical` rating (NBA Combine No-Step Vert).
#[inline]
pub fn no_step_vert_m(vertical_attr: u8) -> f64 {
    map_attr_percentile(vertical_attr, 0.52, 0.72, 0.94, 0.45, 1.00)
}

/// Running maximum vertical jump height (m) from `Vertical` rating (NBA Combine Max Vert).
#[inline]
pub fn max_vert_m(vertical_attr: u8) -> f64 {
    map_attr_percentile(vertical_attr, 0.65, 0.86, 1.12, 0.58, 1.18)
}

/// Exact vertical takeoff velocity (m/s) to reach peak jump height `height_m` under `GRAVITY_M_S2`.
#[inline]
pub fn takeoff_vz_for_height_m(height_m: f64) -> f64 {
    (2.0 * GRAVITY_M_S2 * height_m.max(0.0)).sqrt()
}

/// Horizontal reach allowance (m) for triggering a `ReboundJump` from player's `reach_radius_m`.
#[inline]
pub fn rebound_reach_m(reach_radius_m: f64) -> f64 {
    reach_radius_m + REBOUND_REACH_EXTRA_M
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_anchors_hit_exact_control_points() {
        assert!((offball_speed_mps(35) - 6.60).abs() < 1e-9);
        assert!((offball_speed_mps(65) - 7.70).abs() < 1e-9);
        assert!((offball_speed_mps(95) - 8.90).abs() < 1e-9);
        assert!((lateral_cap_ratio(35) - 0.56).abs() < 1e-9);
        assert!((lateral_cap_ratio(65) - 0.62).abs() < 1e-9);
        assert!((lateral_cap_ratio(95) - 0.68).abs() < 1e-9);
        assert!((max_vert_m(35) - 0.65).abs() < 1e-9);
        assert!((max_vert_m(65) - 0.86).abs() < 1e-9);
        assert!((max_vert_m(95) - 1.12).abs() < 1e-9);
    }

    #[test]
    fn three_archetype_physical_mismatch_inequalities_hold() {
        // Archetype A: Elite Fast Guard (e.g. De'Aaron Fox: 191cm, 84kg, Spd 95, BH 90, Agi 92, Vert 88)
        let guard_drive = drive_speed_mps(95, 90);
        let guard_max_vert = max_vert_m(88);
        let guard_accel = ground_accel_mps2(95, 84.0);

        // Archetype B: Standard 3D Wing (e.g. Mikal Bridges: 198cm, 95kg, Spd 75, BH 72, Agi 82, Vert 78)
        let wing_offball = offball_speed_mps(75);
        let wing_lateral = wing_offball * lateral_cap_ratio(82);
        let wing_drive = drive_speed_mps(75, 72);

        // Archetype C: Heavy Rim-Protecting Center (e.g. Zubac/Lopez: 213cm, 118kg, Spd 45, Agi 42, Vert 42)
        let center_offball = offball_speed_mps(45);
        let center_lateral = center_offball * lateral_cap_ratio(42);
        let center_max_vert = max_vert_m(42);
        let center_accel = ground_accel_mps2(42, 118.0);

        assert!(
            guard_drive > wing_lateral + 1.0,
            "fast guard drive ({guard_drive:.2}) must beat 3D wing lateral slide ({wing_lateral:.2}) by >1.0 m/s"
        );
        assert!(
            wing_drive > center_lateral + 1.5,
            "wing drive ({wing_drive:.2}) must beat heavy center lateral slide ({center_lateral:.2}) by >1.5 m/s"
        );
        assert!(
            guard_max_vert > 0.90 && center_max_vert < 0.72,
            "vertical range must separate elite guard ({guard_max_vert:.2}m) from heavy center ({center_max_vert:.2}m)"
        );
        assert!(
            guard_accel > center_accel + 2.0,
            "first-step acceleration must separate guard ({guard_accel:.2}) from heavy center ({center_accel:.2})"
        );
    }
}
