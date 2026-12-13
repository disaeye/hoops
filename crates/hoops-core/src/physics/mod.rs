use crate::model::{
    AuditGroundTruthRecord, CcdSubSegment, BALL_RADIUS_M, GRAVITY_M_S2, RIM_RADIUS_M,
};
use crate::{config_ir::*, enums::*};

pub mod pass;
pub mod projectile;
pub mod shot;

pub const MAX_DEPN_SWEEPS: usize = 128;
pub const MAX_OUTER_RELIN: usize = 4;
pub const MAX_DYKSTRA_INNER: usize = 128;
pub const MAX_CCD_TOI_PASSES: usize = 32;
pub const MAX_SURFACE_LOCK_ITERS: usize = 64;
pub const MAX_CCD_ACTORS: usize = 10;
/// All unordered player-circle constraints among the ten on-court actors.
pub const MAX_PLAYER_CIRCLE_PAIRS: usize = MAX_CCD_ACTORS * (MAX_CCD_ACTORS - 1) / 2;
/// Maximum unique opposing-team pairs among two five-player lineups.
pub const MAX_CONTACT_PAIRS_PER_TICK: usize = 25;
pub const SOR_OMEGA: f64 = 1.65;
pub const EPS_SEP_M: f64 = 1.0e-4;
pub const EPS_CONVERGED_M: f64 = 1.0e-6;

/// Parameterized SI court geometry (§7.1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CourtGeometry {
    pub half_length_m: f64,
    pub half_width_m: f64,
    pub rim_offset_m: f64,
    pub rim_height_m: f64,
    pub three_arc_radius_m: f64,
    pub corner_three_dist_m: f64,
    pub paint_width_m: f64,
    pub paint_length_m: f64,
    pub restricted_area_radius_m: f64,
    pub oob_runoff_m: f64,
}

impl CourtGeometry {
    pub fn from_rules(rules: &CourtRules) -> Self {
        Self {
            half_length_m: rules.length_m * 0.5,
            half_width_m: rules.width_m * 0.5,
            rim_offset_m: rules.rim_offset_m,
            rim_height_m: rules.rim_height_m,
            three_arc_radius_m: rules.three_arc_radius_m,
            corner_three_dist_m: rules.corner_three_dist_m,
            paint_width_m: rules.paint_width_m,
            paint_length_m: rules.paint_length_m,
            restricted_area_radius_m: rules.restricted_area_radius_m,
            oob_runoff_m: rules.oob_runoff_m,
        }
    }

    #[inline]
    pub fn rim_xy(&self, attack_dir: f64) -> (f64, f64) {
        (attack_dir * (self.half_length_m - self.rim_offset_m), 0.0)
    }

    #[inline]
    pub fn dist_to_rim(&self, x_m: f64, y_m: f64, attack_dir: f64) -> f64 {
        let (rx, ry) = self.rim_xy(attack_dir);
        libm::hypot(x_m - rx, y_m - ry)
    }

    #[inline]
    pub fn is_three_pointer(&self, x_m: f64, y_m: f64, attack_dir: f64) -> bool {
        let (rx, ry) = self.rim_xy(attack_dir);
        let dx_from_endline = self.half_length_m - x_m * attack_dir;
        let corner_break_dx = self.rim_offset_m
            + libm::sqrt(
                (self.three_arc_radius_m * self.three_arc_radius_m
                    - self.corner_three_dist_m * self.corner_three_dist_m)
                    .max(0.0),
            );
        if dx_from_endline <= corner_break_dx {
            libm::fabs(y_m) >= self.corner_three_dist_m
        } else {
            libm::hypot(x_m - rx, y_m - ry) >= self.three_arc_radius_m
        }
    }

    #[inline]
    pub fn shot_zone(&self, x_m: f64, y_m: f64, attack_dir: f64) -> u8 {
        if self.is_three_pointer(x_m, y_m, attack_dir) {
            let dx_from_endline = self.half_length_m - x_m * attack_dir;
            if dx_from_endline <= 4.3 && libm::fabs(y_m) >= self.corner_three_dist_m {
                3 // Corner3
            } else {
                4 // AboveBreak3
            }
        } else {
            let d = self.dist_to_rim(x_m, y_m, attack_dir);
            if d <= 2.4384 {
                0 // Rim
            } else if d <= 4.5 {
                1 // ShortMid
            } else {
                2 // LongMid
            }
        }
    }

    #[inline]
    pub fn is_in_paint(&self, x_m: f64, y_m: f64, attack_dir: f64, extend_oob_m: f64) -> bool {
        let endline_x = attack_dir * self.half_length_m;
        let ft_line_x = attack_dir * (self.half_length_m - self.paint_length_m);
        let min_x = endline_x.min(ft_line_x) - if attack_dir < 0.0 { extend_oob_m } else { 0.0 };
        let max_x = endline_x.max(ft_line_x) + if attack_dir > 0.0 { extend_oob_m } else { 0.0 };
        let half_w = self.paint_width_m * 0.5;
        x_m >= min_x && x_m <= max_x && libm::fabs(y_m) <= half_w
    }

    pub fn footprint_intersects_paint(
        &self,
        x_m: f64,
        y_m: f64,
        attack_dir: f64,
        extend_oob_m: f64,
        radius_m: f64,
    ) -> bool {
        let forward = x_m * attack_dir;
        let closest_x = forward.clamp(
            self.half_length_m - self.paint_length_m,
            self.half_length_m + extend_oob_m,
        );
        let half_width = self.paint_width_m * 0.5;
        let closest_y = y_m.clamp(-half_width, half_width);
        let dx = closest_x - forward;
        let dy = closest_y - y_m;
        dx * dx + dy * dy <= radius_m * radius_m
    }

    /// 罚球抢板槽位的横向中心：NBA/FIBA 的卡位块都画在限制区内，球员身体中心取
    /// 限制区边缘向内 0.45 m（脚可踩线但不越出），与球员体重无关。
    #[inline]
    pub fn free_throw_lane_slot_y(&self) -> f64 {
        self.paint_width_m * 0.5 - 0.45
    }

    /// 罚球抢板槽位的合法占位区：限制区两侧沿边缘向外 0.45 m 的带状区域，
    /// 前后介于罚球线（含 0.15 m 踩线容差）与端线之间。判定只用站位几何，不用身体半径，
    /// 否则轻体重球员站在正确槽位会被误判为离开槽位（ISS-011）。
    pub fn lane_space_contains(&self, x_m: f64, y_m: f64, attack_dir: f64) -> bool {
        let forward = x_m * attack_dir;
        let ft_line_x = self.half_length_m - self.paint_length_m;
        forward >= ft_line_x - 0.15
            && forward <= self.half_length_m + 0.3
            && libm::fabs(y_m) <= self.paint_width_m * 0.5 + 0.45
    }

    #[inline]
    pub fn is_in_restricted_area(&self, x_m: f64, y_m: f64, attack_dir: f64) -> bool {
        self.dist_to_rim(x_m, y_m, attack_dir) <= self.restricted_area_radius_m
    }

    #[inline]
    pub fn is_in_ldb(&self, x_m: f64, y_m: f64, attack_dir: f64) -> bool {
        let dx_from_endline = self.half_length_m - x_m * attack_dir;
        dx_from_endline >= 0.0
            && dx_from_endline <= self.paint_length_m
            && libm::fabs(y_m) <= 3.9624
    }

    #[inline]
    pub fn ball_has_entered_frontcourt(&self, ball_x_m: f64, attack_dir: f64) -> bool {
        ball_x_m * attack_dir > -BALL_RADIUS_M
    }

