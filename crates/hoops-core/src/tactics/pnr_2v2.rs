//! Phase 3 pure 2v2 pick-and-roll (PnR) geometry, public coverage observation,
//! and offense-defense game-theory primitives.
//!
//! Strictly deterministic (`libm`), zero heap allocation, and bounded strictly to
//! public court observations (positions, velocities, body orientation, court geometry,
//! and public physical/skill profiles). Never reads private `TeamDefensePlan`.

use crate::config_ir::{AttrIdx, CompiledPlayerSnapshot};
use crate::enums::PnrCoverageKind;
use crate::physics::CourtGeometry;
use crate::state::PlayerRuntimeState;

/// 2v2 PnR defensive coverage inferred strictly from public court geometry,
/// kinematics, and public physical/skill attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ObservedPnrCoverage {
    #[default]
    None,
    Drop,
    Under,
    HedgeOrBlitz,
    Switch,
    FightOver,
}

impl ObservedPnrCoverage {
    /// Stable lowercase tag for diagnostics and JSON serialization.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Drop => "drop",
            Self::Under => "under",
            Self::HedgeOrBlitz => "hedge_or_blitz",
            Self::Switch => "switch",
            Self::FightOver => "fight_over",
        }
    }

    /// Maps into legacy `Option<PnrCoverageKind>` for existing sidecar & play-graph
    /// compatibility without breaking frozen wire formats.
    #[inline]
    pub const fn to_legacy_pnr_coverage(self) -> Option<PnrCoverageKind> {
        match self {
            Self::None | Self::FightOver => None,
            Self::Drop | Self::Under => Some(PnrCoverageKind::Drop),
            Self::HedgeOrBlitz => Some(PnrCoverageKind::HighShowAndRecover),
            Self::Switch => Some(PnrCoverageKind::Switch),
        }
    }

    #[inline]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Publicly observable player snapshot for 2v2 PnR geometry and coverage reading.
#[derive(Debug, Clone, Copy)]
pub struct PublicPnrPlayer {
    pub roster_idx: u8,
    pub x_m: f64,
    pub y_m: f64,
    pub vx_m_s: f64,
    pub vy_m_s: f64,
    pub facing_rad: f64,
    pub height_cm: f64,
    pub top_speed: f64,
    pub lateral_agility: f64,
    pub three_point: f64,
    pub mid_range: f64,
    pub contact_recovery_ticks: u8,
}

impl PublicPnrPlayer {
    #[inline]
    pub fn from_state(
        roster_idx: u8,
        p: &PlayerRuntimeState,
        snap: &CompiledPlayerSnapshot,
    ) -> Self {
        Self {
            roster_idx,
            x_m: p.x_m,
            y_m: p.y_m,
            vx_m_s: p.vx_m_s,
            vy_m_s: p.vy_m_s,
            facing_rad: p.facing_rad,
            height_cm: snap.physical.height_cm,
            top_speed: f64::from(snap.attributes[AttrIdx::TopSpeed]),
            lateral_agility: f64::from(snap.attributes[AttrIdx::LateralAgility]),
            three_point: f64::from(snap.attributes[AttrIdx::ThreePoint]),
            mid_range: f64::from(snap.attributes[AttrIdx::MidRange]),
            contact_recovery_ticks: p.contact_recovery_ticks,
        }
    }
}

/// Computed blocking-normal screen geometry, shoulder-rub tangent, and seal quality.
#[derive(Debug, Clone, Copy)]
pub struct PnrScreenGeometry {
    /// Ideal screen anchor on the chase defender's outer hip.
    pub anchor_xy: (f64, f64),
    /// Unit normal pointing from the screen anchor toward the chase defender's approach.
    pub blocking_normal: (f64, f64),
    /// Ideal screener facing angle (`atan2(normal.y, normal.x)`).
    pub ideal_facing_rad: f64,
    /// Matched shoulder-rub tangent point (~1.02 m off screener's hip) for the handler.
    pub shoulder_rub_xy: (f64, f64),
    /// Quality `[0.0, 1.0]` of the actual screener position & orientation sealing the pursuit line.
    pub angle_quality: f64,
}

