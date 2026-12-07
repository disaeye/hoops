use super::projectile::{advance_exact, time_to_land, MAX_SUBSTEPS_PER_TICK, TERMINAL_SUBSTEP_S};
use crate::model::{BALL_RADIUS_M, GRAVITY_M_S2, RIM_RADIUS_M};
use crate::resolve::ShotForm;
use crate::wire_schema_v1::{BackboardContact, IntendedOutcomeClass};

const BOARD_DEPTH_M: f64 = 0.38;
const BOARD_HALF_WIDTH_M: f64 = 0.915;
const BOARD_BOTTOM_OFFSET_M: f64 = -0.15;
const BOARD_TOP_OFFSET_M: f64 = 1.07;
const BOARD_RESTITUTION: f64 = 0.82;
const RIM_TUBE_RADIUS_M: f64 = 0.0095;
const TICK_S: f64 = 0.1;

#[derive(Debug, Clone, Copy)]
pub struct ShotBasket {
    pub rim_xy: (f64, f64),
    pub rim_z: f64,
    pub attack_dir: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotTerminal {
    InFlight,
    Contact,
    Made,
    Missed,
}

#[derive(Debug, Clone, Copy)]
pub struct ShotAdvance {
    pub terminal: ShotTerminal,
    pub elapsed_s: f64,
    pub board: BackboardContact,
    pub rim_touched: bool,
    /// Number of fixed arithmetic sweep quanta used in this 100 ms tick (max 50).
    pub substeps: u8,
    /// Largest actual analytic segment advanced within any sweep quantum.
    pub max_substep_s: f64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ShotSegment {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub start_s: f64,
    pub duration_s: f64,
    pub board: BackboardContact,
    pub rim_touched: bool,
}

impl ShotSegment {
    pub fn sample(self, time_s: f64) -> ([f64; 3], [f64; 3]) {
        let mut position = self.position;
        let mut velocity = self.velocity;
        advance_exact(&mut position, &mut velocity, time_s, GRAVITY_M_S2);
        (position, velocity)
    }
}

impl ShotBasket {
    fn board_contact_x(self) -> f64 {
        self.rim_xy.0 + self.attack_dir * (BOARD_DEPTH_M - BALL_RADIUS_M)
    }

    fn board_impact_time(self, pos: [f64; 3], vel: [f64; 3]) -> Option<f64> {
        if self.attack_dir * vel[0] <= 0.0 {
            return None;
        }
        let time = (self.board_contact_x() - pos[0]) / vel[0];
        if time < 0.0 {
            return None;
        }
        let y = pos[1] + vel[1] * time;
        let z = pos[2] + vel[2] * time - 0.5 * GRAVITY_M_S2 * time * time;
        ((y - self.rim_xy.1).abs() <= BOARD_HALF_WIDTH_M + BALL_RADIUS_M
            && (self.rim_z + BOARD_BOTTOM_OFFSET_M - BALL_RADIUS_M
                ..=self.rim_z + BOARD_TOP_OFFSET_M + BALL_RADIUS_M)
                .contains(&z))
        .then_some(time)
    }

    pub fn direct_or_reflected_chance(self, pos: [f64; 3], vel: [f64; 3]) -> bool {
        if let Some(time) = self.board_impact_time(pos, vel) {
            if descending_plane_time(pos[2], vel[2], self.rim_z).is_none_or(|down| time < down) {
                let mut reflected_at = pos;
                let mut reflected_velocity = vel;
                advance_exact(
                    &mut reflected_at,
                    &mut reflected_velocity,
                    time,
                    GRAVITY_M_S2,
                );
                reflected_velocity[0] *= -BOARD_RESTITUTION;
                return super::direct_chance_to_score(
                    reflected_at,
                    reflected_velocity,
                    self.rim_xy,
                    self.rim_z,
                );
            }
        }
        super::direct_chance_to_score(pos, vel, self.rim_xy, self.rim_z)
    }