    #[inline]
    pub fn team_control_is_in_frontcourt(
        &self,
        player_x_m: f64,
        player_facing_rad: f64,
        foot_half_stance_m: f64,
        ball_x_m: f64,
        attack_dir: f64,
    ) -> bool {
        let foot_offset_x = libm::fabs(libm::sin(player_facing_rad)) * foot_half_stance_m;
        let first_foot_front = (player_x_m - foot_offset_x) * attack_dir > 0.0;
        let second_foot_front = (player_x_m + foot_offset_x) * attack_dir > 0.0;
        first_foot_front && second_foot_front && ball_x_m * attack_dir > BALL_RADIUS_M
    }

    #[inline]
    pub fn team_control_touches_backcourt(
        &self,
        player_x_m: f64,
        player_facing_rad: f64,
        foot_half_stance_m: f64,
        ball_x_m: f64,
        attack_dir: f64,
    ) -> bool {
        let foot_offset_x = libm::fabs(libm::sin(player_facing_rad)) * foot_half_stance_m;
        let first_foot_back = (player_x_m - foot_offset_x) * attack_dir <= 0.0;
        let second_foot_back = (player_x_m + foot_offset_x) * attack_dir <= 0.0;
        first_foot_back || second_foot_back || ball_x_m * attack_dir <= BALL_RADIUS_M
    }

    #[inline]
    pub fn is_out_of_bounds(&self, x_m: f64, y_m: f64) -> bool {
        libm::fabs(x_m) >= self.half_length_m || libm::fabs(y_m) >= self.half_width_m
    }

    /// Strict inbounds AI navigation rectangle inside court boundary lines.
    #[inline]
    pub fn inbounds_nav_bounds(&self, margin_m: f64) -> PlayableBounds {
        PlayableBounds {
            min_x: -self.half_length_m + margin_m,
            max_x: self.half_length_m - margin_m,
            min_y: -self.half_width_m + margin_m,
            max_y: self.half_width_m - margin_m,
        }
    }

    /// 球员所处位置对应的打板角度系数。
    pub fn backboard_angle_factor(
        &self,
        x_m: f64,
        y_m: f64,
        attack_dir: f64,
        is_three: bool,
    ) -> f64 {
        if is_three {
            return 0.0;
        }
        let front = ((self.rim_xy(attack_dir).0 - x_m) * attack_dir + 0.38).max(0.0);
        let angle = libm::atan2(y_m.abs(), front);
        libm::sin(2.0 * angle).max(0.0)
    }

    /// Check whether ball passed behind backboard / support stanchion or over top plane (NBA).
    #[inline]
    pub fn is_over_or_behind_backboard(
        &self,
        pos: [f64; 3],
        attack_dir: f64,
        is_nba: bool,
    ) -> bool {
        let board_x = self.half_length_m - self.rim_offset_m + 0.38;
        let axial = pos[0] * attack_dir;
        (axial > board_x + 0.22 && libm::fabs(pos[1]) <= 1.15 && pos[2] >= 2.2)
            || (is_nba && axial > board_x + 0.05 && pos[2] > 3.97 && libm::fabs(pos[1]) <= 0.96)
    }