/// Unified, double-counting-free 2v2 PnR read for the ball handler.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pnr2v2Read {
    pub observed_coverage: ObservedPnrCoverage,
    pub screener_roster: Option<u8>,
    /// Quality `[0.0, 1.0]` of the screen angle sealing the chase defender.
    pub screen_angle_quality: f64,
    /// Openness advantage of the screener/roller relative to nearest defender (meters).
    pub roller_advantage_m: f64,
    /// Rounded `roller_advantage_m * 100` clamped to `i16` for diagnostics.
    pub roller_advantage_cm: i16,
    /// Signed mismatch score `[-1.0, 1.0]`: `> 0` small-vs-big speed edge, `< 0` big-vs-small size edge.
    pub switch_mismatch_score: f64,
    /// Unified PnR adjustment for `CandidateAction::Shoot`.
    pub shoot_bonus: f64,
    /// Unified PnR adjustment for `CandidateAction::Drive`.
    pub drive_bonus: f64,
    /// Unified PnR adjustment for `CandidateAction::Pass` to the screener/roller.
    pub pocket_pass_bonus: f64,
}

impl Pnr2v2Read {
    #[inline]
    pub const fn is_active(&self) -> bool {
        self.observed_coverage.is_active()
    }
}

/// Screener release route selected from public court space and observed 2v2 coverage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenerReleaseKind {
    ShortRoll,
    PopOut,
    SwitchSeal,
    CurvedRoll,
}

/// Computes the preferred lateral rub sign (`+1.0` or `-1.0`) around a ball screen,
/// keeping the handler away from the sideline trap when near the boundary.
#[inline]
pub fn choose_screen_rub_sign(
    handler_xy: (f64, f64),
    screener_xy: (f64, f64),
    half_width_m: f64,
) -> f64 {
    let mut rub_sign = if (screener_xy.1 - handler_xy.1).abs() > 0.15 {
        (screener_xy.1 - handler_xy.1).signum()
    } else if screener_xy.1.abs() > 1.0e-6 {
        screener_xy.1.signum()
    } else if handler_xy.0 >= 0.0 {
        1.0
    } else {
        -1.0
    };
    if half_width_m - screener_xy.1.abs() < 2.2 {
        rub_sign = if screener_xy.1 >= 0.0 { -1.0 } else { 1.0 };
    }
    rub_sign
}

