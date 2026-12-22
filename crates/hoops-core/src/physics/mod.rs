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
/// Active opposing body-contact envelope margin beyond r_i + r_j (box-out, hip-ride, screen grind).
pub const SUSTAINED_CONTACT_MARGIN_M: f64 = 0.16;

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

    /// Official frontcourt sideline throw-in x-coordinate (NBA 28ft = 8.5344m from endline;
    /// FIBA Art. 2.4.7 = 8.325m from endline), dynamically derived from court length.
    #[inline]
    pub fn frontcourt_sideline_inbound_x(&self, attack_dir: f64) -> f64 {
        let from_endline_m = if self.half_length_m >= 14.3 {
            8.5344
        } else {
            8.325
        };
        attack_dir * (self.half_length_m - from_endline_m)
    }

    /// Lateral paint expansion (m) for defensive 3-second lane enforcement (4ft = 1.2192m).
    #[inline]
    pub fn defensive_3s_paint_expand_m(&self) -> f64 {
        1.2192
    }

    /// Active-guarding arm's-length exemption distance (m) for defensive 3-second enforcement.
    #[inline]
    pub fn defensive_3s_guard_reach_m(&self) -> f64 {
        1.05
    }

    #[inline]
    pub fn dist_to_rim(&self, x_m: f64, y_m: f64, attack_dir: f64) -> f64 {
        let (rx, ry) = self.rim_xy(attack_dir);
        libm::hypot(x_m - rx, y_m - ry)
    }

    /// Distance from the attacking baseline to the corner-three break point (dynamic for NBA & FIBA).
    #[inline]
    pub fn corner_break_dx(&self) -> f64 {
        self.rim_offset_m
            + libm::sqrt(
                (self.three_arc_radius_m * self.three_arc_radius_m
                    - self.corner_three_dist_m * self.corner_three_dist_m)
                    .max(0.0),
            )
    }

    #[inline]
    pub fn is_three_pointer(&self, x_m: f64, y_m: f64, attack_dir: f64) -> bool {
        let dx_from_endline = self.half_length_m - x_m * attack_dir;
        if dx_from_endline < 0.0 || dx_from_endline > 2.0 * self.half_length_m {
            return false;
        }
        let (rx, ry) = self.rim_xy(attack_dir);
        if dx_from_endline <= self.corner_break_dx() {
            libm::fabs(y_m) >= self.corner_three_dist_m
        } else {
            libm::hypot(x_m - rx, y_m - ry) >= self.three_arc_radius_m
        }
    }

    /// Tactical frontcourt three-point range check: inbounds, in frontcourt, behind the 3pt arc,
    /// and within `max_rim_dist_m` of the attacking rim (excludes backcourt & deep logo heaves).
    #[inline]
    pub fn is_in_frontcourt_three_range(
        &self,
        x_m: f64,
        y_m: f64,
        attack_dir: f64,
        max_rim_dist_m: f64,
    ) -> bool {
        !self.is_out_of_bounds(x_m, y_m)
            && x_m * attack_dir > 0.0
            && self.is_three_pointer(x_m, y_m, attack_dir)
            && self.dist_to_rim(x_m, y_m, attack_dir) <= max_rim_dist_m
    }

    #[inline]
    pub fn shot_zone(&self, x_m: f64, y_m: f64, attack_dir: f64) -> u8 {
        if self.is_three_pointer(x_m, y_m, attack_dir) {
            let dx_from_endline = self.half_length_m - x_m * attack_dir;
            if dx_from_endline <= self.corner_break_dx()
                && libm::fabs(y_m) >= self.corner_three_dist_m
            {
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

    /// Strict inbounds AI navigation rectangle with independent baseline (`margin_x_m`)
    /// and sideline (`margin_y_m`) clearances so legal corner-3 spacing is preserved.
    #[inline]
    pub fn inbounds_nav_bounds_xy(&self, margin_x_m: f64, margin_y_m: f64) -> PlayableBounds {
        PlayableBounds {
            min_x: -self.half_length_m + margin_x_m,
            max_x: self.half_length_m - margin_x_m,
            min_y: -self.half_width_m + margin_y_m,
            max_y: self.half_width_m - margin_y_m,
        }
    }

    /// Strict inbounds AI navigation rectangle inside court boundary lines.
    #[inline]
    pub fn inbounds_nav_bounds(&self, margin_m: f64) -> PlayableBounds {
        self.inbounds_nav_bounds_xy(margin_m, margin_m)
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
    /// Unit facing direction `(cos(facing_rad), sin(facing_rad))`.
    pub facing_x: f64,
    pub facing_y: f64,
    /// Sagittal (chest-to-back) half-extent along `facing`. Defaults to `radius` when isotropic.
    pub front_half_m: f64,
    /// Coronal (shoulder-to-shoulder) half-extent perpendicular to `facing`. Defaults to `radius` when isotropic.
    pub side_half_m: f64,
    pub inv_mass: f64,
    pub bounds: PlayableBounds,
}

/// Computes action-aware anisotropic body half-extents `(front_half_m, side_half_m)`
/// from a player's static physical profile (height, wingspan, weight).
/// - `SetScreen` / `BoxOut` (grounded): wide planted lateral blocking wall perpendicular to facing.
/// - `PostBackdown`: wide sealed post-up base.
/// - `NavScreen` / `Drive`: tucked-shoulder skinny profile to squeeze through tight gaps.
#[inline]
pub fn actor_body_half_extents(
    physical: &crate::config_ir::PhysicalProfile,
    action: crate::enums::PlayerActionState,
    grounded: bool,
    speed_m_s: f64,
) -> (f64, f64) {
    let depth = physical.torso_depth_half_m();
    let shoulder = physical.shoulder_half_width_m();
    if !grounded {
        return (depth, shoulder * 0.94);
    }
    match action {
        crate::enums::PlayerActionState::SetScreen if speed_m_s <= 0.90 => {
            (depth, physical.screen_half_width_m())
        }
        crate::enums::PlayerActionState::BoxOut => (depth + 0.015, physical.screen_half_width_m()),
        crate::enums::PlayerActionState::PostBackdown => (
            depth + 0.02,
            (shoulder + 0.035).min(physical.screen_half_width_m()),
        ),
        crate::enums::PlayerActionState::NavScreen => (depth * 0.90, (shoulder * 0.84).max(depth)),
        crate::enums::PlayerActionState::Drive => (depth, (shoulder * 0.90).max(depth)),
        _ => (depth, shoulder),
    }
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
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: 0.0,
            side_half_m: 0.0,
            inv_mass: 0.0,
            bounds,
        }
    }

    /// Directional support radius of the oriented torso ellipse along unit normal `(nx, ny)`.
    /// Strictly invariant under 180° rotation `(nx, ny) -> (-nx, -ny)` and `(fx, fy) -> (-fx, -fy)`.
    #[inline]
    pub fn effective_radius_along(&self, nx: f64, ny: f64) -> f64 {
        let f_half = if self.front_half_m > 0.0 {
            self.front_half_m
        } else {
            self.radius
        };
        let s_half = if self.side_half_m > 0.0 {
            self.side_half_m
        } else {
            self.radius
        };
        if (f_half - s_half).abs() <= 1.0e-9 {
            return f_half;
        }
        let flen2 = self.facing_x * self.facing_x + self.facing_y * self.facing_y;
        if flen2 <= 1.0e-12 {
            return self.radius;
        }
        let (fx, fy) = if (flen2 - 1.0).abs() > 1.0e-6 {
            let inv_fl = 1.0 / libm::sqrt(flen2);
            (self.facing_x * inv_fl, self.facing_y * inv_fl)
        } else {
            (self.facing_x, self.facing_y)
        };
        let dot_f = fx * nx + fy * ny;
        let dot_s = -fy * nx + fx * ny;
        libm::hypot(f_half * dot_f, s_half * dot_s)
    }

    /// Maximum bounding half-extent (used by broad-phase and radial fallback).
    #[inline]
    pub fn max_half_extent(&self) -> f64 {
        self.radius.max(self.front_half_m).max(self.side_half_m)
    }
}

#[inline]
pub(crate) fn pair_min_sep(a: &CcdActor, b: &CcdActor, nx: f64, ny: f64) -> f64 {
    a.effective_radius_along(nx, ny) + b.effective_radius_along(nx, ny)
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
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: radius,
            side_half_m: radius,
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
            let (nx, ny, dist) = pair_normal(&actors[i], &actors[j]);
            let pen = pair_min_sep(&actors[i], &actors[j], nx, ny) - dist;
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
    let n = actors.len().min(MAX_CCD_ACTORS);
    if n == 0 {
        return;
    }
    // Only clamp actors that actually violate their own bounds; never disturb healthy actors.
    for a in actors[..n].iter_mut() {
        if a.bounds.violation(a.x, a.y) > EPS_CONVERGED_M {
            let (clx, cly) = a.bounds.clamp(a.x, a.y);
            a.x = clx;
            a.y = cly;
        }
    }

    // Up to 3 local connected-component passes (0 heap allocations via fixed stack arrays).
    // Only actors belonging to an actually penetrating cluster (dist < r_i + r_j - eps) are moved
    // and velocity-damped; unrelated actors elsewhere on the court are completely untouched.
    const MAX_CLUSTER_PASSES: usize = 3;
    const VELOCITY_DAMP_FACTOR: f64 = 0.25;
    for _pass in 0..MAX_CLUSTER_PASSES {
        let mut visited = [false; MAX_CCD_ACTORS];
        let mut any_cluster = false;

        for start in 0..n {
            if visited[start] {
                continue;
            }
            let mut queue = [0usize; MAX_CCD_ACTORS];
            let mut cluster = [0usize; MAX_CCD_ACTORS];
            let mut q_head = 0usize;
            let mut q_tail = 0usize;
            let mut c_len = 0usize;

            visited[start] = true;
            queue[q_tail] = start;
            q_tail += 1;

            while q_head < q_tail {
                let u = queue[q_head];
                q_head += 1;
                cluster[c_len] = u;
                c_len += 1;

                for v in 0..n {
                    if visited[v] {
                        continue;
                    }
                    let (nx, ny, dist) = pair_normal(&actors[u], &actors[v]);
                    let min_sep = pair_min_sep(&actors[u], &actors[v], nx, ny) - EPS_CONVERGED_M;
                    if dist < min_sep {
                        visited[v] = true;
                        queue[q_tail] = v;
                        q_tail += 1;
                    }
                }
            }

            if c_len < 2 {
                continue;
            }
            any_cluster = true;

            // Deterministic ordering by canonical_actor_id (insertion sort on stack slice).
            for i in 1..c_len {
                let key = cluster[i];
                let key_cid = actors[key].canonical_actor_id;
                let mut j = i;
                while j > 0 && actors[cluster[j - 1]].canonical_actor_id > key_cid {
                    cluster[j] = cluster[j - 1];
                    j -= 1;
                }
                cluster[j] = key;
            }

            let mut sum_x = 0.0_f64;
            let mut sum_y = 0.0_f64;
            let mut r_max = 0.0_f64;
            let mut min_bx = f64::NEG_INFINITY;
            let mut max_bx = f64::INFINITY;
            let mut min_by = f64::NEG_INFINITY;
            let mut max_by = f64::INFINITY;
            for &idx in &cluster[..c_len] {
                let a = &actors[idx];
                sum_x += a.x;
                sum_y += a.y;
                let r_ext = a.max_half_extent();
                if r_ext > r_max {
                    r_max = r_ext;
                }
                min_bx = min_bx.max(a.bounds.min_x);
                max_bx = max_bx.min(a.bounds.max_x);
                min_by = min_by.max(a.bounds.min_y);
                max_by = max_by.min(a.bounds.max_y);
            }

            let m = c_len as f64;
            let raw_cx = sum_x / m;
            let raw_cy = sum_y / m;
            let sin_half = libm::sin(core::f64::consts::PI / m).max(0.15);
            let ring_r = (r_max + 0.025) / sin_half;

            let cx = if min_bx + ring_r <= max_bx - ring_r {
                raw_cx.clamp(min_bx + ring_r, max_bx - ring_r)
            } else {
                0.5 * (min_bx + max_bx)
            };
            let cy = if min_by + ring_r <= max_by - ring_r {
                raw_cy.clamp(min_by + ring_r, max_by - ring_r)
            } else {
                0.5 * (min_by + max_by)
            };

            let first = &actors[cluster[0]];
            let base_dx = first.x - raw_cx;
            let base_dy = first.y - raw_cy;
            let base_angle = if libm::hypot(base_dx, base_dy) > 1.0e-6 {
                libm::atan2(base_dy, base_dx)
            } else {
                let (nx, ny) = deterministic_coincident_normal(
                    actors[cluster[0]].canonical_actor_id,
                    actors[cluster[1]].canonical_actor_id,
                );
                libm::atan2(ny, nx)
            };

            for (k, &idx) in cluster[..c_len].iter().enumerate() {
                let theta = base_angle + 2.0 * core::f64::consts::PI * (k as f64) / m;
                let gx = cx + ring_r * libm::cos(theta);
                let gy = cy + ring_r * libm::sin(theta);
                let a = &mut actors[idx];
                let (clx, cly) = a.bounds.clamp(gx, gy);
                a.x = clx;
                a.y = cly;
                a.vx *= VELOCITY_DAMP_FACTOR;
                a.vy *= VELOCITY_DAMP_FACTOR;
            }
        }

        if !any_cluster || measure_max_residual(&actors[..n]) <= EPS_CONVERGED_M {
            break;
        }
    }

    // Final convergence guarantee (0 heap allocations): if any residual penetration survives
    // the 3 local radial passes (e.g., tight corner cascade), lay out only the still-penetrating
    // subset on a compact deterministic grid; if that still collides with a neighbor, fall back
    // to a full-set 4x3 canonical grid so `measure_max_residual <= EPS_CONVERGED_M` ALWAYS holds.
    if measure_max_residual(&actors[..n]) > EPS_CONVERGED_M {
        let mut pen_set = [0usize; MAX_CCD_ACTORS];
        let mut pen_len = 0usize;
        let mut in_pen = [false; MAX_CCD_ACTORS];
        for i in 0..n {
            for j in (i + 1)..n {
                let (nx, ny, dist) = pair_normal(&actors[i], &actors[j]);
                if dist < pair_min_sep(&actors[i], &actors[j], nx, ny) - EPS_CONVERGED_M {
                    if !in_pen[i] {
                        in_pen[i] = true;
                        pen_set[pen_len] = i;
                        pen_len += 1;
                    }
                    if !in_pen[j] {
                        in_pen[j] = true;
                        pen_set[pen_len] = j;
                        pen_len += 1;
                    }
                }
            }
        }
        if pen_len >= 2 {
            for i in 1..pen_len {
                let key = pen_set[i];
                let key_cid = actors[key].canonical_actor_id;
                let mut j = i;
                while j > 0 && actors[pen_set[j - 1]].canonical_actor_id > key_cid {
                    pen_set[j] = pen_set[j - 1];
                    j -= 1;
                }
                pen_set[j] = key;
            }
            let mut r_max = 0.0_f64;
            let mut sum_x = 0.0_f64;
            let mut sum_y = 0.0_f64;
            let mut min_bx = f64::NEG_INFINITY;
            let mut max_bx = f64::INFINITY;
            let mut min_by = f64::NEG_INFINITY;
            let mut max_by = f64::INFINITY;
            for &idx in &pen_set[..pen_len] {
                let a = &actors[idx];
                r_max = r_max.max(a.max_half_extent());
                sum_x += a.x;
                sum_y += a.y;
                min_bx = min_bx.max(a.bounds.min_x);
                max_bx = max_bx.min(a.bounds.max_x);
                min_by = min_by.max(a.bounds.min_y);
                max_by = max_by.min(a.bounds.max_y);
            }
            let pitch = 2.0 * r_max + 0.05;
            let cols = if pen_len <= 4 { pen_len } else { 4 };
            let rows = pen_len.div_ceil(cols);
            let half_w = 0.5 * ((cols - 1) as f64) * pitch;
            let half_h = 0.5 * ((rows - 1) as f64) * pitch;
            let mid_x = 0.5 * (min_bx + max_bx);
            let mid_y = 0.5 * (min_by + max_by);
            let cx = (sum_x / (pen_len as f64))
                .clamp((min_bx + half_w).min(mid_x), (max_bx - half_w).max(mid_x));
            let cy = (sum_y / (pen_len as f64))
                .clamp((min_by + half_h).min(mid_y), (max_by - half_h).max(mid_y));
            for (k, &idx) in pen_set[..pen_len].iter().enumerate() {
                let col = (k % cols) as f64;
                let row = (k / cols) as f64;
                let gx = cx + col * pitch - half_w;
                let gy = cy + row * pitch - half_h;
                let a = &mut actors[idx];
                let (clx, cly) = a.bounds.clamp(gx, gy);
                a.x = clx;
                a.y = cly;
                a.vx *= VELOCITY_DAMP_FACTOR;
                a.vy *= VELOCITY_DAMP_FACTOR;
            }
        }
        if measure_max_residual(&actors[..n]) > EPS_CONVERGED_M {
            let mut r_max = 0.0_f64;
            let mut sum_x = 0.0_f64;
            let mut sum_y = 0.0_f64;
            let mut min_bx = f64::NEG_INFINITY;
            let mut max_bx = f64::INFINITY;
            let mut min_by = f64::NEG_INFINITY;
            let mut max_by = f64::INFINITY;
            for a in &actors[..n] {
                r_max = r_max.max(a.max_half_extent());
                sum_x += a.x;
                sum_y += a.y;
                min_bx = min_bx.max(a.bounds.min_x);
                max_bx = max_bx.min(a.bounds.max_x);
                min_by = min_by.max(a.bounds.min_y);
                max_by = max_by.min(a.bounds.max_y);
            }
            let pitch = 2.0 * r_max + 0.05;
            let mid_x = 0.5 * (min_bx + max_bx);
            let mid_y = 0.5 * (min_by + max_by);
            let cx = (sum_x / (n as f64)).clamp(
                (min_bx + 1.5 * pitch + r_max).min(mid_x),
                (max_bx - 1.5 * pitch - r_max).max(mid_x),
            );
            let cy = (sum_y / (n as f64)).clamp(
                (min_by + pitch + r_max).min(mid_y),
                (max_by - pitch - r_max).max(mid_y),
            );
            let mut order = [0usize; MAX_CCD_ACTORS];
            for (k, slot) in order[..n].iter_mut().enumerate() {
                *slot = k;
            }
            for i in 1..n {
                let key = order[i];
                let key_id = actors[key].canonical_actor_id;
                let mut j = i;
                while j > 0 && actors[order[j - 1]].canonical_actor_id > key_id {
                    order[j] = order[j - 1];
                    j -= 1;
                }
                order[j] = key;
            }
            for (k, &idx) in order[..n].iter().enumerate() {
                let col = (k % 4) as f64;
                let row = (k / 4) as f64;
                let gx = cx + (col - 1.5) * pitch;
                let gy = cy + (row - 1.0) * pitch;
                let a = &mut actors[idx];
                let (clx, cly) = a.bounds.clamp(gx, gy);
                a.x = clx;
                a.y = cly;
                a.vx = 0.0;
                a.vy = 0.0;
            }
        }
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
                    let min_d = pair_min_sep(&actors[i], &actors[j], nx, ny);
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
                    let min_d = pair_min_sep(&actors[i], &actors[j], nx, ny);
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
                        let target = pair_min_sep(&actors[i], &actors[j], nx, ny) + EPS_SEP_M;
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
            let min_d = pair_min_sep(&actors[i], &actors[j], nx, ny) + EPS_SEP_M;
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
    let (nx0, ny0, _) = pair_normal(a, b);
    let r0 = pair_min_sep(a, b, nx0, ny0);
    let c0 = px * px + py * py - r0 * r0;
    let b_coef = px * vx + py * vy;
    if c0 <= 0.0 {
        if b_coef < 0.0 {
            return 0.0;
        }
        return f64::INFINITY;
    }
    let a_coef = vx * vx + vy * vy;
    if a_coef <= 1.0e-18 {
        return f64::INFINITY;
    }
    // Conservative broad-phase bracket with bounding radius so grazing & lateral-rotation hits
    // inside r_max (even when b_coef >= 0 and c_broad < 0) are never missed.
    let r_max = a.max_half_extent() + b.max_half_extent();
    let c_broad = px * px + py * py - r_max * r_max;
    if c_broad >= 0.0 && b_coef >= 0.0 {
        return f64::INFINITY;
    }
    let disc_b = b_coef * b_coef - a_coef * c_broad;
    if disc_b < 0.0 {
        return f64::INFINITY;
    }
    let sqrt_db = libm::sqrt(disc_b);
    let t_enter = if c_broad <= 0.0 {
        0.0
    } else {
        let t0 = (-b_coef - sqrt_db) / a_coef;
        if t0 < 0.0 {
            return f64::INFINITY;
        }
        t0
    };
    let t_exit = (-b_coef + sqrt_db) / a_coef;
    if t_exit <= 0.0 {
        return f64::INFINITY;
    }

    let eval_gap = |t: f64| -> f64 {
        let rx = px + vx * t;
        let ry = py + vy * t;
        let rlen = libm::hypot(rx, ry);
        let (nx, ny) = if rlen > 1.0e-9 {
            (rx / rlen, ry / rlen)
        } else {
            (nx0, ny0)
        };
        rlen - pair_min_sep(a, b, nx, ny)
    };
    let bisect_positive_toi = |mut t_lo: f64, mut t_hi: f64| -> f64 {
        for _ in 0..10 {
            let t_mid = 0.5 * (t_lo + t_hi);
            if eval_gap(t_mid) <= 0.0 {
                t_hi = t_mid;
            } else {
                t_lo = t_mid;
            }
        }
        t_hi.max(1.0e-6)
    };

    // Since c0 > 0 (gap(0) > 0), scan [t_enter, t_exit] with 8 deterministic segments and
    // bisect the first sub-interval where gap(t) <= 0.0.
    if t_enter > 0.0 && eval_gap(t_enter) <= 0.0 {
        return bisect_positive_toi(0.0, t_enter);
    }
    const SAMPLES: usize = 8;
    let dt_span = t_exit - t_enter;
    if dt_span > 0.0 {
        let mut t_prev = t_enter;
        for k in 1..=SAMPLES {
            let t_curr = t_enter + dt_span * (k as f64 / SAMPLES as f64);
            if eval_gap(t_curr) <= 0.0 {
                return bisect_positive_toi(t_prev, t_curr);
            }
            t_prev = t_curr;
        }
    }
    f64::INFINITY
}

fn capture_actor_positions(actors: &[CcdActor]) -> [(f64, f64); 10] {
    let mut out = [(0.0, 0.0); 10];
    for a in actors {
        if a.slot < 10 {
            out[a.slot] = (a.x, a.y);
        }
    }
    out
}

fn record_sub_segment(
    audit: &mut AuditGroundTruthRecord,
    start_positions: [(f64, f64); 10],
    actors: &[CcdActor],
    tau_start: f64,
    tau_end: f64,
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
    // Enforce canonical actor id ascending order in-place (unstable sort uses no scratch allocation).
    actors.sort_unstable_by_key(|a| a.canonical_actor_id);

    // Step 0
    project_joint_depenetration(actors, tick, hooks, audit);
    clamp_near_contact_and_wall_velocities(actors, closing_speed);

    let mut t_rem = dt_s;
    let mut tau_prev = 0.0;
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
            let start_pos = if hooks.capture_sub_segments {
                capture_actor_positions(actors)
            } else {
                [(0.0, 0.0); 10]
            };
            for a in actors.iter_mut() {
                a.x += a.vx * t_rem;
                a.y += a.vy * t_rem;
                let (cx, cy) = a.bounds.clamp(a.x, a.y);
                a.x = cx;
                a.y = cy;
            }
            if hooks.capture_sub_segments {
                record_sub_segment(audit, start_pos, actors, tau_prev, dt_s);
            }
            t_rem = 0.0;
            break;
        }

        if tau_min > 0.0 {
            let start_pos = if hooks.capture_sub_segments {
                capture_actor_positions(actors)
            } else {
                [(0.0, 0.0); 10]
            };
            for a in actors.iter_mut() {
                a.x += a.vx * tau_min;
                a.y += a.vy * tau_min;
                let (cx, cy) = a.bounds.clamp(a.x, a.y);
                a.x = cx;
                a.y = cy;
            }
            let tau_next = tau_prev + tau_min;
            if hooks.capture_sub_segments {
                record_sub_segment(audit, start_pos, actors, tau_prev, tau_next);
            }
            tau_prev = tau_next;
            t_rem -= tau_min;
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
                        if d <= pair_min_sep(&actors[i], &actors[j], nx, ny) + EPS_SEP_M {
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
                let start_pos = if hooks.capture_sub_segments {
                    capture_actor_positions(actors)
                } else {
                    [(0.0, 0.0); 10]
                };
                for a in actors.iter_mut() {
                    a.x += a.vx * tau_step;
                    a.y += a.vy * tau_step;
                    let (cx, cy) = a.bounds.clamp(a.x, a.y);
                    a.x = cx;
                    a.y = cy;
                }
                let next_t = tau_prev + tau_step;
                if hooks.capture_sub_segments {
                    record_sub_segment(audit, start_pos, actors, tau_prev, next_t);
                }
                tau_prev = next_t;
                t_rem -= tau_step;
            }
        }
        if t_rem > 1.0e-12 {
            // Only the components still pressing against each other stop at their
            // surface. Players that are not touching anything keep integrating
            // their own velocity over the remaining time (ISS-021), so a local
            // non-convergence cannot stall the rest of the court.
            let mut locked = [false; MAX_CCD_ACTORS];
            for i in 0..n {
                for j in (i + 1)..n {
                    let (nx, ny, d) = pair_normal(&actors[i], &actors[j]);
                    if d <= pair_min_sep(&actors[i], &actors[j], nx, ny) + EPS_SEP_M {
                        locked[i] = true;
                        locked[j] = true;
                    }
                }
            }
            let start_pos = if hooks.capture_sub_segments {
                capture_actor_positions(actors)
            } else {
                [(0.0, 0.0); 10]
            };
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
            // The advanced players may now touch a locked component; resolve that
            // without moving the locked ones, then drop the consumed time.
            project_joint_depenetration(actors, tick, hooks, audit);
            clamp_near_contact_and_wall_velocities(actors, closing_speed);
            if hooks.capture_sub_segments {
                record_sub_segment(audit, start_pos, actors, tau_prev, dt_s);
            }
        }
    }

    contact_pairs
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

/// Canonical angle normalization: caller must ensure `angle.is_finite()`.
/// Output is strictly in `(-PI, PI]`, normalizing `-0.0 -> 0.0` and `-PI -> +PI`.
#[inline]
pub fn wrap_angle_pi(angle: f64) -> f64 {
    let mut a = libm::remainder(angle, 2.0 * core::f64::consts::PI);
    if a <= -core::f64::consts::PI {
        a += 2.0 * core::f64::consts::PI;
    }
    if a > core::f64::consts::PI {
        a -= 2.0 * core::f64::consts::PI;
    }
    if a == -0.0 {
        a = 0.0;
    }
    if a == -core::f64::consts::PI {
        a = core::f64::consts::PI;
    }
    a
}

/// Advance one deterministic `dt_s` step of `GroundPrep` horizontal braking and rim-facing yaw alignment.
#[inline]
pub fn step_ground_prep_kinematics(
    vx_m_s: &mut f64,
    vy_m_s: &mut f64,
    facing_rad: &mut f64,
    pos_xy: (f64, f64),
    rim_xy: (f64, f64),
    cfg: &crate::ShotKinematicsConfigV1,
    dt_s: f64,
) {
    let speed = libm::hypot(*vx_m_s, *vy_m_s);
    let dv = cfg.prep_brake_decel_m_s2 * dt_s;
    if speed <= dv || speed <= 1.0e-12 {
        *vx_m_s = 0.0;
        *vy_m_s = 0.0;
    } else {
        let scale = (speed - dv) / speed;
        *vx_m_s *= scale;
        *vy_m_s *= scale;
    }

    let rim_dx = rim_xy.0 - pos_xy.0;
    let rim_dy = rim_xy.1 - pos_xy.1;
    if libm::hypot(rim_dx, rim_dy) > 1.0e-9 {
        let target = libm::atan2(rim_dy, rim_dx);
        let delta = wrap_angle_pi(target - *facing_rad);
        let max_step = cfg.prep_yaw_rate_rad_s * dt_s;
        let step = delta.clamp(-max_step, max_step);
        *facing_rad = wrap_angle_pi(*facing_rad + step);
    }
}

/// Deterministic open-court lookahead predictor for `TakeoffKinematicsSnapshot` after `prep_ticks`
/// of `GroundPrep` braking and yaw alignment.
#[allow(clippy::too_many_arguments)]
pub fn predict_ground_prep_takeoff(
    mut x_m: f64,
    mut y_m: f64,
    mut vx_m_s: f64,
    mut vy_m_s: f64,
    mut facing_rad: f64,
    rim_xy: (f64, f64),
    prep_ticks: u8,
    cfg: &crate::ShotKinematicsConfigV1,
    takeoff_tick: u32,
) -> crate::TakeoffKinematicsSnapshot {
    const DT_S: f64 = 0.1;
    for _ in 0..prep_ticks {
        step_ground_prep_kinematics(
            &mut vx_m_s,
            &mut vy_m_s,
            &mut facing_rad,
            (x_m, y_m),
            rim_xy,
            cfg,
            DT_S,
        );
        x_m += vx_m_s * DT_S;
        y_m += vy_m_s * DT_S;
    }
    let horiz_speed_m_s = libm::hypot(vx_m_s, vy_m_s);
    let rim_dx = rim_xy.0 - x_m;
    let rim_dy = rim_xy.1 - y_m;
    let facing_err_rad = if libm::hypot(rim_dx, rim_dy) > 1.0e-9 {
        let rim_angle = libm::atan2(rim_dy, rim_dx);
        wrap_angle_pi(rim_angle - facing_rad)
            .abs()
            .min(core::f64::consts::PI)
    } else {
        0.0
    };
    crate::TakeoffKinematicsSnapshot {
        horiz_speed_m_s,
        facing_err_rad,
        takeoff_tick,
    }
}

#[cfg(test)]
mod wave1_physics_tests {
    use super::*;
    use crate::config_ir::RuleSet;

    #[test]
    fn canonical_radial_fallback_isolates_local_cluster_and_preserves_distant_players() {
        let geom = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = geom.playable_bounds(0.35);

        // 3 piled-up actors in the paint (indices 0, 1, 2) + 2 distant actors (indices 3, 4)
        let mut actors = [
            CcdActor {
                slot: 0,
                canonical_actor_id: 1,
                x: 11.0,
                y: 0.5,
                vx: 2.0,
                vy: -1.6,
                radius: 0.35,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.35,
                side_half_m: 0.35,
                inv_mass: 1.0 / 95.0,
                bounds,
            },
            CcdActor {
                slot: 1,
                canonical_actor_id: 2,
                x: 11.05,
                y: 0.52,
                vx: -1.2,
                vy: 0.8,
                radius: 0.35,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.35,
                side_half_m: 0.35,
                inv_mass: 1.0 / 100.0,
                bounds,
            },
            CcdActor {
                slot: 5,
                canonical_actor_id: 6,
                x: 10.98,
                y: 0.48,
                vx: 0.4,
                vy: 2.4,
                radius: 0.35,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.35,
                side_half_m: 0.35,
                inv_mass: 1.0 / 105.0,
                bounds,
            },
            CcdActor {
                slot: 2,
                canonical_actor_id: 3,
                x: -6.5,
                y: -5.2,
                vx: 3.75,
                vy: -1.25,
                radius: 0.35,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.35,
                side_half_m: 0.35,
                inv_mass: 1.0 / 90.0,
                bounds,
            },
            CcdActor {
                slot: 6,
                canonical_actor_id: 7,
                x: 2.25,
                y: 6.1,
                vx: -2.1,
                vy: 0.9,
                radius: 0.35,
                facing_x: 1.0,
                facing_y: 0.0,
                front_half_m: 0.35,
                side_half_m: 0.35,
                inv_mass: 1.0 / 92.0,
                bounds,
            },
        ];

        let distant_before = [
            (actors[3].x, actors[3].y, actors[3].vx, actors[3].vy),
            (actors[4].x, actors[4].y, actors[4].vx, actors[4].vy),
        ];

        let mut audit = AuditGroundTruthRecord::default();
        let hooks = CcdDebugHooks {
            force_dykstra_early_exit: true,
            ..CcdDebugHooks::default()
        };
        project_joint_depenetration(&mut actors, 42, hooks, &mut audit);

        // Distant actors must be 100% untouched (bit-for-bit identical position and velocity).
        assert_eq!(
            (actors[3].x, actors[3].y, actors[3].vx, actors[3].vy),
            distant_before[0],
            "distant actor 3 must not be moved or slowed by local cluster fallback"
        );
        assert_eq!(
            (actors[4].x, actors[4].y, actors[4].vx, actors[4].vy),
            distant_before[1],
            "distant actor 4 must not be moved or slowed by local cluster fallback"
        );

        // Colliding cluster (0, 1, 2) must be cleanly separated, in bounds, and velocity-attenuated.
        assert!(
            measure_max_residual(&actors) <= EPS_CONVERGED_M,
            "residual penetration must be resolved, got {}",
            measure_max_residual(&actors)
        );
        for a in &actors[..3] {
            assert_eq!(a.bounds.violation(a.x, a.y), 0.0);
        }
        assert!((actors[0].vx - 0.5).abs() < 1e-9);
        assert!((actors[0].vy - (-0.4)).abs() < 1e-9);
        assert!(audit
            .warnings
            .iter()
            .any(|w| matches!(w, AuditWarning::DepenetrationFallbackUsed { tick: 42, .. })));
    }

    #[test]
    fn geometry_three_pointer_shot_zone_and_anisotropic_bounds() {
        let nba = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let fiba = CourtGeometry::from_rules(&RuleSet::fiba_default().court);

        // Behind attacking endline (OOB) must never be classified as a 3-pointer.
        assert!(!nba.is_three_pointer(nba.half_length_m + 0.2, 6.9, 1.0));
        assert!(!fiba.is_three_pointer(-fiba.half_length_m - 0.2, 6.8, -1.0));

        // Backcourt heave is a rules 3-pointer, but NOT in tactical frontcourt three range.
        assert!(nba.is_three_pointer(-5.0, 0.0, 1.0));
        assert!(!nba.is_in_frontcourt_three_range(-5.0, 0.0, 1.0, 9.0));
        assert!(!nba.is_in_frontcourt_three_range(1.5, 0.0, 1.0, 8.8)); // >11m from rim
        assert!(nba.is_in_frontcourt_three_range(5.0, 0.0, 1.0, 8.8));

        // Dynamic corner break: FIBA corner break (~2.99m) is much shorter than NBA (~4.33m).
        assert!((nba.corner_break_dx() - 4.327).abs() < 0.05);
        assert!((fiba.corner_break_dx() - 2.990).abs() < 0.05);
        // At dx_from_endline = 3.6m, y = 6.75m: NBA is Corner3 (3), FIBA is AboveBreak3 (4).
        let nba_x = nba.half_length_m - 3.6;
        let fiba_x = fiba.half_length_m - 3.6;
        assert_eq!(nba.shot_zone(nba_x, 6.9, 1.0), 3);
        assert_eq!(fiba.shot_zone(fiba_x, 6.9, 1.0), 4);

        // Anisotropic nav bounds preserve legal corner-3 spacing for both NBA and FIBA.
        for geom in [&nba, &fiba] {
            let b = geom.inbounds_nav_bounds_xy(0.85, 0.42);
            let corner_x = geom.half_length_m - 1.5;
            let corner_y = b.max_y;
            assert!(!geom.is_out_of_bounds(corner_x, corner_y));
            assert!(geom.is_three_pointer(corner_x, corner_y, 1.0));
            assert_eq!(geom.shot_zone(corner_x, corner_y, 1.0), 3);
        }
    }
}

#[cfg(test)]
mod anisotropic_body_tests {
    use super::*;
    use crate::config_ir::{PhysicalProfile, RuleSet};
    use crate::enums::PlayerActionState;

    fn sample_center() -> PhysicalProfile {
        PhysicalProfile {
            height_cm: 213.0,
            wingspan_cm: 224.0,
            standing_reach_cm: 282.0,
            weight_kg: 115.0,
            age: 26,
            dominant_hand: 0,
            display_position: 4,
        }
    }

    fn sample_guard() -> PhysicalProfile {
        PhysicalProfile {
            height_cm: 190.0,
            wingspan_cm: 198.0,
            standing_reach_cm: 248.0,
            weight_kg: 86.0,
            age: 25,
            dominant_hand: 0,
            display_position: 0,
        }
    }

    #[test]
    fn static_physical_profile_distinguishes_depth_shoulder_and_planted_screen_width() {
        let center = sample_center();
        let guard = sample_guard();
        assert!(center.shoulder_half_width_m() > center.torso_depth_half_m() + 0.08);
        assert!(center.screen_half_width_m() > center.collision_radius_m() + 0.08);
        assert!(center.screen_half_width_m() > guard.screen_half_width_m());
        let (f_scr, s_scr) =
            actor_body_half_extents(&center, PlayerActionState::SetScreen, true, 0.0);
        let (f_nav, s_nav) =
            actor_body_half_extents(&guard, PlayerActionState::NavScreen, true, 4.0);
        assert!(
            s_scr > f_scr + 0.15,
            "planted screen must be much wider laterally than front-to-back"
        );
        assert!(
            s_nav < guard.shoulder_half_width_m(),
            "NavScreen must tuck shoulders skinnier"
        );
        assert!(f_nav < guard.torso_depth_half_m());
    }

    #[test]
    fn oriented_screen_blocks_wider_laterally_when_facing_defender_and_preserves_180_symmetry() {
        let geometry = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = geometry.playable_bounds(0.30);
        let center = sample_center();
        let (f_scr, s_scr) =
            actor_body_half_extents(&center, PlayerActionState::SetScreen, true, 0.0);

        // Screener facing +X (toward defender approaching from +X): lateral normal is +Y
        let facing_def = CcdActor {
            slot: 0,
            canonical_actor_id: 0,
            x: 0.0,
            y: 0.0,
            vx: 0.0,
            vy: 0.0,
            radius: center.collision_radius_m(),
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: f_scr,
            side_half_m: s_scr,
            inv_mass: 1.0 / center.weight_kg,
            bounds,
        };
        // Screener rotated 90 deg (sideways, facing +Y): lateral normal +Y sees thin chest/back
        let sideways = CcdActor {
            facing_x: 0.0,
            facing_y: 1.0,
            ..facing_def
        };
        // 180 deg rotated screener (facing -X)
        let rotated_180 = CcdActor {
            facing_x: -1.0,
            facing_y: 0.0,
            ..facing_def
        };

        let r_lat_facing = facing_def.effective_radius_along(0.0, 1.0);
        let r_lat_sideways = sideways.effective_radius_along(0.0, 1.0);
        let r_lat_180 = rotated_180.effective_radius_along(0.0, -1.0);
        assert!(
            r_lat_facing > r_lat_sideways + 0.15,
            "facing defender must present full lateral shoulder wall ({r_lat_facing} vs {r_lat_sideways})"
        );
        assert!(
            (r_lat_facing - r_lat_180).abs() < 1.0e-12,
            "must be 180-deg symmetric"
        );
    }

    #[test]
    fn pair_toi_catches_grazing_wide_shoulder_and_guards_unnormalized_facing() {
        let geometry = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = geometry.playable_bounds(0.30);
        // Screener at (0, 0) facing +X (wide shoulder along Y = 0.46m, thin front = 0.24m).
        let screener = CcdActor {
            slot: 0,
            canonical_actor_id: 0,
            x: 0.0,
            y: 0.0,
            vx: 0.0,
            vy: 0.0,
            radius: 0.28,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: 0.24,
            side_half_m: 0.46,
            inv_mass: 1.0 / 112.0,
            bounds,
        };
        // Defender moving -X at y = 0.62m: misses isotropic radius (0.28+0.28=0.56)
        // and misses front_half (0.24+0.24=0.48), but clips wide lateral shoulder (0.46+0.28=0.74).
        let chaser = CcdActor {
            slot: 1,
            canonical_actor_id: 1,
            x: 0.90,
            y: 0.62,
            vx: -10.0,
            vy: 0.0,
            radius: 0.28,
            facing_x: -1.0,
            facing_y: 0.0,
            front_half_m: 0.24,
            side_half_m: 0.28,
            inv_mass: 1.0 / 88.0,
            bounds,
        };
        let toi = pair_toi(&screener, &chaser);
        assert!(
            toi.is_finite() && toi > 0.0 && toi < 0.1,
            "grazing wide-shoulder TOI must be detected inside 0.1s tick, got {toi}"
        );
        // Unnormalized and zero facing vectors must not inflate or produce NaN.
        let unnorm = CcdActor {
            facing_x: 3.0,
            facing_y: 4.0,
            ..screener
        };
        let r_unnorm = unnorm.effective_radius_along(0.0, 1.0);
        assert!(
            r_unnorm.is_finite() && r_unnorm <= screener.side_half_m + 1.0e-9,
            "unnormalized facing must be normalized, got {r_unnorm}"
        );
        let zero_f = CcdActor {
            facing_x: 0.0,
            facing_y: 0.0,
            ..screener
        };
        assert!((zero_f.effective_radius_along(0.0, 1.0) - screener.radius).abs() < 1.0e-12);

        // Separated at t=0 along front axis (dist=0.65 > r0=0.48), sweeping past wide lateral shoulder
        // (r_lat=0.74 > 0.65): pair_toi must return strictly positive TOI via bisection, never 0.0.
        let passer = CcdActor {
            x: 0.65,
            y: 0.05,
            vx: -4.0,
            vy: 5.5,
            ..chaser
        };
        let toi_bisect = pair_toi(&screener, &passer);
        assert!(
            toi_bisect.is_finite() && toi_bisect > 1.0e-5 && toi_bisect < 0.1,
            "separated sweeping actor must yield strictly positive bisected TOI, got {toi_bisect}"
        );

        // Oblique -45 deg screener grazed before t_closest must not be missed.
        let inv_s2 = core::f64::consts::FRAC_1_SQRT_2;
        let oblique_scr = CcdActor {
            facing_x: inv_s2,
            facing_y: -inv_s2,
            ..screener
        };
        let oblique_chaser = CcdActor {
            x: 0.90,
            y: 0.65,
            vx: -10.0,
            vy: 0.0,
            ..chaser
        };
        let toi_oblique = pair_toi(&oblique_scr, &oblique_chaser);
        assert!(
            toi_oblique.is_finite() && toi_oblique > 1.0e-5 && toi_oblique < 0.1,
            "oblique -45 deg pre-t_closest grazing hit must be detected, got {toi_oblique}"
        );

        // c0 > 0, c_broad < 0, b_coef >= 0 lateral-rotation into wide shoulder must be detected.
        let lateral_rot = CcdActor {
            x: 0.49,
            y: 0.05,
            vx: 0.0,
            vy: 5.0,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: 0.24,
            side_half_m: 0.46,
            ..chaser
        };
        let toi_lat = pair_toi(&screener, &lateral_rot);
        assert!(
            toi_lat.is_finite() && toi_lat > 1.0e-5 && toi_lat < 0.1,
            "lateral-rotation hit with c_broad < 0 and b_coef >= 0 must be detected, got {toi_lat}"
        );
    }
}