    /// Preserve the ordinary jumper family; finish at a separate layup or dunk window.
    pub(crate) fn launch_field_goal(
        self,
        from: [f64; 3],
        outcome: IntendedOutcomeClass,
        form: ShotForm,
    ) -> [f64; 3] {
        let d = libm::hypot(self.rim_xy.0 - from[0], self.rim_xy.1 - from[1]);
        match form {
            ShotForm::Dunk => {
                let direction = if d > 1.0e-6 {
                    ((from[0] - self.rim_xy.0) / d, (from[1] - self.rim_xy.1) / d)
                } else {
                    (-self.attack_dir, 0.0)
                };
                let edge = match outcome {
                    IntendedOutcomeClass::RimOut => {
                        RIM_RADIUS_M - BALL_RADIUS_M - RIM_TUBE_RADIUS_M + 0.026
                    }
                    IntendedOutcomeClass::Airball => 0.43,
                    _ => 0.0,
                };
                let vz: f64 = -1.60;
                let fall = (from[2] - self.rim_z).max(0.02);
                let time = (vz + libm::sqrt(vz * vz + 2.0 * GRAVITY_M_S2 * fall)) / GRAVITY_M_S2;
                return [
                    (self.rim_xy.0 + edge * direction.0 - from[0]) / time,
                    (self.rim_xy.1 + edge * direction.1 - from[1]) / time,
                    vz,
                ];
            }
            ShotForm::Layup
                if matches!(
                    outcome,
                    IntendedOutcomeClass::BankMake | IntendedOutcomeClass::BankMiss
                ) =>
            {
                if let Some(vel) = self.layup_bank_velocity(from, outcome, d) {
                    return vel;
                }
            }
            _ => {}
        }
        // Outside the measured glass window, retain the original release timing.
        // Do not alter all ordinary layups to fit the bank or dunk geometry.
        let flight_s = if d <= 1.3 {
            0.32
        } else if d <= 2.3 {
            0.52 + 0.04 * d
        } else {
            (0.68 + 0.082 * d).clamp(0.75, 1.42)
        };
        self.launch_velocity(from, outcome, flight_s)
    }

    fn layup_bank_velocity(
        self,
        from: [f64; 3],
        outcome: IntendedOutcomeClass,
        distance: f64,
    ) -> Option<[f64; 3]> {
        let board = self.board_contact_x();
        let front = (board - from[0]) * self.attack_dir;
        if front < 0.16 || (from[1] - self.rim_xy.1).abs() > 1.65 {
            return None;
        }
        let finish_offset = if outcome == IntendedOutcomeClass::BankMiss {
            0.19
        } else {
            0.0
        };
        let goal_x = self.rim_xy.0 + self.attack_dir * finish_offset;
        let virtual_x = board + (board - goal_x) / BOARD_RESTITUTION;
        // Solve the shortest gravity arc that still finds the glass above the
        // cylinder; use the existing reflection coefficient and scoring plane.
        for time in [0.58, 0.64, 0.70, 0.76].map(|t| t + 0.018 * distance) {
            let vel = [
                (virtual_x - from[0]) / time,
                (self.rim_xy.1 - from[1]) / time,
                (self.rim_z - from[2]) / time + 0.5 * GRAVITY_M_S2 * time,
            ];
            let Some(t) = self.board_impact_time(from, vel) else {
                continue;
            };
            let y = from[1] + vel[1] * t;
            let z = from[2] + vel[2] * t - 0.5 * GRAVITY_M_S2 * t * t;
            if (y - self.rim_xy.1).abs() <= 0.67
                && (0.16..=0.58).contains(&(z - self.rim_z))
                && -(vel[2] - GRAVITY_M_S2 * time)
                    >= 0.90 * libm::hypot(vel[0] * BOARD_RESTITUTION, vel[1])
            {
                return Some(vel);
            }
        }
        None
    }

    pub fn launch_velocity(
        self,
        from: [f64; 3],
        outcome: IntendedOutcomeClass,
        flight_s: f64,
    ) -> [f64; 3] {
        let dx = from[0] - self.rim_xy.0;
        let dy = from[1] - self.rim_xy.1;
        let distance = libm::hypot(dx, dy);
        let radial = if distance > 1.0e-6 {
            (dx / distance, dy / distance)
        } else {
            (-self.attack_dir, 0.0)
        };
        let mut target = [self.rim_xy.0, self.rim_xy.1, self.rim_z];
        match outcome {
            IntendedOutcomeClass::RimIn => {
                let edge = RIM_RADIUS_M - BALL_RADIUS_M - RIM_TUBE_RADIUS_M - 0.01;
                target[0] -= radial.0 * edge;
                target[1] -= radial.1 * edge;
            }
            IntendedOutcomeClass::RimOut => {
                // 擦框而出：落点必须落在篮圈触及半径（BALL + TUBE）之内、且在命中判定
                // 边界（RIM - BALL - TUBE）之外。若瞄到篮圈之外（此前用 RIM * 0.92），
                // 球根本不会触框，会被当成无球框的空气球处理。
                let edge = RIM_RADIUS_M - BALL_RADIUS_M - RIM_TUBE_RADIUS_M + 0.022;
                target[0] += radial.0 * edge;
                target[1] += radial.1 * edge;
            }
            IntendedOutcomeClass::BankMake | IntendedOutcomeClass::BankMiss => {
                let board = self.board_contact_x();
                let offset = if outcome == IntendedOutcomeClass::BankMiss {
                    0.19
                } else {
                    0.0
                };
                let finish_x = self.rim_xy.0 + self.attack_dir * offset;
                target[0] = board + (board - finish_x) / BOARD_RESTITUTION;
            }
            IntendedOutcomeClass::BackboardOnlyMiss => {
                target = [
                    self.board_contact_x(),
                    self.rim_xy.1 + dy.signum() * 0.80,
                    self.rim_z + 0.32,
                ];
            }
            IntendedOutcomeClass::Airball | IntendedOutcomeClass::Blocked => {
                target[0] += radial.0 * 0.90;
                target[1] += radial.1 * 0.90;
                target[2] -= 0.28;
            }
            _ => {}
        }
        let vertical_fall = (from[2] - target[2]).max(0.0);
        let flight_s = flight_s.max(libm::sqrt(2.0 * vertical_fall / GRAVITY_M_S2) + 0.02);
        [
            (target[0] - from[0]) / flight_s,
            (target[1] - from[1]) / flight_s,
            (target[2] - from[2]) / flight_s + 0.5 * GRAVITY_M_S2 * flight_s,
        ]
    }