    #[inline]
    pub fn playable_bounds(&self, r_i: f64) -> PlayableBounds {
        PlayableBounds {
            min_x: -self.half_length_m - self.oob_runoff_m + r_i,
            max_x: self.half_length_m + self.oob_runoff_m - r_i,
            min_y: -self.half_width_m - self.oob_runoff_m + r_i,
            max_y: self.half_width_m + self.oob_runoff_m - r_i,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayableBounds {
    pub min_x: f64,
    pub max_x: f64,
    pub min_y: f64,
    pub max_y: f64,
}

impl PlayableBounds {
    #[inline]
    pub fn clamp(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x.clamp(self.min_x, self.max_x),
            y.clamp(self.min_y, self.max_y),
        )
    }

    #[inline]
    pub fn violation(&self, x: f64, y: f64) -> f64 {
        let vx = (self.min_x - x).max(x - self.max_x).max(0.0);
        let vy = (self.min_y - y).max(y - self.max_y).max(0.0);
        vx.max(vy)
    }

    #[inline]
    pub fn clamp_outward_velocity(&self, x: f64, y: f64, vx: &mut f64, vy: &mut f64, tol: f64) {
        if x <= self.min_x + tol && *vx < 0.0 {
            *vx = 0.0;
        }
        if x >= self.max_x - tol && *vx > 0.0 {
            *vx = 0.0;
        }
        if y <= self.min_y + tol && *vy < 0.0 {
            *vy = 0.0;
        }
        if y >= self.max_y - tol && *vy > 0.0 {
            *vy = 0.0;
        }
    }

    /// Analytical earliest non-negative TOI with any of the 4 playable walls.
    #[inline]
    pub fn earliest_wall_toi(&self, x: f64, y: f64, vx: f64, vy: f64) -> f64 {
        let mut best = f64::INFINITY;
        if vx < 0.0 {
            let t = if x <= self.min_x {
                0.0
            } else {
                (self.min_x - x) / vx
            };
            if t >= 0.0 && t < best {
                best = t;
            }
        } else if vx > 0.0 {
            let t = if x >= self.max_x {
                0.0
            } else {
                (self.max_x - x) / vx
            };
            if t >= 0.0 && t < best {
                best = t;
            }
        }
        if vy < 0.0 {
            let t = if y <= self.min_y {
                0.0
            } else {
                (self.min_y - y) / vy
            };
            if t >= 0.0 && t < best {
                best = t;
            }
        } else if vy > 0.0 {
            let t = if y >= self.max_y {
                0.0
            } else {
                (self.max_y - y) / vy
            };
            if t >= 0.0 && t < best {
                best = t;
            }
        }
        best
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CcdActor {
    pub slot: usize,
    pub canonical_actor_id: u8,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
    pub radius: f64,
    pub inv_mass: f64,
    pub bounds: PlayableBounds,
}

impl CcdActor {
    /// Safe fixed-array placeholder; callers must pass only the initialized prefix to CCD.
    #[inline]
    pub const fn placeholder(bounds: PlayableBounds) -> Self {
        Self {
            slot: usize::MAX,
            canonical_actor_id: u8::MAX,
            x: 0.0,
            y: 0.0,
            vx: 0.0,
            vy: 0.0,
            radius: 0.0,
            inv_mass: 0.0,
            bounds,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CcdDebugHooks {
    pub force_dykstra_early_exit: bool,
    /// Capture per-segment audit traces only in explicit diagnostics; normal ticks stay allocation-free.
    pub capture_sub_segments: bool,
}

#[derive(Debug, Clone)]
pub struct ContactPairs {
    pairs: [(u8, u8); MAX_CONTACT_PAIRS_PER_TICK],
    len: usize,
}

impl Default for ContactPairs {
    fn default() -> Self {
        Self {
            pairs: [(u8::MAX, u8::MAX); MAX_CONTACT_PAIRS_PER_TICK],
            len: 0,
        }
    }
}

impl ContactPairs {
    #[inline]
    pub(crate) fn push(&mut self, pair: (u8, u8)) {
        // CCD and the shoulder-contact path can report the same unordered pair.
        // Keep the first orientation, but evaluate each pair only once per tick.
        if self.as_slice().contains(&pair) || self.as_slice().contains(&(pair.1, pair.0)) {
            return;
        }
        assert!(
            self.len < MAX_CONTACT_PAIRS_PER_TICK,
            "CCD contact-pair bound exceeded"
        );
        self.pairs[self.len] = pair;
        self.len += 1;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn as_slice(&self) -> &[(u8, u8)] {
        &self.pairs[..self.len]
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [(u8, u8)] {
        &mut self.pairs[..self.len]
    }
}

#[cfg(test)]
mod fixed_contact_pair_tests {
    use super::*;

    #[test]
    fn teammate_segment_audit_finds_analytic_minimum_and_ignores_opponents() {
        let segment = CcdSubSegment {
            tau_start: 0.0,
            tau_end: 0.1,
            start_positions: [
                (-1.0, 0.0),
                (1.0, 0.0),
                (0.0, 0.0),
                (0.0, 0.0),
                (0.0, 0.0),
                (0.0, 4.0),
                (1.0, 4.0),
                (0.0, 0.0),
                (0.0, 0.0),
                (0.0, 0.0),
            ],
            positions: [
                (1.0, 0.0),
                (-1.0, 0.0),
                (0.0, 0.0),
                (0.0, 0.0),
                (0.0, 0.0),
                (0.0, 4.0),
                (1.0, 4.0),
                (0.0, 0.0),
                (0.0, 0.0),
                (0.0, 0.0),
            ],
            velocities: [(0.0, 0.0); 10],
            radii: [0.28; 10],
            active_mask: 0b11 | (1 << 5) | (1 << 6),
        };
        let breaches = audit_teammate_ccd_segments(77, &[segment], 1.0e-3);
        assert_eq!(breaches.len(), 1, "only same-team slots 0/1 are audited");
        let breach = breaches[0];
        assert_eq!(
            (
                breach.tick,
                breach.segment_index,
                breach.slot_a,
                breach.slot_b
            ),
            (77, 0, 0, 1)
        );
        assert!((breach.tau - 0.05).abs() < 1.0e-12);
        assert!(breach.min_distance_m < 1.0e-12);
        assert_eq!(breach.radius_sum_m, 0.56);
    }

    #[test]
    fn ccd_capture_uses_actual_entry_and_exit_positions() {
        let radius = 0.28;
        let mut actors = [
            actor(0, -0.5, 0.0, 4.0, 0.0, radius),
            actor(1, 0.5, 0.0, -4.0, 0.0, radius),
        ];
        let mut audit = AuditGroundTruthRecord::default();
        run_swept_ccd_step(
            &mut actors,
            0.1,
            12,
            CcdDebugHooks {
                capture_sub_segments: true,
                ..CcdDebugHooks::default()
            },
            &mut audit,
            &mut [0.0; 10],
        );
        assert!(!audit.ccd_sub_segments.is_empty());
        let first = &audit.ccd_sub_segments[0];
        assert_eq!(first.tau_start, 0.0);
        assert!(first.tau_end > 0.0 && first.tau_end < 0.1);
        assert_eq!(first.start_positions[0], (-0.5, 0.0));
        assert_eq!(first.start_positions[1], (0.5, 0.0));
        let last = audit
            .ccd_sub_segments
            .last()
            .expect("captured final CCD segment exists");
        assert!(last.tau_end > 0.0 && last.tau_end <= 0.1);
        assert_eq!(last.positions[0], (actors[0].x, actors[0].y));
        let continuous_segments: Vec<_> = audit
            .ccd_sub_segments
            .iter()
            .filter(|segment| segment.tau_end - segment.tau_start > 1.0e-12)
            .cloned()
            .collect();
        let breaches = audit_teammate_ccd_segments(12, &continuous_segments, 1.0e-3);
        assert!(breaches.is_empty(), "{breaches:?}");
        assert!(audit
            .ccd_sub_segments
            .iter()
            .all(|s| { s.tau_start >= 0.0 && s.tau_end <= 0.1 && s.tau_end >= s.tau_start }));
    }

    #[test]
    fn teammate_screen_brush_path_is_audited_continuously() {
        let radius = 0.28;
        let mut actors = [
            actor(0, 0.0, 0.0, 0.0, 0.0, radius),    // planted screener body
            actor(1, 0.72, -0.5, 0.0, 10.0, radius), // cutter brushes past screen edge
            actor(5, 0.85, 0.0, 0.0, 0.0, radius),   // opposing defender at screen
        ];
        let mut audit = AuditGroundTruthRecord::default();
        run_swept_ccd_step(
            &mut actors,
            0.1,
            14,
            CcdDebugHooks {
                capture_sub_segments: true,
                ..CcdDebugHooks::default()
            },
            &mut audit,
            &mut [0.0; 10],
        );
        assert!(audit.ccd_sub_segments.iter().any(|segment| {
            let (sx, sy) = segment.start_positions[1];
            let (ex, ey) = segment.positions[1];
            libm::hypot(ex - sx, ey - sy) > 0.0
        }));
        let breaches = audit_teammate_ccd_segments(14, &audit.ccd_sub_segments, 1.0e-3);
        assert!(
            breaches.is_empty(),
            "screen-brush teammate audit breaches: {breaches:?}"
        );
    }

    #[test]
    fn static_injected_overlap_audit_begins_after_depenetration() {
        let radius = 0.28;
        let mut actors = [
            actor(0, 0.0, 0.0, 0.0, 0.0, radius),
            actor(1, 0.0, 0.0, 0.0, 0.0, radius),
        ];
        let mut audit = AuditGroundTruthRecord::default();
        run_swept_ccd_step(
            &mut actors,
            0.1,
            13,
            CcdDebugHooks {
                capture_sub_segments: true,
                ..CcdDebugHooks::default()
            },
            &mut audit,
            &mut [0.0; 10],
        );
        assert!(!audit.ccd_sub_segments.is_empty());
        let initial_overlap = libm::hypot(
            audit.ccd_sub_segments[0].start_positions[0].0
                - audit.ccd_sub_segments[0].start_positions[1].0,
            audit.ccd_sub_segments[0].start_positions[0].1
                - audit.ccd_sub_segments[0].start_positions[1].1,
        );
        assert!(initial_overlap >= 2.0 * radius - 1.0e-3);
        assert!(audit_teammate_ccd_segments(13, &audit.ccd_sub_segments, 1.0e-3).is_empty());
    }

    #[test]
    fn contact_pairs_are_unique_and_fit_the_five_by_five_bound() {
        assert_eq!(MAX_PLAYER_CIRCLE_PAIRS, 45);
        assert_eq!(MAX_CCD_TOI_PASSES, 32);
        assert_eq!(MAX_DEPN_SWEEPS, 128);
        assert_eq!(MAX_DYKSTRA_INNER, 128);
        assert_eq!(MAX_SURFACE_LOCK_ITERS, 64);
        let mut pairs = ContactPairs::default();
        for _ in 0..MAX_CCD_TOI_PASSES {
            pairs.push((0, 5));
        }
        assert_eq!(pairs.len(), 1);

        for home in 0..5u8 {
            for away in 5..10u8 {
                pairs.push((home, away));
            }
        }
        assert_eq!(pairs.len(), MAX_CONTACT_PAIRS_PER_TICK);
        assert_eq!(pairs.len(), 25);
    }

    fn actor(slot: usize, x: f64, y: f64, vx: f64, vy: f64, radius: f64) -> CcdActor {
        let geometry = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = geometry.playable_bounds(radius);
        CcdActor {
            slot,
            canonical_actor_id: slot as u8,
            x,
            y,
            vx,
            vy,
            radius,
            inv_mass: 1.0 / 95.0,
            bounds,
        }
    }

    /// ISS-021: a local component that cannot advance must not consume the
    /// remaining time of players who are not touching anything. Ten players
    /// pushing toward one point keep re-entering contact, so neither the TOI
    /// passes nor the surface-lock loop can consume the pending time.
    #[test]
    fn an_unconverged_component_does_not_freeze_an_unrelated_player() {
        let radius = 0.28;
        let mut actors = [actor(0, 0.0, 0.0, 0.0, 0.0, radius); 10];
        for (slot, a) in actors.iter_mut().enumerate() {
            let angle = 2.0 * core::f64::consts::PI * (slot as f64) / 10.0;
            let (sx, sy) = (libm::cos(angle), libm::sin(angle));
            *a = actor(slot, sx * 0.9, sy * 0.9, -sx * 2.0, -sy * 2.0, radius);
        }
        // One untouched player far away, moving along x.
        actors[9] = actor(9, -9.0, 4.0, 3.0, 0.0, radius);
        let dt = 0.1;
        let before = actors[9].x;
        let mut audit = AuditGroundTruthRecord::default();
        run_swept_ccd_step(
            &mut actors,
            dt,
            1,
            CcdDebugHooks::default(),
            &mut audit,
            &mut [0.0; 10],
        );
        let moved = actors[9].x - before;
        assert!(
            (moved - 3.0 * dt).abs() < 1.0e-9,
            "the unrelated player must integrate its own velocity over the full tick, moved {moved}"
        );
        // The crowded component still separates: the fix must not introduce overlap.
        for i in 0..9 {
            for j in (i + 1)..9 {
                let dist = libm::hypot(actors[j].x - actors[i].x, actors[j].y - actors[i].y);
                assert!(
                    dist >= 2.0 * radius - 1.0e-3,
                    "no penetration between slots {i} and {j}, dist {dist}"
                );
            }
        }
    }
}

fn deterministic_coincident_normal(cid_a: u8, cid_b: u8) -> (f64, f64) {
    let cmin = cid_a.min(cid_b) as usize;
    let cmax = cid_a.max(cid_b) as usize;
    let bucket = (cmin * 31 + cmax) % 256;
    let theta = 2.0 * core::f64::consts::PI * (bucket as f64) / 256.0;
    (libm::cos(theta), libm::sin(theta))
}

fn pair_normal(a: &CcdActor, b: &CcdActor) -> (f64, f64, f64) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let dist = libm::hypot(dx, dy);
    if dist <= 1.0e-9 {
        let (nx, ny) = deterministic_coincident_normal(a.canonical_actor_id, b.canonical_actor_id);
        (nx, ny, dist)
    } else {
        (dx / dist, dy / dist, dist)
    }
}

fn measure_max_residual(actors: &[CcdActor]) -> f64 {
    let mut max_res = 0.0_f64;
    for a in actors {
        max_res = max_res.max(a.bounds.violation(a.x, a.y));
    }
    for i in 0..actors.len() {
        for j in (i + 1)..actors.len() {
            let dist = libm::hypot(actors[j].x - actors[i].x, actors[j].y - actors[i].y);
            let pen = (actors[i].radius + actors[j].radius) - dist;
            if pen > max_res {
                max_res = pen;
            }
        }
    }
    max_res
}

fn clamp_all_bounds(actors: &mut [CcdActor]) {
    for a in actors.iter_mut() {
        let (cx, cy) = a.bounds.clamp(a.x, a.y);
        a.x = cx;
        a.y = cy;
    }
}

fn canonical_radial_fallback(
    actors: &mut [CcdActor],
    tick: u32,
    max_pen_m: f64,
    audit: &mut AuditGroundTruthRecord,
) {
    let n = actors.len();
    if n == 0 {
        return;
    }
    let mut r_max = 0.0_f64;
    let mut sum_x = 0.0;
    let mut sum_y = 0.0;
    for a in actors.iter() {
        if a.radius > r_max {
            r_max = a.radius;
        }
        sum_x += a.x;
        sum_y += a.y;
    }
    let pitch = 2.0 * r_max + 0.05;
    let mut min_bx = f64::NEG_INFINITY;
    let mut max_bx = f64::INFINITY;
    let mut min_by = f64::NEG_INFINITY;
    let mut max_by = f64::INFINITY;
    for a in actors.iter() {
        min_bx = min_bx.max(a.bounds.min_x);
        max_bx = max_bx.min(a.bounds.max_x);
        min_by = min_by.max(a.bounds.min_y);
        max_by = max_by.min(a.bounds.max_y);
    }
    let cx = (sum_x / (n as f64)).clamp(min_bx + 1.5 * pitch + r_max, max_bx - 1.5 * pitch - r_max);
    let cy = (sum_y / (n as f64)).clamp(min_by + pitch + r_max, max_by - pitch - r_max);

    for (k, a) in actors.iter_mut().enumerate() {
        let col = (k % 4) as f64;
        let row = (k / 4) as f64;
        let gx = cx + (col - 1.5) * pitch;
        let gy = cy + (row - 1.0) * pitch;
        let (clx, cly) = a.bounds.clamp(gx, gy);
        a.x = clx;
        a.y = cly;
        a.vx = 0.0;
        a.vy = 0.0;
    }
    audit
        .warnings
        .push(AuditWarning::DepenetrationFallbackUsed {
            tick,
            max_pen_um: (max_pen_m * 1.0e6).round().max(0.0) as u32,
        });
}

fn project_joint_depenetration(
    actors: &mut [CcdActor],
    tick: u32,
    hooks: CcdDebugHooks,
    audit: &mut AuditGroundTruthRecord,
) {
    let n = actors.len();
    if n == 0 {
        return;
    }
    // 1. 128 SOR sweeps in canonical (min_cid, max_cid) order
    if !hooks.force_dykstra_early_exit {
        for _ in 0..MAX_DEPN_SWEEPS {
            for i in 0..n {
                for j in (i + 1)..n {
                    let (nx, ny, dist) = pair_normal(&actors[i], &actors[j]);
                    let min_d = actors[i].radius + actors[j].radius;
                    let pen = min_d - dist;
                    if pen > 0.0 {
                        let push = SOR_OMEGA * (pen + EPS_SEP_M);
                        let w_sum = actors[i].inv_mass + actors[j].inv_mass;
                        let fi = if w_sum > 0.0 {
                            actors[i].inv_mass / w_sum
                        } else {
                            0.5
                        };
                        let fj = 1.0 - fi;
                        actors[i].x -= nx * push * fi;
                        actors[i].y -= ny * push * fi;
                        actors[j].x += nx * push * fj;
                        actors[j].y += ny * push * fj;
                    }
                }
            }
            clamp_all_bounds(actors);
            if measure_max_residual(actors) <= EPS_CONVERGED_M {
                return;
            }
        }
    }

    // 2. Outer 4 x Inner 128 Re-linearized Dykstra QP with wall/corner inward bias
    if !hooks.force_dykstra_early_exit {
        let mut prev_res = measure_max_residual(actors);
        let mut prev_normals = [(0.0_f64, 0.0_f64); MAX_PLAYER_CIRCLE_PAIRS];
        let mut flip_count = 0u32;

        for outer in 0..MAX_OUTER_RELIN {
            let mut normals = [(0.0_f64, 0.0_f64); MAX_PLAYER_CIRCLE_PAIRS];
            let mut pair_active = [false; MAX_PLAYER_CIRCLE_PAIRS];
            let mut p_idx = 0usize;
            for i in 0..n {
                for j in (i + 1)..n {
                    let (mut nx, mut ny, dist) = pair_normal(&actors[i], &actors[j]);
                    let min_d = actors[i].radius + actors[j].radius;
                    if dist < min_d + 0.02 {
                        pair_active[p_idx] = true;
                        // Corner/wall inward normal bias if both near same boundary
                        let eps_wall = 1.0e-2;
                        let mut wx = 0.0;
                        let mut wy = 0.0;
                        if actors[i].x <= actors[i].bounds.min_x + eps_wall
                            && actors[j].x <= actors[j].bounds.min_x + eps_wall
                        {
                            wx += 1.0;
                        }
                        if actors[i].x >= actors[i].bounds.max_x - eps_wall
                            && actors[j].x >= actors[j].bounds.max_x - eps_wall
                        {
                            wx -= 1.0;
                        }
                        if actors[i].y <= actors[i].bounds.min_y + eps_wall
                            && actors[j].y <= actors[j].bounds.min_y + eps_wall
                        {
                            wy += 1.0;
                        }
                        if actors[i].y >= actors[i].bounds.max_y - eps_wall
                            && actors[j].y >= actors[j].bounds.max_y - eps_wall
                        {
                            wy -= 1.0;
                        }
                        let wlen = libm::hypot(wx, wy);
                        if wlen > 0.0 {
                            let in_x = wx / wlen;
                            let in_y = wy / wlen;
                            let dot_in = nx * in_x + ny * in_y;
                            if libm::fabs(dot_in) < 0.25 || dot_in < 0.0 {
                                let bx = nx + 0.35 * in_x;
                                let by = ny + 0.35 * in_y;
                                let blen = libm::hypot(bx, by).max(1.0e-9);
                                nx = bx / blen;
                                ny = by / blen;
                            }
                        }
                    }
                    if outer > 0 && pair_active[p_idx] {
                        let dot_prev = nx * prev_normals[p_idx].0 + ny * prev_normals[p_idx].1;
                        if dot_prev < -0.5 {
                            flip_count += 1;
                        }
                    }
                    normals[p_idx] = (nx, ny);
                    prev_normals[p_idx] = (nx, ny);
                    p_idx += 1;
                }
            }
            if flip_count >= 2 {
                break;
            }

            let mut y_pair = [(0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64); MAX_PLAYER_CIRCLE_PAIRS];
            let mut y_box = [(0.0_f64, 0.0_f64); 10];

            for _inner in 0..MAX_DYKSTRA_INNER {
                let mut idx = 0usize;
                for i in 0..n {
                    for j in (i + 1)..n {
                        let (nx, ny) = normals[idx];
                        let target = actors[i].radius + actors[j].radius + EPS_SEP_M;
                        let xi = actors[i].x - y_pair[idx].0;
                        let yi = actors[i].y - y_pair[idx].1;
                        let xj = actors[j].x - y_pair[idx].2;
                        let yj = actors[j].y - y_pair[idx].3;
                        let proj = (xj - xi) * nx + (yj - yi) * ny;
                        let deficit = target - proj;
                        let (new_xi, new_yi, new_xj, new_yj) = if deficit > 0.0 {
                            let w_sum = actors[i].inv_mass + actors[j].inv_mass;
                            let fi = if w_sum > 0.0 {
                                actors[i].inv_mass / w_sum
                            } else {
                                0.5
                            };
                            let fj = 1.0 - fi;
                            (
                                xi - nx * deficit * fi,
                                yi - ny * deficit * fi,
                                xj + nx * deficit * fj,
                                yj + ny * deficit * fj,
                            )
                        } else {
                            (xi, yi, xj, yj)
                        };
                        y_pair[idx] = (new_xi - xi, new_yi - yi, new_xj - xj, new_yj - yj);
                        actors[i].x = new_xi;
                        actors[i].y = new_yi;
                        actors[j].x = new_xj;
                        actors[j].y = new_yj;
                        idx += 1;
                    }
                }
                for (k, a) in actors.iter_mut().enumerate() {
                    let bx = a.x - y_box[k].0;
                    let by = a.y - y_box[k].1;
                    let (cx, cy) = a.bounds.clamp(bx, by);
                    y_box[k] = (cx - bx, cy - by);
                    a.x = cx;
                    a.y = cy;
                }
            }

            let cur_res = measure_max_residual(actors);
            if cur_res <= EPS_CONVERGED_M {
                return;
            }
            if (prev_res - cur_res).abs() < 1.0e-9 {
                break;
            }
            prev_res = cur_res;
        }
    }

    // 3. Unconditional canonical 4x3 radial separation fallback
    let final_res = measure_max_residual(actors);
    if final_res > EPS_CONVERGED_M {
        canonical_radial_fallback(actors, tick, final_res, audit);
    }
}

fn clamp_near_contact_and_wall_velocities(actors: &mut [CcdActor], closing_speed: &mut [f64; 10]) {
    let n = actors.len();
    for i in 0..n {
        for j in (i + 1)..n {
            let (nx, ny, dist) = pair_normal(&actors[i], &actors[j]);
            let min_d = actors[i].radius + actors[j].radius + EPS_SEP_M;
            if dist <= min_d {
                let rvx = actors[j].vx - actors[i].vx;
                let rvy = actors[j].vy - actors[i].vy;
                let v_rel = rvx * nx + rvy * ny;
                if v_rel < 0.0 {
                    if actors[i].slot / 5 != actors[j].slot / 5 {
                        let speed = -v_rel;
                        let (si, sj) = (actors[i].slot, actors[j].slot);
                        if si < 10 && speed > closing_speed[si] {
                            closing_speed[si] = speed;
                        }
                        if sj < 10 && speed > closing_speed[sj] {
                            closing_speed[sj] = speed;
                        }
                    }
                    let w_sum = actors[i].inv_mass + actors[j].inv_mass;
                    let fi = if w_sum > 0.0 {
                        actors[i].inv_mass / w_sum
                    } else {
                        0.5
                    };
                    let fj = 1.0 - fi;
                    actors[i].vx += nx * v_rel * fi;
                    actors[i].vy += ny * v_rel * fi;
                    actors[j].vx -= nx * v_rel * fj;
                    actors[j].vy -= ny * v_rel * fj;
                }
            }
        }
    }
    for a in actors.iter_mut() {
        a.bounds
            .clamp_outward_velocity(a.x, a.y, &mut a.vx, &mut a.vy, EPS_CONVERGED_M);
    }
}

/// Analytical earliest non-negative pair TOI (`0.0` if touching/overlapping and approaching).
fn pair_toi(a: &CcdActor, b: &CcdActor) -> f64 {
    let px = a.x - b.x;
    let py = a.y - b.y;
    let vx = a.vx - b.vx;
    let vy = a.vy - b.vy;
    let r_sum = a.radius + b.radius;
    let c = px * px + py * py - r_sum * r_sum;
    let b_coef = px * vx + py * vy;
    if c <= 0.0 {
        if b_coef < 0.0 {
            return 0.0;
        }
        return f64::INFINITY;
    }
    if b_coef >= 0.0 {
        return f64::INFINITY;
    }
    let a_coef = vx * vx + vy * vy;
    if a_coef <= 1.0e-18 {
        return f64::INFINITY;
    }
    let disc = b_coef * b_coef - a_coef * c;
    if disc < 0.0 {
        return f64::INFINITY;
    }
    let t = (-b_coef - libm::sqrt(disc)) / a_coef;
    if t >= 0.0 {
        t
    } else {
        f64::INFINITY
    }
}

fn record_sub_segment(
    audit: &mut AuditGroundTruthRecord,
    actors: &[CcdActor],
    tau_start: f64,
    tau_end: f64,
    start_positions: [(f64, f64); 10],
) {
    let mut positions = [(0.0, 0.0); 10];
    let mut velocities = [(0.0, 0.0); 10];
    let mut radii = [0.0; 10];
    let mut mask = 0u16;
    for a in actors {
        if a.slot < 10 {
            positions[a.slot] = (a.x, a.y);
            velocities[a.slot] = (a.vx, a.vy);
            radii[a.slot] = a.radius;
            mask |= 1u16 << a.slot;
        }
    }
    audit.ccd_sub_segments.push(CcdSubSegment {
        tau_start,
        tau_end,
        start_positions,
        positions,
        velocities,
        radii,
        active_mask: mask,
    });
}

fn current_ccd_positions(actors: &[CcdActor]) -> [(f64, f64); 10] {
    let mut positions = [(0.0, 0.0); 10];
    for actor in actors {
        if actor.slot < 10 {
            positions[actor.slot] = (actor.x, actor.y);
        }
    }
    positions
}

/// Full §7.2 Swept CCD pipeline (Step 0 SOR+4x128 Dykstra+4x3 fallback, Step 1..32 TOI, Step 33 stop-at-surface).
pub fn run_swept_ccd_step(
    actors: &mut [CcdActor],
    dt_s: f64,
    tick: u32,
    hooks: CcdDebugHooks,
    audit: &mut AuditGroundTruthRecord,
    closing_speed: &mut [f64; 10],
) -> ContactPairs {
    assert!(
        actors.len() <= MAX_CCD_ACTORS,
        "CCD supports at most 10 active players"
    );
    let mut contact_pairs = ContactPairs::default();
    if actors.is_empty() {
        return contact_pairs;
    }
    // Capture the real post-depenetration CCD entry state. Static injected overlap is
    // handled by Step 0 and must not be evaluated as an ordinary continuous segment.
    actors.sort_unstable_by_key(|a| a.canonical_actor_id);

    // Step 0
    project_joint_depenetration(actors, tick, hooks, audit);
    clamp_near_contact_and_wall_velocities(actors, closing_speed);

    let mut t_rem = dt_s;
    let mut tau_prev = 0.0;
    let mut segment_start_positions = if hooks.capture_sub_segments {
        current_ccd_positions(actors)
    } else {
        [(0.0, 0.0); 10]
    };
    let n = actors.len();

    // Step 1..32 simultaneous cluster TOI
    for _pass in 0..MAX_CCD_TOI_PASSES {
        if t_rem <= 1.0e-12 {
            break;
        }
        let mut tau_min = f64::INFINITY;
        for i in 0..n {
            let wt = actors[i].bounds.earliest_wall_toi(
                actors[i].x,
                actors[i].y,
                actors[i].vx,
                actors[i].vy,
            );
            if wt < tau_min {
                tau_min = wt;
            }
            for j in (i + 1)..n {
                let pt = pair_toi(&actors[i], &actors[j]);
                if pt < tau_min {
                    tau_min = pt;
                }
            }
        }
        if tau_min > t_rem {
            for a in actors.iter_mut() {
                a.x += a.vx * t_rem;
                a.y += a.vy * t_rem;
                let (cx, cy) = a.bounds.clamp(a.x, a.y);
                a.x = cx;
                a.y = cy;
            }
            if hooks.capture_sub_segments {
                record_sub_segment(audit, actors, tau_prev, dt_s, segment_start_positions);
            }
            t_rem = 0.0;
            break;
        }

        if tau_min > 0.0 {
            let segment_start = segment_start_positions;
            for a in actors.iter_mut() {
                a.x += a.vx * tau_min;
                a.y += a.vy * tau_min;
                let (cx, cy) = a.bounds.clamp(a.x, a.y);
                a.x = cx;
                a.y = cy;
            }
            let tau_next = tau_prev + tau_min;
            if hooks.capture_sub_segments {
                record_sub_segment(audit, actors, tau_prev, tau_next, segment_start);
            }
            tau_prev = tau_next;
            t_rem -= tau_min;
            if hooks.capture_sub_segments {
                segment_start_positions = current_ccd_positions(actors);
            }
        }

        // Simultaneous contact cluster within 1e-7s
        for i in 0..n {
            for j in (i + 1)..n {
                let pt = pair_toi(&actors[i], &actors[j]);
                if pt <= 1.0e-7 && actors[i].slot / 5 != actors[j].slot / 5 {
                    contact_pairs.push((actors[i].slot as u8, actors[j].slot as u8));
                    let (nx, ny, _) = pair_normal(&actors[i], &actors[j]);
                    let rvx = actors[j].vx - actors[i].vx;
                    let rvy = actors[j].vy - actors[i].vy;
                    let v_rel = rvx * nx + rvy * ny;
                    if v_rel < 0.0 {
                        // Pre-impulse closing speed per slot: the observable contact
                        // severity used by the excessive-contact classification.
                        let speed = -v_rel;
                        let (si, sj) = (actors[i].slot, actors[j].slot);
                        if si < 10 && speed > closing_speed[si] {
                            closing_speed[si] = speed;
                        }
                        if sj < 10 && speed > closing_speed[sj] {
                            closing_speed[sj] = speed;
                        }
                        // Inelastic collision impulse (restitution = 0.05)
                        let j_imp =
                            -(1.05 * v_rel) / (actors[i].inv_mass + actors[j].inv_mass).max(1.0e-9);
                        actors[i].vx -= nx * j_imp * actors[i].inv_mass;
                        actors[i].vy -= ny * j_imp * actors[i].inv_mass;
                        actors[j].vx += nx * j_imp * actors[j].inv_mass;
                        actors[j].vy += ny * j_imp * actors[j].inv_mass;
                    }
                }
            }
        }

        // Joint position projection + velocity clamping
        project_joint_depenetration(actors, tick, hooks, audit);
        clamp_near_contact_and_wall_velocities(actors, closing_speed);
        // Projection/contact corrections are instantaneous solver stages, not
        // continuous travel. Start the next recorded interval at the corrected state.
        if hooks.capture_sub_segments {
            segment_start_positions = current_ccd_positions(actors);
        }
    }

    // Step 33: stop-at-surface convergence loop (no fixed step blind advance)
    if t_rem > 1.0e-12 {
        for _iter in 0..MAX_SURFACE_LOCK_ITERS {
            if t_rem <= 1.0e-12 {
                break;
            }
            clamp_near_contact_and_wall_velocities(actors, closing_speed);
            let mut tau_next = f64::INFINITY;
            for i in 0..n {
                let wt = actors[i].bounds.earliest_wall_toi(
                    actors[i].x,
                    actors[i].y,
                    actors[i].vx,
                    actors[i].vy,
                );
                if wt < tau_next {
                    tau_next = wt;
                }
                for j in (i + 1)..n {
                    let pt = pair_toi(&actors[i], &actors[j]);
                    if pt < tau_next {
                        tau_next = pt;
                    }
                }
            }
            let tau_step = if tau_next > 1.0e-9 {
                t_rem.min(tau_next)
            } else {
                // Touching components: remove only the normal approach velocity so tangential sliding is preserved
                for i in 0..n {
                    for j in (i + 1)..n {
                        let (nx, ny, d) = pair_normal(&actors[i], &actors[j]);
                        if d <= actors[i].radius + actors[j].radius + EPS_SEP_M {
                            let rvx = actors[j].vx - actors[i].vx;
                            let rvy = actors[j].vy - actors[i].vy;
                            let v_rel = rvx * nx + rvy * ny;
                            if v_rel < 0.0 {
                                if actors[i].slot / 5 != actors[j].slot / 5 {
                                    let speed = -v_rel;
                                    let (si, sj) = (actors[i].slot, actors[j].slot);
                                    if si < 10 && speed > closing_speed[si] {
                                        closing_speed[si] = speed;
                                    }
                                    if sj < 10 && speed > closing_speed[sj] {
                                        closing_speed[sj] = speed;
                                    }
                                }
                                let w_sum = actors[i].inv_mass + actors[j].inv_mass;
                                let fi = if w_sum > 0.0 {
                                    actors[i].inv_mass / w_sum
                                } else {
                                    0.5
                                };
                                let fj = 1.0 - fi;
                                actors[i].vx += nx * v_rel * fi;
                                actors[i].vy += ny * v_rel * fi;
                                actors[j].vx -= nx * v_rel * fj;
                                actors[j].vy -= ny * v_rel * fj;
                            }
                        }
                    }
                    actors[i].bounds.clamp_outward_velocity(
                        actors[i].x,
                        actors[i].y,
                        &mut actors[i].vx,
                        &mut actors[i].vy,
                        EPS_SEP_M,
                    );
                }
                0.0
            };
            if tau_step > 0.0 {
                let segment_start = segment_start_positions;
                for a in actors.iter_mut() {
                    a.x += a.vx * tau_step;
                    a.y += a.vy * tau_step;
                    let (cx, cy) = a.bounds.clamp(a.x, a.y);
                    a.x = cx;
                    a.y = cy;
                }
                let next_t = tau_prev + tau_step;
                if hooks.capture_sub_segments {
                    record_sub_segment(audit, actors, tau_prev, next_t, segment_start);
                }
                tau_prev = next_t;
                t_rem -= tau_step;
                if hooks.capture_sub_segments {
                    segment_start_positions = current_ccd_positions(actors);
                }
            }
        }
        if t_rem > 1.0e-12 {
            let segment_start = segment_start_positions;
            let tau_end = dt_s - t_rem;
            // Only the components still pressing against each other stop at their
            // surface. Players that are not touching anything keep integrating
            // their own velocity over the remaining time (ISS-021), so a local
            // non-convergence cannot stall the rest of the court.
            let mut locked = [false; MAX_CCD_ACTORS];
            for i in 0..n {
                for j in (i + 1)..n {
                    let (_, _, d) = pair_normal(&actors[i], &actors[j]);
                    if d <= actors[i].radius + actors[j].radius + EPS_SEP_M {
                        locked[i] = true;
                        locked[j] = true;
                    }
                }
            }
            for (i, a) in actors.iter_mut().enumerate().take(n) {
                if locked[i] {
                    continue;
                }
                a.x += a.vx * t_rem;
                a.y += a.vy * t_rem;
                let (cx, cy) = a.bounds.clamp(a.x, a.y);
                a.x = cx;
                a.y = cy;
            }
            if hooks.capture_sub_segments {
                record_sub_segment(audit, actors, tau_prev, tau_end, segment_start);
            }
            // Projection after the continuous interval is instantaneous, so
            // represent only its corrected boundary, not a spurious swept path.
            project_joint_depenetration(actors, tick, hooks, audit);
            clamp_near_contact_and_wall_velocities(actors, closing_speed);
            if hooks.capture_sub_segments {
                let corrected = current_ccd_positions(actors);
                record_sub_segment(audit, actors, tau_end, tau_end, corrected);
            }
        }
    }

    contact_pairs
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeammateCcdBreach {
    pub tick: u32,
    pub segment_index: usize,
    pub slot_a: u8,
    pub slot_b: u8,
    pub tau: f64,
    pub min_distance_m: f64,
    pub radius_sum_m: f64,
}

/// Audit captured, solver-piecewise CCD intervals. Static overlaps are not
/// represented here: capture begins after Step 0 depenetration. Each interval
/// is linear between its actual stored endpoints, split at TOI/wall events.
pub fn audit_teammate_ccd_segments(
    tick: u32,
    segments: &[CcdSubSegment],
    tolerance_m: f64,
) -> Vec<TeammateCcdBreach> {
    let mut breaches = Vec::new();
    if !tolerance_m.is_finite() || tolerance_m < 0.0 {
        return breaches;
    }
    for (segment_index, segment) in segments.iter().enumerate() {
        if segment.tau_end - segment.tau_start <= 1.0e-12 {
            continue;
        }
        for slot_a in 0..10u8 {
            if segment.active_mask & (1u16 << slot_a) == 0 {
                continue;
            }
            for slot_b in (slot_a + 1)..10u8 {
                if slot_a / 5 != slot_b / 5 || segment.active_mask & (1u16 << slot_b) == 0 {
                    continue;
                }
                let (ax0, ay0) = segment.start_positions[usize::from(slot_a)];
                let (bx0, by0) = segment.start_positions[usize::from(slot_b)];
                let (ax1, ay1) = segment.positions[usize::from(slot_a)];
                let (bx1, by1) = segment.positions[usize::from(slot_b)];
                let (rx, ry) = (ax0 - bx0, ay0 - by0);
                let (dx, dy) = ((ax1 - bx1) - rx, (ay1 - by1) - ry);
                let denom = dx * dx + dy * dy;
                let t = if denom > 1.0e-24 {
                    (-(rx * dx + ry * dy) / denom).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let min_distance = libm::hypot(rx + t * dx, ry + t * dy);
                let radius_sum =
                    segment.radii[usize::from(slot_a)] + segment.radii[usize::from(slot_b)];
                if min_distance < radius_sum - tolerance_m {
                    breaches.push(TeammateCcdBreach {
                        tick,
                        segment_index,
                        slot_a,
                        slot_b,
                        tau: segment.tau_start + t * (segment.tau_end - segment.tau_start),
                        min_distance_m: min_distance,
                        radius_sum_m: radius_sum,
                    });
                }
            }
        }
    }
    breaches
}

/// 3D projectile trajectory test for `has_chance_to_score` (§7.3).
pub fn ball_has_chance_to_score(
    pos: [f64; 3],
    vel: [f64; 3],
    rim_xy: (f64, f64),
    rim_height_m: f64,
) -> bool {
    let attack_dir = if rim_xy.0 < 0.0 { -1.0 } else { 1.0 };
    shot::ShotBasket {
        rim_xy,
        rim_z: rim_height_m,
        attack_dir,
    }
    .direct_or_reflected_chance(pos, vel)
}

fn direct_chance_to_score(
    pos: [f64; 3],
    vel: [f64; 3],
    rim_xy: (f64, f64),
    rim_height_m: f64,
) -> bool {
    let dz = pos[2] - rim_height_m;
    let disc = vel[2] * vel[2] + 2.0 * GRAVITY_M_S2 * dz;
    if disc < 0.0 {
        return false;
    }
    let t_down = (vel[2] + libm::sqrt(disc)) / GRAVITY_M_S2;
    if t_down <= 0.0 {
        return false;
    }
    let land_x = pos[0] + vel[0] * t_down;
    let land_y = pos[1] + vel[1] * t_down;
    let dist = libm::hypot(land_x - rim_xy.0, land_y - rim_xy.1);
    dist <= RIM_RADIUS_M + BALL_RADIUS_M + 0.08
}

#[inline]
pub fn is_ball_completely_above_ring(ball_z_m: f64, rim_height_m: f64) -> bool {
    (ball_z_m - BALL_RADIUS_M) > rim_height_m
}

#[inline]
pub fn is_inside_rim_cylinder(ball_pos: [f64; 3], rim_xy: (f64, f64), rim_height_m: f64) -> bool {
    ball_pos[2] >= rim_height_m - BALL_RADIUS_M
        && libm::hypot(ball_pos[0] - rim_xy.0, ball_pos[1] - rim_xy.1)
            <= RIM_RADIUS_M + BALL_RADIUS_M * 0.5
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlightTouchOutcome {
    LegalNoChange,
    Blocked,
    InterceptedLive,
    Goaltending,
    BasketInterferenceOffenseCancel,
    BasketInterferenceDefenseScore {
        add_extra_ft: bool,
        add_tech_foul: bool,
    },
}

/// 5-layer Goaltending / Basket Interference / Legal Block裁决 (§7.3).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_flight_touch(
    goaltend_mode: u8, // 0=NbaRule11, 1=FibaArt31
    is_free_throw: bool,
    ft_shots_remaining: u8,
    ft_on_complete: Option<PostFtOutcome>,
    by_offense: bool,
    is_dunk_followthrough_or_safety_hang: bool,
    rim_touched: bool,
    backboard_contact: BackboardContact,
    ball_pos: [f64; 3],
    ball_vel: [f64; 3],
    rim_xy: (f64, f64),
    rim_height_m: f64,
    whistle_occurred: bool,
    game_clock_expired: bool,
    touching_rim_or_net_or_below: bool,
) -> FlightTouchOutcome {
    let has_chance = ball_has_chance_to_score(ball_pos, ball_vel, rim_xy, rim_height_m);
    let above_ring = is_ball_completely_above_ring(ball_pos[2], rim_height_m);
    let in_cyl = is_inside_rim_cylinder(ball_pos, rim_xy, rim_height_m);

    // Layer 1: Free-throw flight & post-rim interference
    if is_free_throw {
        if by_offense {
            return FlightTouchOutcome::BasketInterferenceOffenseCancel;
        }
        if !rim_touched && backboard_contact == BackboardContact::None {
            if goaltend_mode == 0 {
                // NBA Rule 11 & Rule 9 §I-h: +1 FT strictly only if shots_remaining == 1 && LiveReboundOnLastMiss
                let remain_in_play = ft_shots_remaining == 1
                    && matches!(ft_on_complete, Some(PostFtOutcome::LiveReboundOnLastMiss));
                return FlightTouchOutcome::BasketInterferenceDefenseScore {
                    add_extra_ft: remain_in_play,
                    add_tech_foul: false,
                };
            } else {
                // FIBA Art. 31.3.3 & Interp 31-2: tech strictly if final/only FT of series (!ResumeInterruptedFtSeries)
                let is_last_or_only = ft_shots_remaining == 1
                    && !matches!(
                        ft_on_complete,
                        Some(PostFtOutcome::ResumeInterruptedFtSeries)
                    );
                return FlightTouchOutcome::BasketInterferenceDefenseScore {
                    add_extra_ft: false,
                    add_tech_foul: is_last_or_only,
                };
            }
        }
        // After rim/backboard touch on FT
        if goaltend_mode == 0 {
            if has_chance || in_cyl || touching_rim_or_net_or_below {
                return FlightTouchOutcome::BasketInterferenceDefenseScore {
                    add_extra_ft: false,
                    add_tech_foul: false,
                };
            }
            return FlightTouchOutcome::LegalNoChange;
        } else {
            let is_non_last = ft_shots_remaining > 1
                || matches!(
                    ft_on_complete,
                    Some(PostFtOutcome::ResumeInterruptedFtSeries)
                );
            if is_non_last && has_chance {
                return FlightTouchOutcome::BasketInterferenceDefenseScore {
                    add_extra_ft: false,
                    add_tech_foul: false,
                };
            }
            // FIBA last/only FT after rim touch: legal to rebound/tap, EXCEPT slapping board/shaking rim/reaching from below while has_chance (Interp 31-2: 1 pt, NO tech)
            if !is_non_last && has_chance && touching_rim_or_net_or_below {
                return FlightTouchOutcome::BasketInterferenceDefenseScore {
                    add_extra_ft: false,
                    add_tech_foul: false,
                };
            }
            return FlightTouchOutcome::LegalNoChange;
        }
    }

    // Layer 2: Rim cylinder, NBA dunk/safety exemption, FIBA whistle/game-clock dead-rim restriction
    if by_offense && is_dunk_followthrough_or_safety_hang && goaltend_mode == 0 {
        return FlightTouchOutcome::LegalNoChange;
    }
    if goaltend_mode == 0 && (in_cyl || rim_touched) && has_chance {
        return if by_offense {
            FlightTouchOutcome::BasketInterferenceOffenseCancel
        } else {
            FlightTouchOutcome::BasketInterferenceDefenseScore {
                add_extra_ft: false,
                add_tech_foul: false,
            }
        };
    }
    if goaltend_mode == 1 && rim_touched {
        if (whistle_occurred || game_clock_expired) && has_chance {
            return if by_offense {
                FlightTouchOutcome::BasketInterferenceOffenseCancel
            } else {
                FlightTouchOutcome::BasketInterferenceDefenseScore {
                    add_extra_ft: false,
                    add_tech_foul: false,
                }
            };
        }
        if touching_rim_or_net_or_below && has_chance {
            return if by_offense {
                FlightTouchOutcome::BasketInterferenceOffenseCancel
            } else {
                FlightTouchOutcome::BasketInterferenceDefenseScore {
                    add_extra_ft: false,
                    add_tech_foul: false,
                }
            };
        }
        return FlightTouchOutcome::LegalNoChange;
    }

    // Layer 3: Backboard contact without rim touch
    if !rim_touched && backboard_contact != BackboardContact::None && has_chance {
        if goaltend_mode == 0 {
            if backboard_contact == BackboardContact::AtOrAboveRim || ball_vel[2] > 0.0 {
                return FlightTouchOutcome::Goaltending;
            }
        } else if above_ring {
            return FlightTouchOutcome::Goaltending;
        } else if !by_offense {
            return FlightTouchOutcome::Blocked;
        }
    }

    // Layer 4: Descending flight goaltending (FIBA strictly vz < 0.0; NBA vz <= 0.0)
    if !rim_touched && has_chance {
        if goaltend_mode == 0 && ball_vel[2] <= 0.0 && ball_pos[2] > rim_height_m {
            return FlightTouchOutcome::Goaltending;
        }
        if goaltend_mode == 1 && ball_vel[2] < 0.0 && above_ring {
            return FlightTouchOutcome::Goaltending;
        }
    }

    // Layer 5: Legal block on ascending (or FIBA vz == 0.0 apex) untouched shot or intercept of no-chance ball
    if !by_offense {
        if !rim_touched
            && backboard_contact == BackboardContact::None
            && !in_cyl
            && (ball_vel[2] > 0.0 || (goaltend_mode == 1 && ball_vel[2] == 0.0 && has_chance))
        {
            return FlightTouchOutcome::Blocked;
        }
        if !rim_touched && !has_chance && ball_vel[2] <= 0.0 {
            return FlightTouchOutcome::InterceptedLive;
        }
    }

    FlightTouchOutcome::LegalNoChange
}

#[cfg(test)]
mod frontcourt_control_tests {
    use super::*;

    #[test]
    fn frontcourt_control_requires_both_feet_and_ball_clear_of_midcourt() {
        let geometry = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let stance = 0.18;
        let facing_parallel_to_midcourt = core::f64::consts::FRAC_PI_2;

        assert!(!geometry.team_control_is_in_frontcourt(
            0.10,
            facing_parallel_to_midcourt,
            stance,
            0.40,
            1.0,
        ));
        assert!(geometry.team_control_touches_backcourt(
            0.10,
            facing_parallel_to_midcourt,
            stance,
            0.40,
            1.0,
        ));
        assert!(!geometry.team_control_is_in_frontcourt(
            0.30,
            facing_parallel_to_midcourt,
            stance,
            0.10,
            1.0,
        ));
        assert!(geometry.team_control_is_in_frontcourt(
            0.30,
            facing_parallel_to_midcourt,
            stance,
            BALL_RADIUS_M + 0.01,
            1.0,
        ));
        assert!(geometry.ball_has_entered_frontcourt(-BALL_RADIUS_M * 0.5, 1.0));
        assert!(!geometry.ball_has_entered_frontcourt(-BALL_RADIUS_M, 1.0));

        // Mirror the same two-feet-and-ball control boundary for the opposite attacking
        // direction; one foot over midcourt or the ball still touching it is not frontcourt.
        assert!(!geometry.team_control_is_in_frontcourt(
            -0.10,
            facing_parallel_to_midcourt,
            stance,
            -0.40,
            -1.0,
        ));
        assert!(geometry.team_control_touches_backcourt(
            -0.10,
            facing_parallel_to_midcourt,
            stance,
            -0.40,
            -1.0,
        ));
        assert!(!geometry.team_control_is_in_frontcourt(
            -0.30,
            facing_parallel_to_midcourt,
            stance,
            -0.10,
            -1.0,
        ));
        assert!(geometry.team_control_is_in_frontcourt(
            -0.30,
            facing_parallel_to_midcourt,
            stance,
            -(BALL_RADIUS_M + 0.01),
            -1.0,
        ));
    }
}