/// Computes the physical blocking-normal screen anchor, ideal facing, handler
/// shoulder-rub tangent, and actual `angle_quality` `[0.0, 1.0]`.
#[allow(clippy::too_many_arguments)]
pub fn compute_ball_screen_geometry(
    handler_xy: (f64, f64),
    screener_xy: (f64, f64),
    screener_facing_rad: f64,
    chase_def_xy: (f64, f64),
    rim_xy: (f64, f64),
    rub_sign: f64,
) -> PnrScreenGeometry {
    let to_rim_x = rim_xy.0 - handler_xy.0;
    let to_rim_y = rim_xy.1 - handler_xy.1;
    let rim_len = libm::hypot(to_rim_x, to_rim_y).max(0.25);
    let ur_x = to_rim_x / rim_len;
    let ur_y = to_rim_y / rim_len;

    // Lateral unit vector perpendicular to the handler-to-rim line on the rub side.
    // Multiplying by `attack_dir` keeps exact 180-deg Home/Away symmetry at all angles (including baseline/corner).
    let attack_dir = if rim_xy.0 >= 0.0 { 1.0 } else { -1.0 };
    let lat_x = -ur_y * rub_sign * attack_dir;
    let lat_y = ur_x * rub_sign * attack_dir;

    // Intended handler drive tangent coming off the screen.
    let raw_dx = 0.72 * ur_x + 0.69 * lat_x;
    let raw_dy = 0.72 * ur_y + 0.69 * lat_y;
    let d_len = libm::hypot(raw_dx, raw_dy).max(1.0e-6);
    let drive_ux = raw_dx / d_len;
    let drive_uy = raw_dy / d_len;

    // Vector from handler to chase defender.
    let hd_x = chase_def_xy.0 - handler_xy.0;
    let hd_y = chase_def_xy.1 - handler_xy.1;
    let hd_len = libm::hypot(hd_x, hd_y).max(0.25);
    let hd_ux = hd_x / hd_len;
    let hd_uy = hd_y / hd_len;

    // Ideal screen anchor sits on the chase defender's outer hip along the blocking normal.
    let mut ax = chase_def_xy.0 + 0.66 * lat_x - 0.14 * hd_ux;
    let mut ay = chase_def_xy.1 + 0.66 * lat_y - 0.14 * hd_uy;
    // Maintain safe body separation (>= 1.28 m) from handler center.
    let ha_x = ax - handler_xy.0;
    let ha_y = ay - handler_xy.1;
    let ha_len = libm::hypot(ha_x, ha_y);
    if ha_len < 1.28 {
        if ha_len > 1.0e-4 {
            ax = handler_xy.0 + (ha_x / ha_len) * 1.28;
            ay = handler_xy.1 + (ha_y / ha_len) * 1.28;
        } else {
            ax = handler_xy.0 + lat_x * 1.28;
            ay = handler_xy.1 + lat_y * 1.28;
        }
    }

    // Blocking normal points from anchor toward chase defender's approach.
    let bn_x = chase_def_xy.0 - ax;
    let bn_y = chase_def_xy.1 - ay;
    let bn_len = libm::hypot(bn_x, bn_y).max(1.0e-6);
    let blocking_normal = (bn_x / bn_len, bn_y / bn_len);
    let ideal_facing_rad = libm::atan2(blocking_normal.1, blocking_normal.0);

    // Shoulder-rub tangent ~1.02 m off the screener's actual position along drive + rub normal.
    let shoulder_rub_xy = (
        screener_xy.0 + 0.72 * drive_ux + 0.74 * lat_x,
        screener_xy.1 + 0.72 * drive_uy + 0.74 * lat_y,
    );

    // Evaluate actual screen angle quality against the chase defender's pursuit segment
    // from `chase_def_xy` to the handler's exit point `handler_xy + 1.35 * drive_u`.
    let exit_x = handler_xy.0 + 1.35 * drive_ux;
    let exit_y = handler_xy.1 + 1.35 * drive_uy;
    let px = exit_x - chase_def_xy.0;
    let py = exit_y - chase_def_xy.1;
    let p_len = libm::hypot(px, py).max(0.25);
    let p_ux = px / p_len;
    let p_uy = py / p_len;

    let ds_x = screener_xy.0 - chase_def_xy.0;
    let ds_y = screener_xy.1 - chase_def_xy.1;
    let proj_t = (ds_x * p_ux + ds_y * p_uy) / p_len;
    let perp_dist = libm::fabs(ds_x * p_uy - ds_y * p_ux);

    let perp_score = (1.0 - (perp_dist - 0.38).max(0.0) / 0.95).clamp(0.0, 1.0);
    let along_pen = ((0.10 - proj_t).max(0.0) / 0.35) + ((proj_t - 0.92).max(0.0) / 0.35);
    let along_score = (1.0 - along_pen).clamp(0.0, 1.0);
    let pos_seal = perp_score * along_score;

    // Facing width factor: presenting broad chest/shoulders perpendicular to pursuit line.
    let face_dot =
        libm::fabs(libm::cos(screener_facing_rad) * p_ux + libm::sin(screener_facing_rad) * p_uy);
    let face_factor = 0.55 + 0.45 * face_dot;
    let angle_quality = (pos_seal * (0.65 + 0.35 * face_factor)).clamp(0.0, 1.0);

    PnrScreenGeometry {
        anchor_xy: (ax, ay),
        blocking_normal,
        ideal_facing_rad,
        shoulder_rub_xy,
        angle_quality,
    }
}

