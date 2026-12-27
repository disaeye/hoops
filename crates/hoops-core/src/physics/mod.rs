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
        crate::enums::PlayerActionState::SetScreen if speed_m_s <= crate::world_physics::SCREEN_PLANTED_MAX_SPEED_M_S => {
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

/// Directional support radius of an oriented torso ellipse `(front_half_m, side_half_m)`
/// aligned to `(facing_x, facing_y)` along unit normal `(nx, ny)`.
/// Single source of truth shared by LiveBall CCD, DeadBall kinematics, and invariant checks.
#[inline]
pub fn oriented_ellipse_radius_along(
    facing_x: f64,
    facing_y: f64,
    front_half_m: f64,
    side_half_m: f64,
    fallback_radius: f64,
    nx: f64,
    ny: f64,
) -> f64 {
    let f_half = if front_half_m > 0.0 {
        front_half_m
    } else {
        fallback_radius
    };
    let s_half = if side_half_m > 0.0 {
        side_half_m
    } else {
        fallback_radius
    };
    if (f_half - s_half).abs() <= 1.0e-9 {
        return f_half;
    }
    let flen2 = facing_x * facing_x + facing_y * facing_y;
    if flen2 <= 1.0e-12 {
        return fallback_radius;
    }
    let (fx, fy) = if (flen2 - 1.0).abs() > 1.0e-6 {
        let inv_fl = 1.0 / libm::sqrt(flen2);
        (facing_x * inv_fl, facing_y * inv_fl)
    } else {
        (facing_x, facing_y)
    };
    let dot_f = fx * nx + fy * ny;
    let dot_s = -fy * nx + fx * ny;
    libm::hypot(f_half * dot_f, s_half * dot_s)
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
        oriented_ellipse_radius_along(
            self.facing_x,
            self.facing_y,
            self.front_half_m,
            self.side_half_m,
            self.radius,
            nx,
            ny,
        )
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

/// Derives a unit separation normal for coincident centers strictly from rotatable
/// physical state `(v, facing, position)` before falling back to a canonical tie-breaker.
/// Under any 180-degree scene rotation `(x, y, vx, vy, fx, fy) -> (-x, -y, -vx, -vy, -fx, -fy)`,
/// all physical branches negate `(nx, ny)` identically.
fn rotatable_coincident_normal(a: &CcdActor, b: &CcdActor) -> (f64, f64) {
    let candidates = [
        (b.vx - a.vx, b.vy - a.vy),
        (b.facing_x - a.facing_x, b.facing_y - a.facing_y),
        (a.facing_x + b.facing_x, a.facing_y + b.facing_y),
        (a.vx + b.vx, a.vy + b.vy),
        (-0.5 * (a.x + b.x), -0.5 * (a.y + b.y)),
    ];
    for (cx, cy) in candidates {
        let len = libm::hypot(cx, cy);
        if len > 1.0e-9 {
            return (cx / len, cy / len);
        }
    }
    deterministic_coincident_normal(a.canonical_actor_id, b.canonical_actor_id)
}

fn pair_normal(a: &CcdActor, b: &CcdActor) -> (f64, f64, f64) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let dist = libm::hypot(dx, dy);
    if dist <= 1.0e-9 {
        let (nx, ny) = rotatable_coincident_normal(a, b);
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

/// Local, mass-weighted, momentum-preserving fallback for non-converged or forced-exit
/// depenetration. Touches ONLY actors in currently penetrating components (leaving distant
/// actors bitwise identical), never slashes or zeroes velocities, and emits
/// `AuditWarning::DepenetrationFallbackUsed` for full diagnosability (0 heap allocations).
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
    let mut active = [false; MAX_CCD_ACTORS];
    for i in 0..n {
        if actors[i].bounds.violation(actors[i].x, actors[i].y) > EPS_CONVERGED_M {
            active[i] = true;
        }
        for j in (i + 1)..n {
            let (nx, ny, dist) = pair_normal(&actors[i], &actors[j]);
            if dist < pair_min_sep(&actors[i], &actors[j], nx, ny) - EPS_CONVERGED_M {
                active[i] = true;
                active[j] = true;
            }
        }
    }

    // Iterative local inverse-mass-weighted projection (omega = 1.0, no velocity damping,
    // no grid/ring teleportation). Expand active set only if a moved actor touches another.
    const MAX_FALLBACK_SWEEPS: usize = 256;
    for _sweep in 0..MAX_FALLBACK_SWEEPS {
        let mut max_res = 0.0_f64;
        for i in 0..n {
            if !active[i] {
                continue;
            }
            let v = actors[i].bounds.violation(actors[i].x, actors[i].y);
            if v > EPS_CONVERGED_M {
                let (cx, cy) = actors[i].bounds.clamp(actors[i].x, actors[i].y);
                actors[i].x = cx;
                actors[i].y = cy;
                max_res = max_res.max(v);
            }
        }
        for i in 0..n {
            for j in (i + 1)..n {
                if !active[i] && !active[j] {
                    continue;
                }
                let (nx, ny, dist) = pair_normal(&actors[i], &actors[j]);
                let min_d = pair_min_sep(&actors[i], &actors[j], nx, ny);
                let pen = min_d - dist;
                if pen > EPS_CONVERGED_M {
                    active[i] = true;
                    active[j] = true;
                    max_res = max_res.max(pen);
                    let push = pen + EPS_SEP_M;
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
                    let (cxi, cyi) = actors[i].bounds.clamp(actors[i].x, actors[i].y);
                    actors[i].x = cxi;
                    actors[i].y = cyi;
                    let (cxj, cyj) = actors[j].bounds.clamp(actors[j].x, actors[j].y);
                    actors[j].x = cxj;
                    actors[j].y = cyj;
                }
            }
        }
        if max_res <= EPS_CONVERGED_M {
            break;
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

    // 3. Local mass-weighted, momentum-preserving fallback (emits DepenetrationFallbackUsed)
    let final_res = measure_max_residual(actors);
    if final_res > EPS_CONVERGED_M {
        canonical_radial_fallback(actors, tick, final_res, audit);
    }
}

/// Projected Gauss-Seidel (PGS) sequential-impulse velocity solver (0 heap allocations).
/// Enforces non-approaching pair constraints (`v_rel >= -e * v_rel0`) and outer wall
/// constraints simultaneously via accumulated non-negative impulses (`lambda >= 0`),
/// conserving linear momentum strictly across unequal masses and remaining team-blind.
fn solve_contact_velocities_pgs(
    actors: &mut [CcdActor],
    closing_speed: &mut [f64; 10],
    restitution: f64,
    mut contact_pairs: Option<&mut ContactPairs>,
) {
    let n = actors.len().min(MAX_CCD_ACTORS);
    if n == 0 {
        return;
    }

    #[derive(Clone, Copy, Default)]
    struct PairContact {
        i: usize,
        j: usize,
        nx: f64,
        ny: f64,
        target_vn: f64,
        inv_mass_sum: f64,
        lambda: f64,
    }

    let mut contacts = [PairContact::default(); MAX_PLAYER_CIRCLE_PAIRS];
    let mut c_len = 0usize;

    for i in 0..n {
        for j in (i + 1)..n {
            let (nx, ny, dist) = pair_normal(&actors[i], &actors[j]);
            let min_d = pair_min_sep(&actors[i], &actors[j], nx, ny) + EPS_SEP_M;
            let approaching_soon = dist <= min_d || pair_toi(&actors[i], &actors[j]) <= 1.0e-7;
            if approaching_soon {
                let rvx = actors[j].vx - actors[i].vx;
                let rvy = actors[j].vy - actors[i].vy;
                let v_rel = rvx * nx + rvy * ny;
                if actors[i].slot / 5 != actors[j].slot / 5 && v_rel < 0.0 {
                    if let Some(cp) = contact_pairs.as_deref_mut() {
                        cp.push((actors[i].slot as u8, actors[j].slot as u8));
                    }
                    let speed = -v_rel;
                    let (si, sj) = (actors[i].slot, actors[j].slot);
                    if si < 10 && speed > closing_speed[si] {
                        closing_speed[si] = speed;
                    }
                    if sj < 10 && speed > closing_speed[sj] {
                        closing_speed[sj] = speed;
                    }
                }
                let target_vn = if v_rel < 0.0 && restitution > 0.0 {
                    -restitution * v_rel
                } else {
                    0.0
                };
                contacts[c_len] = PairContact {
                    i,
                    j,
                    nx,
                    ny,
                    target_vn,
                    inv_mass_sum: (actors[i].inv_mass + actors[j].inv_mass).max(1.0e-9),
                    lambda: 0.0,
                };
                c_len += 1;
            }
        }
    }

    // Track active wall normals per actor (min_x, max_x, min_y, max_y).
    let mut wall_min_x = [false; MAX_CCD_ACTORS];
    let mut wall_max_x = [false; MAX_CCD_ACTORS];
    let mut wall_min_y = [false; MAX_CCD_ACTORS];
    let mut wall_max_y = [false; MAX_CCD_ACTORS];
    let mut any_wall = false;
    for i in 0..n {
        let a = &actors[i];
        if a.x <= a.bounds.min_x + EPS_SEP_M {
            wall_min_x[i] = true;
            any_wall = true;
        }
        if a.x >= a.bounds.max_x - EPS_SEP_M {
            wall_max_x[i] = true;
            any_wall = true;
        }
        if a.y <= a.bounds.min_y + EPS_SEP_M {
            wall_min_y[i] = true;
            any_wall = true;
        }
        if a.y >= a.bounds.max_y - EPS_SEP_M {
            wall_max_y[i] = true;
            any_wall = true;
        }
    }

    if c_len == 0 && !any_wall {
        return;
    }

    let mut lam_wx_min = [0.0_f64; MAX_CCD_ACTORS];
    let mut lam_wx_max = [0.0_f64; MAX_CCD_ACTORS];
    let mut lam_wy_min = [0.0_f64; MAX_CCD_ACTORS];
    let mut lam_wy_max = [0.0_f64; MAX_CCD_ACTORS];

    const MAX_PGS_ITERS: usize = 32;
    for _iter in 0..MAX_PGS_ITERS {
        let mut max_delta_v = 0.0_f64;
        for c in &mut contacts[..c_len] {
            let rvx = actors[c.j].vx - actors[c.i].vx;
            let rvy = actors[c.j].vy - actors[c.i].vy;
            let vn = rvx * c.nx + rvy * c.ny;
            let dlam_raw = (c.target_vn - vn) / c.inv_mass_sum;
            let lam_new = (c.lambda + dlam_raw).max(0.0);
            let dlam = lam_new - c.lambda;
            c.lambda = lam_new;
            if dlam.abs() > 0.0 {
                let dvi = dlam * actors[c.i].inv_mass;
                let dvj = dlam * actors[c.j].inv_mass;
                actors[c.i].vx -= c.nx * dvi;
                actors[c.i].vy -= c.ny * dvi;
                actors[c.j].vx += c.nx * dvj;
                actors[c.j].vy += c.ny * dvj;
                max_delta_v = max_delta_v.max(dvi.abs()).max(dvj.abs());
            }
        }
        if any_wall {
            for i in 0..n {
                let wi = actors[i].inv_mass.max(1.0e-9);
                if wall_min_x[i] {
                    // Inward normal (+1, 0): require vx >= 0
                    let dlam_raw = -actors[i].vx / wi;
                    let lam_new = (lam_wx_min[i] + dlam_raw).max(0.0);
                    let dlam = lam_new - lam_wx_min[i];
                    lam_wx_min[i] = lam_new;
                    if dlam.abs() > 0.0 {
                        let dv = dlam * wi;
                        actors[i].vx += dv;
                        max_delta_v = max_delta_v.max(dv.abs());
                    }
                }
                if wall_max_x[i] {
                    // Inward normal (-1, 0): require vx <= 0
                    let dlam_raw = actors[i].vx / wi;
                    let lam_new = (lam_wx_max[i] + dlam_raw).max(0.0);
                    let dlam = lam_new - lam_wx_max[i];
                    lam_wx_max[i] = lam_new;
                    if dlam.abs() > 0.0 {
                        let dv = dlam * wi;
                        actors[i].vx -= dv;
                        max_delta_v = max_delta_v.max(dv.abs());
                    }
                }
                if wall_min_y[i] {
                    // Inward normal (0, +1): require vy >= 0
                    let dlam_raw = -actors[i].vy / wi;
                    let lam_new = (lam_wy_min[i] + dlam_raw).max(0.0);
                    let dlam = lam_new - lam_wy_min[i];
                    lam_wy_min[i] = lam_new;
                    if dlam.abs() > 0.0 {
                        let dv = dlam * wi;
                        actors[i].vy += dv;
                        max_delta_v = max_delta_v.max(dv.abs());
                    }
                }
                if wall_max_y[i] {
                    // Inward normal (0, -1): require vy <= 0
                    let dlam_raw = actors[i].vy / wi;
                    let lam_new = (lam_wy_max[i] + dlam_raw).max(0.0);
                    let dlam = lam_new - lam_wy_max[i];
                    lam_wy_max[i] = lam_new;
                    if dlam.abs() > 0.0 {
                        let dv = dlam * wi;
                        actors[i].vy -= dv;
                        max_delta_v = max_delta_v.max(dv.abs());
                    }
                }
            }
        }
        if max_delta_v <= 1.0e-11 {
            break;
        }
    }
}

/// Analytical + derivative-bracketed earliest non-negative pair TOI
/// (`0.0` if touching/overlapping and approaching). Catches brief anisotropic grazing
/// contacts via interior local-minimum search (golden section + bisection, 0 heap allocs).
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
        for _ in 0..24 {
            let t_mid = 0.5 * (t_lo + t_hi);
            if eval_gap(t_mid) <= 0.0 {
                t_hi = t_mid;
            } else {
                t_lo = t_mid;
            }
        }
        t_hi.max(1.0e-9)
    };

    if t_enter > 0.0 && eval_gap(t_enter) <= 0.0 {
        return bisect_positive_toi(0.0, t_enter);
    }

    // Scan [t_enter, t_exit] with 16 segments; whenever a sub-interval has gap > 0 at
    // both endpoints but a downward-then-upward slope (local minimum inside), locate the
    // exact minimum with golden-section search so arbitrarily brief grazing overlaps are caught.
    const SAMPLES: usize = 16;
    const INV_PHI: f64 = 0.6180339887498949;
    let dt_span = t_exit - t_enter;
    if dt_span > 0.0 {
        let mut t_prev = t_enter;
        let mut g_prev = eval_gap(t_prev);
        for k in 1..=SAMPLES {
            let t_curr = t_enter + dt_span * (k as f64 / SAMPLES as f64);
            let g_curr = eval_gap(t_curr);
            if g_curr <= 0.0 {
                return bisect_positive_toi(t_prev, t_curr);
            }
            let h = ((t_curr - t_prev) * 1.0e-4).max(1.0e-10);
            if t_curr - t_prev > 2.0 * h {
                let d_lo = eval_gap(t_prev + h) - g_prev;
                let d_hi = g_curr - eval_gap(t_curr - h);
                if d_lo < 0.0 && d_hi > 0.0 {
                    let mut a_t = t_prev;
                    let mut b_t = t_curr;
                    let mut c_t = b_t - INV_PHI * (b_t - a_t);
                    let mut d_t = a_t + INV_PHI * (b_t - a_t);
                    let mut fc = eval_gap(c_t);
                    let mut fd = eval_gap(d_t);
                    for _ in 0..18 {
                        if fc <= 0.0 {
                            return bisect_positive_toi(t_prev, c_t);
                        }
                        if fd <= 0.0 {
                            return bisect_positive_toi(t_prev, d_t);
                        }
                        if fc < fd {
                            b_t = d_t;
                            d_t = c_t;
                            fd = fc;
                            c_t = b_t - INV_PHI * (b_t - a_t);
                            fc = eval_gap(c_t);
                        } else {
                            a_t = c_t;
                            c_t = d_t;
                            fc = fd;
                            d_t = a_t + INV_PHI * (b_t - a_t);
                            fd = eval_gap(d_t);
                        }
                    }
                    let t_min = 0.5 * (a_t + b_t);
                    if eval_gap(t_min) <= 0.0 {
                        return bisect_positive_toi(t_prev, t_min);
                    }
                }
            }
            t_prev = t_curr;
            g_prev = g_curr;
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

/// Full §7.2 Swept CCD pipeline (Step 0 depenetration + PGS velocity solve,
/// Step 1..32 simultaneous TOI + PGS impulse solver, Step 33 substepped completion).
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

    // Step 0: resolve any pre-existing overlap and enforce non-approaching contact velocities.
    project_joint_depenetration(actors, tick, hooks, audit);
    solve_contact_velocities_pgs(actors, closing_speed, 0.0, None);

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

        // Team-blind PGS simultaneous collision impulse (restitution = 0.05) + rules observation.
        solve_contact_velocities_pgs(actors, closing_speed, 0.05, Some(&mut contact_pairs));
        if measure_max_residual(actors) > EPS_CONVERGED_M {
            project_joint_depenetration(actors, tick, hooks, audit);
            solve_contact_velocities_pgs(actors, closing_speed, 0.0, None);
        }
    }

    // Step 33: surface-sliding convergence loop with PGS velocity resolution.
    if t_rem > 1.0e-12 {
        for _iter in 0..MAX_SURFACE_LOCK_ITERS {
            if t_rem <= 1.0e-12 {
                break;
            }
            solve_contact_velocities_pgs(actors, closing_speed, 0.0, Some(&mut contact_pairs));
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
            if tau_next > 1.0e-9 {
                let tau_step = t_rem.min(tau_next);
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
            } else {
                // Re-project any micro-overlap preventing positive TOI advance.
                project_joint_depenetration(actors, tick, hooks, audit);
                solve_contact_velocities_pgs(actors, closing_speed, 0.0, None);
            }
        }

        // Bounded substepped completion if TOI budget is still exhausted:
        // advance ALL actors over remaining t_rem (never freeze locked components or drop time).
        if t_rem > 1.0e-12 {
            const SUBSTEPS: usize = 4;
            let sub_dt = t_rem / (SUBSTEPS as f64);
            for _ in 0..SUBSTEPS {
                solve_contact_velocities_pgs(actors, closing_speed, 0.0, Some(&mut contact_pairs));
                let start_pos = if hooks.capture_sub_segments {
                    capture_actor_positions(actors)
                } else {
                    [(0.0, 0.0); 10]
                };
                for a in actors.iter_mut() {
                    a.x += a.vx * sub_dt;
                    a.y += a.vy * sub_dt;
                    let (cx, cy) = a.bounds.clamp(a.x, a.y);
                    a.x = cx;
                    a.y = cy;
                }
                project_joint_depenetration(actors, tick, hooks, audit);
                solve_contact_velocities_pgs(actors, closing_speed, 0.0, None);
                let next_t = (tau_prev + sub_dt).min(dt_s);
                if hooks.capture_sub_segments {
                    record_sub_segment(audit, start_pos, actors, tau_prev, next_t);
                }
                tau_prev = next_t;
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

        // Colliding cluster (0, 1, 2) must be cleanly separated, in bounds, and preserve velocity
        // (geometric depenetration must never silently slash or zero momentum).
        assert!(
            measure_max_residual(&actors) <= EPS_CONVERGED_M,
            "residual penetration must be resolved, got {}",
            measure_max_residual(&actors)
        );
        for a in &actors[..3] {
            assert_eq!(a.bounds.violation(a.x, a.y), 0.0);
        }
        assert!((actors[0].vx - 2.0).abs() < 1e-9);
        assert!((actors[0].vy - (-1.6)).abs() < 1e-9);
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