    fn rim_normal(self, pos: [f64; 3]) -> ([f64; 3], f64) {
        let dx = pos[0] - self.rim_xy.0;
        let dy = pos[1] - self.rim_xy.1;
        let radial = libm::hypot(dx, dy);
        if radial <= 1.0e-9 {
            return ([0.0; 3], RIM_RADIUS_M);
        }
        let dz = pos[2] - self.rim_z;
        let dr = radial - RIM_RADIUS_M;
        let distance = libm::hypot(dr, dz);
        if distance <= 1.0e-9 {
            return ([0.0, 0.0, 1.0], 0.0);
        }
        (
            [
                dx / radial * dr / distance,
                dy / radial * dr / distance,
                dz / distance,
            ],
            distance,
        )
    }

    pub fn advance(self, pos: &mut [f64; 3], vel: &mut [f64; 3], touched_rim: bool) -> ShotAdvance {
        self.sweep(pos, vel, touched_rim, |_| None)
    }

    pub(crate) fn sweep(
        self,
        pos: &mut [f64; 3],
        vel: &mut [f64; 3],
        touched_rim: bool,
        mut contact_time: impl FnMut(ShotSegment) -> Option<f64>,
    ) -> ShotAdvance {
        let mut out = ShotAdvance {
            terminal: ShotTerminal::InFlight,
            elapsed_s: TICK_S,
            board: BackboardContact::None,
            rim_touched: false,
            substeps: 0,
            max_substep_s: 0.0,
        };
        let to_rim = (self.rim_xy.0 - pos[0], self.rim_xy.1 - pos[1]);
        let speed_sq = vel[0] * vel[0] + vel[1] * vel[1];
        let closest = if speed_sq > 0.0 {
            ((to_rim.0 * vel[0] + to_rim.1 * vel[1]) / speed_sq).clamp(0.0, TICK_S)
        } else {
            0.0
        };
        let near_basket =
            libm::hypot(to_rim.0 - vel[0] * closest, to_rim.1 - vel[1] * closest) <= 1.2;
        let terminal_window = near_basket
            || self
                .board_impact_time(*pos, *vel)
                .is_some_and(|t| t <= TICK_S);
        let steps = if terminal_window {
            MAX_SUBSTEPS_PER_TICK
        } else {
            1
        };
        let dt = if terminal_window {
            TERMINAL_SUBSTEP_S
        } else {
            TICK_S
        };
        for index in 0..steps {
            out.substeps = out.substeps.saturating_add(1);
            let step_start = f64::from(index) * dt;
            let board_time = self.board_impact_time(*pos, *vel).filter(|&t| t <= dt);
            let first_duration = board_time.unwrap_or(dt);
            if self.advance_segment(
                pos,
                vel,
                &mut out,
                touched_rim,
                step_start,
                first_duration,
                &mut contact_time,
            ) {
                return out;
            }
            if let Some(time) = board_time {
                out.board = if pos[2] >= self.rim_z {
                    BackboardContact::AtOrAboveRim
                } else {
                    BackboardContact::BelowRimLevel
                };
                vel[0] *= -BOARD_RESTITUTION;
                if self.advance_segment(
                    pos,
                    vel,
                    &mut out,
                    touched_rim,
                    step_start + time,
                    dt - time,
                    &mut contact_time,
                ) {
                    return out;
                }
            }
            if terminal_window {
                let (normal, distance) = self.rim_normal(*pos);
                let contact_radius = BALL_RADIUS_M + RIM_TUBE_RADIUS_M;
                let approach = normal[0] * vel[0] + normal[1] * vel[1] + normal[2] * vel[2];
                if distance <= contact_radius && approach < 0.0 {
                    out.rim_touched = true;
                    for i in 0..3 {
                        pos[i] += normal[i] * (contact_radius - distance + 1.0e-6);
                        vel[i] -= 1.64 * approach * normal[i];
                    }
                }
            }
            if (touched_rim || out.rim_touched)
                && !self.direct_or_reflected_chance(*pos, *vel)
                && libm::hypot(pos[0] - self.rim_xy.0, pos[1] - self.rim_xy.1) > 1.2
            {
                out.terminal = ShotTerminal::Missed;
                out.elapsed_s = step_start + dt;
                return out;
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn advance_segment(
        self,
        pos: &mut [f64; 3],
        vel: &mut [f64; 3],
        out: &mut ShotAdvance,
        touched_rim: bool,
        start_s: f64,
        duration_s: f64,
        contact_time: &mut impl FnMut(ShotSegment) -> Option<f64>,
    ) -> bool {
        let floor = time_to_land(pos[2], vel[2], BALL_RADIUS_M, GRAVITY_M_S2);
        let mut duration = duration_s.min(floor);
        let mut terminal = if floor <= duration_s {
            ShotTerminal::Missed
        } else {
            ShotTerminal::InFlight
        };
        if let Some(time) =
            descending_plane_time(pos[2], vel[2], self.rim_z).filter(|&t| t <= duration)
        {
            let x = pos[0] + vel[0] * time;
            let y = pos[1] + vel[1] * time;
            if libm::hypot(x - self.rim_xy.0, y - self.rim_xy.1)
                <= RIM_RADIUS_M - BALL_RADIUS_M - RIM_TUBE_RADIUS_M
            {
                duration = time;
                terminal = ShotTerminal::Made;
            }
        }
        let miss_plane = self.rim_z - BALL_RADIUS_M - 0.05;
        if terminal != ShotTerminal::Made {
            if let Some(time) =
                descending_plane_time(pos[2], vel[2], miss_plane).filter(|&t| t <= duration)
            {
                duration = time;
                terminal = ShotTerminal::Missed;
            }
        }
        out.max_substep_s = out.max_substep_s.max(duration);
        let segment = ShotSegment {
            position: *pos,
            velocity: *vel,
            start_s,
            duration_s: duration,
            board: out.board,
            rim_touched: touched_rim || out.rim_touched,
        };
        if let Some(time) = contact_time(segment) {
            assert!((0.0..=duration).contains(&time));
            if terminal == ShotTerminal::InFlight || time < duration {
                duration = time;
                terminal = ShotTerminal::Contact;
            }
        }
        (*pos, *vel) = segment.sample(duration);
        if terminal == ShotTerminal::InFlight {
            return false;
        }
        out.terminal = terminal;
        out.elapsed_s = start_s + duration;
        true
    }
}

pub(super) fn descending_plane_time(z: f64, vz: f64, plane: f64) -> Option<f64> {
    let disc = vz * vz + 2.0 * GRAVITY_M_S2 * (z - plane);
    if disc < 0.0 {
        return None;
    }
    let time = (vz + libm::sqrt(disc)) / GRAVITY_M_S2;
    (time >= 0.0).then_some(time)
}

/// 防守人必须在抢板者与球之间，且比抢板者更靠近球。
pub fn wedged_between_ball_and_rebounder(
    rebounder: (f64, f64),
    defender: (f64, f64),
    ball: (f64, f64),
) -> bool {
    let lane = (ball.0 - rebounder.0, ball.1 - rebounder.1);
    let offset = (defender.0 - rebounder.0, defender.1 - rebounder.1);
    let lane_len = libm::hypot(lane.0, lane.1);
    let offset_len = libm::hypot(offset.0, offset.1);
    if lane_len <= 0.15 || offset_len <= 1.0e-6 || offset_len > 1.85 {
        return false;
    }
    let projection = (offset.0 * lane.0 + offset.1 * lane.1) / lane_len;
    projection >= offset_len * core::f64::consts::FRAC_1_SQRT_2
        && projection < lane_len
        && libm::hypot(ball.0 - defender.0, ball.1 - defender.1) + 0.15 < lane_len
}

/// 球和腾空手部受相同重力，相对运动在每个水平运动段上为直线。
pub(crate) fn hand_contact_time(
    offset: [f64; 3],
    velocity: [f64; 3],
    duration_s: f64,
) -> Option<f64> {
    let radius = BALL_RADIUS_M + 0.11;
    let c = offset.iter().map(|x| x * x).sum::<f64>() - radius * radius;
    let b = offset.iter().zip(velocity).map(|(r, v)| r * v).sum::<f64>();
    if c <= 0.0 {
        return (b < 0.0).then_some(0.0);
    }
    if b >= 0.0 {
        return None;
    }
    let a = velocity.iter().map(|v| v * v).sum::<f64>();
    let discriminant = b * b - a * c;
    if discriminant < 0.0 {
        return None;
    }
    let entry_s = c / (-b + libm::sqrt(discriminant));
    (entry_s <= duration_s).then_some(entry_s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_goal_arcs_use_physical_rim_plane_and_bank() {
        for dir in [-1.0, 1.0] {
            let basket = ShotBasket {
                rim_xy: (12.7 * dir, 0.0),
                rim_z: 3.048,
                attack_dir: dir,
            };
            for (form, from, outcome, max_t, apex_range, bank) in [
                (
                    ShotForm::Jumper,
                    [5.55 * dir, 1.2, 2.84],
                    IntendedOutcomeClass::Swish,
                    1.42,
                    4.3..5.4,
                    false,
                ),
                (
                    ShotForm::Layup,
                    [11.05 * dir, 0.93, 2.82],
                    IntendedOutcomeClass::BankMake,
                    0.82,
                    3.16..3.85,
                    true,
                ),
                (
                    ShotForm::Dunk,
                    [12.40 * dir, 0.11, 3.38],
                    IntendedOutcomeClass::Swish,
                    0.25,
                    3.37..3.39,
                    false,
                ),
            ] {
                let mut p = from;
                let mut v = basket.launch_field_goal(from, outcome, form);
                let apex = from[2] + v[2].max(0.0).powi(2) / (2.0 * GRAVITY_M_S2);
                assert!(apex_range.contains(&apex), "{form:?} apex {apex}");
                let mut time = 0.0;
                let mut board = false;
                let mut rim = false;
                let mut terminal = ShotTerminal::InFlight;
                for _ in 0..16 {
                    let step = basket.advance(&mut p, &mut v, rim);
                    time += step.elapsed_s;
                    board |= step.board != BackboardContact::None;
                    rim |= step.rim_touched;
                    terminal = step.terminal;
                    if terminal != ShotTerminal::InFlight {
                        break;
                    }
                }
                assert_eq!(terminal, ShotTerminal::Made, "{form:?} p={p:?} v={v:?}");
                assert_eq!(board, bank, "{form:?}");
                assert!(v[2] < 0.0 && time <= max_t, "{form:?} t={time} v={v:?}");
                assert!((p[2] - basket.rim_z).abs() < 1e-8);
            }
        }
    }

    #[test]
    fn hand_contact_time_returns_first_sphere_intersection() {
        let radius = BALL_RADIUS_M + 0.11;
        let offset = [0.5, 0.0, 0.0];
        let velocity = [-4.0, 0.0, 0.0];
        let contact = hand_contact_time(offset, velocity, 0.1).unwrap();
        assert!((contact - (0.5 - radius) / 4.0).abs() < 1.0e-12);
        assert_eq!(hand_contact_time(offset, [4.0, 0.0, 0.0], 0.1), None);
        assert_eq!(
            hand_contact_time([radius, 0.0, 0.0], velocity, 0.1),
            Some(0.0)
        );
        assert_eq!(
            hand_contact_time([radius, 0.0, 0.0], [4.0, 0.0, 0.0], 0.1),
            None
        );
        assert_eq!(hand_contact_time(offset, velocity, 0.01), None);
    }

    #[test]
    fn hand_contact_uses_three_dimensional_reach_and_vertical_closing_speed() {
        let radius = BALL_RADIUS_M + 0.11;
        let height_offset = 0.5;
        let vertical_velocity = -4.0;
        let contact = hand_contact_time(
            [0.0, 0.0, height_offset],
            [0.0, 0.0, vertical_velocity],
            0.1,
        )
        .expect("descending hand should cross the 3D contact sphere");
        assert!((contact - (height_offset - radius) / 4.0).abs() < 1.0e-12);
        assert!(hand_contact_time([0.0, 0.0, height_offset], [0.0, 0.0, 4.0], 0.1,).is_none());
        assert!(hand_contact_time([0.0, 0.0, radius + 0.01], [0.0, 0.0, 0.0], 0.1,).is_none());
    }

    #[test]
    fn swept_shot_stops_at_continuous_hand_contact() {
        let basket = ShotBasket {
            rim_xy: (12.7, 0.0),
            rim_z: 3.048,
            attack_dir: 1.0,
        };
        let mut position = [0.0, 0.0, 2.0];
        let mut velocity = [4.0, 0.0, 0.0];
        let step = basket.sweep(&mut position, &mut velocity, false, |segment| {
            hand_contact_time(
                [segment.position[0] - 0.5, segment.position[1], 0.0],
                [segment.velocity[0], segment.velocity[1], 0.0],
                segment.duration_s,
            )
        });
        assert_eq!(step.terminal, ShotTerminal::Contact);
        assert!((step.elapsed_s - (0.5 - BALL_RADIUS_M - 0.11) / 4.0).abs() < 1.0e-12);
        assert!((position[0] - (0.5 - BALL_RADIUS_M - 0.11)).abs() < 1.0e-12);
    }

    #[test]
    fn push_off_and_side_position_do_not_count_as_box_out() {
        let player = (0.0, 0.0);
        let ball = (2.0, 0.0);
        assert!(wedged_between_ball_and_rebounder(player, (0.9, 0.25), ball));
        assert!(!wedged_between_ball_and_rebounder(
            player,
            (0.15, 0.7),
            ball
        ));
        assert!(!wedged_between_ball_and_rebounder(
            player,
            (-0.2, 0.0),
            ball
        ));
        assert!(!wedged_between_ball_and_rebounder(
            player,
            (0.10, 0.0),
            ball
        ));
    }

    #[test]
    fn shot_sweep_respects_terminal_substep_count_and_duration_budget() {
        let basket = ShotBasket {
            rim_xy: (12.7, 0.0),
            rim_z: 3.048,
            attack_dir: 1.0,
        };

        let mut terminal_pos = [11.9, 0.0, 3.8];
        let mut terminal_vel = [8.0, 0.0, -2.0];
        let terminal = basket.advance(&mut terminal_pos, &mut terminal_vel, false);
        assert!(terminal.substeps > 0);
        assert!(
            terminal.substeps <= MAX_SUBSTEPS_PER_TICK as u8,
            "terminal sweep used {} quanta",
            terminal.substeps
        );
        assert!(terminal.max_substep_s <= TERMINAL_SUBSTEP_S + 1.0e-12);

        let mut open_court_pos = [0.0, 0.0, 2.0];
        let mut open_court_vel = [0.2, 0.0, 1.0];
        let open_court = basket.advance(&mut open_court_pos, &mut open_court_vel, false);
        assert_eq!(open_court.substeps, 1);
        assert!((open_court.max_substep_s - TICK_S).abs() <= 1.0e-12);
    }

    #[test]
    fn terminal_sweep_with_five_hand_contact_queries_respects_budget() {
        use std::time::{Duration, Instant};

        let basket = ShotBasket {
            rim_xy: (12.7, 0.0),
            rim_z: 3.048,
            attack_dir: 1.0,
        };
        let hands = [
            ([2.0, -5.0, 5.0], [0.0; 3]),
            ([4.0, -2.5, 5.2], [0.0; 3]),
            ([6.0, 3.0, 5.4], [0.0; 3]),
            ([1.0, 6.0, 5.1], [0.0; 3]),
            ([8.0, 7.0, 5.3], [0.0; 3]),
        ];
        let timed = std::env::var("HOOPS_ASSERT_WALL_TIME").as_deref() == Ok("1");
        let samples = if timed { 2_000 } else { 1 };
        let mut worst = Duration::ZERO;
        for _ in 0..samples {
            // A high near-rim trajectory exercises all 50 terminal-window quanta.
            let mut position = [11.9, 0.4, 4.2];
            let mut velocity = [8.0, 0.0, 0.0];
            let started = Instant::now();
            let outcome = basket.sweep(&mut position, &mut velocity, false, |segment| {
                let mut earliest: Option<f64> = None;
                for (hand_pos, hand_velocity) in hands {
                    let offset =
                        core::array::from_fn(|axis| segment.position[axis] - hand_pos[axis]);
                    let relative_velocity =
                        core::array::from_fn(|axis| segment.velocity[axis] - hand_velocity[axis]);
                    if let Some(time) =
                        hand_contact_time(offset, relative_velocity, segment.duration_s)
                    {
                        earliest = Some(earliest.map_or(time, |best| best.min(time)));
                    }
                }
                earliest
            });
            worst = worst.max(started.elapsed());
            assert_eq!(outcome.substeps, MAX_SUBSTEPS_PER_TICK as u8);
            assert!(outcome.max_substep_s <= TERMINAL_SUBSTEP_S + 1.0e-12);
            assert_eq!(outcome.terminal, ShotTerminal::InFlight);
        }
        println!(
            "terminal_sweep_with_5_contacts samples={samples} worst_us={:.3}",
            worst.as_secs_f64() * 1.0e6
        );
        if timed {
            assert!(
                worst < Duration::from_millis(2),
                "worst terminal sweep: {worst:?}"
            );
        }
    }

    #[test]
    fn bank_shot_reflects_and_scores_on_both_ends() {
        for dir in [-1.0, 1.0] {
            let basket = ShotBasket {
                rim_xy: (12.7 * dir, 0.0),
                rim_z: 3.048,
                attack_dir: dir,
            };
            let mut pos = [10.4 * dir, 1.4, 2.6];
            let mut vel = basket.launch_velocity(pos, IntendedOutcomeClass::BankMake, 0.74);
            assert!(basket.direct_or_reflected_chance(pos, vel));
            let mut touched_board = false;
            let mut rim = false;
            let mut terminal = ShotTerminal::InFlight;
            for _ in 0..20 {
                let step = basket.advance(&mut pos, &mut vel, rim);
                if step.board != BackboardContact::None {
                    touched_board = true;
                    assert!(vel[0] * dir < 0.0);
                }
                rim |= step.rim_touched;
                terminal = step.terminal;
                if terminal != ShotTerminal::InFlight {
                    break;
                }
            }
            assert!(touched_board);
            assert_eq!(terminal, ShotTerminal::Made);
            assert!((pos[2] - basket.rim_z).abs() < 1.0e-9);
        }
    }

    /// ISS-018 物理侧隔离：打铁反弹的碰框、能量、落点与可接点。
    ///
    /// 这些判例只固定物理机制，不涉及站位/分工（那是 `p1-rebound-allocation`）。
    /// 当前机制事实：所有 `RimOut` 都瞄向**射手一侧的篮圈边缘**（`launch_velocity` 的
    /// `radial * edge`），碰框按法向反射（`1.64 × approach`，即法向恢复系数 0.64、切向不衰减），
    /// 因此每一次打铁都是“前筐弹出”：球被弹高并朝射手方向飞走，直到离筐 > 1.2 m 才结算为 Missed。
    fn carom_spots() -> [(&'static str, [f64; 3]); 5] {
        [
            ("top_three", [5.7, 0.0, 2.6]),
            ("wing_three", [7.2, 4.8, 2.6]),
            ("corner_three", [12.4, 6.6, 2.6]),
            ("midrange", [8.5, 1.5, 2.6]),
            ("baseline_mid", [12.2, 4.0, 2.6]),
        ]
    }

    fn mechanical_energy(pos: [f64; 3], vel: [f64; 3]) -> f64 {
        0.5 * (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]) + GRAVITY_M_S2 * pos[2]
    }

    #[test]
    fn rim_out_misses_graze_the_shooter_side_rim_without_energy_gain_or_penetration() {
        let contact_radius = BALL_RADIUS_M + RIM_TUBE_RADIUS_M;
        for dir in [1.0, -1.0] {
            let basket = ShotBasket {
                rim_xy: (12.7 * dir, 0.0),
                rim_z: 3.048,
                attack_dir: dir,
            };
            for (name, from) in carom_spots() {
                let from = [from[0] * dir, from[1] * dir, from[2]];
                let mut vel =
                    basket.launch_field_goal(from, IntendedOutcomeClass::RimOut, ShotForm::Jumper);
                // 出手弹道在降到筐高时必须擦在**射手一侧**的篮圈环带上：
                // 既不能越过筐（空气球），也不能落在命中判定边界之内。
                let fall = from[2] - basket.rim_z;
                let time = (vel[2] + libm::sqrt(vel[2] * vel[2] + 2.0 * GRAVITY_M_S2 * fall))
                    / GRAVITY_M_S2;
                let at_rim = [
                    from[0] + vel[0] * time,
                    from[1] + vel[1] * time,
                    basket.rim_z,
                ];
                let offset = (at_rim[0] - basket.rim_xy.0, at_rim[1] - basket.rim_xy.1);
                let radial = libm::hypot(offset.0, offset.1);
                let to_shooter = (from[0] - basket.rim_xy.0, from[1] - basket.rim_xy.1);
                let shooter_side = offset.0 * to_shooter.0 + offset.1 * to_shooter.1;
                assert!(
                    radial >= RIM_RADIUS_M - BALL_RADIUS_M - RIM_TUBE_RADIUS_M - 0.02
                        && radial <= contact_radius + 0.02,
                    "{name}: a rim-out must graze the rim ring (radial {radial})"
                );
                assert!(
                    shooter_side > 0.0,
                    "{name}: the miss is aimed at the shooter-side rim edge"
                );

                let mut pos = from;
                let mut rim = false;
                let mut terminal = ShotTerminal::InFlight;
                for _ in 0..80 {
                    let before = mechanical_energy(pos, vel);
                    let step = basket.advance(&mut pos, &mut vel, rim);
                    rim |= step.rim_touched;
                    terminal = step.terminal;
                    let after = mechanical_energy(pos, vel);
                    assert!(
                        after <= before + 0.5,
                        "{name}: a rim/backboard contact must not add energy ({before} -> {after})"
                    );
                    let (_, tube_distance) = basket.rim_normal(pos);
                    assert!(
                        tube_distance >= contact_radius - 1.0e-3,
                        "{name}: the ball must not stay inside the rim tube ({tube_distance})"
                    );
                    if terminal != ShotTerminal::InFlight {
                        break;
                    }
                }
                assert_eq!(terminal, ShotTerminal::Missed, "{name}");
                assert!(rim, "{name}: a rim-out must actually touch the rim");
                assert!(
                    pos[2] > basket.rim_z,
                    "{name}: the flight is cut while the ball is still above the rim"
                );
            }
        }
    }

    #[test]
    fn carom_catchable_distance_scales_with_shot_distance() {
        // 可接点：球降到 2.6 m（站立摸高 + 起跳余量）以下才算可接。
        const CATCHABLE_HEIGHT_M: f64 = 2.6;
        for dir in [1.0, -1.0] {
            let basket = ShotBasket {
                rim_xy: (12.7 * dir, 0.0),
                rim_z: 3.048,
                attack_dir: dir,
            };
            for (name, from) in carom_spots() {
                let from = [from[0] * dir, from[1] * dir, from[2]];
                let mut pos = from;
                let mut vel =
                    basket.launch_field_goal(from, IntendedOutcomeClass::RimOut, ShotForm::Jumper);
                let mut rim = false;
                for _ in 0..80 {
                    let step = basket.advance(&mut pos, &mut vel, rim);
                    rim |= step.rim_touched;
                    if step.terminal != ShotTerminal::InFlight {
                        break;
                    }
                }
                let cut_distance = libm::hypot(pos[0] - basket.rim_xy.0, pos[1] - basket.rim_xy.1);
                assert!(
                    cut_distance > 1.2 && cut_distance < 1.35,
                    "{name}: the flight is cut just outside 1.2 m ({cut_distance})"
                );
                let drop = pos[2] - CATCHABLE_HEIGHT_M;
                assert!(
                    drop > 0.0,
                    "{name}: the ball is still above catchable height"
                );
                let time = (vel[2] + libm::sqrt(vel[2] * vel[2] + 2.0 * GRAVITY_M_S2 * drop))
                    / GRAVITY_M_S2;
                let horizontal_speed = libm::hypot(vel[0], vel[1]);
                let catchable_distance = cut_distance + horizontal_speed * time;
                let shot_distance =
                    libm::hypot(from[0] - basket.rim_xy.0, from[1] - basket.rim_xy.1);
                println!(
                    "{name}: shot {shot_distance:.2} m -> cut at {cut_distance:.2} m / z={:.2} m, catchable at {catchable_distance:.2} m (h_speed={horizontal_speed:.2} m/s, fall={time:.2} s)",
                    pos[2]
                );
                // 物理规律：三分距离的碰框反弹明显更长，中距离更短（固定分组，不逐点调参）。
                if shot_distance >= 6.0 {
                    assert!(
                        catchable_distance >= 2.5,
                        "{name}: a long shot must produce a long carom ({catchable_distance})"
                    );
                } else {
                    assert!(
                        catchable_distance <= 3.0,
                        "{name}: a short shot must not produce a long carom ({catchable_distance})"
                    );
                }
                // 底角三分的反弹会横穿到球场另一侧——这是“无控出界”里越边线样本的物理来源。
                if name == "corner_three" {
                    assert!(
                        pos[1] * dir < 0.0,
                        "{name}: the corner carom crosses to the far side (y={})",
                        pos[1]
                    );
                }
            }
        }
    }

    #[test]
    fn backboard_bounces_reflect_and_never_tunnel() {
        for dir in [1.0, -1.0] {
            let basket = ShotBasket {
                rim_xy: (12.7 * dir, 0.0),
                rim_z: 3.048,
                attack_dir: dir,
            };
            let board_x = basket.board_contact_x();
            for outcome in [
                IntendedOutcomeClass::BankMiss,
                IntendedOutcomeClass::BackboardOnlyMiss,
            ] {
                let from = [10.4 * dir, 1.4, 2.6];
                let mut pos = from;
                let mut vel = basket.launch_velocity(from, outcome, 0.74);
                let mut rim = false;
                let mut touched_board = false;
                for _ in 0..20 {
                    let step = basket.advance(&mut pos, &mut vel, rim);
                    if step.board != BackboardContact::None {
                        touched_board = true;
                        assert!(
                            vel[0] * dir < 0.0,
                            "a backboard bounce must reverse the normal velocity"
                        );
                    }
                    rim |= step.rim_touched;
                    let within_board_span = (pos[1] - basket.rim_xy.1).abs()
                        <= BOARD_HALF_WIDTH_M + BALL_RADIUS_M
                        && (basket.rim_z + BOARD_BOTTOM_OFFSET_M - BALL_RADIUS_M
                            ..=basket.rim_z + BOARD_TOP_OFFSET_M + BALL_RADIUS_M)
                            .contains(&pos[2]);
                    if within_board_span {
                        assert!(
                            dir * (pos[0] - board_x) <= 1.0e-6,
                            "the ball must never tunnel through the backboard plane"
                        );
                    }
                    if step.terminal != ShotTerminal::InFlight {
                        break;
                    }
                }
                assert!(touched_board, "{outcome:?} must contact the backboard");
            }
        }
    }
}