/// Classifies the observed 2v2 PnR coverage strictly from public court state
/// (positions, velocities, and public height/speed profiles).
pub fn observe_pnr_coverage_public(
    handler: &PublicPnrPlayer,
    screener: &PublicPnrPlayer,
    defenders: &[Option<PublicPnrPlayer>; 5],
    rim_xy: (f64, f64),
    attack_dir: f64,
) -> (ObservedPnrCoverage, f64, f64) {
    let screen_gap = libm::hypot(screener.x_m - handler.x_m, screener.y_m - handler.y_m);
    if !(0.60..=4.80).contains(&screen_gap) {
        return (ObservedPnrCoverage::None, 0.0, 0.0);
    }

    let mut nearest_def: Option<(PublicPnrPlayer, f64)> = None;
    let mut second_def: Option<(PublicPnrPlayer, f64)> = None;
    let mut nearest_to_screener = f64::INFINITY;
    let mut near_handler_count = 0usize;
    let mut near_screen_count = 0usize;
    let mut has_deep_drop = false;
    let mut has_high_hedge = false;

    for def in defenders.iter().flatten() {
        let d_h = libm::hypot(def.x_m - handler.x_m, def.y_m - handler.y_m);
        let d_s = libm::hypot(def.x_m - screener.x_m, def.y_m - screener.y_m);
        if d_s < nearest_to_screener {
            nearest_to_screener = d_s;
        }
        if nearest_def.is_none_or(|(_, best_d)| d_h < best_d) {
            second_def = nearest_def;
            nearest_def = Some((*def, d_h));
        } else if second_def.is_none_or(|(_, sec_d)| d_h < sec_d) {
            second_def = Some((*def, d_h));
        }
        if d_h <= 1.85 && (d_s > 1.05 || d_h <= d_s + 0.60) {
            near_handler_count += 1;
        }
        if d_s <= 2.30 && d_h > 1.65 {
            near_screen_count += 1;
        }
    }

    let Some((chase, chase_d)) = nearest_def else {
        return (ObservedPnrCoverage::None, 0.0, 0.0);
    };

    // Inspect all non-chase defenders for Drop vs High Hedge/Show.
    for def in defenders.iter().flatten() {
        if def.roster_idx == chase.roster_idx {
            continue;
        }
        let d_h = libm::hypot(def.x_m - handler.x_m, def.y_m - handler.y_m);
        let d_s = libm::hypot(def.x_m - screener.x_m, def.y_m - screener.y_m);
        let depth = (def.x_m - screener.x_m) * attack_dir;
        if (1.45..=4.60).contains(&depth) && (def.y_m - screener.y_m).abs() <= 2.60 {
            has_deep_drop = true;
        }
        if depth <= 0.30 && d_h <= 2.35 && (d_s > 0.95 || d_h <= 1.85) {
            has_high_hedge = true;
        }
    }

    let roller_adv_m = if nearest_to_screener.is_finite() {
        (nearest_to_screener - 1.25).clamp(-1.5, 6.0)
    } else {
        0.0
    };

    // Public physical/speed mismatch between handler and nearest defender.
    let height_diff = chase.height_cm - handler.height_cm; // > 0 => bigger defender on smaller handler
    let speed_edge = (handler.top_speed - chase.top_speed) * 0.55
        + (handler.lateral_agility - chase.lateral_agility) * 0.45;
    let switch_mismatch_score = if height_diff >= 8.0 || speed_edge >= 9.0 {
        (((height_diff / 18.0).clamp(0.0, 1.0) * 0.55)
            + ((speed_edge / 22.0).clamp(0.0, 1.0) * 0.45))
            .clamp(0.0, 1.0)
    } else if height_diff <= -8.0 {
        -((-height_diff) / 18.0).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 1. Hedge / Blitz: two defenders on the ball or second defender showing high at screen level.
    if near_handler_count >= 2 || (chase_d <= 2.35 && has_high_hedge) {
        return (
            ObservedPnrCoverage::HedgeOrBlitz,
            roller_adv_m,
            switch_mismatch_score,
        );
    }

    // 2. Under: chase defender slides rim-side underneath the screen, leaving shooting space above.
    let screen_rim_d = libm::hypot(rim_xy.0 - screener.x_m, rim_xy.1 - screener.y_m);
    let chase_rim_d = libm::hypot(rim_xy.0 - chase.x_m, rim_xy.1 - chase.y_m);
    let chase_depth_below_screen = (chase.x_m - screener.x_m) * attack_dir;
    let chase_on_rim_side =
        chase_depth_below_screen >= 0.25 || (screen_rim_d - chase_rim_d) >= 0.35;
    // Velocity moving toward rim-side underneath the screen.
    let to_rim_ux = (rim_xy.0 - chase.x_m) / chase_rim_d.max(0.25);
    let to_rim_uy = (rim_xy.1 - chase.y_m) / chase_rim_d.max(0.25);
    let moving_under = chase.vx_m_s * to_rim_ux + chase.vy_m_s * to_rim_uy > 0.8;
    if chase_on_rim_side && (chase_d >= 1.45 || (chase_d >= 1.25 && moving_under)) {
        return (
            ObservedPnrCoverage::Under,
            roller_adv_m,
            switch_mismatch_score,
        );
    }

    // 3. Switch: nearest defender is closely guarding handler while another defender covers
    //    the screener without dropping deep, AND either mismatch is evident or switch separation holds.
    let second_near_screen = second_def.is_some_and(|(sec, _)| {
        libm::hypot(sec.x_m - screener.x_m, sec.y_m - screener.y_m) <= 2.40
    });
    let big_switched_on_handler =
        chase_d <= 2.15 && (height_diff.abs() >= 9.0 || speed_edge >= 10.0);
    if chase_d <= 2.15
        && !has_deep_drop
        && (near_screen_count >= 1 || second_near_screen)
        && (big_switched_on_handler || screen_gap >= 2.05)
    {
        return (
            ObservedPnrCoverage::Switch,
            roller_adv_m,
            switch_mismatch_score,
        );
    }

    // 4. Drop: big defender sagging deep in rim-protection depth behind the screen.
    if has_deep_drop {
        return (
            ObservedPnrCoverage::Drop,
            roller_adv_m,
            switch_mismatch_score,
        );
    }

    // 5. FightOver: chase defender tightly attached on top of the screen.
    if chase_d <= 1.85 {
        return (
            ObservedPnrCoverage::FightOver,
            roller_adv_m,
            switch_mismatch_score,
        );
    }

    (
        ObservedPnrCoverage::None,
        roller_adv_m,
        switch_mismatch_score,
    )
}

/// Evaluates the full 2v2 PnR read for the ball handler (pure, deterministic, zero-alloc).
/// Produces unified, double-counting-free scoring bonuses for Shoot, Drive, and Pass-to-Screener.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_pnr_2v2_read(
    handler: &PublicPnrPlayer,
    screener: Option<&PublicPnrPlayer>,
    defenders: &[Option<PublicPnrPlayer>; 5],
    geom: &CourtGeometry,
    attack_dir: f64,
    dist_rim_m: f64,
    is_three: bool,
    shot_window_clear: bool,
    projected_c_geom: f64,
    screen_engaged_or_ready: bool,
) -> Pnr2v2Read {
    let Some(scr) = screener else {
        return Pnr2v2Read::default();
    };
    let rim_xy = geom.rim_xy(attack_dir);
    let (observed_coverage, roller_advantage_m, switch_mismatch_score) =
        observe_pnr_coverage_public(handler, scr, defenders, rim_xy, attack_dir);

    // Find nearest defender to handler to compute screen angle quality.
    let chase_xy = defenders
        .iter()
        .flatten()
        .min_by(|a, b| {
            let da = libm::hypot(a.x_m - handler.x_m, a.y_m - handler.y_m);
            let db = libm::hypot(b.x_m - handler.x_m, b.y_m - handler.y_m);
            da.total_cmp(&db)
        })
        .map_or((handler.x_m + attack_dir * 1.1, handler.y_m), |d| {
            (d.x_m, d.y_m)
        });

    let rub_sign = choose_screen_rub_sign(
        (handler.x_m, handler.y_m),
        (scr.x_m, scr.y_m),
        geom.half_width_m,
    );
    let scr_geom = compute_ball_screen_geometry(
        (handler.x_m, handler.y_m),
        (scr.x_m, scr.y_m),
        scr.facing_rad,
        chase_xy,
        rim_xy,
        rub_sign,
    );

    let roller_advantage_cm = (roller_advantage_m * 100.0)
        .round()
        .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;

    if !observed_coverage.is_active() && !screen_engaged_or_ready {
        return Pnr2v2Read {
            observed_coverage,
            screener_roster: Some(scr.roster_idx),
            screen_angle_quality: scr_geom.angle_quality,
            roller_advantage_m,
            roller_advantage_cm,
            switch_mismatch_score,
            shoot_bonus: 0.0,
            drive_bonus: 0.0,
            pocket_pass_bonus: 0.0,
        };
    }

    let shoot_skill = if is_three {
        ((handler.three_point - 62.0) / 35.0).clamp(0.0, 1.0)
    } else {
        ((handler.mid_range - 62.0) / 35.0).clamp(0.0, 1.0)
    };
    let open_window = shot_window_clear || projected_c_geom < 0.30;
    let floater_zone = (2.2..=5.4).contains(&dist_rim_m);
    let roller_open_factor = (roller_advantage_m / 2.0).clamp(0.0, 1.0);

    // Check if screener enjoys a big-vs-small size mismatch after a Switch.
    let screener_def_height = defenders
        .iter()
        .flatten()
        .min_by(|a, b| {
            let da = libm::hypot(a.x_m - scr.x_m, a.y_m - scr.y_m);
            let db = libm::hypot(b.x_m - scr.x_m, b.y_m - scr.y_m);
            da.total_cmp(&db)
        })
        .map_or(scr.height_cm, |d| d.height_cm);
    let screener_size_edge = ((scr.height_cm - screener_def_height - 6.0) / 14.0).clamp(0.0, 1.0);

    let (shoot_bonus, drive_bonus, pocket_pass_bonus) = match observed_coverage {
        ObservedPnrCoverage::Under => {
            // Chase defender went underneath: pull-up 3 / mid-range above the screen is the prime read.
            let sb = if open_window {
                0.30 + 0.20 * shoot_skill
            } else {
                0.10 * shoot_skill
            };
            let db = 0.05;
            let pb = 0.10 * roller_open_factor;
            (sb, db, pb)
        }
        ObservedPnrCoverage::Drop => {
            // Big dropped deep: pull-up / floater when open, or downhill probe into the pocket.
            let sb = if open_window {
                if floater_zone {
                    0.26 + 0.14 * shoot_skill
                } else {
                    0.22 + 0.18 * shoot_skill
                }
            } else {
                0.0
            };
            let db = 0.22 + 0.10 * scr_geom.angle_quality;
            let pb = 0.18 * roller_open_factor;
            (sb, db, pb)
        }
        ObservedPnrCoverage::HedgeOrBlitz => {
            // Two defenders on the ball / high show: punish with short-roll pocket pass, avoid forced jumper or drive into trap.
            let sb = -0.14;
            let db = -0.18;
            let pb = if roller_advantage_m > 0.15 {
                0.44 + 0.20 * roller_open_factor
            } else {
                0.24
            };
            (sb, db, pb)
        }
        ObservedPnrCoverage::Switch => {
            // Switch read: small-vs-big attacks off the dribble; big-vs-small shoots over or feeds screener seal.
            let small_vs_big = switch_mismatch_score.max(0.0);
            let big_vs_small = (-switch_mismatch_score).max(0.0);
            let sb = if big_vs_small > 0.15 && projected_c_geom < 0.42 {
                0.18 * big_vs_small
            } else {
                0.0
            };
            let db = 0.18 + 0.26 * small_vs_big;
            let pb = 0.24 * screener_size_edge + 0.10 * roller_open_factor;
            (sb, db, pb)
        }
        ObservedPnrCoverage::FightOver => {
            // Chase defender fighting over top: attack downhill scaled by screen angle seal.
            let sb = if open_window { 0.12 * shoot_skill } else { 0.0 };
            let db = 0.14 + 0.18 * scr_geom.angle_quality;
            let pb = 0.14 * roller_open_factor;
            (sb, db, pb)
        }
        ObservedPnrCoverage::None => (0.0, 0.0, 0.0),
    };

    Pnr2v2Read {
        observed_coverage,
        screener_roster: Some(scr.roster_idx),
        screen_angle_quality: scr_geom.angle_quality,
        roller_advantage_m,
        roller_advantage_cm,
        switch_mismatch_score,
        shoot_bonus,
        drive_bonus,
        pocket_pass_bonus,
    }
}

/// Computes the screener's release destination (Short-Roll / Pop / Switch-Seal / Curved-Roll)
/// strictly from public court observations and the screener's public shooting/tendency profile.
#[allow(clippy::too_many_arguments)]
pub fn compute_screener_release_target(
    observed: ObservedPnrCoverage,
    screener_xy: (f64, f64),
    handler_xy: (f64, f64),
    rim_xy: (f64, f64),
    attack_dir: f64,
    screener_three_attr: u8,
    pnr_roll_vs_pop: f64,
    paint_occupied: bool,
    screener_size_advantage_cm: f64,
) -> (ScreenerReleaseKind, (f64, f64), f64) {
    match observed {
        ObservedPnrCoverage::HedgeOrBlitz => {
            // Short-roll pocket near the nail / free-throw line extended for immediate pocket pass.
            let pocket_y = (handler_xy.1 * 0.28).clamp(-1.6, 1.6);
            (
                ScreenerReleaseKind::ShortRoll,
                (rim_xy.0 - attack_dir * 4.35, pocket_y),
                0.80,
            )
        }
        ObservedPnrCoverage::Drop
            if screener_three_attr >= 76 && (pnr_roll_vs_pop < 0.55 || paint_occupied) =>
        {
            let pop_y = if screener_xy.1 >= 0.0 { 3.4 } else { -3.4 };
            (
                ScreenerReleaseKind::PopOut,
                (rim_xy.0 - attack_dir * 7.45, pop_y),
                0.72,
            )
        }
        ObservedPnrCoverage::Switch if screener_size_advantage_cm >= 8.0 => {
            let seal_y = if handler_xy.1 >= 0.0 { -1.45 } else { 1.45 };
            (
                ScreenerReleaseKind::SwitchSeal,
                (rim_xy.0 - attack_dir * 2.35, seal_y),
                0.78,
            )
        }
        _ => {
            if screener_three_attr >= 82 && pnr_roll_vs_pop < 0.42 && paint_occupied {
                let pop_y = if screener_xy.1 >= 0.0 { 3.4 } else { -3.4 };
                (
                    ScreenerReleaseKind::PopOut,
                    (rim_xy.0 - attack_dir * 7.50, pop_y),
                    0.70,
                )
            } else {
                let roll_y = if handler_xy.1 >= 0.0 { -2.05 } else { 2.05 };
                (
                    ScreenerReleaseKind::CurvedRoll,
                    (rim_xy.0 - attack_dir * 1.65, roll_y),
                    0.84,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_player(
        roster_idx: u8,
        x_m: f64,
        y_m: f64,
        height_cm: f64,
        top_speed: f64,
        three_point: f64,
    ) -> PublicPnrPlayer {
        PublicPnrPlayer {
            roster_idx,
            x_m,
            y_m,
            vx_m_s: 0.0,
            vy_m_s: 0.0,
            facing_rad: 0.0,
            height_cm,
            top_speed,
            lateral_agility: top_speed,
            three_point,
            mid_range: three_point,
            contact_recovery_ticks: 0,
        }
    }

    #[test]
    fn screen_angle_quality_separates_blocking_normal_from_skewed_position() {
        let handler = (6.0, 0.0);
        let chase = (7.1, 0.0);
        let rim = (12.75, 0.0);
        let ideal = compute_ball_screen_geometry(handler, (7.0, 0.75), 0.0, chase, rim, 1.0);
        let good = compute_ball_screen_geometry(
            handler,
            ideal.anchor_xy,
            ideal.ideal_facing_rad,
            chase,
            rim,
            1.0,
        );
        let bad = compute_ball_screen_geometry(handler, (5.2, -1.8), 1.57, chase, rim, 1.0);
        assert!(
            good.angle_quality > 0.70,
            "aligned screen should have high angle quality, got {}",
            good.angle_quality
        );
        assert!(
            bad.angle_quality < 0.20,
            "skewed/off-line screen should have low angle quality, got {}",
            bad.angle_quality
        );
    }

    #[test]
    fn public_coverage_distinguishes_under_drop_hedge_and_switch() {
        let rim = (12.75, 0.0);
        let handler = mk_player(0, 6.0, 0.0, 191.0, 88.0, 88.0);
        let screener = mk_player(4, 7.2, 0.7, 211.0, 68.0, 78.0);

        // Under: chase slides below screen toward rim, leaving > 1.5 m cushion above.
        let under_defs = [
            Some(mk_player(15, 7.8, 0.1, 192.0, 85.0, 75.0)),
            Some(mk_player(19, 9.6, 0.6, 212.0, 66.0, 60.0)),
            None,
            None,
            None,
        ];
        let (cov_u, _, _) = observe_pnr_coverage_public(&handler, &screener, &under_defs, rim, 1.0);
        assert_eq!(cov_u, ObservedPnrCoverage::Under);

        // Drop: chase tight on handler, big deep in paint.
        let drop_defs = [
            Some(mk_player(15, 7.0, 0.0, 192.0, 85.0, 75.0)),
            Some(mk_player(19, 9.8, 0.5, 212.0, 66.0, 60.0)),
            None,
            None,
            None,
        ];
        let (cov_d, _, _) = observe_pnr_coverage_public(&handler, &screener, &drop_defs, rim, 1.0);
        assert_eq!(cov_d, ObservedPnrCoverage::Drop);

        // Hedge/Blitz: big steps high to screen level near handler.
        let hedge_defs = [
            Some(mk_player(15, 7.0, 0.0, 192.0, 85.0, 75.0)),
            Some(mk_player(19, 7.3, 1.2, 212.0, 66.0, 60.0)),
            None,
            None,
            None,
        ];
        let (cov_h, roll_adv, _) =
            observe_pnr_coverage_public(&handler, &screener, &hedge_defs, rim, 1.0);
        assert_eq!(cov_h, ObservedPnrCoverage::HedgeOrBlitz);
        assert!(roll_adv > -0.8);

        // Switch: slower big takes handler, guard stays on screener.
        let switch_defs = [
            Some(mk_player(19, 7.1, 0.1, 212.0, 66.0, 60.0)),
            Some(mk_player(15, 7.6, 0.9, 192.0, 85.0, 75.0)),
            None,
            None,
            None,
        ];
        let (cov_s, _, mm) =
            observe_pnr_coverage_public(&handler, &screener, &switch_defs, rim, 1.0);
        assert_eq!(cov_s, ObservedPnrCoverage::Switch);
        assert!(
            mm > 0.4,
            "small-vs-big mismatch should be positive, got {mm}"
        );
    }

    #[test]
    fn ball_screen_rub_sign_and_geometry_are_exact_180_symmetric() {
        let rim_h = (12.75, 0.0);
        let rim_a = (-12.75, 0.0);
        let half_w = 7.62;
        for &(hx, hy, sx, sy, dx, dy) in &[
            (6.0, 3.2, 7.8, 1.4, 7.2, 2.7),
            (6.0, 0.0, 7.8, 0.0, 7.2, 0.0),
            (11.8, -6.2, 10.6, -5.0, 11.4, -5.5),
        ] {
            let rub_h = choose_screen_rub_sign((hx, hy), (sx, sy), half_w);
            let rub_a = choose_screen_rub_sign((-hx, -hy), (-sx, -sy), half_w);
            let g_h = compute_ball_screen_geometry((hx, hy), (sx, sy), 0.2, (dx, dy), rim_h, rub_h);
            let g_a = compute_ball_screen_geometry(
                (-hx, -hy),
                (-sx, -sy),
                0.2 + core::f64::consts::PI,
                (-dx, -dy),
                rim_a,
                rub_a,
            );
            assert!(
                (g_h.anchor_xy.0 + g_a.anchor_xy.0).abs() < 1.0e-9
                    && (g_h.anchor_xy.1 + g_a.anchor_xy.1).abs() < 1.0e-9,
                "anchor_xy must be 180-deg symmetric: home={:?}, away={:?}",
                g_h.anchor_xy,
                g_a.anchor_xy
            );
            assert!(
                (g_h.shoulder_rub_xy.0 + g_a.shoulder_rub_xy.0).abs() < 1.0e-9
                    && (g_h.shoulder_rub_xy.1 + g_a.shoulder_rub_xy.1).abs() < 1.0e-9,
                "shoulder_rub_xy must be 180-deg symmetric"
            );
            assert!(
                (g_h.angle_quality - g_a.angle_quality).abs() < 1.0e-9,
                "angle_quality must be 180-deg symmetric"
            );
        }
    }
}
