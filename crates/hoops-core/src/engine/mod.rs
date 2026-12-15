use crate::canonical_le_bytes::{quantize_mm, CanonicalLeBytes};
use crate::decision::{self, MatchPolicies, PolicyRejection};
use crate::hash::{
    compute_event_hash, compute_rolling_hash, compute_state_hash_with_buf, compute_tick_digest,
};
use crate::intent_state::{EngineIntentState, SELF_COACH_NONE};
use crate::model::{
    AuditGroundTruthRecord, BoundedTickEventBuf, ChallengeWindowSnapshotV1, DebugOverlayFrameV1,
    EngineCheckpointSnapshotV2, FollowPlayTarget, NullSimSink, PublicFrameV1, SimSink,
    GRAVITY_M_S2, SUB_DS_UNITS,
};
use crate::physics::shot::{ShotBasket, ShotSegment, ShotTerminal};
use crate::physics::{
    evaluate_flight_touch, CcdActor, CcdDebugHooks, ContactPairs, CourtGeometry,
    FlightTouchOutcome, MAX_CCD_ACTORS, MAX_CONTACT_PAIRS_PER_TICK,
};
use crate::resolve::{apply_badges_for_hook, compute_rebound_weight, select_rebound_winner};
use crate::rng::{sample_u53_checked, Philox4x32_10, RngBudgetExceeded, RngPurpose};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::rules::{
    advance_clocks_sub_ds, charge_team_timeout_with_mandatory_slots, compute_shot_clock_reset,
    inbound_window_permissions, set_clocks_exact_ds, ShotClockScenario,
};
#[cfg(test)]
use crate::tactics::assign_playbook_roles;
use crate::tactics::observe_pnr_coverage;
use crate::{commands::*, config_ir::*, enums::*, events::*, state::*, tunables::*};
use thiserror::Error;
#[cfg(test)]
mod attack_direction_probe;
#[cfg(any(test, feature = "baseline-probe"))]
pub mod baseline_probe;
mod checkpoint;
#[cfg(test)]
mod clutch_probe;
mod commands;
pub mod defense;
pub(super) mod defense_intent;
#[cfg(test)]
mod follow_play_probe;
mod frames;
#[cfg(test)]
mod hold_probe;
#[cfg(test)]
mod inbound_role_probe;
mod ingress;
#[cfg(test)]
mod intent_boundary_probe;
mod jump_ball;
#[cfg(test)]
mod offball_control_probe;
pub(super) mod offball_intent;
#[cfg(test)]
mod offball_private_cue_probe;
#[cfg(test)]
mod offball_release_probe;
#[cfg(test)]
mod offball_role_probe;
#[cfg(test)]
mod offball_stop_probe;
pub mod offense;
mod physics;
mod play_handoff;
mod policy_control;
pub(super) mod referee_decision;
#[cfg(test)]
mod restore_probe;
mod rotation;
mod rules_commit;
mod screens;
#[cfg(test)]
mod shorthanded_probe;
mod shot_forms;
#[cfg(test)]
mod shot_lifecycle_probe;
pub(crate) mod slice_runner;
#[cfg(test)]
mod start_play_probe;
pub mod strict_policy;
#[cfg(test)]
mod transition_choice_probe;
#[cfg(test)]
mod transition_lane_probe;
#[cfg(test)]
mod weakside_probe;
#[cfg(test)]
mod wp_pass_probe;

pub use checkpoint::{SliceCheckpointError, SliceCheckpointV3};
pub use ingress::{AcceptedSliceInput, SliceIngress, SliceIngressError, SliceInput};
pub use offense::SwitchIsoState;
pub use policy_control::{PendingPolicySwitchSnapshot, PolicyControlSnapshot};
pub use screens::ScreenObservation;

use defense::{DefensePlaybooks, TeamDefensePlan};
use frames::footwork_for_catch;

pub const MAX_SIM_TICKS: u32 = 200_000;

/// 传球落空后的散球速度（m/s）：水平方向保留传球方向但大幅降速，竖直方向下落到地面
/// 由地面物理（恢复系数 / 切向保留 / 滚动减速）接管。
const LOOSE_PASS_SPEED_M_S: f64 = 2.4;

fn loose_pass_velocity(velocity: [f64; 3]) -> [f64; 3] {
    let horizontal = libm::hypot(velocity[0], velocity[1]);
    let scale = if horizontal > 1.0e-6 {
        (LOOSE_PASS_SPEED_M_S / horizontal).min(1.0)
    } else {
        0.0
    };
    [velocity[0] * scale, velocity[1] * scale, -1.0]
}

/// 投篮离手时刻记录的防守人手部起点：`(槽位, 大名单索引, 手部位置, 起跳高度, 竖直速度, 起始朝向, 是否腾空)`
type ShotHandStart = (u8, u8, [f64; 3], f64, f64, f64, bool);

#[derive(Clone, Copy)]
struct ShotHandTrack {
    slot: u8,
    roster: u8,
    start: [f64; 3],
    end: [f64; 3],
    player_z: f64,
    player_vz: f64,
    standing_reach_m: f64,
    facing_start_rad: f64,
    facing_end_rad: f64,
    airborne: bool,
}

fn shot_hand_state_at(track: ShotHandTrack, elapsed_s: f64) -> ([f64; 3], [f64; 3]) {
    let fraction = (elapsed_s / 0.1).clamp(0.0, 1.0);
    let hand_x = track.start[0] + (track.end[0] - track.start[0]) * fraction;
    let hand_y = track.start[1] + (track.end[1] - track.start[1]) * fraction;
    let hand_vx = (track.end[0] - track.start[0]) / 0.1;
    let hand_vy = (track.end[1] - track.start[1]) / 0.1;
    let land_time = crate::physics::projectile::time_to_land(
        track.player_z,
        track.player_vz,
        0.0,
        GRAVITY_M_S2,
    );
    let t = elapsed_s.min(land_time);
    let player_z = (track.player_z + track.player_vz * t - 0.5 * GRAVITY_M_S2 * t * t).max(0.0);
    let player_vz = if elapsed_s >= land_time {
        0.0
    } else {
        track.player_vz - GRAVITY_M_S2 * t
    };
    (
        [hand_x, hand_y, track.standing_reach_m + player_z],
        [hand_vx, hand_vy, player_vz],
    )
}

fn shot_hand_facing(track: ShotHandTrack, elapsed_s: f64) -> (f64, f64) {
    let delta = libm::atan2(
        libm::sin(track.facing_end_rad - track.facing_start_rad),
        libm::cos(track.facing_end_rad - track.facing_start_rad),
    );
    let angle = track.facing_start_rad + delta * (elapsed_s / 0.1).clamp(0.0, 1.0);
    (libm::cos(angle), libm::sin(angle))
}

const DRIBBLE_BOUNCE_PHASE_RAD_PER_TICK: f64 = 0.95;

/// Carry/palming proxy for a grounded dribbler whose ball rises beyond the engine's legal bounce arc.
/// Held/gathered balls and airborne players are excluded; violations map to the frozen VIO_TRAVEL code.
fn dribble_carry_violation(
    dribble_status: DribbleStatus,
    ball_z_above_player_m: f64,
    player_z_m: f64,
) -> bool {
    dribble_status == DribbleStatus::Dribbling && player_z_m <= 0.02 && ball_z_above_player_m > 1.14
}

/// Keep physical footfall accounting active for a live triple-threat only when
/// an airborne catch has already landed and established its first pivot step.
#[inline]
fn tracks_held_ball_footfalls(footwork: &FootworkRecord) -> bool {
    footwork.dribble_status == DribbleStatus::Gathered
        || (footwork.dribble_status == DribbleStatus::LiveTripleThreat
            && footwork.gather_on_air_catch
            && footwork.steps_since_gather > 0)
}

/// 投篮动作已启动后，防守人接触投篮人判投篮犯规的概率（NBA Rule 12B §I / FIBA Art. 34.1）：
/// 接触越近、进攻方越容易造犯规，防守人内线防守越强则越难吹罚。
fn shooting_motion_foul_probability(
    shooting_foul_contact_base: f64,
    draw_foul_attr: f64,
    def_interior_attr: f64,
    contact_dist_m: f64,
) -> f64 {
    let contest = (1.0 - contact_dist_m / 2.6).clamp(0.0, 1.0);
    (shooting_foul_contact_base
        * (0.4 + 0.8 * contest)
        * (0.65 + 0.7 * (draw_foul_attr / 99.0))
        * (1.0 - 0.15 * (def_interior_attr / 99.0)))
        .clamp(0.0, 0.45)
}

fn free_throw_lane_positions_active(
    is_technical_or_flagrant: bool,
    series_has_live_rebound_outcome: bool,
    another_ft_set_follows: bool,
) -> bool {
    // Under NBA Rule 9 and FIBA Arts. 43.2.4-43.2.6, positions are occupied throughout
    // a normal live-rebound FT series. Clear them when the penalty resumes with an inbound,
    // the shooter is technical/flagrant, or another queued FT set follows before live play.
    !is_technical_or_flagrant && series_has_live_rebound_outcome && !another_ft_set_follows
}

fn should_call_shot_clock_violation_after_airball(
    ruleset: &RuleSet,
    shot_clock_expired: bool,
    rim_touched: bool,
    opponent_has_clear_control: bool,
) -> bool {
    shot_clock_expired
        && !rim_touched
        && (!ruleset.clocks.shot_clock_airball_defense_control_continues
            || !opponent_has_clear_control)
}

fn reflect_ball_from_hand(
    ball_velocity: [f64; 3],
    hand_velocity: [f64; 3],
    normal: [f64; 3],
) -> [f64; 3] {
    let relative_velocity = core::array::from_fn(|i| ball_velocity[i] - hand_velocity[i]);
    let mut length = libm::sqrt(normal.iter().map(|v| v * v).sum::<f64>());
    let mut normal = normal;
    if length <= 1.0e-9 {
        normal = relative_velocity.map(|v| -v);
        length = libm::sqrt(normal.iter().map(|v| v * v).sum::<f64>());
        if length <= 1.0e-9 {
            normal = [0.0, 0.0, 1.0];
            length = 1.0;
        }
    }
    let normal = normal.map(|v| v / length);
    let relative_normal_speed = (0..3)
        .map(|i| relative_velocity[i] * normal[i])
        .sum::<f64>();
    if relative_normal_speed >= 0.0 {
        return ball_velocity;
    }
    core::array::from_fn(|i| ball_velocity[i] - 1.35 * relative_normal_speed * normal[i])
}

struct ChargeAttacker {
    xy: (f64, f64),
    velocity: (f64, f64),
    jump_tick: Option<u32>,
}

struct ChargeDefender {
    xy: (f64, f64),
    velocity: (f64, f64),
    facing_rad: f64,
    lgp_established_tick: Option<u32>,
}

/// NBA/FIBA charge screening from the detected contact cylinder. A defender must already
/// have legal guarding position, face the dribbler, and not be moving into the collision;
/// the attacker must be the player closing the gap. Sideways/backward defender movement is legal.
fn charge_contact_is_legal(
    attacker: ChargeAttacker,
    defender: ChargeDefender,
    sim_tick: u32,
) -> bool {
    let Some(lgp_tick) = defender.lgp_established_tick else {
        return false;
    };
    if sim_tick.saturating_sub(lgp_tick) < 2
        || attacker
            .jump_tick
            .is_some_and(|jump_tick| lgp_tick > jump_tick)
    {
        return false;
    }

    let to_attacker = (attacker.xy.0 - defender.xy.0, attacker.xy.1 - defender.xy.1);
    let distance = libm::hypot(to_attacker.0, to_attacker.1);
    if distance <= 1.0e-6 {
        return false;
    }
    let unit_to_attacker = (to_attacker.0 / distance, to_attacker.1 / distance);
    let facing_toward_attacker = libm::cos(defender.facing_rad) * unit_to_attacker.0
        + libm::sin(defender.facing_rad) * unit_to_attacker.1;
    let attacker_closing_speed =
        -(attacker.velocity.0 * unit_to_attacker.0 + attacker.velocity.1 * unit_to_attacker.1);
    let defender_closing_speed =
        defender.velocity.0 * unit_to_attacker.0 + defender.velocity.1 * unit_to_attacker.1;

    facing_toward_attacker >= 0.45 && attacker_closing_speed > 0.5 && defender_closing_speed <= 0.5
}

fn player_has_foot_in_restricted_area(
    geom: &CourtGeometry,
    player_xy: (f64, f64),
    facing_rad: f64,
    half_stance_m: f64,
    attack_dir: f64,
) -> bool {
    let lateral = (
        libm::sin(facing_rad) * half_stance_m,
        -libm::cos(facing_rad) * half_stance_m,
    );
    [
        (player_xy.0 + lateral.0, player_xy.1 + lateral.1),
        (player_xy.0 - lateral.0, player_xy.1 - lateral.1),
    ]
    .into_iter()
    .any(|foot| geom.is_in_restricted_area(foot.0, foot.1, attack_dir))
}

fn nba_restricted_area_forbids_charge(
    is_primary_defender: bool,
    defender_has_foot_in_area: bool,
    offense_caught_ball_in_lower_box: bool,
    attacker_path_direct_to_rim: bool,
) -> bool {
    !is_primary_defender
        && defender_has_foot_in_area
        && !offense_caught_ball_in_lower_box
        && attacker_path_direct_to_rim
}

fn attacker_path_direct_to_rim(
    attacker_xy: (f64, f64),
    attacker_velocity: (f64, f64),
    rim_xy: (f64, f64),
) -> bool {
    let to_rim = (rim_xy.0 - attacker_xy.0, rim_xy.1 - attacker_xy.1);
    let distance = libm::hypot(to_rim.0, to_rim.1);
    let speed = libm::hypot(attacker_velocity.0, attacker_velocity.1);
    if distance <= 1.0e-6 || speed <= 0.5 {
        return false;
    }
    (attacker_velocity.0 * to_rim.0 + attacker_velocity.1 * to_rim.1) / (speed * distance) >= 0.7
}

fn defender_is_vertical_shot_contest(
    attacker_airborne: bool,
    shooting_or_passing: bool,
    defender_airborne: bool,
    defender_action: PlayerActionState,
    defender_horizontal_speed: f64,
    defender_had_legal_guard_before_jump: bool,
) -> bool {
    attacker_airborne
        && shooting_or_passing
        && defender_airborne
        && defender_action == PlayerActionState::ContestJump
        && defender_horizontal_speed <= 0.75
        && defender_had_legal_guard_before_jump
}

fn fiba_ncsc_suppresses_charge(
    defender_has_foot_in_area: bool,
    attacker_has_ball: bool,
    attacker_airborne: bool,
    shooting_or_passing: bool,
    attacking_into_ncsc: bool,
) -> bool {
    defender_has_foot_in_area
        && attacker_has_ball
        && attacker_airborne
        && shooting_or_passing
        && attacking_into_ncsc
}

fn charge_contact_candidate(
    action: PlayerActionState,
    speed_m_s: f64,
    z_m: f64,
    vz_m_s: f64,
) -> bool {
    if action == PlayerActionState::Drive && speed_m_s > 3.0 {
        return true;
    }
    matches!(
        action,
        PlayerActionState::ShootJumper
            | PlayerActionState::Layup
            | PlayerActionState::Dunk
            | PlayerActionState::Pass
    ) && (z_m > 0.02 || vz_m_s > 0.05)
        && speed_m_s > 0.5
}

fn is_legal_guarding_position(
    defender_speed_m_s: f64,
    facing_cosine: f64,
    defender_grounded: bool,
) -> bool {
    defender_grounded && defender_speed_m_s <= 2.35 && facing_cosine >= 0.45
}

fn fiba_active_legal_guarding_position(
    lgp_established: bool,
    defender_speed_m_s: f64,
    facing_cosine: f64,
    defender_grounded: bool,
    vertical_contest_airborne: bool,
) -> bool {
    lgp_established
        && defender_speed_m_s <= 2.35
        && facing_cosine >= 0.45
        && (defender_grounded || vertical_contest_airborne)
}

fn fiba_closely_guarded(
    dribble_status: DribbleStatus,
    defender_distance_m: f64,
    defender_has_legal_guarding_position: bool,
) -> bool {
    matches!(
        dribble_status,
        DribbleStatus::LiveTripleThreat | DribbleStatus::Gathered | DribbleStatus::AirborneWithBall
    ) && defender_distance_m <= 1.0
        && defender_has_legal_guarding_position
}

fn advance_fiba_closely_guarded_timer(timer_ds: u8, is_closely_guarded: bool) -> (u8, bool) {
    let next = if is_closely_guarded {
        timer_ds.saturating_add(1)
    } else {
        0
    };
    (next, next >= 50)
}

fn rip_through_foul_window(
    in_backcourt_phase: bool,
    defender_distance_m: f64,
    defender_committed_to_contest: bool,
) -> bool {
    !in_backcourt_phase && defender_distance_m < 1.05 && defender_committed_to_contest
}

fn live_ball_03s_restriction_applies(
    ruleset: &RuleSet,
    dead_ball_restart: bool,
    residual_ds: u16,
) -> bool {
    let min_ds = ruleset.clocks.min_catch_and_shoot_ds;
    let applies = dead_ball_restart || ruleset.clocks.live_rebound_03s_enabled;
    min_ds > 0 && applies && residual_ds < min_ds
}

fn is_aerial_rebound_tap(player_z_m: f64, action_state: PlayerActionState) -> bool {
    player_z_m > 0.02 && action_state == PlayerActionState::ReboundJump
}

fn live_ball_03s_allows_shot(form: crate::resolve::ShotForm, is_aerial_tap: bool) -> bool {
    is_aerial_tap || form == crate::resolve::ShotForm::Dunk
}

fn shot_hand_contacts(
    segment: ShotSegment,
    tracks: &[Option<ShotHandTrack>; 5],
) -> [Option<(f64, u8, u8)>; 5] {
    let mut contacts = [None; 5];
    for track in tracks.iter().flatten() {
        if !track.airborne {
            continue;
        }
        let land_time = crate::physics::projectile::time_to_land(
            track.player_z,
            track.player_vz,
            0.0,
            GRAVITY_M_S2,
        );
        if land_time <= segment.start_s {
            continue;
        }
        let contact_duration = segment.duration_s.min(land_time - segment.start_s);
        let (hand_start, hand_velocity) = shot_hand_state_at(*track, segment.start_s);
        let offset = core::array::from_fn(|i| segment.position[i] - hand_start[i]);
        let relative_velocity = core::array::from_fn(|i| segment.velocity[i] - hand_velocity[i]);
        let Some(mut time) =
            crate::physics::shot::hand_contact_time(offset, relative_velocity, contact_duration)
        else {
            continue;
        };
        let facing_at_start = shot_hand_facing(*track, segment.start_s);
        let front_offset = [
            offset[0] + 0.35 * facing_at_start.0,
            offset[1] + 0.35 * facing_at_start.1,
        ];
        let front_distance =
            front_offset[0] * facing_at_start.0 + front_offset[1] * facing_at_start.1;
        let front_speed =
            relative_velocity[0] * facing_at_start.0 + relative_velocity[1] * facing_at_start.1;
        if front_distance + front_speed * time < -0.12 {
            if front_speed <= 0.0 {
                continue;
            }
            time = ((-0.12 - front_distance) / front_speed).max(time);
            if time > contact_duration {
                continue;
            }
            let distance_sq = (0..3)
                .map(|i| (offset[i] + relative_velocity[i] * time).powi(2))
                .sum::<f64>();
            let contact_radius = crate::model::BALL_RADIUS_M + 0.11;
            if distance_sq > contact_radius * contact_radius {
                continue;
            }
        }
        let facing_at_contact = shot_hand_facing(*track, segment.start_s + time);
        let hand_center = [
            hand_start[0] + hand_velocity[0] * time - 0.35 * facing_at_contact.0,
            hand_start[1] + hand_velocity[1] * time - 0.35 * facing_at_contact.1,
        ];
        let ball_at_contact = [
            segment.position[0] + segment.velocity[0] * time,
            segment.position[1] + segment.velocity[1] * time,
        ];
        if (ball_at_contact[0] - hand_center[0]) * facing_at_contact.0
            + (ball_at_contact[1] - hand_center[1]) * facing_at_contact.1
            < -0.12
        {
            continue;
        }
        contacts[usize::from(track.slot % 5)] = Some((time, track.slot, track.roster));
    }
    contacts
}

#[cfg(test)]
mod shot_contact_tests {
    use super::*;

    #[test]
    fn dribble_carry_requires_grounded_live_dribbler_and_high_ball() {
        assert!(dribble_carry_violation(DribbleStatus::Dribbling, 1.15, 0.0));
        assert!(!dribble_carry_violation(
            DribbleStatus::Dribbling,
            1.12,
            0.0
        ));
        assert!(!dribble_carry_violation(DribbleStatus::Gathered, 1.20, 0.0));
        assert!(!dribble_carry_violation(
            DribbleStatus::Dribbling,
            1.20,
            0.08
        ));
    }

    #[test]
    fn held_ball_footfall_tracking_starts_after_an_air_catch_lands() {
        let grounded_catch = FootworkRecord {
            dribble_status: DribbleStatus::LiveTripleThreat,
            gather_on_air_catch: false,
            steps_since_gather: 0,
            ..FootworkRecord::default()
        };
        let airborne_catch_first_step = FootworkRecord {
            dribble_status: DribbleStatus::LiveTripleThreat,
            gather_on_air_catch: true,
            steps_since_gather: 1,
            ..FootworkRecord::default()
        };
        let airborne_catch_completed_steps = FootworkRecord {
            steps_since_gather: 2,
            ..airborne_catch_first_step
        };
        let live_dribble = FootworkRecord {
            dribble_status: DribbleStatus::Dribbling,
            gather_on_air_catch: true,
            steps_since_gather: 1,
            ..FootworkRecord::default()
        };
        assert!(!tracks_held_ball_footfalls(&grounded_catch));
        assert!(tracks_held_ball_footfalls(&airborne_catch_first_step));
        assert!(tracks_held_ball_footfalls(&airborne_catch_completed_steps));
        assert!(!tracks_held_ball_footfalls(&live_dribble));
    }

    #[test]
    fn shooting_motion_foul_probability_scales_with_contact_and_attributes() {
        let close = shooting_motion_foul_probability(0.11, 72.0, 60.0, 0.3);
        let far = shooting_motion_foul_probability(0.11, 72.0, 60.0, 2.0);
        assert!(close > far, "tighter contact must raise the foul rate");
        let draw_foul = shooting_motion_foul_probability(0.11, 95.0, 60.0, 0.3);
        assert!(
            draw_foul > close,
            "a ball-drawing shooter must raise the foul rate"
        );
        let strong_def = shooting_motion_foul_probability(0.11, 72.0, 90.0, 0.3);
        assert!(
            strong_def < close,
            "a strong interior defender must lower the foul rate"
        );
        assert!(close > 0.0 && close <= 0.45);
    }

    #[test]
    fn lane_position_availability_obeys_nba_and_fiba_series_rules() {
        assert!(free_throw_lane_positions_active(false, true, false));
        assert!(!free_throw_lane_positions_active(false, true, true));
        assert!(!free_throw_lane_positions_active(true, true, false));
        assert!(!free_throw_lane_positions_active(false, false, false));
    }

    #[test]
    fn fiba_five_second_guard_requires_live_hold_distance_and_active_legal_guard() {
        assert!(is_legal_guarding_position(2.35, 0.45, true));
        assert!(!is_legal_guarding_position(2.36, 1.0, true));
        assert!(!is_legal_guarding_position(0.0, 0.44, true));
        assert!(!is_legal_guarding_position(0.0, 1.0, false));
        assert!(fiba_active_legal_guarding_position(
            true, 0.0, 1.0, true, false
        ));
        assert!(fiba_active_legal_guarding_position(
            true, 0.75, 0.45, false, true
        ));
        assert!(!fiba_active_legal_guarding_position(
            false, 0.0, 1.0, false, true
        ));
        assert!(!fiba_active_legal_guarding_position(
            true, 0.0, 0.44, false, true
        ));
        assert!(!fiba_active_legal_guarding_position(
            true, 2.36, 1.0, false, true
        ));
        assert!(!fiba_active_legal_guarding_position(
            true, 0.0, 1.0, false, false
        ));
        assert!(fiba_closely_guarded(
            DribbleStatus::LiveTripleThreat,
            1.0,
            true,
        ));
        assert!(fiba_closely_guarded(DribbleStatus::Gathered, 0.8, true,));
        assert!(!fiba_closely_guarded(DribbleStatus::Dribbling, 0.5, true,));
        assert!(!fiba_closely_guarded(DribbleStatus::Gathered, 1.001, true,));
        assert_eq!(advance_fiba_closely_guarded_timer(48, true), (49, false));
        assert_eq!(advance_fiba_closely_guarded_timer(49, true), (50, true));
        assert_eq!(advance_fiba_closely_guarded_timer(49, false), (0, false));
    }

    #[test]
    fn three_tenths_rule_has_league_specific_rebound_scope_and_exact_boundary() {
        let nba = RuleSet::nba_default();
        let fiba = RuleSet::fiba_default();
        assert!(live_ball_03s_restriction_applies(&nba, true, 2));
        assert!(!live_ball_03s_restriction_applies(&nba, true, 3));
        assert!(live_ball_03s_restriction_applies(&nba, false, 2));
        assert!(!live_ball_03s_restriction_applies(&nba, false, 3));
        assert!(live_ball_03s_restriction_applies(&fiba, true, 2));
        assert!(!live_ball_03s_restriction_applies(&fiba, true, 3));
        assert!(!live_ball_03s_restriction_applies(&fiba, false, 2));
        assert!(!live_ball_03s_restriction_applies(&fiba, false, 1));
        assert!(is_aerial_rebound_tap(0.03, PlayerActionState::ReboundJump));
        assert!(!is_aerial_rebound_tap(0.02, PlayerActionState::ReboundJump));
        assert!(!is_aerial_rebound_tap(0.2, PlayerActionState::ShootJumper));
    }

    #[test]
    fn three_tenths_restriction_allows_only_aerial_taps_and_direct_dunks() {
        assert!(live_ball_03s_allows_shot(
            crate::resolve::ShotForm::Dunk,
            false,
        ));
        assert!(live_ball_03s_allows_shot(
            crate::resolve::ShotForm::Jumper,
            true,
        ));
        assert!(!live_ball_03s_allows_shot(
            crate::resolve::ShotForm::Layup,
            false,
        ));
        assert!(!live_ball_03s_allows_shot(
            crate::resolve::ShotForm::Floater,
            false,
        ));
        assert!(!live_ball_03s_allows_shot(
            crate::resolve::ShotForm::Jumper,
            false,
        ));
    }

    #[test]
    fn rip_through_requires_frontcourt_proximity_and_a_committed_defender() {
        assert!(rip_through_foul_window(false, 1.049, true));
        assert!(!rip_through_foul_window(true, 0.5, true));
        assert!(!rip_through_foul_window(false, 1.05, true));
        assert!(!rip_through_foul_window(false, 0.5, false));
    }

    #[test]
    fn charge_contact_candidates_include_live_drives_and_airborne_shot_pass_motion() {
        assert!(charge_contact_candidate(
            PlayerActionState::Drive,
            3.01,
            0.0,
            0.0
        ));
        assert!(!charge_contact_candidate(
            PlayerActionState::Drive,
            3.0,
            0.0,
            0.0
        ));
        assert!(charge_contact_candidate(
            PlayerActionState::Layup,
            0.6,
            0.1,
            0.0
        ));
        assert!(charge_contact_candidate(
            PlayerActionState::Pass,
            1.0,
            0.0,
            0.1
        ));
        assert!(!charge_contact_candidate(
            PlayerActionState::ShootJumper,
            2.0,
            0.0,
            0.0
        ));
        assert!(!charge_contact_candidate(
            PlayerActionState::PostBackdown,
            3.5,
            0.0,
            0.0
        ));
    }

    #[test]
    fn restricted_area_and_fiba_ncsc_require_the_league_specific_conditions() {
        let geom = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let rim = geom.rim_xy(1.0);
        let radius = geom.restricted_area_radius_m;
        assert!(!player_has_foot_in_restricted_area(
            &geom,
            (rim.0 - radius - 0.25, 0.0),
            core::f64::consts::FRAC_PI_2,
            0.18,
            1.0,
        ));
        assert!(player_has_foot_in_restricted_area(
            &geom,
            (rim.0 - radius - 0.08, 0.0),
            core::f64::consts::FRAC_PI_2,
            0.18,
            1.0,
        ));
        // The same projected feet remain geometrically within the arc while airborne;
        // NBA RA screening uses the location plus its explicit verticality exception.
        assert!(player_has_foot_in_restricted_area(
            &geom,
            (rim.0, 0.0),
            core::f64::consts::FRAC_PI_2,
            0.18,
            1.0,
        ));
        let away_rim = geom.rim_xy(-1.0);
        assert!(player_has_foot_in_restricted_area(
            &geom,
            (away_rim.0 + radius - 0.08, 0.0),
            core::f64::consts::FRAC_PI_2,
            0.18,
            -1.0,
        ));

        // NBA RA limitation is for a secondary defender only and retains both rulebook
        // exceptions: a qualifying LDB reception and a vertical shot contest.
        assert!(!nba_restricted_area_forbids_charge(true, true, false, true));
        assert!(nba_restricted_area_forbids_charge(false, true, false, true));
        assert!(!nba_restricted_area_forbids_charge(false, true, true, true));
        assert!(!nba_restricted_area_forbids_charge(
            false, false, false, true
        ));
        assert!(!nba_restricted_area_forbids_charge(
            false, true, false, false
        ));
        assert!(attacker_path_direct_to_rim(
            (0.0, 0.0),
            (1.0, 0.0),
            (3.0, 0.0)
        ));
        assert!(!attacker_path_direct_to_rim(
            (0.0, 0.0),
            (0.0, 2.0),
            (3.0, 0.0)
        ));
        assert!(!attacker_path_direct_to_rim(
            (0.0, 0.0),
            (0.0, 0.0),
            (3.0, 0.0)
        ));
        assert!(defender_is_vertical_shot_contest(
            true,
            true,
            true,
            PlayerActionState::ContestJump,
            0.0,
            true,
        ));
        assert!(!defender_is_vertical_shot_contest(
            true,
            true,
            true,
            PlayerActionState::ContestJump,
            0.76,
            true,
        ));
        assert!(!defender_is_vertical_shot_contest(
            true,
            true,
            true,
            PlayerActionState::ContestJump,
            0.0,
            false,
        ));
        assert!(!defender_is_vertical_shot_contest(
            true,
            true,
            true,
            PlayerActionState::Idle,
            0.0,
            true,
        ));

        // FIBA Art. 33.10 suppresses a team-control charge only when all rule elements
        // apply; merely driving airborne or being inside the semi-circle is insufficient.
        assert!(fiba_ncsc_suppresses_charge(true, true, true, true, true));
        assert!(!fiba_ncsc_suppresses_charge(false, true, true, true, true));
        assert!(!fiba_ncsc_suppresses_charge(true, false, true, true, true));
        assert!(!fiba_ncsc_suppresses_charge(true, true, false, true, true));
        assert!(!fiba_ncsc_suppresses_charge(true, true, true, false, true));
        assert!(!fiba_ncsc_suppresses_charge(true, true, true, true, false));
    }

    #[test]
    fn nba_unrimmed_block_after_expiry_is_violation_but_fiba_may_continue() {
        let nba = RuleSet::nba_default();
        let fiba = RuleSet::fiba_default();
        assert!(should_call_shot_clock_violation_after_airball(
            &nba, true, false, false
        ));
        assert!(should_call_shot_clock_violation_after_airball(
            &nba, true, false, true
        ));
        assert!(!should_call_shot_clock_violation_after_airball(
            &nba, false, false, false
        ));
        assert!(!should_call_shot_clock_violation_after_airball(
            &nba, true, true, false
        ));
        assert!(!should_call_shot_clock_violation_after_airball(
            &fiba, true, false, true
        ));
        assert!(should_call_shot_clock_violation_after_airball(
            &fiba, true, false, false
        ));
    }

    #[test]
    fn charge_requires_preexisting_facing_guarding_position_and_attacker_closure() {
        let attacker = (1.0, 0.0);
        let defender = (0.0, 0.0);
        let stationary_guard = (0.0, 0.0);
        let mk_att = |vel: (f64, f64), jump_tick| ChargeAttacker {
            xy: attacker,
            velocity: vel,
            jump_tick,
        };
        let mk_def = |vel: (f64, f64), facing_rad, lgp_established_tick| ChargeDefender {
            xy: defender,
            velocity: vel,
            facing_rad,
            lgp_established_tick,
        };
        assert!(charge_contact_is_legal(
            mk_att((-4.0, 0.0), Some(12)),
            mk_def(stationary_guard, 0.0, Some(10)),
            12,
        ));
        assert!(
            charge_contact_is_legal(
                mk_att((-4.0, 0.0), Some(10)),
                mk_def(stationary_guard, 0.0, Some(10)),
                12,
            ),
            "an LGP established no later than upward motion remains eligible"
        );
        assert!(
            charge_contact_is_legal(
                mk_att((-4.0, 0.0), None),
                mk_def((0.0, 1.0), 0.0, Some(10)),
                12,
            ),
            "lateral defender movement does not invalidate a legal guarding position"
        );
        assert!(
            charge_contact_is_legal(
                mk_att((-4.0, 0.0), None),
                mk_def((-1.0, 0.0), 0.0, Some(10)),
                12,
            ),
            "moving away from the attacker does not invalidate a legal guarding position"
        );
        assert!(
            !charge_contact_is_legal(
                mk_att((-4.0, 0.0), Some(10)),
                mk_def(stationary_guard, 0.0, Some(11)),
                12,
            ),
            "guarding position established after upward motion cannot cause a charge"
        );
        assert!(
            !charge_contact_is_legal(
                mk_att((-4.0, 0.0), None),
                mk_def((1.0, 0.0), 0.0, Some(10)),
                12,
            ),
            "defender moving into the attacker is not a legal charge position"
        );
        assert!(
            !charge_contact_is_legal(
                mk_att((0.0, 4.0), None),
                mk_def(stationary_guard, 0.0, Some(10)),
                12,
            ),
            "contact without attacker closing into the defender is not a charge"
        );
        assert!(
            !charge_contact_is_legal(
                mk_att((-4.0, 0.0), None),
                mk_def(stationary_guard, core::f64::consts::PI, Some(10)),
                12,
            ),
            "a defender facing away has not maintained legal guarding position"
        );
    }

    #[test]
    fn airborne_hand_sweep_stops_at_contact_and_ends_at_landing() {
        let track = ShotHandTrack {
            slot: 5,
            roster: 15,
            start: [0.35, 0.0, 1.5],
            end: [0.35, 0.0, 1.5],
            player_z: 0.5,
            player_vz: -2.0,
            standing_reach_m: 1.0,
            facing_start_rad: 0.0,
            facing_end_rad: 0.0,
            airborne: true,
        };
        let mut before_landing = ShotSegment {
            position: [0.35, 0.0, 2.0],
            velocity: [0.0, 0.0, -4.0],
            start_s: 0.0,
            duration_s: 0.15,
            board: BackboardContact::None,
            rim_touched: false,
        };
        let mut grounded = before_landing;
        grounded.position[2] = 1.0 + 0.25 * GRAVITY_M_S2;
        let contact = shot_hand_contacts(grounded, &[Some(track), None, None, None, None])[0];
        assert!(contact.is_none());
        let contacts = shot_hand_contacts(before_landing, &[Some(track), None, None, None, None]);
        let (time, slot, roster) = contacts[0].unwrap();
        assert!(time > 0.0 && time < before_landing.duration_s);
        assert_eq!((slot, roster), (5, 15));
        before_landing.start_s = crate::physics::projectile::time_to_land(
            track.player_z,
            track.player_vz,
            0.0,
            GRAVITY_M_S2,
        );
        assert!(
            shot_hand_contacts(before_landing, &[Some(track), None, None, None, None])[0].is_none()
        );
    }

    #[test]
    fn contact_rebound_uses_incoming_normal_and_preserves_tangent() {
        let outgoing = reflect_ball_from_hand([4.0, 2.0, 0.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]);
        assert!((outgoing[0] - (-0.05)).abs() < 1.0e-12);
        assert!((outgoing[1] - 2.0).abs() < 1.0e-12);
        assert_eq!(
            reflect_ball_from_hand([-1.0, 2.0, 0.0], [0.0; 3], [-1.0, 0.0, 0.0]),
            [-1.0, 2.0, 0.0],
        );
        assert_eq!(
            reflect_ball_from_hand([0.0; 3], [0.0; 3], [0.0; 3]),
            [0.0; 3],
        );
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EngineInitError {
    #[error("MatchInitSpecV2 size {bytes} exceeds 256 KiB ({limit})")]
    InitSpecTooLarge { bytes: usize, limit: usize },
    #[error("invalid team roster count for team {side}")]
    InvalidRosterCount { side: u8 },
    #[error("invalid court rules: {0}")]
    InvalidCourtRules(&'static str),
    #[error("physics parameter arrays outside safe ranges")]
    InvalidPhysicsTunables,
    #[error("invalid compiled playbook graph extension")]
    InvalidPlaybookGraphs,
    #[error("invalid shot kinematics config: {0}")]
    InvalidShotKinematics(#[from] ShotKinematicsConfigError),
    #[error("invalid checkpoint state")]
    InvalidCheckpoint,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ReplayCommandError {
    #[error("expected ingress_seq {expected}, got {got}")]
    IngressSeqMismatch { expected: u64, got: u64 },
    #[error("command quota exceeded")]
    QuotaExceeded,
    #[error("command rejected during replay: {0:?}")]
    Rejected(CommandRejectReason),
}

/// One off-ball screen: the screener slot, the cutter slot it screens for, and
/// the screener's public court position at the moment the screen was detected.
#[derive(Debug, Clone, Copy)]
pub struct OffBallScreen {
    pub screener_pos: usize,
    pub cutter_pos: usize,
    pub screener_xy: (f64, f64),
}

/// Maximum number of off-ball screens that can be active on the same tick.
/// Together with the single on-ball screen this caps concurrent screens at four.
pub(super) const MAX_CONCURRENT_OFFBALL_SCREENS: usize = 3;

/// Read-only snapshot of the live offense's public play state.
#[derive(Debug, Clone, Copy)]
pub struct OffenseInspection {
    /// Whether the active play owns a compiled V2 graph.
    pub has_graph: bool,
    /// The graph node the play currently occupies.
    pub node_id: u8,
    /// The on-ball screen: (screener position, handler position, screener xy).
    pub ball_screen: Option<(usize, usize, (f64, f64))>,
    /// The off-ball screens currently set.
    pub offball_screens: [OffBallScreen; MAX_CONCURRENT_OFFBALL_SCREENS],
    /// How many entries of `offball_screens` are populated.
    pub offball_screen_count: usize,
    /// The dynamic fast-break lane target of each lineup position.
    pub transition_lanes: [(f64, f64); 5],
}

/// Test hook that forces a referee-noise branch once, so the real path can be
/// exercised deterministically; it never alters the probability draws themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefereeOverride {
    InadvertentWhistle,
    Flopping,
    /// Skips only the probability of a real pre-release receiver bump; the
    /// contact and closing-speed conditions still have to hold.
    InboundBump,
    /// Force the call only after real contact by a moving screen setter.
    MovingScreen,
}

/// Probability per live ball tick of an inadvertent whistle (Rule 6 §V(a)(8)):
/// a rare official error, about 0.04 per NBA game.
pub const INADVERTENT_WHISTLE_PROB_PER_LIVE_TICK: f64 = 2.0e-6;
/// Probability per uncalled contact tick that the contact is judged a flop
/// (Rule 10 §XVII / FIBA Art. 36.2.1): about 0.03 per game.
pub const FLOPPING_PROB_PER_UNCALLED_CONTACT: f64 = 3.0e-5;

// Preserve the established public path while state lives outside engine execution.
pub use crate::intent_state::HoldCommitment;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HoldCommitmentStatus {
    None,
    Active,
    Reevaluate,
}

/// Single-slot memo for the legacy `AssignRoles` binding. Public engine config
/// can be mutated in place between ticks, so identity/pointer keys are unsound.
/// The exact score matrix is the complete numerical input to the permutation
/// search; compare its bit patterns, priority order and slots with no hash
/// collisions, allocations, or assumptions about config immutability.
#[derive(Debug, Default, PartialEq, Eq)]
struct RoleBindingMemo {
    key: Option<RoleMemoKey>,
    value: [u8; 5],
}

#[derive(Debug, PartialEq, Eq)]
struct RoleMemoKey {
    count: usize,
    priority: [u8; 5],
    slots: [u8; 5],
    scores: [[u64; 5]; 5],
}

impl RoleBindingMemo {
    fn get_or_compute(
        &mut self,
        playbook: &CompiledPlaybook,
        players: &[(u8, &CompiledPlayerSnapshot)],
    ) -> [u8; 5] {
        let count = players.len().min(5);
        let mut slots = [ROSTER_IDX_NONE; 5];
        for (slot, &(team_slot, _)) in slots.iter_mut().zip(players).take(count) {
            *slot = team_slot;
        }
        let scores = crate::tactics::playbook_role_scores(playbook, players);
        let full = RoleMemoKey {
            count,
            priority: playbook.role_priority,
            slots,
            scores: scores.map(|row| row.map(f64::to_bits)),
        };
        if self.key.as_ref() == Some(&full) {
            return self.value;
        }
        let value = crate::tactics::assign_playbook_roles_from_scores(playbook, players, &scores);
        self.key = Some(full);
        self.value = value;
        value
    }
}

#[cfg(test)]
mod role_binding_memo_tests {
    use super::*;

    #[test]
    fn memo_tracks_in_place_player_and_playbook_mutations() {
        let mut play = crate::test_common::make_init_spec(42).playbooks[0].clone();
        play.role_priority = [0, 1, 2, 3, 4];
        play.slot_weights = core::array::from_fn(|_| Vec::new());
        play.slot_weights[0].push((0, 1.0));
        let mut players = [
            crate::test_common::make_player("short", 0, false, 80, 80),
            crate::test_common::make_player("tall", 1, true, 80, 80),
        ];
        players[0].physical.height_cm = 185.0;
        players[1].physical.height_cm = 215.0;
        let mut memo = RoleBindingMemo::default();
        let refs = [(0, &players[0]), (1, &players[1])];
        let first = memo.get_or_compute(&play, &refs);
        assert_eq!(first, assign_playbook_roles(&play, &refs));
        players[0].physical.height_cm = 218.0;
        players[1].physical.height_cm = 180.0;
        let refs = [(0, &players[0]), (1, &players[1])];
        let expected = assign_playbook_roles(&play, &refs);
        assert_ne!(first, expected, "test must change the best binding");
        assert_eq!(
            memo.get_or_compute(&play, &refs),
            expected,
            "player mutated in place"
        );
        play.slot_weights[0][0].1 = -1.0;
        let expected = assign_playbook_roles(&play, &refs);
        assert_ne!(
            memo.value, expected,
            "weight change must change the test result"
        );
        assert_eq!(
            memo.get_or_compute(&play, &refs),
            expected,
            "weights mutated in place"
        );
        play.role_priority = [2, 1, 0, 3, 4];
        let expected = assign_playbook_roles(&play, &refs);
        assert_ne!(
            memo.value, expected,
            "priority change must change the test result"
        );
        assert_eq!(
            memo.get_or_compute(&play, &refs),
            expected,
            "priority mutated in place"
        );
        let reversed = [(1, &players[1]), (0, &players[0])];
        assert_eq!(
            memo.get_or_compute(&play, &reversed),
            assign_playbook_roles(&play, &reversed)
        );
        assert_eq!(memo.get_or_compute(&play, &[]), [ROSTER_IDX_NONE; 5]);
    }
}

pub struct SimulationEngine {
    pub state: GameState,
    init_spec_sha256: [u8; 32],
    policies: MatchPolicies,
    first_policy_rejection: Option<PolicyRejection>,
    /// Single home for every engine-side commitment (`DEC-075`): restored
    /// engines continue from exactly these values.
    pub intent: EngineIntentState,
    pending_policy_switches: Vec<(u64, decision::SwitchPolicyBinding)>,
    next_policy_switch_sequence: u64,
    policy_binding_audit: Vec<decision::PolicyBindingApplied>,
    policy_control_boundary: bool,
    policy_last_control_side: Option<CommandSide>,
    // Roles already used for this throw-in, independent of subsequent policy bindings.
    // 12 immutable config fields (not hashed into StateHash):
    pub seed: u64,
    pub philox_key: [u32; 2],
    pub canonical_team_ids: [u8; 2],
    pub intentional_foul_policy: IntentionalFoulPolicy,
    pub state_hash_mode: StateHashMode,
    pub config_hashes: ConfigHashes,
    pub ruleset: RuleSet,
    pub tunables: EngineTunables,
    pub playbooks: Vec<CompiledPlaybook>,
    pub playbook_graphs: Vec<CompiledPlaybookGraphV2>,
    pub defenses: DefensePlaybooks,
    pub defense_strategy: Option<CompiledDefenseStrategyV2>,
    pub shot_kinematics: Option<ShotKinematicsConfigV1>,
    pub badges: Vec<BadgeDef>,
    pub teams: [CompiledTeamSnapshot; 2],
    // Derived & transient per-tick buffers:
    pub geom: CourtGeometry,
    pub prev_rolling_hash: [u8; 32],
    pub current_tick_events: BoundedTickEventBuf<48>,
    pub last_hashes: ([u8; 32], [u8; 32], [u8; 32]),
    pub last_public_frame: PublicFrameV1,
    pub last_debug_frame: DebugOverlayFrameV1,
    pub pending_audit: AuditGroundTruthRecord,
    pub debug_ccd_hooks: CcdDebugHooks,
    pub debug_referee_override: Option<RefereeOverride>,
    transient_target_xy: [(f64, f64); 10],
    // Memo of the pure legacy AssignRoles binding (see `RoleBindingMemo`).
    role_binding_memo: RoleBindingMemo,
    transient_epv_centi: [i16; 10],
    transient_debug_flags: [u8; 10],
    /// 散球起源于传球时的接球目标（ISS-013）：同一回合内由目标球员救回时记为
    /// 险些失手的传球完成，而不是重发回合建立事件。非规范状态，不参与哈希。
    /// Pre-impulse closing speed of the latest cross-team contact per slot (m/s);
    /// transient per tick, never hashed or serialized.
    transient_contact_closing_m_s: [f64; 10],
    transient_def_rule_idx: u16,
    body_screen_contacts: [u8; 10],
    moving_screen_attempt: [bool; 10],
    screen_used_this_tick: bool,
    pub screen_observations: [Option<ScreenObservation>; 5],
    #[cfg(test)]
    pub(crate) defense_responsibility_probe:
        [Option<crate::engine::defense::DefenseResponsibilityProbe>; 2],
    /// Public-observation on-ball switch tracker per team (ARCH §5.2 `SwitchIso`).
    /// Own-side coach sidecars (ARCH §10.5); engine-local, never part of `GameState`.
    /// Last decision's possession, global ball slot and roster identity. Cleared
    /// at the first discontinuity rather than allowing a later return to revive it.
    persistent_hold_semantics: bool,
    /// A phase chosen before movement is committed after this tick's old-phase
    /// CCD/screen observations. It is empty at every checkpoint boundary.
    pending_play_phase: [Option<(u8, bool, u8)>; 2],
    decision_router: crate::unified_decision::DecisionRouter,
    pub referee_profile: crate::unified_decision::RefereeProfile,
    decision_tape: Vec<crate::unified_decision::DecisionRecord>,
    state_hash_scratch: Vec<u8>,
    event_wire_scratch: Vec<u8>,
}

impl SimulationEngine {
    /// Two defenders closer than this to the holder constitute a real double-team
    /// that ends a Hold commitment.
    const HOLD_TRAP_RADIUS_M: f64 = 1.6;
    /// An outlet is worth looking at only within comfortable passing range.
    const HOLD_OUTLET_RANGE_M: f64 = 9.0;
    /// A teammate with no defender closer than this is genuinely open.
    const HOLD_OUTLET_COVER_M: f64 = 2.4;

    pub fn new(
        init_spec: &MatchInitSpecV2,
        sink: &mut impl SimSink,
    ) -> Result<Self, EngineInitError> {
        Self::new_with_policies(init_spec, sink, MatchPolicies::default())
    }

    /// Starts a new match with prevalidated native policy bindings. Existing
    /// replay/checkpoint constructors continue to use legacy policies.
    pub fn new_with_policies(
        init_spec: &MatchInitSpecV2,
        sink: &mut impl SimSink,
        policies: MatchPolicies,
    ) -> Result<Self, EngineInitError> {
        let mut first_policy_rejection = None;
        let spec_bytes = init_spec.to_canonical_le_bytes();
        if spec_bytes.len() > MAX_INIT_SPEC_BYTES {
            return Err(EngineInitError::InitSpecTooLarge {
                bytes: spec_bytes.len(),
                limit: MAX_INIT_SPEC_BYTES,
            });
        }
        if init_spec.home_team.players.len() < 2
            || init_spec.home_team.players.len()
                > init_spec.ruleset.roster.max_team_players as usize
        {
            return Err(EngineInitError::InvalidRosterCount { side: 0 });
        }
        if init_spec.away_team.players.len() < 2
            || init_spec.away_team.players.len()
                > init_spec.ruleset.roster.max_team_players as usize
        {
            return Err(EngineInitError::InvalidRosterCount { side: 1 });
        }
        if !init_spec.tunables.physics_parameters_are_safe() {
            return Err(EngineInitError::InvalidPhysicsTunables);
        }
        if let Some(sk) = init_spec.shot_kinematics {
            sk.validate()?;
        }
        let mut graph_ids = Vec::with_capacity(init_spec.playbook_graphs.len());
        for graph in &init_spec.playbook_graphs {
            if graph.validate().is_err()
                || !init_spec
                    .playbooks
                    .iter()
                    .any(|play| play.play_id == graph.play_id)
                || graph_ids.contains(&graph.play_id)
            {
                return Err(EngineInitError::InvalidPlaybookGraphs);
            }
            graph_ids.push(graph.play_id);
        }
        let geom = CourtGeometry::from_rules(&init_spec.ruleset.court);
        if init_spec.ruleset.court.length_m < 28.0
            || init_spec.ruleset.court.length_m > 50.0
            || init_spec.ruleset.court.width_m < 15.0
            || init_spec.ruleset.court.width_m > 30.0
            || init_spec.ruleset.court.oob_runoff_m < 2.0
            || init_spec.ruleset.court.oob_runoff_m > 6.0
        {
            return Err(EngineInitError::InvalidCourtRules(
                "court bounds out of range",
            ));
        }

        let canonical_team_ids = match init_spec.canonical_team_id_override {
            Some(ids) => ids,
            None => {
                if init_spec.home_team.team_id <= init_spec.away_team.team_id {
                    [0, 1]
                } else {
                    [1, 0]
                }
            }
        };

        let philox_key = Philox4x32_10::key_from_seed(init_spec.seed);
        let q_ds = init_spec.ruleset.clocks.quarter_sec * 10;
        let q_10us = (q_ds as u32) * SUB_DS_UNITS;
        let default_play = init_spec
            .playbooks
            .first()
            .map(|p| p.play_id)
            .unwrap_or_else(|| PlayId::from_str_lossy("freelance"));
        let mut pick_initial_play = |team: &CompiledTeamSnapshot, side| -> PlayId {
            let policy = policies.at::<decision::InitialPlay>(side);
            let observation = decision::TeamDecision {
                side,
                game_clock_ds: q_ds,
                shot_clock_ds: None,
                quarter: 1,
                score: [0; 2],
                lineup: core::array::from_fn(|i| (i < team.players.len()).then_some(i as u8)),
            };
            let candidates: Vec<_> = init_spec
                .playbooks
                .iter()
                .map(|play| play.play_id)
                .collect();
            let result = decision::decide_without_rng(
                policy,
                &observation,
                &candidates,
                &team.tactics.play_weights,
                |weights| {
                    Some(offense::select_initial_play(
                        &init_spec.playbooks,
                        weights,
                        default_play,
                    ))
                },
                |play| {
                    *play == default_play
                        || candidates.contains(play)
                        || init_spec.playbooks.iter().any(|pb| pb.play_id == *play)
                },
            );
            match result {
                Ok(chosen) => chosen.unwrap_or(default_play),
                Err(error) => {
                    first_policy_rejection.get_or_insert(PolicyRejection {
                        tick: 0,
                        side,
                        point: decision::DecisionPointId::InitialPlay,
                        error,
                    });
                    default_play
                }
            }
        };
        let home_init_play = pick_initial_play(&init_spec.home_team, decision::TeamSide::Home);
        let away_init_play = pick_initial_play(&init_spec.away_team, decision::TeamSide::Away);

        let mut players = [PlayerRuntimeState::default(); 30];
        let mut active_lineups = [[ROSTER_IDX_NONE; 5]; 2];
        for (team_idx, team) in [&init_spec.home_team, &init_spec.away_team]
            .iter()
            .enumerate()
        {
            let offset = team_idx * 15;
            for (rank, p_spec) in team.players.iter().enumerate().take(15) {
                let r = offset + rank;
                players[r].is_present = true;
                players[r].decision_clock = crate::unified_decision::PlayerDecisionClock::new(
                    crate::unified_decision::CognitiveBounds::from_attributes(&p_spec.attributes.0),
                );
                if rank < 5 {
                    let slot = (team_idx * 5 + rank) as u8;
                    players[r].on_court_slot = Some(slot);
                    active_lineups[team_idx][rank] = r as u8;
                    // Tip-off center-circle alignment: pos 4 (Center) near center circle, others spaced naturally
                    let sign = if team_idx == 0 { -1.0 } else { 1.0 };
                    let (dx, dy) = match rank {
                        0 => (2.9, 0.0),
                        1 => (2.4, -2.8),
                        2 => (2.4, 2.8),
                        3 => (4.2, -1.6),
                        _ => (0.65, 0.0),
                    };
                    players[r].x_m = sign * dx;
                    players[r].y_m = sign * dy;
                    players[r].facing_rad = if team_idx == 0 {
                        0.0
                    } else {
                        core::f64::consts::PI
                    };
                }
            }
        }

        let initial_timeouts =
            if init_spec.ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::FibaArt29 {
                init_spec.ruleset.timeouts.h1_to
            } else {
                init_spec.ruleset.timeouts.q_total_to
            };

        let state = GameState {
            sim_tick: 0,
            quarter: 1,
            game_clock_rem_10us: q_10us,
            game_clock_ds: q_ds,
            game_clock_running: false,
            game_clock_ticked_this_step: false,
            q1_game_clock_ever_started: false,
            shot_clock_rem_10us: None,
            shot_clock_ds: None,
            shot_clock_running: false,
            ball_in_frontcourt: false,
            backcourt_8s_timer_ds: 0,
            closely_guarded_timer_ds: 0,
            back_to_basket_timer_ds: 0,
            comments_iil_origin_clocks: None,
            possession_id: 0,
            possession_tick: 0,
            possession_side: None,
            possession_arrow: CommandSide::Home,
            opening_tip_winner: None,
            mandatory_timeout_state: MandatoryTimeoutState::default(),
            rng_sample_counters: RngSampleCounters::default(),
            next_ingress_seq: 1,
            player_commands_accepted_count: 0,
            system_commands_accepted_count: 0,
            replay_manifest_projected_bytes: spec_bytes.len() as u32,
            next_ruling_id: 1,
            next_event_seq: 1,
            next_shot_id: 1,
            next_foul_out_seq: 1,
            last_stoppage_resume_event_seq: 0,
            reviewable_ring_overflow_watermark_event_seq: 0,
            emitted_tick_event_cursor: 0,
            cursor: EngineCursor::ReadyForPreTick,
            game_phase: GamePhase::JumpBall,
            active_pending_ruling: None,
            pending_post_commit_timeout: None,
            pending_fiba_timeout_request: [false; 2],
            scramble_origin: None,
            deferred_def_3s_violation: None,
            deferred_flopping_tech: None,
            ft_series_queue: BoundedFtQueue::default(),
            inbound_context: None,
            jump_ball_context: Some(JumpBallContext {
                spot: JumpBallSpot::CenterCircle,
                jumpers: [4, 19],
                toss_timer_ds: 10,
                ball_tossed: false,
                ball_tapped: false,
                is_opening_tip: true,
            }),
            suspended_states: BoundedSuspendedStack::default(),
            pending_fiba_hcc_requests: [None, None],
            fiba_hcc_generation: [0, 0],
            recent_reviewable_events: BoundedReviewableEventRing::new(),
            dead_time_pending: None,
            end_reason: None,
            command_queue: BoundedCommandQueue::new(),
            pending_deadball_subs: BoundedSubQueue::new(),
            pending_deadball_timeouts: [None; 2],
            client_dedup_ring: [BoundedDedupWindow32::default(); 2],
            highest_client_request_id: [0; 2],
            active_play_id: [home_init_play, away_init_play],
            pending_next_play_id: [None, None],
            play_phase_idx: [0, 0],
            play_phase_elapsed_ds: [0, 0],
            play_mirrored: [false, false],
            slot_bindings: [RoleBindings::identity(), RoleBindings::identity()],
            defense_plans: [
                TeamDefensePlan::new(init_spec.home_team.tactics.defensive_gameplan_id),
                TeamDefensePlan::new(init_spec.away_team.tactics.defensive_gameplan_id),
            ],
            active_pace: [
                init_spec.home_team.tactics.pace,
                init_spec.away_team.tactics.pace,
            ],
            full_court_press: [false, false],
            active_drive_corridor: 0,
            play_screen_contact_ds: [0, 0],
            transition_window_ds: [0, 0],
            transition_lanes: None,
            shot_lifecycle: ShotLifecycleState::default(),
            offball_spacing_hysteresis: None,
            screen_read_persistence: None,
            shot_sub_stage: 0,
            shot_stage_ticks: 0,
            shot_gc_expired_pending: false,
            scramble_ticks: 0,
            inbound_sub_stage: 0,
            inbound_stage_ticks: 0,
            inbound_pass_start_m: [0.0, 0.0, 0.0],
            inbound_pass_target_m: [0.0, 0.0, 0.0],
            ft_sub_stage: 0,
            ft_stage_ticks: 0,
            ft_pending_made: false,
            tip_flight_ticks: 0,
            ball_fx_flags: 0,
            ball_fx_timer_ds: 0,
            slot_contact_timer_ds: [0; 10],
            oob_spot_xy: [0.0, 0.0],
            oob_is_endline: false,
            last_timeout_tick: [0, 0],
            scoring_run_pts: [0, 0],
            screen_ready_ticks: [0, 0],
            active_drive_target_xy: [0.0, 0.0],
            pnr_read_branch: [0, 0],
            xout_rotator_slot: [None, None],
            xout_timer_ds: [0, 0],
            players,
            ball: BallRuntimeState {
                position_m: [0.0, 0.0, 2.5],
                velocity_m_s: [0.0, 0.0, 0.0],
                ball_state: BallState::Dead,
                owner_slot: None,
                last_touched_by_slot: None,
                last_team_control_side: None,
                shot_ctx: None,
                pass_ctx: None,
                live_ball_03s_restricted: false,
                rim_touched_this_shot: false,
                backboard_contact_this_shot: BackboardContact::None,
                passes_over_backboard_top_plane: false,
                last_passer_roster_idx: None,
                last_pass_completed_tick: 0,
                pending_release: None,
            },
            team_states: [
                TeamRuntimeState {
                    timeouts_remaining: initial_timeouts,
                    challenges_remaining: init_spec.ruleset.challenges.max_base,
                    active_lineup_slots: active_lineups[0],
                    ..TeamRuntimeState::default()
                },
                TeamRuntimeState {
                    timeouts_remaining: initial_timeouts,
                    challenges_remaining: init_spec.ruleset.challenges.max_base,
                    active_lineup_slots: active_lineups[1],
                    ..TeamRuntimeState::default()
                },
            ],
        };

        let mut engine = Self {
            state,
            init_spec_sha256: crate::sha256_bytes(&spec_bytes),
            policies,
            first_policy_rejection,
            intent: EngineIntentState::initial(),
            pending_policy_switches: Vec::new(),
            next_policy_switch_sequence: 1,
            policy_binding_audit: Vec::new(),
            policy_control_boundary: false,
            policy_last_control_side: None,
            seed: init_spec.seed,
            philox_key,
            canonical_team_ids,
            intentional_foul_policy: init_spec.intentional_foul_policy,
            state_hash_mode: init_spec.state_hash_mode,
            config_hashes: init_spec.config_hashes.clone(),
            ruleset: init_spec.ruleset.clone(),
            tunables: init_spec.tunables.clone(),
            playbooks: init_spec.playbooks.clone(),
            playbook_graphs: init_spec.playbook_graphs.clone(),
            defenses: DefensePlaybooks::new(init_spec.defenses.clone()),
            defense_strategy: init_spec.defense_strategy.clone(),
            shot_kinematics: init_spec.shot_kinematics,
            badges: init_spec.badges.clone(),
            teams: [init_spec.home_team.clone(), init_spec.away_team.clone()],
            geom,
            prev_rolling_hash: [0u8; 32],
            current_tick_events: BoundedTickEventBuf::new(),
            last_hashes: ([0u8; 32], [0u8; 32], [0u8; 32]),
            last_public_frame: PublicFrameV1::default(),
            last_debug_frame: DebugOverlayFrameV1::default(),
            role_binding_memo: RoleBindingMemo::default(),
            pending_audit: AuditGroundTruthRecord {
                // A single offensive decision can emit at most one shot and one PnR
                // audit sample in a tick. Warm these hot-path channels before stepping.
                shots: Vec::with_capacity(1),
                pnr_events: Vec::with_capacity(1),
                ..AuditGroundTruthRecord::default()
            },
            debug_ccd_hooks: CcdDebugHooks::default(),
            debug_referee_override: None,
            transient_target_xy: [(f64::NAN, f64::NAN); 10],
            transient_epv_centi: [0; 10],
            transient_debug_flags: [0; 10],
            transient_contact_closing_m_s: [0.0; 10],
            transient_def_rule_idx: 0xFFFF,
            body_screen_contacts: [0; 10],
            moving_screen_attempt: [false; 10],
            screen_used_this_tick: false,
            screen_observations: [None; 5],
            #[cfg(test)]
            defense_responsibility_probe: [None; 2],
            persistent_hold_semantics: true,
            pending_play_phase: [None; 2],
            decision_router: crate::unified_decision::DecisionRouter::default(),
            referee_profile: crate::unified_decision::RefereeProfile::default(),
            decision_tape: Vec::new(),
            state_hash_scratch: Vec::with_capacity(16_384),
            event_wire_scratch: Vec::with_capacity(4_096),
        };

        let opening_jumpers =
            engine.policy_jumpers([4, 19], decision::SetPieceSelectionReason::OpeningTip);
        if let Some(context) = &mut engine.state.jump_ball_context {
            context.jumpers = opening_jumpers;
        }
        engine.push_event(GameRecordEventPayload::PeriodStarted {
            quarter: 1,
            start_mode: 0,
            inbounding_side: 0xFF,
            inbound_spot: InboundSpot::BackcourtEndline as u8,
            arrow_side: 0xFF,
        });
        engine.finalize_stage8_tick0(sink);
        Ok(engine)
    }

    fn policy_lineup_selection<
        P: decision::DecisionPoint<Observation = decision::SetPieceSelectionObservation, Output = u8>,
    >(
        &mut self,
        team_idx: usize,
        fallback: u8,
        reason: decision::SetPieceSelectionReason,
    ) -> u8 {
        let team = self.team_policy_observation(team_idx);
        let observation = decision::SetPieceSelectionObservation { team, reason };
        let policy = self.policies.at::<P>(team.side);
        let mut legal = [ROSTER_IDX_NONE; 5];
        let mut len = 0;
        for r in self.state.team_states[team_idx].active_lineup_slots {
            if r != ROSTER_IDX_NONE
                && !crate::rotation::is_mandatory_out(&self.state.players[usize::from(r)])
            {
                legal[len] = r;
                len += 1;
            }
        }
        let legal = &legal[..len];
        let proposal = decision::decide_without_rng(
            policy,
            &observation,
            legal,
            &fallback,
            |value| Some(*value),
            |value| legal.contains(value) || *value == fallback,
        );
        self.accept_policy::<P>(team_idx, proposal)
            .or_else(|| {
                (!legal.contains(&fallback))
                    .then(|| legal.first().copied())
                    .flatten()
            })
            .unwrap_or(fallback)
    }

    fn policy_jumpers(
        &mut self,
        defaults: [u8; 2],
        reason: decision::SetPieceSelectionReason,
    ) -> [u8; 2] {
        core::array::from_fn(|team| {
            self.policy_lineup_selection::<decision::Jumper>(team, defaults[team], reason)
        })
    }

    pub fn first_policy_rejection(&self) -> Option<PolicyRejection> {
        self.first_policy_rejection
    }

    fn policy_side(team_idx: usize) -> decision::TeamSide {
        if team_idx == 0 {
            decision::TeamSide::Home
        } else {
            decision::TeamSide::Away
        }
    }

    fn player_policy_slot(&self, roster: u8) -> Option<u8> {
        self.state
            .players
            .get(usize::from(roster))?
            .on_court_slot
            .map(|slot| slot % 5)
    }

    /// Whether an accepted `Hold` is still a live commitment for this holder.
    ///
    /// The commitment stores the last accepted action's holder identity and tick
    /// directly in private engine continuation state. It ends when the evaluation
    /// interval elapses or when something the commitment cannot survive happens:
    /// the ball leaves this holder, the dribble is gathered, a real double-team
    /// arrives, or an outlet becomes genuinely open.
    pub(super) fn hold_commitment_status(
        &self,
        off_idx: usize,
        owner_r: u8,
        owner_slot: u8,
        dist_rim: f64,
        shot_clock_ds: u16,
    ) -> HoldCommitmentStatus {
        if !self.persistent_hold_semantics {
            return HoldCommitmentStatus::None;
        }
        let Some(commitment) = self.intent.hold_commitments[off_idx] else {
            return HoldCommitmentStatus::None;
        };
        if commitment.possession_id != self.state.possession_id
            || commitment.owner_slot != owner_slot
            || commitment.holder_roster != owner_r
        {
            // A different committed holder/possession is a new decision episode;
            // do not let the prior owner's cadence suppress its first read.
            return HoldCommitmentStatus::Reevaluate;
        }
        if self.state.sim_tick.saturating_sub(commitment.accepted_tick)
            >= u32::from(self.tunables.decision.hold_reeval_interval_ds)
        {
            return HoldCommitmentStatus::Reevaluate;
        }
        // Objective opportunities and clocks invalidate the commitment immediately.
        if dist_rim <= 2.45
            || shot_clock_ds <= 45
            || self.state.game_clock_ds <= 35
            || self.state.ball.live_ball_03s_restricted
        {
            return HoldCommitmentStatus::Reevaluate;
        }
        if self.state.ball.owner_slot != Some(owner_slot)
            || !matches!(
                self.state.ball.ball_state,
                BallState::Held | BallState::Dribble
            )
        {
            return HoldCommitmentStatus::Reevaluate;
        }
        let holder = &self.state.players[usize::from(owner_r)];
        if !matches!(
            holder.footwork.dribble_status,
            DribbleStatus::LiveTripleThreat | DribbleStatus::Dribbling
        ) || holder.action_state == PlayerActionState::PumpFake
            || holder.paint_timer_ds >= 16
        {
            return HoldCommitmentStatus::Reevaluate;
        }
        // A real double-team ends the hold: the holder must read it again.
        let trapped = self
            .state
            .players
            .iter()
            .enumerate()
            .filter(|(idx, p)| {
                idx / 15 != off_idx
                    && p.on_court_slot.is_some()
                    && libm::hypot(p.x_m - holder.x_m, p.y_m - holder.y_m)
                        <= Self::HOLD_TRAP_RADIUS_M
            })
            .take(2)
            .count()
            >= 2;
        if trapped {
            return HoldCommitmentStatus::Reevaluate;
        }
        // An outlet that is genuinely open is a reason to look again.
        let open_outlet = self
            .state
            .players
            .iter()
            .enumerate()
            .any(|(idx, teammate)| {
                idx / 15 == off_idx
                    && teammate.on_court_slot.is_some()
                    && idx != usize::from(owner_r)
                    && libm::hypot(teammate.x_m - holder.x_m, teammate.y_m - holder.y_m)
                        <= Self::HOLD_OUTLET_RANGE_M
                    && !self
                        .state
                        .players
                        .iter()
                        .enumerate()
                        .any(|(didx, defender)| {
                            didx / 15 != off_idx
                                && defender.on_court_slot.is_some()
                                && libm::hypot(
                                    defender.x_m - teammate.x_m,
                                    defender.y_m - teammate.y_m,
                                ) < Self::HOLD_OUTLET_COVER_M
                        })
            });
        if open_outlet {
            HoldCommitmentStatus::Reevaluate
        } else {
            HoldCommitmentStatus::Active
        }
    }

    pub(super) fn record_hold_commitment(
        &mut self,
        off_idx: usize,
        owner_slot: u8,
        holder_roster: u8,
    ) {
        if !self.persistent_hold_semantics {
            return;
        }
        self.intent.hold_commitments[off_idx] = Some(HoldCommitment {
            possession_id: self.state.possession_id,
            owner_slot,
            holder_roster,
            accepted_tick: self.state.sim_tick,
        });
    }

    pub(super) fn clear_hold_commitment(&mut self, off_idx: usize) {
        self.intent.hold_commitments[off_idx] = None;
    }

    pub(super) fn clear_follow_play_carry(&mut self, off_idx: usize) {
        self.intent.follow_play_carry[off_idx] = None;
    }

    pub(super) fn set_follow_play_carry(&mut self, off_idx: usize, target: FollowPlayTarget) {
        self.intent.follow_play_carry[off_idx] = Some((target, self.state.sim_tick));
    }

    fn follow_play_carry_is_active(&self, side: usize, target: FollowPlayTarget) -> bool {
        let owner_slot = self.state.ball.owner_slot.filter(|slot| {
            usize::from(*slot) / 5 == side
                && usize::from(*slot) % 5 == usize::from(target.handler_role)
        });
        let owner = owner_slot
            .and_then(|slot| {
                self.state.team_states[side]
                    .active_lineup_slots
                    .get(usize::from(slot) % 5)
            })
            .copied()
            .filter(|&roster| roster != ROSTER_IDX_NONE);
        let handler_can_continue = owner.is_some_and(|roster| {
            self.holder_can_choose_follow_play(side, usize::from(target.handler_role), roster)
        });
        let same_task =
            if let Some(graph) = self.active_play_graph(side) {
                graph
                    .nodes
                    .iter()
                    .find(|node| node.node_id == target.phase_idx)
                    .is_some_and(|node| {
                        node.actions
                            .get(usize::from(target.handler_role))
                            .is_some_and(|action| {
                                action.action_kind as u8 == target.handler_action_kind
                            })
                            && node.actions.get(usize::from(target.task_role)).is_some_and(
                                |action| action.action_kind as u8 == target.task_action_kind,
                            )
                    })
            } else {
                self.current_legacy_play(side)
                    .and_then(|play| play.phases.get(usize::from(target.phase_idx)))
                    .is_some_and(|phase| {
                        phase
                            .actions
                            .get(usize::from(target.handler_role))
                            .is_some_and(|action| action.0 == target.handler_action_kind)
                            && phase
                                .actions
                                .get(usize::from(target.task_role))
                                .is_some_and(|action| action.0 == target.task_action_kind)
                    })
            };
        same_task
            && handler_can_continue
            && target.play_id == self.state.active_play_id[side]
            && target.phase_idx == self.state.play_phase_idx[side]
            && self.state.game_phase == GamePhase::LiveBall
            && self.state.ball_in_frontcourt
            && self.state.transition_window_ds[side] == 0
    }

    fn player_policy_observation(&self, team_idx: usize, roster: u8) -> decision::PlayerDecision {
        let player = &self.state.players[usize::from(roster)];
        decision::PlayerDecision {
            side: Self::policy_side(team_idx),
            roster,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            position_m: [player.x_m, player.y_m],
            facing_rad: player.facing_rad,
        }
    }

    /// The on-ball holder's observation. Visible facts only: its own footwork and
    /// control, its teammates' positions and how closely they are guarded, the two
    /// clocks, the score, the rule-authoritative attack direction and the action it
    /// is already executing. No opponent plan, tendency or assignment is copied in.
    fn on_ball_observation(
        &self,
        off_idx: usize,
        owner_r: u8,
        attack_dir: f64,
        def_idx: usize,
    ) -> decision::OnBallObservation {
        let player = &self.state.players[usize::from(owner_r)];
        let fw = &player.footwork;
        let order = self.state.team_states[off_idx].active_lineup_slots;
        let (ox, oy) = (player.x_m, player.y_m);
        let mut outlets = [None; 5];
        for (slot, &roster) in order.iter().enumerate() {
            if roster == ROSTER_IDX_NONE || roster == owner_r {
                continue;
            }
            let teammate = &self.state.players[usize::from(roster)];
            let nearest = self.state.team_states[def_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .filter(|&d| d != ROSTER_IDX_NONE)
                .map(|d| {
                    let defender = &self.state.players[usize::from(d)];
                    libm::hypot(defender.x_m - teammate.x_m, defender.y_m - teammate.y_m)
                })
                .fold(f64::INFINITY, f64::min);
            outlets[slot] = Some(decision::VisibleOutlet {
                slot: slot as u8,
                roster,
                position_m: [teammate.x_m, teammate.y_m],
                distance_m: libm::hypot(teammate.x_m - ox, teammate.y_m - oy),
                nearest_defender_m: nearest.is_finite().then_some(nearest),
            });
        }
        decision::OnBallObservation {
            player: self.player_policy_observation(off_idx, owner_r),
            quarter: self.state.quarter,
            score: [
                self.state.team_states[0].score_on_court,
                self.state.team_states[1].score_on_court,
            ],
            attack_direction: attack_dir,
            holder: decision::HolderState {
                dribble_status: fw.dribble_status,
                steps_since_gather: fw.steps_since_gather,
                pivot_lifted_for_shot_or_pass: fw.pivot_lifted_for_shot_or_pass,
                both_feet_locked: fw.pivot_foot == PivotFoot::LockedBothFeetAfterStep1JumpStop
                    || fw.landed_simultaneously_after_step1,
                feet_set_ticks: player.feet_set_ticks,
                airborne: player.z_m > 0.02,
                paint_timer_ds: player.paint_timer_ds.min(u16::from(u8::MAX)) as u8,
            },
            outlets,
            action_state: player.action_state,
            action_timer_ds: player.action_timer_ds.min(u16::from(u8::MAX)) as u8,
            has_active_play: self
                .playbooks
                .iter()
                .any(|pb| pb.play_id == self.state.active_play_id[off_idx]),
            play_phase_idx: self.state.play_phase_idx[off_idx],
        }
    }

    fn team_policy_observation(&self, team_idx: usize) -> decision::TeamDecision {
        decision::TeamDecision {
            side: Self::policy_side(team_idx),
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            quarter: self.state.quarter,
            score: self
                .state
                .team_states
                .each_ref()
                .map(|team| team.score_on_court),
            lineup: self.state.team_states[team_idx]
                .active_lineup_slots
                .map(|r| (r != ROSTER_IDX_NONE).then_some(r % 15)),
        }
    }

    fn accept_policy<P: decision::DecisionPoint>(
        &mut self,
        team_idx: usize,
        proposed: Result<Option<P::Output>, decision::DecisionError>,
    ) -> Option<P::Output> {
        Self::accept_policy_at::<P>(
            &mut self.first_policy_rejection,
            self.state.sim_tick,
            team_idx,
            proposed,
        )
    }

    fn accept_policy_at<P: decision::DecisionPoint>(
        rejection: &mut Option<PolicyRejection>,
        tick: u32,
        team_idx: usize,
        proposed: Result<Option<P::Output>, decision::DecisionError>,
    ) -> Option<P::Output> {
        match proposed {
            Ok(value) => value,
            Err(error) => {
                rejection.get_or_insert(PolicyRejection {
                    tick,
                    side: Self::policy_side(team_idx),
                    point: P::ID,
                    error,
                });
                None
            }
        }
    }

    /// Whether this live-ball tick counts as a dribble for `dribbles_since_catch`:
    /// only while the ball is actually being dribbled, not while it is held
    /// through the catch settle or the shot windup. Both the assist credit and
    /// the L2M "has the offense advanced the ball" check read that counter.
    pub(super) fn dribble_movement_counts(
        ball_state: BallState,
        speed_m_s: f64,
        action_state: PlayerActionState,
    ) -> bool {
        ball_state == BallState::Dribble
            && (speed_m_s > 0.7
                || matches!(
                    action_state,
                    PlayerActionState::Drive | PlayerActionState::PostBackdown
                ))
    }

    /// Capture the current engine state as a revision 2 checkpoint.
    pub fn capture_checkpoint_snapshot(&self) -> EngineCheckpointSnapshotV2 {
        EngineCheckpointSnapshotV2 {
            state: self.state.clone(),
            prev_rolling_hash: self.prev_rolling_hash,
            current_tick_events: self.current_tick_events.to_vec(),
            intent: Some(self.intent.clone()),
        }
    }

    /// Restore an engine from a checkpoint.
    ///
    /// Accepts a revision 1 (pre-V2) or revision 2 checkpoint. Use
    /// `EngineCheckpointSnapshotV2::decode_compat` to decode bytes of either
    /// revision before calling this.
    pub fn from_checkpoint_snapshot(
        init_spec: &MatchInitSpecV2,
        snapshot: EngineCheckpointSnapshotV2,
        sink: &mut impl SimSink,
    ) -> Result<Self, EngineInitError> {
        let mut null_sink = NullSimSink;
        let mut engine = Self::new(init_spec, &mut null_sink)?;
        engine.state = snapshot.state;
        engine.prev_rolling_hash = snapshot.prev_rolling_hash;
        engine.current_tick_events = BoundedTickEventBuf::from_vec(snapshot.current_tick_events);
        // Historical snapshots carry no `INT1` tail: continue with the same
        // commitments a fresh engine starts from, exactly as before.
        engine.intent = snapshot.intent.unwrap_or_else(EngineIntentState::initial);
        // Zero re-emission of [..emitted_tick_event_cursor]
        let (pub_frame, dbg_frame) = engine.build_frames(engine.state.sim_tick);
        engine.last_public_frame = pub_frame;
        engine.last_debug_frame = dbg_frame;
        let _ = sink;
        Ok(engine)
    }

    pub fn active_challenge_window_snapshot(&self) -> Option<ChallengeWindowSnapshotV1> {
        let r = self.state.active_pending_ruling.as_ref()?;
        Some(ChallengeWindowSnapshotV1 {
            ruling_id: r.ruling_id,
            whistle_tick: r.whistle_tick,
            window_open_tick: r.window_open_tick,
            window_epoch: r.window_epoch,
            request_seq: r.request_seq,
            initial_rule_code: r.perceived_call.rule_code as u16,
            window_state: r.window_state.tag(),
            window_kind_tag: r.window_kind.window_kind_tag(),
            eligible_sides_mask: r.eligible_sides.0,
            grant_requester_side: r.window_state.requester().map_or(0xFF, |s| s as u8),
        })
    }

    /// Read-only inspection of the live offense: the active play graph node and
    /// the publicly observable screens that are currently set.
    ///
    /// This exposes only public court information (positions and the compiled
    /// play graph), never the opponent's private defensive plan.
    pub fn offense_inspection(&self) -> OffenseInspection {
        let off_idx = self
            .state
            .possession_side
            .and_then(|side| side.team_index())
            .unwrap_or(0);
        let graph = self.active_play_graph(off_idx);
        let node_id = self.state.play_phase_idx[off_idx];
        let mut screens = [OffBallScreen {
            screener_pos: 0,
            cutter_pos: 0,
            screener_xy: (0.0, 0.0),
        }; MAX_CONCURRENT_OFFBALL_SCREENS];
        let mut screen_count = 0usize;
        let mut ball_screen = None;
        if let Some(node) =
            graph.and_then(|graph| graph.nodes.iter().find(|node| node.node_id == node_id))
        {
            let handler_role = self.state.slot_bindings[off_idx].role_for_slot(
                self.state
                    .ball
                    .owner_slot
                    .map_or(usize::MAX, |slot| usize::from(slot) % 5),
            );
            for (role, action) in node.actions.iter().enumerate() {
                let is_screen = matches!(
                    action.action_kind,
                    PlayActionKindV2::SetScreen | PlayActionKindV2::GhostScreen
                );
                if !is_screen {
                    continue;
                }
                let Some(screener_pos) = self.state.slot_bindings[off_idx].slot_for_role(role)
                else {
                    continue;
                };
                let target_role = usize::from(action.target_role).min(4);
                let Some(cutter_pos) = self.state.slot_bindings[off_idx].slot_for_role(target_role)
                else {
                    continue;
                };
                if handler_role == Some(target_role) {
                    if ball_screen.is_none() {
                        let roster =
                            self.state.team_states[off_idx].active_lineup_slots[screener_pos];
                        let xy = if roster != ROSTER_IDX_NONE {
                            {
                                let screener = &self.state.players[usize::from(roster)];
                                (screener.x_m, screener.y_m)
                            }
                        } else {
                            (0.0, 0.0)
                        };
                        ball_screen = Some((screener_pos, cutter_pos, xy));
                    }
                } else if screen_count < MAX_CONCURRENT_OFFBALL_SCREENS {
                    let roster = self.state.team_states[off_idx].active_lineup_slots[screener_pos];
                    let xy = if roster != ROSTER_IDX_NONE {
                        {
                            let screener = &self.state.players[usize::from(roster)];
                            (screener.x_m, screener.y_m)
                        }
                    } else {
                        (0.0, 0.0)
                    };
                    screens[screen_count] = OffBallScreen {
                        screener_pos,
                        cutter_pos,
                        screener_xy: xy,
                    };
                    screen_count += 1;
                }
            }
        }
        OffenseInspection {
            has_graph: graph.is_some(),
            node_id,
            ball_screen,
            offball_screens: screens,
            offball_screen_count: screen_count,
            transition_lanes: self.transition_lane_targets(off_idx),
        }
    }

    /// The dynamic fast-break lane target of every lineup position. This is
    /// the public read of the five-lane transition assignment.
    pub fn transition_lane_targets(&self, off_idx: usize) -> [(f64, f64); 5] {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let handler = self.state.ball.owner_slot.or(self
            .state
            .ball
            .pass_ctx
            .map(|pass| pass.passer_slot.raw()));
        let handler_pos_idx = handler
            .filter(|slot| usize::from(*slot) / 5 == off_idx)
            .map_or(0, |slot| usize::from(slot) % 5);
        let handler_y = self
            .state
            .players
            .get(usize::from(
                self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx],
            ))
            .map_or(0.0, |p| p.y_m);
        let mut lanes = [(0.0, 0.0); 5];
        for (pos, lane_target) in lanes.iter_mut().enumerate() {
            *lane_target = self.transition_lane_target(
                off_idx,
                pos,
                handler_pos_idx,
                handler_y,
                attack_dir,
                rim_xy,
            );
        }
        lanes
    }

    /// Pure read-only Phase-1 admission check (§3.3). Never mutates `self.state` or calls `sink`.
    pub fn push_event(&mut self, payload: GameRecordEventPayload) {
        let seq = self.state.next_event_seq;
        self.state.next_event_seq += 1;
        let ev = GameRecordEventV1 {
            event_seq: seq,
            tick: self.state.sim_tick,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: encode_shot_clock_opt(self.state.shot_clock_ds),
            quarter: self.state.quarter,
            payload,
        };
        self.current_tick_events.push(ev);
    }

    fn emit_new_events_to_sink(&mut self, sink: &mut impl SimSink) {
        let cursor = self.state.emitted_tick_event_cursor as usize;
        let slice = self.current_tick_events.as_slice();
        if cursor < slice.len() {
            for ev in &slice[cursor..] {
                sink.on_game_event(ev);
            }
            self.state.emitted_tick_event_cursor = slice.len() as u16;
        }
    }

    fn record_reviewable_event(&mut self, entry: ReviewableEventEntry) {
        let mut pinned = [0u64; 2];
        let mut pn = 0usize;
        for req in self.state.pending_fiba_hcc_requests.iter().flatten() {
            if pn < 2 {
                pinned[pn] = req.target_event_seq;
                pn += 1;
            }
        }
        if let Some(evicted) = self
            .state
            .recent_reviewable_events
            .push_with_eviction(entry, &pinned[..pn])
        {
            if evicted > self.state.reviewable_ring_overflow_watermark_event_seq {
                self.state.reviewable_ring_overflow_watermark_event_seq = evicted;
            }
        }
    }

    /// Unified 4-step Stage 8 finalizer (§2.3 / §3.3).
    fn run_stage8(&mut self, sink: &mut impl SimSink, is_tick0: bool) -> StepStatus {
        let t = self.state.sim_tick;
        if let Some(reason @ (GameEndReason::Normal | GameEndReason::MaxSimTicksExceeded)) =
            self.state.end_reason
        {
            self.record_game_ended(reason);
        }
        self.emit_new_events_to_sink(sink);

        let is_forfeit_fin = matches!(
            self.state.cursor,
            EngineCursor::PendingForfeitFinalize { .. }
        );
        let is_det_abort =
            self.state.end_reason == Some(GameEndReason::DeterminismInvariantViolation);

        if !is_tick0 && !is_forfeit_fin && !is_det_abort {
            // Every active/deadball step advances possession_tick; roll over at 60_000
            self.state.possession_tick =
                self.state.possession_tick.checked_add(1).unwrap_or(60_000);
            if self.state.possession_tick >= 60_000 {
                self.state.possession_id = self.state.possession_id.saturating_add(1);
                self.state.possession_tick = 0;
            }
        }

        // Step (1): write final cursor & reset per-tick fields BEFORE hashing
        if self.state.game_phase == GamePhase::GameOver {
            self.state.cursor = EngineCursor::GameFinished;
        } else {
            self.state.cursor = EngineCursor::ReadyForPreTick;
        }
        self.state.rng_sample_counters = RngSampleCounters::default();
        self.state.emitted_tick_event_cursor = 0;

        // Exit barrier for LiveBall-only extension states (OSH1, SRP1) BEFORE hashing.
        if self.state.game_phase != GamePhase::LiveBall {
            self.state.offball_spacing_hysteresis = None;
            self.state.screen_read_persistence = None;
        } else {
            if let Some(osh) = self.state.offball_spacing_hysteresis.as_deref() {
                if osh.active_mask == 0 || osh.possession_id != self.state.possession_id {
                    self.state.offball_spacing_hysteresis = None;
                }
            }
            match (self.state.possession_side, self.state.screen_read_persistence) {
                (Some(pos_side), Some(srp)) if pos_side == srp.side && srp.hold_ticks > 0 => {}
                _ => {
                    self.state.screen_read_persistence = None;
                }
            }
        }

        // Step (2): compute 4-domain SHA-256 hash chain
        let (state_hash, event_hash, rolling_hash) =
            if self.state_hash_mode == StateHashMode::PerTickRolling {
                let sh = compute_state_hash_with_buf(&self.state, &mut self.state_hash_scratch);
                self.event_wire_scratch.clear();
                for ev in self.current_tick_events.as_slice() {
                    ev.write_le(&mut self.event_wire_scratch);
                }
                let eh = compute_event_hash(
                    self.current_tick_events.len() as u16,
                    &self.event_wire_scratch,
                );
                let td = compute_tick_digest(t, sh, eh);
                let rh = compute_rolling_hash(self.prev_rolling_hash, td);
                self.prev_rolling_hash = rh;
                (sh, eh, rh)
            } else {
                ([0u8; 32], [0u8; 32], [0u8; 32])
            };
        self.last_hashes = (state_hash, event_hash, rolling_hash);

        // The on-ball decision and its immutable target key are prepared before Stage 8.
        // Detach a valid carry only after the current phase/possession has survived the tick;
        // a phase change or interruption cancels it without modifying authoritative state.
        let mut audit = core::mem::take(&mut self.pending_audit);
        audit.tick = t;
        for side in 0..2 {
            if let Some((target, _accepted_tick)) = self.intent.follow_play_carry[side] {
                if self.follow_play_carry_is_active(side, target) {
                    audit.follow_play_target = Some(target);
                } else {
                    audit.follow_play_target = None;
                    self.intent.follow_play_carry[side] = None;
                }
            }
        }

        // Step (3): emit frames, hashes, audit & clear current_tick_events
        let (pub_frame, dbg_frame) = self.build_frames(t);
        self.last_public_frame = pub_frame;
        self.last_debug_frame = dbg_frame;
        sink.on_public_frame(&pub_frame);
        sink.on_debug_frame(&dbg_frame);
        for side in 0usize..2 {
            let own_possession = matches!(
                self.state.possession_side,
                Some(side_team) if usize::from(side_team as u8) == side
            );
            let owner = self.state.ball.owner_slot.filter(|slot| {
                own_possession
                    && self.state.game_phase == GamePhase::LiveBall
                    && matches!(
                        self.state.ball.ball_state,
                        BallState::Held | BallState::Dribble
                    )
                    && usize::from(*slot) / 5 == side
                    && pub_frame.players[usize::from(*slot)].roster_idx != ROSTER_IDX_NONE
            });
            let identity = owner.map(|slot| {
                (
                    self.state.possession_id,
                    slot,
                    pub_frame.players[usize::from(slot)].roster_idx,
                )
            });
            let sc = &mut self.intent.self_coach[side];
            if identity.is_none() || self.intent.decision_owner[side] != identity {
                self.intent.decision_owner[side] = None;
                self.intent.hold_commitments[side] = None;
                self.intent.follow_play_carry[side] = None;
                sc.clear_decision();
            }
            sc.tick = t;
            sc.side = side as u8;
            sc.handler_slot = owner.map_or(-1, |slot| (slot % 5) as i8);
            sc.matchups = self.state.defense_plans[side].matchups();
            sc.screen_ready_ticks = if owner.is_some() {
                self.state.screen_ready_ticks[side]
            } else {
                0
            };
            sc.switch_iso_ticks_left = self.intent.switch_iso[side].ticks_left;
            sc.observed_coverage = if own_possession {
                self.intent.observed_coverage[side]
            } else {
                SELF_COACH_NONE
            };
            sc.play_phase_idx = self.state.play_phase_idx[side];
            sc.possession_id = self.state.possession_id;
        }
        sink.on_self_coach_frame(0, &self.intent.self_coach[0]);
        sink.on_self_coach_frame(1, &self.intent.self_coach[1]);
        sink.on_tick_hashes(t, state_hash, event_hash, rolling_hash);

        audit.tick = t;
        sink.on_audit(&audit);
        // The sink borrow ends here; retain the audit vectors' warmed capacity for the next tick.
        audit.clear_for_next_tick();
        self.pending_audit = audit;

        self.finish_policy_control_boundary(t);
        self.current_tick_events.clear();

        // Step (4): return StepStatus
        if is_det_abort {
            StepStatus::Aborted {
                tick: t,
                reason: DeterminismViolationKind::RngCounterSaturated,
            }
        } else if self.state.game_phase == GamePhase::GameOver {
            StepStatus::Finished { tick: t }
        } else {
            self.state.sim_tick = t + 1;
            StepStatus::TickCompleted { tick: t }
        }
    }

    fn finalize_stage8_tick0(&mut self, sink: &mut impl SimSink) {
        let _ = self.run_stage8(sink, true);
    }

    pub fn abort_match_determinism(
        &mut self,
        err: RngBudgetExceeded,
        sink: &mut impl SimSink,
    ) -> StepStatus {
        self.pending_audit
            .warnings
            .push(AuditWarning::RngCounterSaturated {
                actor_slot: err.actor_slot,
                purpose: err.purpose as u8,
                budget: err.budget,
            });
        self.state.game_phase = GamePhase::GameOver;
        self.state.end_reason = Some(GameEndReason::DeterminismInvariantViolation);
        self.state.command_queue.clear();
        let mut court_times = [0u32; 30];
        for (i, p) in self.state.players.iter().enumerate() {
            court_times[i] = p.court_time_live_ds;
        }
        self.push_event(GameRecordEventPayload::GameEnded {
            score_home_official: self.state.team_states[0].score_on_court,
            score_away_official: self.state.team_states[1].score_on_court,
            on_court_score_home: self.state.team_states[0].score_on_court,
            on_court_score_away: self.state.team_states[1].score_on_court,
            winner_side: 0xFF,
            end_reason: GameEndReason::DeterminismInvariantViolation as u8,
            final_quarter: self.state.quarter,
            final_court_time_ds: FinalCourtTimeDs(court_times),
        });
        self.run_stage8(sink, false)
    }

    /// Deterministically step 1 tick across the 8-stage pipeline (§3.1 / §3.3).
    pub fn step(&mut self, sink: &mut impl SimSink) -> StepStatus {
        match self.state.cursor {
            EngineCursor::GameFinished => {
                if self.state.end_reason == Some(GameEndReason::DeterminismInvariantViolation) {
                    return StepStatus::Aborted {
                        tick: self.state.sim_tick,
                        reason: DeterminismViolationKind::RngCounterSaturated,
                    };
                }
                return StepStatus::Finished {
                    tick: self.state.sim_tick,
                };
            }
            EngineCursor::PendingForfeitFinalize { .. } => {
                return self.run_stage8(sink, false);
            }
            EngineCursor::PausedInPostWhistle {
                window_open_tick,
                ruling_id,
            } => {
                let closed = self.state.active_pending_ruling.as_ref().is_none_or(|r| {
                    matches!(r.window_state, ChallengeWindowState::ClosedCommitted)
                });
                if !closed {
                    let ws = self
                        .state
                        .active_pending_ruling
                        .as_ref()
                        .map_or(ChallengeWindowState::Open, |r| r.window_state);
                    return StepStatus::AwaitingPostWhistle {
                        window_open_tick,
                        ruling_id,
                        window_state: ws,
                    };
                }
                // Stage 6c -> Stage 7 -> Stage 8
                self.execute_commit_point();
                return self.finish_tick_with_dynamics(sink);
            }
            EngineCursor::ReadyForPreTick => {
                self.state.game_clock_ticked_this_step = false;
                self.transient_epv_centi = [0; 10];
                self.transient_debug_flags = [0; 10];
                self.transient_def_rule_idx = 0xFFFF;
                self.screen_observations = [None; 5];
                self.screen_used_this_tick = false;
            }
        }

        // Safety cap max_sim_ticks = 200_000
        if self.state.sim_tick >= MAX_SIM_TICKS {
            self.end_game_normal_or_cap(GameEndReason::MaxSimTicksExceeded);
            return self.run_stage8(sink, false);
        }

        // Decay transient ball FX flags and physical body-contact timers once per discrete step
        if self.state.ball_fx_timer_ds > 0 {
            self.state.ball_fx_timer_ds -= 1;
            if self.state.ball_fx_timer_ds == 0 {
                self.state.ball_fx_flags = 0;
            }
        }
        for c in self.state.slot_contact_timer_ds.iter_mut() {
            if *c > 0 {
                *c -= 1;
            }
        }

        // A committed stoppage ends off-ball routes before any policy is asked.
        self.release_routes_on_committed_stoppage();
        // Stage 1: policy controls run before the original PreTick command queue.
        self.apply_ready_policy_switches();
        let cur_tick = self.state.sim_tick;
        let ready = self
            .state
            .command_queue
            .pop_ready_for_tick_phase(cur_tick, CommandPhase::PreTick);
        for (idx, cmd) in ready.iter().enumerate() {
            if let CommandPayload::Player(PlayerCoachCommand::ForfeitMatch) = cmd.payload {
                // Emit 0x18 (0x0A) for remaining already-dequeued PreTick commands on this tick (<= 7)
                for rem in &ready[idx + 1..] {
                    self.push_event(GameRecordEventPayload::AnchoredCommandAbortedRecord {
                        ingress_seq: rem.ingress_seq,
                        side: rem.side as u8,
                        abort_reason_code: CommandAbortReason::SupercededByLaterForfeit as u8,
                        cmd_tag: rem.payload.cmd_tag(),
                    });
                }
                self.execute_forfeit_match(cmd.side, sink);
                return self.run_stage8(sink, false);
            }
            self.execute_pretick_command(*cmd);
        }

        // Handle 1-Tick DeadTime states (Timeout / PeriodBreak) directly
        if self.state.game_phase == GamePhase::Timeout {
            self.step_deadtime_timeout();
            return self.finish_tick_with_dynamics(sink);
        }
        if self.state.game_phase == GamePhase::PeriodBreak {
            self.step_deadtime_period_break();
            return self.finish_tick_with_dynamics(sink);
        }

        if self.state.game_phase == GamePhase::InboundSetup
            && self
                .state
                .inbound_context
                .as_ref()
                .is_some_and(|inbound| !inbound.inbound_touched_court_player)
        {
            self.consume_fiba_scoring_reviews();
        }

        // Stage 2: Coach & Rotation (AI subs on deadballs)
        self.execute_stage2_coach_and_rotation();
        if matches!(
            self.state.game_phase,
            GamePhase::FreeThrows | GamePhase::InboundSetup | GamePhase::JumpBall
        ) && self.check_fiba_loss_by_default()
        {
            return self.finish_tick_with_dynamics(sink);
        }

        // Stage 3 & 4 & 5 & 6a (with RNG budget protection)
        match self.execute_stages_3_to_6a() {
            Ok(()) => {}
            Err(rng_err) => return self.abort_match_determinism(rng_err, sink),
        }

        // Stage 6a check: if active_pending_ruling was created and system quota allows opening window
        if self.state.active_pending_ruling.is_some() {
            self.consume_fiba_scoring_reviews();
            if self.state.system_commands_accepted_count < MAX_SYSTEM_COMMANDS_PER_GAME {
                let r = self.state.active_pending_ruling.as_ref().unwrap();
                let rid = r.ruling_id;
                let ws = r.window_state;
                self.state.cursor = EngineCursor::PausedInPostWhistle {
                    window_open_tick: cur_tick,
                    ruling_id: rid,
                };
                self.emit_new_events_to_sink(sink);
                return StepStatus::AwaitingPostWhistle {
                    window_open_tick: cur_tick,
                    ruling_id: rid,
                    window_state: ws,
                };
            } else {
                let rid = self
                    .state
                    .active_pending_ruling
                    .as_ref()
                    .map_or(0, |r| r.ruling_id);
                self.pending_audit.warnings.push(
                    AuditWarning::SystemCommandQuotaExhaustedWindowBypassed {
                        tick: cur_tick,
                        ruling_id: rid,
                    },
                );
                if let Some(ref mut r) = self.state.active_pending_ruling {
                    r.window_state = ChallengeWindowState::ClosedCommitted;
                }
            }
        }

        // Stage 6c -> Stage 7 -> Stage 8
        self.execute_commit_point();
        let status = self.finish_tick_with_dynamics(sink);
        if let Some(owner_slot) = self.state.ball.owner_slot {
            let team = usize::from(owner_slot) / 5;
            let pos = usize::from(owner_slot) % 5;
            let roster = self.state.team_states[team].active_lineup_slots[pos];
            if roster != ROSTER_IDX_NONE {
                if let Some(actor) = self
                    .intent
                    .strict_policy
                    .as_mut()
                    .and_then(|state| state.actors[usize::from(roster)].as_mut())
                {
                    actor.movement = crate::intent::MoveCommitment::default();
                }
            }
        }
        status
    }

    pub fn set_decision_router(&mut self, router: crate::unified_decision::DecisionRouter) {
        self.decision_router = router;
    }

    pub fn decision_router(&self) -> &crate::unified_decision::DecisionRouter {
        &self.decision_router
    }

    pub fn decision_tape(&self) -> &[crate::unified_decision::DecisionRecord] {
        &self.decision_tape
    }

    pub(super) fn build_court_observation(
        &self,
        team_idx: usize,
        actor_roster_idx: Option<u8>,
        context: std::collections::BTreeMap<String, String>,
    ) -> crate::unified_decision::CourtObservation {
        let side = Self::policy_side(team_idx);
        let attack_direction = crate::rules::attack_direction(self.state.quarter, team_idx);
        let mut players = Vec::with_capacity(10);
        for t in 0..2 {
            for slot in 0..5 {
                let r = self.state.team_states[t].active_lineup_slots[slot];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let p = &self.state.players[usize::from(r)];
                let global_slot = (t * 5 + slot) as u8;
                players.push(crate::unified_decision::ObservedPlayer {
                    roster_idx: r,
                    slot: slot as u8,
                    is_offense: t == team_idx,
                    has_ball: self.state.ball.owner_slot == Some(global_slot),
                    x_m: (p.x_m * 100.0).round() / 100.0,
                    y_m: (p.y_m * 100.0).round() / 100.0,
                    vx_m_s: (p.vx_m_s * 100.0).round() / 100.0,
                    vy_m_s: (p.vy_m_s * 100.0).round() / 100.0,
                    stamina: ((1.0 - player_fatigue(p, &self.tunables)).clamp(0.0, 1.0) * 1000.0).round() / 1000.0,
                    personal_fouls: p.personal_fouls,
                    action_state: format!("{:?}", p.action_state),
                });
            }
        }
        crate::unified_decision::CourtObservation {
            tick: self.state.sim_tick,
            quarter: self.state.quarter,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            home_score: self.state.team_states[0].score_on_court,
            away_score: self.state.team_states[1].score_on_court,
            side,
            actor_roster_idx,
            attack_direction,
            ball_xyz_m: [
                (self.state.ball.position_m[0] * 100.0).round() / 100.0,
                (self.state.ball.position_m[1] * 100.0).round() / 100.0,
                (self.state.ball.position_m[2] * 100.0).round() / 100.0,
            ],
            active_play_id: Some(self.state.active_play_id[team_idx].as_str().to_string()),
            players,
            context,
        }
    }

    pub(super) fn invoke_unified_decision(
        &mut self,
        team_idx: usize,
        kind: crate::unified_decision::DecisionKind,
        actor_roster_idx: Option<u8>,
        instruction: &str,
        legal_actions: Vec<crate::unified_decision::LegalAction>,
        context: std::collections::BTreeMap<String, String>,
        rng_sample: &mut dyn FnMut() -> f64,
    ) -> Option<String> {
        if legal_actions.is_empty() {
            return None;
        }
        let side = Self::policy_side(team_idx);
        let observation = self.build_court_observation(team_idx, actor_roster_idx, context);
        let input = crate::unified_decision::DecisionInput {
            kind,
            instruction: instruction.to_string(),
            observation,
            legal_actions,
        };
        let provider = self.decision_router.provider_for_actor(side, actor_roster_idx, kind);
        let provider_id = provider.id().to_string();
        match provider.decide(&input, rng_sample) {
            Ok(out) => {
                let matched = input.legal_actions.iter().find(|a| a.id == out.action_id);
                if let Some(action) = matched {
                    if self.decision_router.record_tape()
                        && self.decision_tape.len() < self.decision_router.max_tape_records()
                    {
                        self.decision_tape.push(crate::unified_decision::DecisionRecord {
                            tick: self.state.sim_tick,
                            quarter: self.state.quarter,
                            game_clock_ds: self.state.game_clock_ds,
                            side,
                            kind,
                            actor_roster_idx,
                            action_id: action.id.clone(),
                            action_label: action.label.clone(),
                            confidence: out.confidence,
                            probabilities: out.probabilities,
                            rationale: out.rationale,
                            cadence_ticks: actor_roster_idx.and_then(|r| self.state.players.get(usize::from(r)).map(|p| p.decision_clock.last_cadence_ticks)),
                            source: out.source,
                        });
                    }
                    Some(action.id.clone())
                } else {
                    if self.decision_router.record_tape()
                        && self.decision_tape.len() < self.decision_router.max_tape_records()
                    {
                        self.decision_tape.push(crate::unified_decision::DecisionRecord {
                            tick: self.state.sim_tick,
                            quarter: self.state.quarter,
                            game_clock_ds: self.state.game_clock_ds,
                            side,
                            kind,
                            actor_roster_idx,
                            action_id: input.legal_actions[0].id.clone(),
                            action_label: input.legal_actions[0].label.clone(),
                            confidence: None,
                            probabilities: None,
                            rationale: Some(format!("illegal action '{}' rejected", out.action_id)),
                            cadence_ticks: actor_roster_idx.and_then(|r| self.state.players.get(usize::from(r)).map(|p| p.decision_clock.last_cadence_ticks)),
                        source: crate::unified_decision::DecisionSource::ModelFallback {
                                profile_id: provider_id,
                                reason: format!("illegal action_id '{}'", out.action_id),
                            },
                        });
                    }
                    None
                }
            }
            Err(err) => {
                if self.decision_router.record_tape()
                    && self.decision_tape.len() < self.decision_router.max_tape_records()
                {
                    self.decision_tape.push(crate::unified_decision::DecisionRecord {
                        tick: self.state.sim_tick,
                        quarter: self.state.quarter,
                        game_clock_ds: self.state.game_clock_ds,
                        side,
                        kind,
                        actor_roster_idx,
                        action_id: input.legal_actions[0].id.clone(),
                        action_label: input.legal_actions[0].label.clone(),
                        confidence: None,
                        probabilities: None,
                        rationale: Some(format!("provider error: {err}")),
                        cadence_ticks: actor_roster_idx.and_then(|r| self.state.players.get(usize::from(r)).map(|p| p.decision_clock.last_cadence_ticks)),
                        source: crate::unified_decision::DecisionSource::ModelFallback {
                            profile_id: provider_id,
                            reason: err.to_string(),
                        },
                    });
                }
                None
            }
        }
    }

    fn choose_auto_timeout(&mut self, team_idx: usize, def_idx: usize) -> decision::TimeoutChoice {
        use decision::TimeoutChoice::{Call, Continue};
        let team = self.team_policy_observation(team_idx);
        let observation = decision::TimeoutObservation {
            team,
            remaining_timeouts: self.state.team_states[team_idx].timeouts_remaining,
            opponent_scoring_run: u16::from(self.state.scoring_run_pts[def_idx]),
        };
        let side = Self::policy_side(team_idx);
        if self
            .decision_router
            .has_custom_provider(side, crate::unified_decision::DecisionKind::GameManagement)
        {
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert(
                "remaining_timeouts".to_string(),
                observation.remaining_timeouts.to_string(),
            );
            ctx.insert(
                "opponent_scoring_run".to_string(),
                observation.opponent_scoring_run.to_string(),
            );
            let legal = vec![
                crate::unified_decision::LegalAction {
                    id: "continue".to_string(),
                    label: "Continue Play".to_string(),
                    description: "Keep playing without calling a timeout".to_string(),
                    code_score: Some(0.5),
                },
                crate::unified_decision::LegalAction {
                    id: "call_timeout".to_string(),
                    label: "Call Timeout".to_string(),
                    description: "Stop the opponent run or draw up a play with a timeout".to_string(),
                    code_score: Some(if observation.opponent_scoring_run >= 8 { 1.0 } else { 0.2 }),
                },
            ];
            let mut zero_rng = || 0.5;
            if let Some(chosen_id) = self.invoke_unified_decision(
                team_idx,
                crate::unified_decision::DecisionKind::GameManagement,
                None,
                "Decide whether to call a timeout or continue play.",
                legal,
                ctx,
                &mut zero_rng,
            ) {
                return if chosen_id == "call_timeout" {
                    Call
                } else {
                    Continue
                };
            }
        }
        let candidates = [Continue, Call];
        let proposed = decision::decide_without_rng(
            self.policies.at::<decision::CallTimeout>(team.side),
            &observation,
            &candidates,
            &observation,
            |obs| {
                let deficit =
                    i32::from(obs.team.score[def_idx]) - i32::from(obs.team.score[team_idx]);
                let run = obs.opponent_scoring_run;
                Some(
                    if run >= 8
                        || (obs.team.quarter >= 4
                            && obs.team.game_clock_ds <= 900
                            && (1..=6).contains(&deficit)
                            && run >= 2)
                    {
                        Call
                    } else {
                        Continue
                    },
                )
            },
            |choice| candidates.contains(choice),
        );
        self.accept_policy::<decision::CallTimeout>(team_idx, proposed)
            .unwrap_or(Continue)
    }

    fn finish_tick_with_dynamics(&mut self, sink: &mut impl SimSink) -> StepStatus {
        match self.execute_stage7_dynamics() {
            Ok(()) => self.run_stage8(sink, false),
            Err(err) => self.abort_match_determinism(err, sink),
        }
    }

    fn execute_stages_3_to_6a(&mut self) -> Result<(), RngBudgetExceeded> {
        match self.state.game_phase {
            GamePhase::JumpBall => self.step_jump_ball(),
            GamePhase::InboundSetup => self.step_inbound_setup(),
            GamePhase::FreeThrows => self.step_free_throws(),
            GamePhase::ShotInFlight => self.step_shot_in_flight(),
            GamePhase::ReboundScramble => self.step_rebound_scramble(),
            GamePhase::LiveBall => self.step_live_ball(),
            _ => Ok(()),
        }
    }

    /// Minimum pre-impulse closing speed (m/s) of a defender into the inbound
    /// receiver for the contact to be a foul before the throw-in is released.
    pub const INBOUND_BUMP_MIN_CLOSING_SPEED_M_S: f64 = 2.0;
    /// Probability per qualifying contact tick that a pre-release bump is
    /// whistled. The inbound formation re-creates the same collision when the
    /// throw-in is re-administered, so a deterministic call would loop forever
    /// (measured: seed 520 reached 3 567 fouls per team); the draw makes the
    /// loop a geometric series that ends almost immediately.
    pub const INBOUND_BUMP_PROB_PER_CONTACT_TICK: f64 = 0.01;

    /// Returns the defender who bumped the inbound receiver this tick, if any.
    fn inbound_receiver_bump(
        &self,
        def_idx: usize,
        pg_slot: u8,
        contact_pairs: &[(u8, u8)],
    ) -> Option<u8> {
        let bumped = contact_pairs.iter().any(|&(a, b)| {
            let other = if a == pg_slot {
                b
            } else if b == pg_slot {
                a
            } else {
                return false;
            };
            usize::from(other) / 5 == def_idx
        });
        if !bumped
            || self.transient_contact_closing_m_s[usize::from(pg_slot)]
                < Self::INBOUND_BUMP_MIN_CLOSING_SPEED_M_S
        {
            return None;
        }
        (0..5)
            .map(|p| self.state.team_states[def_idx].active_lineup_slots[p])
            .find(|&r| r != ROSTER_IDX_NONE)
    }

    fn set_piece_alignment(
        &mut self,
        team_idx: usize,
        cue: decision::AlignmentCue,
        fixed_slots: [bool; 5],
    ) -> [u8; 5] {
        const IDENTITY: [u8; 5] = [0, 1, 2, 3, 4];
        let team = self.team_policy_observation(team_idx);
        let policy = self.policies.at::<decision::SetPieceAlignment>(team.side);
        if !policy.is_registered() {
            return IDENTITY;
        }
        let observation = decision::AlignmentObservation {
            team,
            cue,
            fixed_slots,
        };
        let proposal = decision::decide_without_rng(
            policy,
            &observation,
            &[],
            &IDENTITY,
            |p| Some(*p),
            |permutation| {
                let mut used = [false; 5];
                for (slot, &source) in permutation.iter().enumerate() {
                    let source = usize::from(source);
                    if source >= 5 || used[source] || (fixed_slots[slot] && source != slot) {
                        return false;
                    }
                    used[source] = true;
                }
                true
            },
        );
        self.accept_policy::<decision::SetPieceAlignment>(team_idx, proposal)
            .unwrap_or(IDENTITY)
    }

    fn inbound_roles_started(&self, inb: &InboundContext) -> bool {
        self.state.inbound_sub_stage != 0
            || self.state.inbound_stage_ticks != 0
            || inb.inbound_ball_at_disposal
    }

    fn choose_inbound_roles(&mut self, team_idx: usize, inb: &InboundContext) -> (usize, usize) {
        let initiator = if inb.spot == InboundSpot::BackcourtEndline {
            4
        } else {
            3
        };
        let default = decision::SetPieceRoles {
            initiator,
            receiver: self.preferred_handler_pos(team_idx, Some(usize::from(initiator))) as u8,
        };
        let slots = |roles: decision::SetPieceRoles| {
            (usize::from(roles.initiator), usize::from(roles.receiver))
        };
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        if let Some((side, previous_lineup, roles)) = self.intent.inbound_roles {
            if side == inb.side
                && [roles.initiator, roles.receiver].into_iter().all(|slot| {
                    let slot = usize::from(slot);
                    previous_lineup[slot] == lineup[slot]
                })
            {
                return slots(roles);
            }
        } else if self.inbound_roles_started(inb) {
            // Older checkpoints omit the legacy pair. Pick it by the old rule,
            // not by a policy that may have been installed after the walk began.
            self.intent.inbound_roles = Some((inb.side, lineup, default));
            return slots(default);
        }
        let team = self.team_policy_observation(team_idx);
        let policy = self.policies.at::<decision::InboundRoles>(team.side);
        if !policy.is_registered() {
            self.intent.inbound_roles = Some((inb.side, lineup, default));
            return slots(default);
        }
        let observation = decision::InboundRolesObservation {
            team,
            spot: inb.spot,
            suggested: default,
        };
        let mut candidates = [default; 20];
        let mut count = 0;
        for (a, &thrower) in lineup.iter().enumerate() {
            for (b, &receiver) in lineup.iter().enumerate() {
                if a != b && thrower != ROSTER_IDX_NONE && receiver != ROSTER_IDX_NONE {
                    candidates[count] = decision::SetPieceRoles {
                        initiator: a as u8,
                        receiver: b as u8,
                    };
                    count += 1;
                }
            }
        }
        let candidates = &candidates[..count];
        let proposed = decision::decide_without_rng(
            policy,
            &observation,
            candidates,
            &default,
            |value| Some(*value),
            |roles| candidates.contains(roles),
        );
        let roles = self
            .accept_policy::<decision::InboundRoles>(team_idx, proposed)
            .unwrap_or_else(|| {
                if candidates.contains(&default) {
                    default
                } else {
                    candidates.first().copied().unwrap_or(default)
                }
            });
        self.intent.inbound_roles = Some((inb.side, lineup, roles));
        slots(roles)
    }

    fn step_inbound_setup(&mut self) -> Result<(), RngBudgetExceeded> {
        self.step_player_vertical_kinematics();
        let mut inb = match self.state.inbound_context.take() {
            Some(i) => i,
            None => {
                self.state.game_phase = GamePhase::LiveBall;
                return Ok(());
            }
        };
        let team_idx = inb.side.team_index().unwrap_or(0);
        let def_idx = 1 - team_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, team_idx);
        let (inb_xy, mut recv_xy) = self.inbound_spot_targets(&inb, attack_dir);
        let frontcourt_or_midcourt_inbound = match inb.spot {
            InboundSpot::BackcourtEndline => false,
            InboundSpot::NearestToInterruption | InboundSpot::OriginalInboundSpot => {
                inb_xy.0 * attack_dir >= 0.0
            }
            InboundSpot::CenterLineExtendedOppositeTable
            | InboundSpot::FrontcourtSideline28ft
            | InboundSpot::FreeThrowLineExtended
            | InboundSpot::FibaFrontcourtThrowInLine => true,
        };
        let nba_l2m_frontcourt_inbound =
            crate::rules::nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(
                &self.ruleset,
                self.state.quarter,
                self.state.game_clock_ds,
                frontcourt_or_midcourt_inbound,
            );
        if nba_l2m_frontcourt_inbound {
            // NBA 第四节或加时最后两分钟，前场或中线发球允许直接传入后场。
            recv_xy.0 = -attack_dir * 1.4;
        }
        let rim_xy = self.geom.rim_xy(-attack_dir);

        if !inb.inbound_ball_at_disposal {
            self.state.inbound_context = Some(inb);
            if self.consume_queued_timeout() {
                return Ok(());
            }
            inb = self.state.inbound_context.take().unwrap();
        }

        // AI coach timeout on opponent scoring run or clutch Q4/OT run (strictly respecting inbound_window_permissions)
        if (self.state.quarter > 1 || self.state.q1_game_clock_ever_started)
            && !inb.inbound_ball_at_disposal
            && (inb.post_made_fg || inb.post_made_last_ft)
            && self.state.inbound_stage_ticks == 0
        {
            let perms = inbound_window_permissions(&self.state, &inb, &self.ruleset);
            let can_to = if team_idx == 0 {
                perms.home_can_timeout
            } else {
                perms.away_can_timeout
            };
            if can_to
                && self.state.team_states[team_idx].timeouts_remaining > 0
                && self
                    .state
                    .sim_tick
                    .saturating_sub(self.state.last_timeout_tick[team_idx])
                    >= 1200
                && self.choose_auto_timeout(team_idx, def_idx) == decision::TimeoutChoice::Call
            {
                if let Some((rtag, dur, ch)) = charge_team_timeout_with_mandatory_slots(
                    &mut self.state,
                    inb.side,
                    &self.ruleset,
                ) {
                    self.state.last_timeout_tick[team_idx] = self.state.sim_tick;
                    self.state.scoring_run_pts = [0, 0];
                    if self.ruleset.challenges.mode == 2 {
                        inb.allow_both_sides_advance = true;
                    }
                    self.state.inbound_context = Some(inb);
                    self.enter_timeout_state(rtag, dur, ch);
                    return Ok(());
                }
            }
        }

        // Helper closure to advance live clock cleanly during running-clock post-make inbounds
        let adv_live_inbound_clock = |engine: &mut Self, inb_ctx: &InboundContext| -> bool {
            if !inb_ctx.stop_clock_until_touch && engine.state.game_clock_running {
                let (_, gc_exp, _) = advance_clocks_sub_ds(&mut engine.state, 1.0);
                if gc_exp {
                    engine.handle_period_expiration();
                    return true;
                }
            }
            false
        };

        // No role has been used if a timeout took this tick. Lock the pair only
        // now, just before the first formation or approach consumes it.
        let (inbounder_pos, receiver_pos) = self.choose_inbound_roles(team_idx, &inb);
        let inbounder_slot = (team_idx * 5 + inbounder_pos) as u8;
        let pg_slot = (team_idx * 5 + receiver_pos) as u8;

        // For deadball inbounds (fouls, OOB, start of period), align cleanly in Stage 1 immediately
        if !inb.post_made_fg && !inb.post_made_last_ft && self.state.inbound_sub_stage == 0 {
            self.state.inbound_sub_stage = 1;
            self.state.inbound_stage_ticks = 0;
            self.setup_deadball_inbound_formation(
                team_idx,
                def_idx,
                inb_xy,
                recv_xy,
                inbounder_pos,
                receiver_pos,
            );
            self.state.ball.ball_state = BallState::Held;
            self.state.ball.owner_slot = Some(inbounder_slot);
            self.state.ball.last_touched_by_slot = Some(inbounder_slot);
            self.state.ball.last_passer_roster_idx = None;
            self.state.ball.position_m = [inb_xy.0, inb_xy.1, 1.45];
            self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
            inb.inbound_ball_at_disposal = true;
        }

        // Stage 0 (NetDrop): Ball falls visibly through the net & bounces softly under basket after a make
        if self.state.inbound_sub_stage == 0 {
            self.state.inbound_stage_ticks = self.state.inbound_stage_ticks.saturating_add(1);
            self.state.ball.ball_state = BallState::Loose;
            self.state.ball.owner_slot = None;
            self.state.ball.last_passer_roster_idx = None;
            self.advance_ball_with_floor();
            let _ = self.step_inbound_approach_kinematics(
                team_idx,
                def_idx,
                inb_xy,
                recv_xy,
                inbounder_pos,
                receiver_pos,
            )?;
            if adv_live_inbound_clock(self, &inb) {
                return Ok(());
            }
            if self.state.inbound_stage_ticks >= 5 {
                self.state.inbound_sub_stage = 1;
                self.state.inbound_stage_ticks = 0;
            }
            self.state.inbound_context = Some(inb);
            return Ok(());
        }

        // Stage 1 (RetrieveAndSet): Inbounder steps behind line with ball & scans while teammates break upcourt
        if self.state.inbound_sub_stage == 1 {
            self.state.inbound_stage_ticks = self.state.inbound_stage_ticks.saturating_add(1);
            let contact_pairs = self.step_inbound_approach_kinematics(
                team_idx,
                def_idx,
                inb_xy,
                recv_xy,
                inbounder_pos,
                receiver_pos,
            )?;
            // Contact on the receiver before the throw-in is released (Rule 12B §I-4):
            // a defensive bump re-administers the throw-in from the original spot
            // with a fresh five-second count and the pending shot clock.
            if let Some(bump) =
                self.inbound_receiver_bump(def_idx, pg_slot, contact_pairs.as_slice())
            {
                let forced = self.debug_referee_override == Some(RefereeOverride::InboundBump);
                let u = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    0x1F,
                    RngPurpose::RefereeNoise,
                )?;
                if !forced && u >= Self::INBOUND_BUMP_PROB_PER_CONTACT_TICK {
                    self.state.inbound_context = Some(inb);
                    return Ok(());
                }
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                let call = RuleCallSnapshot {
                    rule_code: RuleCode::FOUL_INBOUND_BEFORE_RELEASE,
                    offending_side: if def_idx == 0 {
                        CommandSide::Home
                    } else {
                        CommandSide::Away
                    },
                    offender_roster_idx: bump,
                    victim_roster_idx: Some(
                        self.state.team_states[team_idx].active_lineup_slots
                            [usize::from(pg_slot) % 5],
                    ),
                    ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                    interruption_spot: inb.spot,
                    stoppage_sideline_side: inb.sideline_side,
                    ..RuleCallSnapshot::default()
                };
                self.state.inbound_context = Some(inb);
                self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                return Ok(());
            }

            let inb_r = self.state.team_states[team_idx].active_lineup_slots[inbounder_pos];
            let (mut inb_x, mut inb_y) = if inb_r != ROSTER_IDX_NONE {
                let p = &self.state.players[inb_r as usize];
                (p.x_m, p.y_m)
            } else {
                inb_xy
            };
            let is_endline_spot = inb.spot == InboundSpot::BackcourtEndline
                || (self.state.oob_is_endline
                    && matches!(
                        inb.spot,
                        InboundSpot::NearestToInterruption | InboundSpot::OriginalInboundSpot
                    ));
            let mut inbounder_behind_line = if is_endline_spot {
                libm::fabs(inb_x) >= self.geom.half_length_m + 0.10
            } else {
                libm::fabs(inb_x) >= self.geom.half_length_m + 0.10
                    || libm::fabs(inb_y) >= self.geom.half_width_m + 0.10
            };
            if !inbounder_behind_line
                && self.state.inbound_stage_ticks >= 16
                && inb_r != ROSTER_IDX_NONE
            {
                let ip = &mut self.state.players[inb_r as usize];
                ip.x_m = inb_xy.0;
                ip.y_m = inb_xy.1;
                ip.vx_m_s = 0.0;
                ip.vy_m_s = 0.0;
                inb_x = inb_xy.0;
                inb_y = inb_xy.1;
                inbounder_behind_line = true;
            }

            let d_to_spot = libm::hypot(inb_x - inb_xy.0, inb_y - inb_xy.1);
            let d_to_rim = libm::hypot(inb_x - rim_xy.0, inb_y - rim_xy.1);

            if inbounder_behind_line
                && (d_to_spot <= 0.95
                    || self.state.inbound_stage_ticks >= 8
                    || (!inb.post_made_fg && !inb.post_made_last_ft))
            {
                inb.inbound_ball_at_disposal = true;
                self.state.ball.ball_state = BallState::Held;
                self.state.ball.owner_slot = Some(inbounder_slot);
                self.state.ball.last_touched_by_slot = Some(inbounder_slot);
                self.state.ball.position_m = [inb_x, inb_y, 1.45];
                self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
            } else if d_to_rim <= 1.35 || self.state.inbound_stage_ticks >= 3 {
                self.state.ball.ball_state = BallState::Held;
                self.state.ball.owner_slot = Some(inbounder_slot);
                self.state.ball.position_m = [inb_x, inb_y, 1.25];
            } else {
                // Ball waits gently under rim until inbounder reaches it
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                self.advance_ball_with_floor();
            }

            if adv_live_inbound_clock(self, &inb) {
                return Ok(());
            }

            if inb.inbound_ball_at_disposal {
                inb.inbound_5s_timer_ds = inb.inbound_5s_timer_ds.saturating_add(1);
                if inb.inbound_5s_timer_ds >= 50 {
                    if inb.is_period_start_arrow_inbound
                        && self.ruleset.fouls.possession_start_mode == 1
                    {
                        self.state.possession_arrow = inb.side.opponent();
                    }
                    self.trigger_turnover_stoppage(RuleCode::VIO_5S_INBOUND, inb.side, inb_r);
                    return Ok(());
                }
            }

            let pg_r = self.state.team_states[team_idx].active_lineup_slots[receiver_pos];
            let (pg_x, pg_y) = if pg_r != ROSTER_IDX_NONE {
                let p = &self.state.players[pg_r as usize];
                (p.x_m, p.y_m)
            } else {
                recv_xy
            };
            let pg_dist = libm::hypot(pg_x - recv_xy.0, pg_y - recv_xy.1);
            let ready_to_pass = if !inb.post_made_fg && !inb.post_made_last_ft {
                inbounder_behind_line
                    && inb.inbound_ball_at_disposal
                    && inb.inbound_5s_timer_ds >= 2
                    && self.state.inbound_stage_ticks >= 3
            } else {
                inbounder_behind_line
                    && inb.inbound_ball_at_disposal
                    && inb.inbound_5s_timer_ds >= 2
                    && ((self.state.inbound_stage_ticks >= 4 && pg_dist <= 2.4)
                        || self.state.inbound_stage_ticks >= 10)
            };

            let release = ready_to_pass
                && (inb_r == ROSTER_IDX_NONE || {
                    let player = self.player_policy_observation(team_idx, inb_r);
                    let proposed = decision::decide_without_rng(
                        self.policies.at_player::<decision::InboundRelease>(
                            player,
                            self.player_policy_slot(player.roster),
                        ),
                        &player,
                        &[false, true],
                        &(),
                        |_| Some(true),
                        |_| true,
                    );
                    self.accept_policy::<decision::InboundRelease>(team_idx, proposed) == Some(true)
                });
            if release {
                if inb_r != ROSTER_IDX_NONE {
                    let ip = &mut self.state.players[inb_r as usize];
                    ip.action_state = PlayerActionState::Pass;
                    ip.action_timer_ds = 4;
                    ip.facing_rad = libm::atan2(pg_y - inb_y, pg_x - inb_x);
                }
                self.state.inbound_pass_start_m = [inb_x, inb_y, 1.45];
                self.state.inbound_pass_target_m = [pg_x, pg_y, 1.25];
                self.state.ball.ball_state = BallState::PassFlight;
                self.state.ball.owner_slot = None;
                self.state.ball.last_touched_by_slot = Some(inbounder_slot);
                self.state.inbound_sub_stage = 2;
                self.state.inbound_stage_ticks = 0;
            }
            self.state.inbound_context = Some(inb);
            return Ok(());
        }

        // Stage 2 (InboundPassFlight): Real inbound pass flight arc from inbounder to PG
        self.state.inbound_stage_ticks = self.state.inbound_stage_ticks.saturating_add(1);
        let _ = self.step_inbound_approach_kinematics(
            team_idx,
            def_idx,
            inb_xy,
            recv_xy,
            inbounder_pos,
            receiver_pos,
        )?;

        let pg_roster = self.state.team_states[team_idx].active_lineup_slots[receiver_pos];
        let (pg_cur_x, pg_cur_y) = if pg_roster != ROSTER_IDX_NONE {
            let p = &self.state.players[pg_roster as usize];
            self.geom.inbounds_nav_bounds(0.60).clamp(p.x_m, p.y_m)
        } else {
            recv_xy
        };
        self.state.inbound_pass_target_m = [pg_cur_x, pg_cur_y, 1.25];
        let pass_dist = libm::hypot(
            self.state.inbound_pass_target_m[0] - self.state.inbound_pass_start_m[0],
            self.state.inbound_pass_target_m[1] - self.state.inbound_pass_start_m[1],
        );
        let total_flight = ((pass_dist / 1.35).round().clamp(3.0, 5.0)) as u8;
        let frac = (self.state.inbound_stage_ticks as f64 / total_flight.max(1) as f64).min(1.0);
        for k in 0..2 {
            self.state.ball.position_m[k] = self.state.inbound_pass_start_m[k]
                + (self.state.inbound_pass_target_m[k] - self.state.inbound_pass_start_m[k]) * frac;
        }
        self.state.ball.position_m[2] = self.state.inbound_pass_start_m[2]
            + (self.state.inbound_pass_target_m[2] - self.state.inbound_pass_start_m[2]) * frac
            + 0.28 * 4.0 * frac * (1.0 - frac);
        self.state.ball.ball_state = BallState::PassFlight;
        self.state.ball.owner_slot = None;

        if self.state.inbound_stage_ticks < total_flight {
            if adv_live_inbound_clock(self, &inb) {
                return Ok(());
            }
            self.state.inbound_context = Some(inb);
            return Ok(());
        }

        // Complete inbound catch by PG cleanly inside court lines
        self.intent.inbound_roles = None;
        inb.inbound_touched_court_player = true;
        let nav_in = self.geom.inbounds_nav_bounds(0.60);
        let (pg_x, pg_y) = if pg_roster != ROSTER_IDX_NONE {
            let p = &mut self.state.players[pg_roster as usize];
            if !inb.post_made_fg && !inb.post_made_last_ft {
                let d_recv = libm::hypot(p.x_m - recv_xy.0, p.y_m - recv_xy.1);
                if d_recv > 3.5 {
                    p.x_m = recv_xy.0;
                    p.y_m = recv_xy.1;
                }
            }
            let (cl_x, cl_y) = nav_in.clamp(p.x_m, p.y_m);
            p.x_m = cl_x;
            p.y_m = cl_y;
            p.oob_reentry_pending = false;
            p.dribbles_since_catch = 0;
            p.caught_ball_inside_ldb = self.geom.is_in_ldb(cl_x, cl_y, attack_dir);
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Catch;
            p.action_timer_ds = 4;
            p.feet_set_ticks = 0;
            p.footwork = footwork_for_catch(
                p.z_m > 0.02 || p.vz_m_s > 0.0,
                self.state.sim_tick,
                self.state.game_clock_ds,
            );
            (p.x_m, p.y_m)
        } else {
            (pg_cur_x, pg_cur_y)
        };
        // Inbounder steps smoothly just inside court after releasing pass
        let inb_r = self.state.team_states[team_idx].active_lineup_slots[inbounder_pos];
        if inb_r != ROSTER_IDX_NONE {
            let ip = &mut self.state.players[inb_r as usize];
            let (ix, iy) = self.geom.inbounds_nav_bounds(0.55).clamp(ip.x_m, ip.y_m);
            ip.x_m = ix;
            ip.y_m = iy;
            ip.oob_reentry_pending = false;
            ip.action_state = PlayerActionState::Jog;
        }
        self.state.oob_is_endline = false;

        self.state.ball.position_m = [pg_x, pg_y, 1.25];
        self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(pg_slot);
        self.state.ball.last_touched_by_slot = Some(pg_slot);
        let retained_control = self.state.ball.last_team_control_side == Some(inb.side);
        self.state.ball.last_team_control_side = Some(inb.side);
        self.state.ball.rim_touched_this_shot = false;
        self.state.ball.backboard_contact_this_shot = BackboardContact::None;
        self.state.possession_side = Some(inb.side);
        let inbound_catch_ball_x =
            pg_x + libm::cos(self.state.players[usize::from(pg_roster)].facing_rad) * 0.28;
        self.state.ball_in_frontcourt =
            self.player_control_is_in_frontcourt(team_idx, pg_roster, inbound_catch_ball_x);
        let l2m_frontcourt_inbound_to_backcourt =
            nba_l2m_frontcourt_inbound && !self.state.ball_in_frontcourt;
        if frontcourt_or_midcourt_inbound
            && !self.state.ball_in_frontcourt
            && !l2m_frontcourt_inbound_to_backcourt
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, inb.side, pg_roster);
            return Ok(());
        }
        if !retained_control
            || self.state.ball_in_frontcourt
            || inb.post_made_fg
            || inb.post_made_last_ft
            || l2m_frontcourt_inbound_to_backcourt
        {
            self.state.backcourt_8s_timer_ds = 0;
        }

        if inb.is_period_start_arrow_inbound {
            // Flip alternating arrow upon inbound completion
            self.state.possession_arrow = inb.side.opponent();
        }

        // Clocks start upon legal touch on court
        self.state.game_clock_running = true;
        if !inb.is_period_start_arrow_inbound
            || matches!(
                self.ruleset.clocks.shot_clock_policy,
                ShotClockResetPolicy::NbaRule7
            )
        {
            let target_sc = inb.pending_shot_clock_ds;
            let new_sc = target_sc.filter(|&s| self.state.game_clock_ds > s);
            self.state.shot_clock_ds = new_sc;
            self.state.shot_clock_rem_10us = new_sc.map(|s| (s as u32) * SUB_DS_UNITS);
            self.state.shot_clock_running = new_sc.is_some();
        } else {
            // FIBA Art. 29.2.1 period-start inbound: game_clock runs on first touch, shot_clock starts on control
            let new_sc = inb
                .pending_shot_clock_ds
                .filter(|&s| self.state.game_clock_ds > s);
            self.state.shot_clock_ds = new_sc;
            self.state.shot_clock_rem_10us = new_sc.map(|s| (s as u32) * SUB_DS_UNITS);
            self.state.shot_clock_running = true;
        }

        self.refresh_live_ball_03s_restriction(true);

        // Record Comments II-L baseline on NBA stopped-clock inbound
        if inb.stop_clock_until_touch
            && matches!(
                self.ruleset.clocks.shot_clock_policy,
                ShotClockResetPolicy::NbaRule7
            )
        {
            self.state.comments_iil_origin_clocks = Some(CommentsIILOrigin {
                kind: 0,
                start_gc_rem_10us: self.state.game_clock_rem_10us,
                start_sc_rem_10us: self.state.shot_clock_rem_10us,
            });
        }

        self.reset_possession_epoch();
        self.reset_substage_counters();
        let inb_team_idx = inb.side.team_index().unwrap_or(0);
        let is_ato_inb = inb.allow_both_sides_advance
            || (!inb.post_made_fg && !inb.post_made_last_ft && self.state.ball_in_frontcourt);
        self.start_offensive_possession(inb_team_idx, is_ato_inb, false);
        self.state.last_stoppage_resume_event_seq = self.state.next_event_seq.saturating_sub(1);
        self.state
            .recent_reviewable_events
            .mark_stoppage_occurred(self.state.last_stoppage_resume_event_seq);
        self.state.team_states[0].consecutive_timeouts_used_in_deadball = 0;
        self.state.team_states[1].consecutive_timeouts_used_in_deadball = 0;

        let (_, gc_exp, sc_exp) = advance_clocks_sub_ds(&mut self.state, 0.5);
        self.state.game_phase = GamePhase::LiveBall;
        self.push_event(GameRecordEventPayload::PossessionEstablished {
            possession_id: self.state.possession_id,
            side: inb.side as u8,
            handler_roster_idx: pg_roster,
            trigger_kind: 1,
            new_shot_clock_ds: self.state.shot_clock_ds.unwrap_or(0xFFFF),
        });
        if gc_exp {
            self.handle_period_expiration();
        } else if sc_exp {
            self.trigger_shot_clock_violation();
        }
        Ok(())
    }

    /// 罚球站位与进线违例检测：返回 `[进攻方, 防守方]` 首个违例球员。
    /// 规则依据：NBA Rule 9 §I-b/§I-d（罚球人越线、非占位者提前进线、占位过多、双违跳球）与
    /// FIBA Art 43.2.3–43.2.6（罚球人越线、抢板位球员提前进入限制区、非抢板位球员须留在罚球线延长线与三分线之后）。
    /// `lane_spaces_in_use` 为真时占位抢板槽位生效；否则所有非罚球人必须退到罚球线延长线与三分线之后。
    fn fiba_free_throw_non_lane_flight_violations(
        &self,
        shooter_team_idx: usize,
        shooter_roster_idx: u8,
        attack_dir: f64,
        lane_spaces_in_use: bool,
    ) -> u8 {
        let ft_line_x = self.geom.half_length_m - self.geom.paint_length_m;
        let mut mask = 0u8;
        for team_idx in [shooter_team_idx, 1 - shooter_team_idx] {
            let team_role = usize::from(team_idx != shooter_team_idx);
            for &roster in &self.state.team_states[team_idx].active_lineup_slots {
                if roster == ROSTER_IDX_NONE || roster == shooter_roster_idx {
                    continue;
                }
                let player = &self.state.players[usize::from(roster)];
                // Occupants of rebound spaces may leave them at release; FIBA 43.2.5
                // still keeps all other players behind both reference lines until the FT ends.
                if lane_spaces_in_use && player.action_state == PlayerActionState::BoxOut {
                    continue;
                }
                let behind_ft_line = player.x_m * attack_dir < ft_line_x;
                let behind_three_point = self
                    .geom
                    .is_three_pointer(player.x_m, player.y_m, attack_dir);
                if !(behind_ft_line && behind_three_point) {
                    mask |= if team_role == 0 { 2 } else { 4 };
                }
            }
        }
        mask
    }

    fn free_throw_lane_offenders(
        &self,
        shooter_team_idx: usize,
        shooter_roster_idx: u8,
        attack_dir: f64,
        lane_spaces_in_use: bool,
    ) -> [Option<u8>; 2] {
        let def_team_idx = 1 - shooter_team_idx;
        let ft_line_x = self.geom.half_length_m - self.geom.paint_length_m;
        let lane_side_limit = self.geom.paint_width_m * 0.5 + 0.95;
        let mut offenders = [None, None];
        let mut lane_counts = [0u8; 2];
        for team_idx in [shooter_team_idx, def_team_idx] {
            let team_role = usize::from(team_idx != shooter_team_idx);
            let allowed_lane_players = if team_role == 0 { 2 } else { 3 };
            for &roster in &self.state.team_states[team_idx].active_lineup_slots {
                if roster == ROSTER_IDX_NONE || roster == shooter_roster_idx {
                    continue;
                }
                let player = &self.state.players[usize::from(roster)];
                let occupies_lane_space =
                    lane_spaces_in_use && player.action_state == PlayerActionState::BoxOut;
                // 占位合法性只看站位是否在槽位带内，不用身体半径（ISS-011）。
                let valid_lane_space = occupies_lane_space
                    && self
                        .geom
                        .lane_space_contains(player.x_m, player.y_m, attack_dir)
                    && libm::fabs(player.y_m) <= lane_side_limit;
                if occupies_lane_space && !valid_lane_space {
                    // 占位球员提前离开槽位或站位越出限制区。
                    if offenders[team_role].is_none() {
                        offenders[team_role] = Some(roster);
                    }
                    continue;
                }
                if occupies_lane_space {
                    lane_counts[team_role] = lane_counts[team_role].saturating_add(1);
                    if lane_counts[team_role] > allowed_lane_players
                        && offenders[team_role].is_none()
                    {
                        // 占位人数超出该队可占槽位数。
                        offenders[team_role] = Some(roster);
                    }
                    continue;
                }
                // 非占位球员必须留在罚球线延长线之后且三分线之外，否则为提前进线违例。
                let behind_ft_line = player.x_m * attack_dir < ft_line_x;
                let behind_three_point = self
                    .geom
                    .is_three_pointer(player.x_m, player.y_m, attack_dir);
                if !(behind_ft_line && behind_three_point) && offenders[team_role].is_none() {
                    offenders[team_role] = Some(roster);
                }
            }
        }
        offenders
    }

    fn step_free_throws(&mut self) -> Result<(), RngBudgetExceeded> {
        self.step_player_vertical_kinematics();
        let top = match self.state.ft_series_queue.top_mut() {
            Some(t) => *t,
            None => {
                self.state.game_phase = GamePhase::LiveBall;
                return Ok(());
            }
        };
        let shooter_idx = top.shooter_roster_idx;
        let team_idx = if (shooter_idx as usize) < 15 { 0 } else { 1 };
        let def_idx = 1 - team_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, team_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let ft_x = attack_dir * (self.geom.half_length_m - self.geom.paint_length_m - 0.15);
        let fiba_rules = self.ruleset.fouls.goaltend_mode == 1;
        let another_ft_set_follows = usize::from(self.state.ft_series_queue.len) > 1;
        let series_has_live_rebound_outcome =
            matches!(top.on_complete, PostFtOutcome::LiveReboundOnLastMiss);
        let live_lane = top.shots_remaining == 1
            && series_has_live_rebound_outcome
            && !top.is_technical_or_flagrant
            && !another_ft_set_follows;
        let lane_positions_active = free_throw_lane_positions_active(
            top.is_technical_or_flagrant,
            series_has_live_rebound_outcome,
            another_ft_set_follows,
        );
        let shooter_side = if team_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let shooter_slot = self.state.team_states[team_idx]
            .active_lineup_slots
            .iter()
            .position(|&r| r == shooter_idx)
            .map(|p| (team_idx * 5 + p) as u8);

        // Stage 0 (Prep, 5 ticks = 0.5s): Line up (live rebound lane vs cleared tech/non-last FT), bounce routine, release
        if self.state.ft_sub_stage == 0 || self.state.ft_sub_stage == 3 {
            let retrying_free_throw = self.state.ft_sub_stage == 3;
            if self.state.ft_stage_ticks == 0 {
                self.reset_active_player_transient_states();
                self.state.ball.rim_touched_this_shot = false;
                self.state.ball.backboard_contact_this_shot = BackboardContact::None;
                let nav_b = self.geom.inbounds_nav_bounds(0.75);
                let lane_slot_y = self.geom.free_throw_lane_slot_y();
                let lineup = self.state.team_states[team_idx].active_lineup_slots;
                let alignment = self.set_piece_alignment(
                    team_idx,
                    decision::AlignmentCue::FreeThrow,
                    lineup.map(|r| r == ROSTER_IDX_NONE || r == shooter_idx),
                );
                let mut off_lane_slot = 0usize;
                let off_lane_for_slot: [usize; 5] = core::array::from_fn(|slot| {
                    if lineup[slot] != ROSTER_IDX_NONE && lineup[slot] != shooter_idx {
                        off_lane_slot += 1;
                    }
                    off_lane_slot
                });
                for (p_pos, formation_slot) in alignment.into_iter().enumerate() {
                    let off_lane_slot = off_lane_for_slot[usize::from(formation_slot)];
                    let r = lineup[p_pos];
                    if r == ROSTER_IDX_NONE {
                        continue;
                    }
                    let (raw_tx, raw_ty) = if r == shooter_idx {
                        (ft_x, 0.0)
                    } else if lane_positions_active {
                        match off_lane_slot {
                            1 => (rim_xy.0 - attack_dir * 2.15, lane_slot_y),
                            2 => (rim_xy.0 - attack_dir * 2.15, -lane_slot_y),
                            3 => (ft_x - attack_dir * 2.6, -3.5),
                            _ => (ft_x - attack_dir * 2.6, 3.5),
                        }
                    } else {
                        match off_lane_slot {
                            1 => (ft_x - attack_dir * 4.5, -5.8),
                            2 => (ft_x - attack_dir * 4.5, 5.8),
                            3 => (ft_x - attack_dir * 4.5, -6.8),
                            _ => (ft_x - attack_dir * 4.5, 6.8),
                        }
                    };
                    let (tx, ty) = nav_b.clamp(raw_tx, raw_ty);
                    self.transient_target_xy[team_idx * 5 + p_pos] = (tx, ty);
                    let p = &mut self.state.players[r as usize];
                    p.x_m = tx;
                    p.y_m = ty;
                    p.vx_m_s = 0.0;
                    p.vy_m_s = 0.0;
                    p.facing_rad = libm::atan2(rim_xy.1 - ty, rim_xy.0 - tx);
                    p.action_state = if r == shooter_idx {
                        PlayerActionState::Dribble
                    } else if lane_positions_active && off_lane_slot <= 2 {
                        PlayerActionState::BoxOut
                    } else {
                        PlayerActionState::Idle
                    };
                    p.action_timer_ds = 0;
                }
                let lineup = self.state.team_states[def_idx].active_lineup_slots;
                let alignment = self.set_piece_alignment(
                    def_idx,
                    decision::AlignmentCue::FreeThrow,
                    lineup.map(|r| r == ROSTER_IDX_NONE),
                );
                for (p_pos, formation_slot) in alignment.into_iter().enumerate() {
                    let dr = lineup[p_pos];
                    if dr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let (raw_tx, raw_ty) = if lane_positions_active {
                        match formation_slot {
                            4 => (rim_xy.0 - attack_dir * 1.15, lane_slot_y),
                            3 => (rim_xy.0 - attack_dir * 1.15, -lane_slot_y),
                            2 => (ft_x + attack_dir * 3.10, lane_slot_y),
                            1 => (ft_x - attack_dir * 3.2, -2.7),
                            _ => (ft_x - attack_dir * 3.2, 0.0),
                        }
                    } else {
                        let clearance_x = ft_x - attack_dir * 7.5;
                        match formation_slot {
                            0 => (clearance_x, -6.8),
                            1 => (clearance_x, -5.3),
                            2 => (clearance_x, -3.8),
                            3 => (clearance_x, 3.8),
                            _ => (clearance_x, 5.3),
                        }
                    };
                    let (tx, ty) = nav_b.clamp(raw_tx, raw_ty);
                    self.transient_target_xy[def_idx * 5 + p_pos] = (tx, ty);
                    let dp = &mut self.state.players[dr as usize];
                    dp.x_m = tx;
                    dp.y_m = ty;
                    dp.vx_m_s = 0.0;
                    dp.vy_m_s = 0.0;
                    dp.facing_rad = libm::atan2(rim_xy.1 - ty, rim_xy.0 - tx);
                    dp.action_state = if lane_positions_active && formation_slot >= 2 {
                        PlayerActionState::BoxOut
                    } else {
                        PlayerActionState::Idle
                    };
                    dp.action_timer_ds = 0;
                }
                self.state.ball.last_passer_roster_idx = None;
            }

            self.state.ft_stage_ticks = self.state.ft_stage_ticks.saturating_add(1);
            let bounce_z =
                1.05 + 0.25 * libm::fabs(libm::sin((self.state.ft_stage_ticks as f64) * 1.55));
            self.state.ball.ball_state = BallState::Held;
            self.state.ball.owner_slot = shooter_slot;
            self.state.ball.position_m = [ft_x + attack_dir * 0.28, 0.0, bounce_z];
            self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];

            if (self.state.ft_stage_ticks as u16) >= self.ruleset.clocks.free_throw_timer_ds {
                self.trigger_turnover_stoppage(
                    RuleCode::VIO_FT_VIOLATION,
                    shooter_side,
                    shooter_idx,
                );
                return Ok(());
            }
            if self.state.ft_stage_ticks < 5 {
                return Ok(());
            }
            let shooter = &self.state.players[usize::from(shooter_idx)];
            let shooter_crossed_free_throw_line =
                shooter.x_m * attack_dir >= self.geom.half_length_m - self.geom.paint_length_m;
            let lane_offenders = self.free_throw_lane_offenders(
                team_idx,
                shooter_idx,
                attack_dir,
                lane_positions_active,
            );

            // Release FT on tick 5: sample outcome & launch 0.7s parabolic arc toward rim
            let rank = (shooter_idx as usize) % 15;
            let ft_attr = self.teams[team_idx]
                .players
                .get(rank)
                .map_or(75, |p| p.attributes[AttrIdx::FreeThrow]);
            let p_make = (0.50 + 0.42 * (ft_attr as f64 / 99.0)).clamp(0.45, 0.96);
            let cid = canonical_actor_id(self.canonical_team_ids[team_idx], rank);
            let u = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                cid,
                RngPurpose::ShotOutcome,
            )?;
            self.state.ft_pending_made = u < p_make;
            let z0 = 2.25;
            let flight_s = 0.7;
            let miss_off = if self.state.ft_pending_made {
                0.0
            } else {
                -0.14
            };
            self.state.ball.position_m = [ft_x + attack_dir * 0.25, 0.0, z0];
            self.state.ball.velocity_m_s = [
                (rim_xy.0 + attack_dir * miss_off - self.state.ball.position_m[0]) / flight_s,
                0.0,
                (self.geom.rim_height_m - z0 + 0.5 * GRAVITY_M_S2 * flight_s * flight_s) / flight_s,
            ];
            self.state.ball.ball_state = BallState::ShotFlight;
            self.state.ball.owner_slot = None;
            if shooter_idx != ROSTER_IDX_NONE {
                let sp = &mut self.state.players[shooter_idx as usize];
                sp.action_state = PlayerActionState::ShootJumper;
                sp.action_timer_ds = 6;
            }
            // 罚球释放瞬间的违例编码：bit0 = 罚球人越线，bit1 = 队友站位违例，
            // bit2 = 防守方站位违例，bit3 = 本次为补罚重投。
            // Flight stages 4..=19 encode this attempt's 4-bit violation mask as `4 + mask`;
            // this preserves release-time evidence in the canonical checkpoint state.
            self.state.ft_sub_stage = 4
                + u8::from(shooter_crossed_free_throw_line)
                + 2 * u8::from(lane_offenders[0].is_some())
                + 4 * u8::from(lane_offenders[1].is_some())
                + 8 * u8::from(retrying_free_throw);
            self.state.ft_stage_ticks = 0;
            return Ok(());
        }

        // Stage 1 (Flight, 7 ticks = 0.7s): Ball travels cleanly along parabola to rim
        if (4..=19).contains(&self.state.ft_sub_stage) {
            let attempt_stage = self.state.ft_sub_stage;
            let mut attempt_mask = attempt_stage - 4;
            self.tick_player_action_timers();
            self.state.ft_stage_ticks = self.state.ft_stage_ticks.saturating_add(1);
            let ball_z_before_flight_tick = self.state.ball.position_m[2];
            self.advance_ball_in_air();
            let ball_z_after_flight_tick = self.state.ball.position_m[2];
            let ball_radial_to_rim = libm::hypot(
                self.state.ball.position_m[0] - rim_xy.0,
                self.state.ball.position_m[1] - rim_xy.1,
            );
            if ball_z_before_flight_tick >= self.geom.rim_height_m
                && ball_z_after_flight_tick <= self.geom.rim_height_m
                && ball_radial_to_rim <= crate::model::RIM_RADIUS_M + crate::model::BALL_RADIUS_M
            {
                self.state.ball.rim_touched_this_shot = true;
            }
            // Latch the shooter's line crossing on the first in-flight tick before the attempt
            // ends; only release-time evidence was sampled previously, which missed late violations.
            if self.state.ft_stage_ticks < 7
                && !self.state.ball.rim_touched_this_shot
                && self.state.ball.backboard_contact_this_shot == BackboardContact::None
            {
                let mut violation_mask = self.state.ft_sub_stage - 4;
                if self.state.players[usize::from(shooter_idx)].x_m * attack_dir
                    >= self.geom.half_length_m - self.geom.paint_length_m
                {
                    violation_mask |= 1;
                }
                // NBA lane-position violations are release-only; the shooter retains the
                // no-line-crossing restriction until the ball touches ring/backboard or ends.
                // FIBA Art. 43.2.5/43.2.6 keeps non-rebound players behind both lines for the
                // entire attempt; rebound-place occupants may move once the ball is released.
                if fiba_rules {
                    violation_mask |= self.fiba_free_throw_non_lane_flight_violations(
                        team_idx,
                        shooter_idx,
                        attack_dir,
                        lane_positions_active,
                    );
                }
                self.state.ft_sub_stage = 4 + violation_mask;
                attempt_mask = violation_mask;
            }
            if self.state.ft_stage_ticks < 7 {
                return Ok(());
            }

            // 罚球释放瞬间的违例位：bit0 = 罚球人越线，bit1 = 进攻方（队友）占位违例，
            // bit2 = 防守方占位违例，bit3 = 本次为补罚重投。
            let shooter_violation = attempt_mask & 1 != 0;
            let offense_violation_bit = attempt_mask & 2 != 0;
            let defense_violation_bit = attempt_mask & 4 != 0;
            let substitute_retry = attempt_mask & 8 != 0;
            // Shooter crossing is latched only while the ball remains live above the line.
            // 占位（抢板槽位 / 提前进线）违例：
            //   NBA Rule 9 §I-4 PENALTY 2 —— 仅当本次罚球仍可能进入活球（活末罚）时才成立；
            //   FIBA Art 43.2.4–43.2.6 / 43.3 —— 每次罚球均适用。
            let lane_rules_apply = fiba_rules || live_lane;
            let offense_violation = lane_rules_apply && offense_violation_bit;
            let defense_violation = lane_rules_apply && defense_violation_bit;
            // 双违（双方各违一次）：NBA §I-2.b / §I-4 PENALTY 1 → 中圈争球；
            // FIBA Art 43.3.3（仅末罚且未中）→ 争球局面（Art 12.4 交替拥有程序）。
            // Simultaneous violations alter possession only when this missed free throw can return
            // directly to live play. On an earlier FIBA attempt, a defensive violation still awards
            // a substitute free throw; lane violations do not create a last-shot jump-ball result.
            let double_violation =
                live_lane && (shooter_violation || offense_violation) && defense_violation;
            let simultaneous_nba_violation = !fiba_rules && double_violation;
            let attempt_successful = self.state.ft_pending_made;
            // 计分判定：
            //   NBA §I-2 罚球人越线不得得分；§I-4 PENALTY 1 队友占位违例（仍进活球时）亦不得得分。
            //   FIBA Art 43.3.1 罚球人违例不得得分；43.3.2 他人违例且命中则照算并忽略违例。
            let made = if fiba_rules {
                attempt_successful && !shooter_violation
            } else {
                attempt_successful && !shooter_violation && !offense_violation
            };
            let simultaneous_fiba_last_miss = fiba_rules && live_lane && double_violation && !made;
            // 正常裁决的罚球（包括罚球人越线、单方占位违例）计入 FTA；双方同时违例使本次罚球作废，
            // FIBA 命中时依据 Art. 43.3.2 忽略他人违例，仍计分并记 FTA。防守方单方未中重罚原罚已在上方以 bit0=0 写出。
            let attempt_counts_as_fta = !double_violation || (fiba_rules && made);
            let attempt_is_substitute_retry = substitute_retry;
            // 防守方违例且本次未中 → 补罚一次（NBA §I-4 PENALTY 1 / FIBA Art 43.3.3）；
            // 双违优先走争球程序，不补罚。
            let defensive_miss_retry =
                defense_violation && !attempt_successful && !double_violation;
            if defensive_miss_retry {
                let shot_number = top.total_shots.saturating_sub(top.shots_remaining) + 1;
                self.push_event(GameRecordEventPayload::FreeThrowResolved {
                    ft_seq_id: self.state.next_event_seq as u32,
                    shooter_roster_idx: shooter_idx,
                    team_side: team_idx as u8,
                    made: 0,
                    shot_number,
                    total_shots: top.total_shots,
                    is_technical_or_flagrant: if top.is_technical_or_flagrant { 1 } else { 0 },
                    post_ft_outcome_tag: 0,
                    ft_flags: 0,
                });
                self.state.ft_sub_stage = 3;
                self.state.ft_stage_ticks = 0;
                return Ok(());
            }
            if made {
                self.state.team_states[team_idx].score_on_court += 1;
                self.state.scoring_run_pts[team_idx] =
                    self.state.scoring_run_pts[team_idx].saturating_add(1);
                self.state.scoring_run_pts[def_idx] = 0;
                self.state.ball_fx_flags = 0x10;
                self.state.ball_fx_timer_ds = 5;
                self.state.ball.rim_touched_this_shot = false;
                self.state.ball.position_m = [rim_xy.0, rim_xy.1, self.geom.rim_height_m - 0.12];
                self.state.ball.velocity_m_s = [0.0, 0.0, -2.35];
                self.state.ball.ball_state = BallState::Loose;
            } else {
                self.state.ball_fx_flags = 0x01;
                self.state.ball_fx_timer_ds = 5;
                self.state.ball.rim_touched_this_shot = true;
                self.state.ball.position_m =
                    [rim_xy.0 - attack_dir * 0.25, 0.0, self.geom.rim_height_m];
                self.state.ball.velocity_m_s = [-attack_dir * 2.1, 0.2, 2.6];
                self.state.ball.ball_state = BallState::Loose;
            }

            let shot_number = top.total_shots.saturating_sub(top.shots_remaining) + 1;
            let mut queue_copy = self.state.ft_series_queue;
            let mut popped_on_complete = top.on_complete;
            let mut remaining_after = top.shots_remaining.saturating_sub(1);
            let mut fiba_arrow_inbound = false;
            if simultaneous_nba_violation {
                popped_on_complete = PostFtOutcome::ResumeJumpBall {
                    spot: JumpBallSpot::CenterCircle,
                };
                remaining_after = 0;
                queue_copy.clear();
            } else if simultaneous_fiba_last_miss {
                // FIBA Art 43.3.3 双队违例且末罚未中：争球局面（Art 12.4）由交替拥有程序处理，
                // 箭头方在罚球线延长线发球（Art 12.6.1 取违例最近处）。
                popped_on_complete = PostFtOutcome::RetainedInbound {
                    side: self.state.possession_arrow,
                    spot: InboundSpot::FreeThrowLineExtended,
                };
                remaining_after = 0;
                queue_copy.clear();
                fiba_arrow_inbound = true;
            } else if remaining_after == 0
                && (shooter_violation
                    || (!fiba_rules && offense_violation)
                    || (fiba_rules && offense_violation && !made))
                && (fiba_rules || live_lane)
            {
                popped_on_complete = PostFtOutcome::RetainedInbound {
                    side: shooter_side.opponent(),
                    spot: InboundSpot::FreeThrowLineExtended,
                };
            }
            if remaining_after == 0 {
                let _ = queue_copy.pop();
            } else if let Some(t) = queue_copy.top_mut() {
                t.shots_remaining = remaining_after;
            }
            self.state.ft_series_queue = queue_copy;

            let post_tag = if remaining_after > 0
                || matches!(popped_on_complete, PostFtOutcome::ResumeInterruptedFtSeries)
                || !self.state.ft_series_queue.is_empty()
            {
                0u8
            } else if self.state.game_clock_ds == 0 {
                4u8
            } else {
                match popped_on_complete {
                    PostFtOutcome::LiveReboundOnLastMiss => {
                        if made {
                            2
                        } else {
                            1
                        }
                    }
                    PostFtOutcome::RetainedInbound { side, .. } => {
                        if side == shooter_side {
                            3
                        } else {
                            2
                        }
                    }
                    PostFtOutcome::ResumeJumpBall { .. } => 5,
                    PostFtOutcome::ResumeInterruptedFtSeries => 0,
                }
            };

            let ft_seq_id = self.state.next_event_seq as u32;
            self.push_event(GameRecordEventPayload::FreeThrowResolved {
                ft_seq_id,
                shooter_roster_idx: shooter_idx,
                team_side: team_idx as u8,
                made: if made { 1 } else { 0 },
                shot_number,
                total_shots: top.total_shots,
                is_technical_or_flagrant: if top.is_technical_or_flagrant { 1 } else { 0 },
                post_ft_outcome_tag: post_tag,
                ft_flags: u8::from(attempt_counts_as_fta)
                    | (u8::from(attempt_is_substitute_retry) << 1),
            });

            // Last live FT miss immediately triggers ReboundScramble while ball bounces off rim!
            if !made
                && remaining_after == 0
                && self.state.ft_series_queue.is_empty()
                && self.state.game_clock_ds > 0
                && matches!(popped_on_complete, PostFtOutcome::LiveReboundOnLastMiss)
            {
                self.reset_possession_epoch();
                self.reset_substage_counters();
                self.state.game_phase = GamePhase::ReboundScramble;
                self.state.game_clock_running = false;
                self.state.shot_clock_running = false;
                self.state.shot_clock_ds = None;
                self.state.shot_clock_rem_10us = None;
                self.state.scramble_origin = Some(ScrambleOrigin::FromFreeThrowMiss {
                    prior_offense: shooter_side,
                });
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                return Ok(());
            }

            // Otherwise hold PostResolve briefly (0.3s) for visible net drop before next FT/inbound
            if remaining_after == 0
                && !matches!(popped_on_complete, PostFtOutcome::ResumeInterruptedFtSeries)
                && self.state.ft_series_queue.is_empty()
            {
                // Store final outcome tag implicitly by popping queue; re-push sentinel only if needed?
                // Even simpler: resolve non-live final makes/retained immediately after PostResolve?
                // Keep exact outcome handling cleanly by resolving series completion here for non-made/retained,
                // or run 3-tick net drop before next FT!
            }
            let series_still_active = !self.state.ft_series_queue.is_empty();
            if series_still_active {
                self.state.ft_sub_stage = 2;
                self.state.ft_stage_ticks = 0;
                return Ok(());
            }

            if self.state.game_clock_ds == 0 {
                self.reset_substage_counters();
                self.handle_period_expiration();
                return Ok(());
            }

            // Final FT complete (`made == true` or `RetainedInbound` or `ResumeJumpBall`)
            self.reset_possession_epoch();
            self.reset_substage_counters();
            match popped_on_complete {
                PostFtOutcome::LiveReboundOnLastMiss => {
                    let opp = shooter_side.opponent();
                    self.state.game_phase = GamePhase::InboundSetup;
                    let sc = compute_shot_clock_reset(
                        ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    );
                    self.state.inbound_context = Some(InboundContext {
                        side: opp,
                        spot: InboundSpot::BackcourtEndline,
                        sideline_side: CourtSideLine::TableSide,
                        allow_endline_run: true,
                        stop_clock_until_touch: self.state.quarter >= 4
                            && self.state.game_clock_ds <= 1200,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: InboundSpot::BackcourtEndline,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: false,
                        allow_both_sides_advance: false,
                        post_made_fg: false,
                        post_made_last_ft: true,
                    });
                }
                PostFtOutcome::RetainedInbound { side, spot } => {
                    let sc = self.state.shot_clock_ds;
                    self.state.game_phase = GamePhase::InboundSetup;
                    self.state.inbound_context = Some(InboundContext {
                        side,
                        spot,
                        sideline_side: CourtSideLine::OppositeTableSide,
                        allow_endline_run: false,
                        stop_clock_until_touch: true,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: spot,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: fiba_arrow_inbound,
                        allow_both_sides_advance: false,
                        post_made_fg: false,
                        post_made_last_ft: false,
                    });
                }
                PostFtOutcome::ResumeJumpBall { spot } => {
                    self.state.game_phase = GamePhase::JumpBall;
                    let defaults = self
                        .state
                        .team_states
                        .each_ref()
                        .map(|team| team.active_lineup_slots[4]);
                    let jumpers = self.policy_jumpers(
                        defaults,
                        decision::SetPieceSelectionReason::PostFreeThrowTip,
                    );
                    self.state.jump_ball_context = Some(JumpBallContext {
                        spot,
                        jumpers,
                        toss_timer_ds: 5,
                        ball_tossed: false,
                        ball_tapped: false,
                        is_opening_tip: false,
                    });
                }
                PostFtOutcome::ResumeInterruptedFtSeries => {}
            }
            let _ = &mut popped_on_complete;
            return Ok(());
        }

        // Stage 2 (PostResolve, 3 ticks = 0.3s): Net drop between consecutive FTs
        self.tick_player_action_timers();
        self.state.ft_stage_ticks = self.state.ft_stage_ticks.saturating_add(1);
        self.advance_ball_with_floor();
        if self.state.ft_stage_ticks >= 3 {
            self.state.ft_sub_stage = 0;
            self.state.ft_stage_ticks = 0;
        }
        Ok(())
    }

    fn step_shot_in_flight(&mut self) -> Result<(), RngBudgetExceeded> {
        let mut sctx = match self.state.ball.shot_ctx.take() {
            Some(s) => s,
            None => {
                self.step_player_vertical_kinematics();
                self.state.game_phase = GamePhase::LiveBall;
                return Ok(());
            }
        };

        let shooter_team_idx = if (sctx.shooter_roster_idx as usize) < 15 {
            0
        } else {
            1
        };
        let attack_dir = crate::rules::attack_direction(self.state.quarter, shooter_team_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let shooter_side = if shooter_team_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let shooter_slot = self.state.team_states[shooter_team_idx]
            .active_lineup_slots
            .iter()
            .position(|&r| r == sctx.shooter_roster_idx)
            .map_or((shooter_team_idx * 5) as u8, |p| {
                (shooter_team_idx * 5 + p) as u8
            });

        let basket = ShotBasket {
            rim_xy,
            rim_z: self.geom.rim_height_m,
            attack_dir,
        };
        let elapsed_ticks = self.state.sim_tick.saturating_sub(sctx.release_tick);
        let def_idx = 1 - shooter_team_idx;
        let mut start_hands: [Option<ShotHandStart>; 5] = [None; 5];
        if elapsed_ticks >= 2 && sctx.deferred_foul_call.is_none() {
            let ball_xy = (self.state.ball.position_m[0], self.state.ball.position_m[1]);
            if libm::hypot(ball_xy.0 - rim_xy.0, ball_xy.1 - rim_xy.1) <= 2.6
                && self.state.ball.velocity_m_s[2] >= -1.0
            {
                for roster in self.state.team_states[def_idx].active_lineup_slots {
                    if roster == ROSTER_IDX_NONE {
                        continue;
                    }
                    let player = &self.state.players[usize::from(roster)];
                    if player.z_m <= 0.01
                        && libm::hypot(player.x_m - ball_xy.0, player.y_m - ball_xy.1) <= 1.25
                        && self.choose_contest(def_idx, roster, decision::ShotCue::InFlight)
                    {
                        let player = &mut self.state.players[usize::from(roster)];
                        let rank = usize::from(roster).saturating_sub(def_idx * 15);
                        let vertical = f64::from(
                            self.teams[def_idx].players[rank].attributes[AttrIdx::Vertical],
                        );
                        player.vz_m_s = 2.5 + (vertical / 99.0) * 1.3;
                        player.action_state = PlayerActionState::ContestJump;
                        player.action_timer_ds = 5;
                    }
                }
            }
        }
        // 手-球扫掠必须覆盖离手后的每一拍飞行：出手拍已把球放到离手点并触发防守起跳，
        // 若第一拍飞行不建手轨，防守人在球离手后 0.1 s 内的接触永远无法判定（ISS-004）。
        // 起跳触发时机仍按上面的节拍门限；哨响后的死球飞行（deferred foul）不评估触球。
        if sctx.deferred_foul_call.is_none() {
            for (p_pos, start_hand) in start_hands.iter_mut().enumerate() {
                let roster = self.state.team_states[def_idx].active_lineup_slots[p_pos];
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = usize::from(roster).saturating_sub(def_idx * 15);
                let player = &self.state.players[usize::from(roster)];
                let facing = (libm::cos(player.facing_rad), libm::sin(player.facing_rad));
                *start_hand = Some((
                    (def_idx * 5 + p_pos) as u8,
                    roster,
                    [
                        player.x_m + 0.35 * facing.0,
                        player.y_m + 0.35 * facing.1,
                        self.teams[def_idx].players[rank].physical.standing_reach_cm / 100.0
                            + player.z_m,
                    ],
                    player.z_m,
                    player.vz_m_s,
                    player.facing_rad,
                    player.z_m > 0.05 || player.vz_m_s > 0.05,
                ));
            }
        }
        self.step_player_vertical_kinematics();
        self.step_shot_or_rebound_kinematics(shooter_team_idx, def_idx, true)?;
        let mut hand_tracks: [Option<ShotHandTrack>; 5] = [None; 5];
        for (p_pos, start_hand) in start_hands.into_iter().enumerate() {
            let Some((
                slot,
                roster,
                start,
                player_z,
                player_vz,
                facing_start_rad,
                started_airborne,
            )) = start_hand
            else {
                continue;
            };
            let rank = usize::from(roster).saturating_sub(def_idx * 15);
            let player = &self.state.players[usize::from(roster)];
            let facing = (libm::cos(player.facing_rad), libm::sin(player.facing_rad));
            let standing_reach_m =
                self.teams[def_idx].players[rank].physical.standing_reach_cm / 100.0;
            let end = [
                player.x_m + 0.35 * facing.0,
                player.y_m + 0.35 * facing.1,
                standing_reach_m + player.z_m,
            ];
            hand_tracks[p_pos] = Some(ShotHandTrack {
                slot,
                roster,
                start,
                end,
                player_z,
                player_vz,
                standing_reach_m,
                facing_start_rad,
                facing_end_rad: player.facing_rad,
                airborne: started_airborne,
            });
        }
        let mut flight_touch: Option<(u8, u8, FlightTouchOutcome, f64)> = None;
        let flight = basket.sweep(
            &mut self.state.ball.position_m,
            &mut self.state.ball.velocity_m_s,
            sctx.rim_touched,
            |segment| {
                let mut contacts = shot_hand_contacts(segment, &hand_tracks);
                let mut first_legal_touch = None;
                for _ in 0..5 {
                    let mut earliest = None;
                    for (index, contact) in contacts.iter().enumerate() {
                        if let Some((time, slot, roster)) = contact {
                            if earliest.is_none_or(|(best, _, _, _)| *time < best) {
                                earliest = Some((*time, *slot, *roster, index));
                            }
                        }
                    }
                    let Some((time, slot, roster, index)) = earliest else {
                        break;
                    };
                    contacts[index] = None;
                    let (position, velocity) = segment.sample(time);
                    let outcome = evaluate_flight_touch(
                        self.ruleset.fouls.goaltend_mode,
                        false,
                        0,
                        None,
                        false,
                        false,
                        segment.rim_touched,
                        segment.board,
                        position,
                        velocity,
                        rim_xy,
                        self.geom.rim_height_m,
                        sctx.whistle_tick.is_some(),
                        self.state.game_clock_running
                            && self.state.game_clock_rem_10us
                                <= ((segment.start_s + time) * 100_000.0).round() as u32,
                        false,
                    );
                    if outcome != FlightTouchOutcome::LegalNoChange {
                        first_legal_touch = Some((time, slot, roster, outcome));
                        break;
                    }
                }
                if let Some((time, slot, roster, outcome)) = first_legal_touch {
                    flight_touch = Some((slot, roster, outcome, segment.start_s + time));
                    Some(time)
                } else {
                    None
                }
            },
        );
        if flight.board != BackboardContact::None {
            sctx.backboard_contact = flight.board;
            self.state.ball.backboard_contact_this_shot = flight.board;
            self.state.ball_fx_flags |= 0x02;
            self.state.ball_fx_timer_ds = 5;
        }
        if flight.rim_touched {
            sctx.rim_touched = true;
            self.state.ball.rim_touched_this_shot = true;
            self.state.ball_fx_flags |= 0x01;
            self.state.ball_fx_timer_ds = 5;
        }

        // Advance clocks unless deferred foul whistle already stopped clocks
        let mut gc_exp = false;
        let mut sc_exp = false;
        if sctx.whistle_tick.is_none() {
            let delta_tau = (flight.elapsed_s / 0.1).clamp(0.0, 1.0);
            let (_, g, s) = advance_clocks_sub_ds(&mut self.state, delta_tau);
            gc_exp = g;
            sc_exp = s;
        } else {
            self.state.game_clock_ticked_this_step = false;
        }

        self.state.shot_gc_expired_pending |= gc_exp;
        let shot_clock_expired_during_flight =
            sc_exp || (self.state.shot_clock_running && self.state.shot_clock_rem_10us == Some(0));

        if flight.terminal == ShotTerminal::Contact {
            let def_idx = 1 - shooter_team_idx;
            let (d_slot, dr, ft, contact_time_s) =
                flight_touch.expect("contact terminal requires a classified defender touch");
            match ft {
                FlightTouchOutcome::Blocked => {
                    self.reset_substage_counters();
                    let ev_seq = self.state.next_event_seq;
                    self.push_event(GameRecordEventPayload::ShotResolved {
                        shot_id: sctx.shot_id,
                        shooter_roster_idx: sctx.shooter_roster_idx,
                        scorer_team: 0xFF,
                        points_awarded: 0,
                        outcome_class: IntendedOutcomeClass::Blocked as u8,
                        rim_touched: 0,
                        backboard_contact: sctx.backboard_contact as u8,
                        is_blocked: 1,
                        blocker_roster_idx: dr,
                        is_goaltend: 0,
                        assist_roster_idx: 0xFF,
                        foul_on_shot: 0,
                        telemetry: ShotTelemetryPublic {
                            release_tick: sctx.release_tick,
                            release_game_clock_ds: sctx.release_game_clock_ds,
                            whistle_game_clock_ds: 0xFFFF,
                            whistle_tick: 0xFFFF_FFFF,
                            flight_resolved_tick: self.state.sim_tick,
                            basket_scored_tick: 0xFFFF_FFFF,
                        },
                    });
                    self.record_reviewable_event(ReviewableEventEntry {
                        event_seq: ev_seq,
                        tick: self.state.sim_tick,
                        quarter: self.state.quarter,
                        game_clock_ds: self.state.game_clock_ds,
                        points_awarded: 0,
                        original_rule_code: RuleCode::NONE as u16,
                        scorer_side: None,
                        shooter_roster_idx: Some(sctx.shooter_roster_idx),
                        assist_roster_idx: None,
                        blocker_roster_idx: Some(dr),
                        original_is_three_pointer: sctx.shot_value == 3,
                        original_fga_counted: true,
                        stoppage_occurred_since: false,
                        shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
                        ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
                        ground_truth_oob_by_side: None,
                        ground_truth_goaltend_violation: false,
                        ground_truth_def_foul_after_motion_start: false,
                        official_not_reasonably_certain: false,
                    });
                    if shot_clock_expired_during_flight
                        && !self
                            .ruleset
                            .clocks
                            .shot_clock_airball_defense_control_continues
                    {
                        self.trigger_shot_clock_violation();
                        return Ok(());
                    }
                    self.state.ball.ball_state = BallState::Loose;
                    self.state.ball.owner_slot = None;
                    self.state.ball.last_touched_by_slot = Some(d_slot);
                    self.state.ball.last_passer_roster_idx = None;
                    let track = hand_tracks[usize::from(d_slot % 5)]
                        .expect("contacting defender must have a shot hand track");
                    let (hand_position, hand_velocity) = shot_hand_state_at(track, contact_time_s);
                    let normal =
                        core::array::from_fn(|i| self.state.ball.position_m[i] - hand_position[i]);
                    self.state.ball.velocity_m_s =
                        reflect_ball_from_hand(self.state.ball.velocity_m_s, hand_velocity, normal);
                    self.state.ball_fx_flags |= 0x04;
                    self.state.ball_fx_timer_ds = 5;
                    self.state.scramble_origin = Some(ScrambleOrigin::FromNoRimMissOrBlock {
                        prior_offense: shooter_side,
                    });
                    self.state.game_phase = GamePhase::ReboundScramble;
                    self.state.scramble_ticks = 0;
                    return Ok(());
                }
                FlightTouchOutcome::Goaltending
                | FlightTouchOutcome::BasketInterferenceDefenseScore { .. } => {
                    let rule_code = if matches!(ft, FlightTouchOutcome::Goaltending) {
                        RuleCode::VIO_GOALTEND
                    } else {
                        RuleCode::VIO_BASKET_INTERFERENCE
                    };
                    let points = sctx.shot_value;
                    let def_side = shooter_side.opponent();
                    self.reset_substage_counters();
                    self.state.team_states[shooter_team_idx].score_on_court += points as u16;
                    self.state.scoring_run_pts[shooter_team_idx] =
                        self.state.scoring_run_pts[shooter_team_idx].saturating_add(points);
                    self.state.scoring_run_pts[def_idx] = 0;
                    self.record_defense_possession_outcome(def_idx, shooter_team_idx, points);
                    self.state.ball.position_m =
                        [rim_xy.0, rim_xy.1, self.geom.rim_height_m - 0.12];
                    self.state.ball.velocity_m_s = [0.0, 0.0, -2.35];
                    self.state.ball.ball_state = BallState::Loose;
                    self.state.ball_fx_flags |= 0x08 | 0x10;
                    self.state.ball_fx_timer_ds = 6;
                    self.push_event(GameRecordEventPayload::ViolationTriggered {
                        offender_roster_idx: dr,
                        team_side: def_side as u8,
                        rule_code: rule_code as u16,
                        footwork: self.footwork_telemetry_for(dr),
                    });
                    let ev_seq = self.state.next_event_seq;
                    self.push_event(GameRecordEventPayload::ShotResolved {
                        shot_id: sctx.shot_id,
                        shooter_roster_idx: sctx.shooter_roster_idx,
                        scorer_team: shooter_team_idx as u8,
                        points_awarded: points,
                        outcome_class: IntendedOutcomeClass::Goaltended as u8,
                        rim_touched: if sctx.rim_touched { 1 } else { 0 },
                        backboard_contact: sctx.backboard_contact as u8,
                        is_blocked: 0,
                        blocker_roster_idx: dr,
                        is_goaltend: 1,
                        assist_roster_idx: sctx.assist_roster_idx.unwrap_or(0xFF),
                        foul_on_shot: 0,
                        telemetry: ShotTelemetryPublic {
                            release_tick: sctx.release_tick,
                            release_game_clock_ds: sctx.release_game_clock_ds,
                            whistle_game_clock_ds: self.state.game_clock_ds,
                            whistle_tick: self.state.sim_tick,
                            flight_resolved_tick: self.state.sim_tick,
                            basket_scored_tick: self.state.sim_tick,
                        },
                    });
                    self.record_reviewable_event(ReviewableEventEntry {
                        event_seq: ev_seq,
                        tick: self.state.sim_tick,
                        quarter: self.state.quarter,
                        game_clock_ds: self.state.game_clock_ds,
                        points_awarded: points,
                        original_rule_code: rule_code as u16,
                        scorer_side: Some(shooter_side),
                        shooter_roster_idx: Some(sctx.shooter_roster_idx),
                        assist_roster_idx: sctx.assist_roster_idx,
                        blocker_roster_idx: Some(dr),
                        original_is_three_pointer: sctx.shot_value == 3,
                        original_fga_counted: true,
                        stoppage_occurred_since: false,
                        shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
                        ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
                        ground_truth_oob_by_side: None,
                        ground_truth_goaltend_violation: true,
                        ground_truth_def_foul_after_motion_start: false,
                        official_not_reasonably_certain: false,
                    });
                    if self.state.game_clock_rem_10us == 0 || self.state.shot_gc_expired_pending {
                        self.handle_period_expiration();
                        return Ok(());
                    }
                    let stop_last_sec = if self.state.quarter >= 4 {
                        self.ruleset.clocks.stop_on_made_final_ot_sec
                    } else {
                        self.ruleset.clocks.stop_on_made_reg_last_sec
                    };
                    let stop_clock = self.state.game_clock_ds <= stop_last_sec * 10;
                    if stop_clock {
                        self.state.game_clock_running = false;
                    }
                    self.state.shot_clock_running = false;
                    let sc = compute_shot_clock_reset(
                        ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    );
                    self.state.game_phase = GamePhase::InboundSetup;
                    self.state.inbound_context = Some(InboundContext {
                        side: def_side,
                        spot: InboundSpot::BackcourtEndline,
                        sideline_side: CourtSideLine::TableSide,
                        allow_endline_run: true,
                        stop_clock_until_touch: stop_clock,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: InboundSpot::BackcourtEndline,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: false,
                        allow_both_sides_advance: false,
                        post_made_fg: true,
                        post_made_last_ft: false,
                    });
                    return Ok(());
                }
                FlightTouchOutcome::InterceptedLive => {
                    if should_call_shot_clock_violation_after_airball(
                        &self.ruleset,
                        shot_clock_expired_during_flight,
                        sctx.rim_touched,
                        true,
                    ) {
                        self.trigger_shot_clock_violation();
                        return Ok(());
                    }
                    self.state.ball.ball_state = BallState::Held;
                    self.state.ball.owner_slot = Some(d_slot);
                    self.state.ball.last_touched_by_slot = Some(d_slot);
                    self.state.ball.last_passer_roster_idx = None;
                    self.state.possession_side = Some(shooter_side.opponent());
                    self.reset_possession_epoch();
                    self.reset_substage_counters();
                    self.record_defense_possession_outcome(def_idx, shooter_team_idx, 0);
                    self.state.game_phase = GamePhase::LiveBall;
                    self.state.ball.last_team_control_side = self.state.possession_side;
                    let dr_p = &self.state.players[dr as usize];
                    self.state.ball_in_frontcourt = (dr_p.x_m * (-attack_dir)) > 0.0;
                    self.state.backcourt_8s_timer_ds = 0;
                    let sc = compute_shot_clock_reset(
                        ShotClockScenario::LiveStealOrDefRebound,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    );
                    let gc_ds = self.state.game_clock_ds;
                    set_clocks_exact_ds(&mut self.state, gc_ds, sc);
                    self.state.shot_clock_running = sc.is_some();
                    // Only the legal, committed catch starts the new offense.
                    self.start_offensive_possession(def_idx, false, true);
                    self.push_event(GameRecordEventPayload::ShotResolved {
                        shot_id: sctx.shot_id,
                        shooter_roster_idx: sctx.shooter_roster_idx,
                        scorer_team: 0xFF,
                        points_awarded: 0,
                        outcome_class: IntendedOutcomeClass::InterceptedLive as u8,
                        rim_touched: 0,
                        backboard_contact: sctx.backboard_contact as u8,
                        is_blocked: 0,
                        blocker_roster_idx: dr,
                        is_goaltend: 0,
                        assist_roster_idx: 0xFF,
                        foul_on_shot: 0,
                        telemetry: ShotTelemetryPublic {
                            release_tick: sctx.release_tick,
                            release_game_clock_ds: sctx.release_game_clock_ds,
                            whistle_game_clock_ds: 0xFFFF,
                            whistle_tick: 0xFFFF_FFFF,
                            flight_resolved_tick: self.state.sim_tick,
                            basket_scored_tick: 0xFFFF_FFFF,
                        },
                    });
                    return Ok(());
                }
                FlightTouchOutcome::BasketInterferenceOffenseCancel
                | FlightTouchOutcome::LegalNoChange => unreachable!(
                    "contact terminal requires a scoring, blocking, or interception ruling"
                ),
            }
        }

        if flight.terminal == ShotTerminal::InFlight {
            let bx = self.state.ball.position_m[0];
            let by = self.state.ball.position_m[1];
            let bz = self.state.ball.position_m[2];
            let is_nba = self.ruleset.fouls.goaltend_mode == 0;

            // OOB airball / behind backboard before reaching target
            if !sctx.intended_outcome.is_make()
                && (self.geom.is_over_or_behind_backboard(
                    self.state.ball.position_m,
                    attack_dir,
                    is_nba,
                ) || (bz <= 0.14 && self.geom.is_out_of_bounds(bx, by)))
            {
                let combined_gc_exp = gc_exp || self.state.shot_gc_expired_pending;
                self.reset_substage_counters();
                self.state.ball.last_passer_roster_idx = None;
                let ev_seq = self.state.next_event_seq;
                self.push_event(GameRecordEventPayload::ShotResolved {
                    shot_id: sctx.shot_id,
                    shooter_roster_idx: sctx.shooter_roster_idx,
                    scorer_team: 0xFF,
                    points_awarded: 0,
                    outcome_class: sctx.intended_outcome as u8,
                    rim_touched: 0,
                    backboard_contact: sctx.backboard_contact as u8,
                    is_blocked: 0,
                    blocker_roster_idx: 0xFF,
                    is_goaltend: 0,
                    assist_roster_idx: 0xFF,
                    foul_on_shot: if sctx.deferred_foul_call.is_some() {
                        1
                    } else {
                        0
                    },
                    telemetry: ShotTelemetryPublic {
                        release_tick: sctx.release_tick,
                        release_game_clock_ds: sctx.release_game_clock_ds,
                        whistle_game_clock_ds: 0xFFFF,
                        whistle_tick: 0xFFFF_FFFF,
                        flight_resolved_tick: self.state.sim_tick,
                        basket_scored_tick: 0xFFFF_FFFF,
                    },
                });
                self.record_reviewable_event(ReviewableEventEntry {
                    event_seq: ev_seq,
                    tick: self.state.sim_tick,
                    quarter: self.state.quarter,
                    game_clock_ds: self.state.game_clock_ds,
                    points_awarded: 0,
                    original_rule_code: RuleCode::NONE as u16,
                    scorer_side: None,
                    shooter_roster_idx: Some(sctx.shooter_roster_idx),
                    assist_roster_idx: None,
                    blocker_roster_idx: None,
                    original_is_three_pointer: sctx.shot_value == 3,
                    original_fga_counted: sctx.deferred_foul_call.is_none(),
                    stoppage_occurred_since: false,
                    shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
                    ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
                    ground_truth_oob_by_side: Some(shooter_side),
                    ground_truth_goaltend_violation: false,
                    ground_truth_def_foul_after_motion_start: sctx.deferred_foul_call.is_some(),
                    official_not_reasonably_certain: false,
                });
                if let Some(df) = sctx.deferred_foul_call {
                    let mut call = df.call;
                    call.basket_made_on_play = false;
                    call.ft_count = sctx.shot_value;
                    let rid = self.state.next_ruling_id;
                    self.state.next_ruling_id += 1;
                    let period_exp =
                        df.whistle_game_clock_ds == 0 || self.state.game_clock_rem_10us == 0;
                    self.open_pending_ruling(rid, df.whistle_tick, call, period_exp);
                    return Ok(());
                }
                if combined_gc_exp || self.state.game_clock_rem_10us == 0 {
                    self.handle_period_expiration();
                    return Ok(());
                }
                if should_call_shot_clock_violation_after_airball(
                    &self.ruleset,
                    shot_clock_expired_during_flight,
                    sctx.rim_touched,
                    false,
                ) {
                    self.trigger_shot_clock_violation();
                    return Ok(());
                }
                self.trigger_oob_violation(bx, by, Some(shooter_slot), shooter_side, false, true);
                return Ok(());
            }

            self.state.ball.shot_ctx = Some(sctx);
            return Ok(());
        }

        // 按实际球路和接触记录结算。
        let combined_gc_exp = gc_exp || self.state.shot_gc_expired_pending;
        self.state.shot_sub_stage = 0;
        self.state.shot_stage_ticks = 0;
        self.state.shot_gc_expired_pending = false;
        sctx.flight_resolved_tick = Some(self.state.sim_tick);
        let shooter_side = if shooter_team_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let made = flight.terminal == ShotTerminal::Made;
        // Both leagues accept a pre-expiry release that enters or contacts the ring while
        // in flight; only an unsuccessful no-rim attempt enters the airball continuation rule.
        let points = if made { sctx.shot_value } else { 0 };
        let foul_on_shot = sctx.deferred_foul_call.is_some();
        if made || !foul_on_shot {
            self.record_shot_rhythm(sctx.shooter_roster_idx, made);
        }
        let hit_board = sctx.backboard_contact != BackboardContact::None;
        let outcome = match (made, hit_board, sctx.rim_touched) {
            (true, true, _) => IntendedOutcomeClass::BankMake,
            (true, false, true) => IntendedOutcomeClass::RimIn,
            (true, false, false) => IntendedOutcomeClass::Swish,
            (false, true, true) => IntendedOutcomeClass::BankMiss,
            (false, true, false) => IntendedOutcomeClass::BackboardOnlyMiss,
            (false, false, true) => IntendedOutcomeClass::RimOut,
            (false, false, false) => IntendedOutcomeClass::Airball,
        };
        self.state.ball.last_passer_roster_idx = None;

        if made {
            sctx.basket_scored_tick = Some(self.state.sim_tick);
            self.state.team_states[shooter_team_idx].score_on_court += points as u16;
            self.state.scoring_run_pts[shooter_team_idx] =
                self.state.scoring_run_pts[shooter_team_idx].saturating_add(points);
            self.state.scoring_run_pts[1 - shooter_team_idx] = 0;
            self.record_defense_possession_outcome(1 - shooter_team_idx, shooter_team_idx, points);
            self.state.ball.ball_state = BallState::Loose;
            self.state.ball_fx_flags |= 0x10;
            self.state.ball_fx_timer_ds = 6;
        }

        let shot_event_seq = self.state.next_event_seq;
        self.push_event(GameRecordEventPayload::ShotResolved {
            shot_id: sctx.shot_id,
            shooter_roster_idx: sctx.shooter_roster_idx,
            scorer_team: if made { shooter_team_idx as u8 } else { 0xFF },
            points_awarded: points,
            outcome_class: outcome as u8,
            rim_touched: u8::from(sctx.rim_touched),
            backboard_contact: sctx.backboard_contact as u8,
            is_blocked: 0,
            blocker_roster_idx: 0xFF,
            is_goaltend: 0,
            assist_roster_idx: if made {
                sctx.assist_roster_idx.unwrap_or(0xFF)
            } else {
                0xFF
            },
            foul_on_shot: if foul_on_shot { 1 } else { 0 },
            telemetry: ShotTelemetryPublic {
                release_tick: sctx.release_tick,
                release_game_clock_ds: sctx.release_game_clock_ds,
                whistle_game_clock_ds: sctx.whistle_game_clock_ds.unwrap_or(0xFFFF),
                whistle_tick: sctx.whistle_tick.unwrap_or(0xFFFF_FFFF),
                flight_resolved_tick: self.state.sim_tick,
                basket_scored_tick: sctx.basket_scored_tick.unwrap_or(0xFFFF_FFFF),
            },
        });

        // Push to BoundedReviewableEventRing for FIBA Appendix F.3 HCC
        self.record_reviewable_event(ReviewableEventEntry {
            event_seq: shot_event_seq,
            tick: self.state.sim_tick,
            quarter: self.state.quarter,
            game_clock_ds: self.state.game_clock_ds,
            points_awarded: points,
            original_rule_code: RuleCode::NONE as u16,
            scorer_side: if made { Some(shooter_side) } else { None },
            shooter_roster_idx: Some(sctx.shooter_roster_idx),
            assist_roster_idx: if made { sctx.assist_roster_idx } else { None },
            blocker_roster_idx: sctx.blocker_roster_idx,
            original_is_three_pointer: sctx.shot_value == 3,
            original_fga_counted: made || !foul_on_shot,
            stoppage_occurred_since: false,
            shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
            ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
            ground_truth_oob_by_side: None,
            ground_truth_goaltend_violation: false,
            ground_truth_def_foul_after_motion_start: foul_on_shot,
            official_not_reasonably_certain: false,
        });

        // Priority 1: Deferred shooting foul or deferred def 3s (when missed)
        if let Some(df) = sctx.deferred_foul_call {
            self.state.deferred_def_3s_violation = None;
            let mut call = df.call;
            let continuation_good = if made {
                let sp = &self.state.players[usize::from(sctx.shooter_roster_idx)];
                let view_conf = self.compute_referee_view_confidence(sp.x_m, sp.y_m);
                let gz_ev = referee_decision::GrayZoneContactEvent::new(
                    df.whistle_tick,
                    &self.referee_profile,
                    referee_decision::GrayZoneKind::Continuation,
                    sctx.shooter_roster_idx,
                    df.call.offender_roster_idx,
                    0.20,
                    view_conf,
                    df.call.offending_side.team_index().unwrap_or(0),
                );
                self.adjudicate_gray_zone(&gz_ev)
                    == referee_decision::RefereeVerdict::ContinuationGood
            } else {
                false
            };
            call.basket_made_on_play = made && continuation_good;
            call.ft_count = if made {
                if continuation_good { 1 } else { 0 }
            } else {
                sctx.shot_value
            };
            let rid = self.state.next_ruling_id;
            self.state.next_ruling_id += 1;
            let period_exp = df.whistle_game_clock_ds == 0 || self.state.game_clock_rem_10us == 0;
            self.open_pending_ruling(rid, df.whistle_tick, call, period_exp);
            return Ok(());
        }

        if made {
            self.state.deferred_def_3s_violation = None;
        } else if let Some((defender, _)) = self.state.deferred_def_3s_violation.take() {
            self.open_defensive_three_seconds(
                shooter_side,
                defender,
                Some(sctx.shooter_roster_idx),
            );
            return Ok(());
        }

        // Priority 2: Period expired
        if combined_gc_exp || self.state.game_clock_rem_10us == 0 {
            if made {
                self.state.deferred_def_3s_violation = None;
            }
            self.handle_period_expiration();
            return Ok(());
        }

        // Priority 3: Normal make -> InboundSetup, Miss -> ReboundScramble
        if made {
            let opp = shooter_side.opponent();
            let stop_last_sec = if self.state.quarter >= 4 {
                self.ruleset.clocks.stop_on_made_final_ot_sec
            } else {
                self.ruleset.clocks.stop_on_made_reg_last_sec
            };
            let stop_clock = self.state.game_clock_ds <= stop_last_sec * 10;
            if stop_clock {
                self.state.game_clock_running = false;
            }
            self.state.shot_clock_running = false;
            let sc = compute_shot_clock_reset(
                ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            );
            let pending_to = self.state.pending_fiba_timeout_request[1 - shooter_team_idx];
            if pending_to && self.ruleset.challenges.mode == 2 {
                self.state.pending_fiba_timeout_request[1 - shooter_team_idx] = false;
                if let Some((rtag, dur, ch)) =
                    charge_team_timeout_with_mandatory_slots(&mut self.state, opp, &self.ruleset)
                {
                    self.state.inbound_context = Some(InboundContext {
                        side: opp,
                        spot: InboundSpot::BackcourtEndline,
                        sideline_side: CourtSideLine::TableSide,
                        allow_endline_run: true,
                        stop_clock_until_touch: true,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: InboundSpot::BackcourtEndline,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: false,
                        allow_both_sides_advance: true,
                        post_made_fg: true,
                        post_made_last_ft: false,
                    });
                    self.state.game_phase = GamePhase::InboundSetup;
                    self.enter_timeout_state(rtag, dur, ch);
                    return Ok(());
                }
            }
            self.state.game_phase = GamePhase::InboundSetup;
            self.reset_substage_counters();
            self.state.inbound_context = Some(InboundContext {
                side: opp,
                spot: InboundSpot::BackcourtEndline,
                sideline_side: CourtSideLine::TableSide,
                allow_endline_run: true,
                stop_clock_until_touch: stop_clock,
                inbound_ball_at_disposal: false,
                inbound_touched_court_player: false,
                inbound_5s_timer_ds: 0,
                original_spot: InboundSpot::BackcourtEndline,
                pending_shot_clock_ds: sc,
                is_period_start_arrow_inbound: false,
                allow_both_sides_advance: false,
                post_made_fg: true,
                post_made_last_ft: false,
            });
            return Ok(());
        }

        // Missed shot -> check if shot clock expired during NoScoreNoRim flight
        if sctx.rim_touched {
            self.state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
                prior_offense: shooter_side,
            });
            self.state.shot_clock_running = false;
            self.state.shot_clock_ds = None;
            self.state.shot_clock_rem_10us = None;
        } else {
            self.state.scramble_origin = Some(ScrambleOrigin::FromNoRimMissOrBlock {
                prior_offense: shooter_side,
            });
            // FIBA Art. 29.1.2 allows the miss to continue only if the opponents gain
            // immediate, clear control; ReboundScramble enforces that by rejecting an
            // offensive recovery or a non-controlling tip when the clock is already zero.
            // NBA Rule 7 §II requires ring contact for any legal attempt on both misses/makes.
            if shot_clock_expired_during_flight
                && !self
                    .ruleset
                    .clocks
                    .shot_clock_airball_defense_control_continues
            {
                self.trigger_shot_clock_violation();
                return Ok(());
            }
        }
        self.state.game_phase = GamePhase::ReboundScramble;
        self.state.scramble_ticks = 0;
        self.state.ball.ball_state = BallState::Loose;
        Ok(())
    }

    fn trigger_oob_violation(
        &mut self,
        oob_x: f64,
        oob_y: f64,
        last_touch_slot: Option<u8>,
        prior_offense: CommandSide,
        from_rim_scramble: bool,
        is_shot_miss_oob_before_control: bool,
    ) {
        let offending_side = last_touch_slot.map_or(prior_offense, |s| {
            if s < 5 {
                CommandSide::Home
            } else {
                CommandSide::Away
            }
        });
        let offender_idx = offending_side.team_index().unwrap_or(0);
        let offender_r = last_touch_slot
            .and_then(|s| {
                let t = (s as usize) / 5;
                let r = self.state.team_states[t].active_lineup_slots[(s as usize) % 5];
                (r != ROSTER_IDX_NONE).then_some(r)
            })
            .unwrap_or(self.state.team_states[offender_idx].active_lineup_slots[0]);

        let awarded_side = offending_side.opponent();
        let awarded_idx = awarded_side.team_index().unwrap_or(0);
        let awarded_dir = crate::rules::attack_direction(self.state.quarter, awarded_idx);

        self.state.oob_spot_xy = [oob_x, oob_y];
        self.state.oob_is_endline = (libm::fabs(oob_x) / self.geom.half_length_m)
            >= (libm::fabs(oob_y) / self.geom.half_width_m);
        self.trigger_comments_iil_if_needed();

        let restart_sc = if awarded_side == prior_offense {
            if from_rim_scramble {
                compute_shot_clock_reset(
                    ShotClockScenario::ScrambleFoulOrOobKeepFrontcourt,
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            } else if self.state.ball_in_frontcourt {
                self.state.shot_clock_ds
            } else {
                compute_shot_clock_reset(
                    ShotClockScenario::OffenseBackcourtRetain {
                        is_foul_or_kick: false,
                    },
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            }
        } else {
            self.record_defense_possession_outcome(awarded_idx, 1 - awarded_idx, 0);
            let in_awarded_fc = (oob_x * awarded_dir) > 0.0;
            let scenario = if in_awarded_fc {
                ShotClockScenario::TurnoverOpponentToOwnFrontcourt
            } else {
                ShotClockScenario::TurnoverOpponentToOwnBackcourt
            };
            let sc = compute_shot_clock_reset(
                scenario,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            );
            if is_shot_miss_oob_before_control {
                self.push_event(GameRecordEventPayload::ReboundSecured {
                    rebounder_roster_idx: 0xFF,
                    rebound_team: awarded_idx as u8,
                    is_offensive: 0,
                    is_deadball_team_reb: 1,
                    scramble_origin: 3,
                    new_shot_clock_ds: encode_shot_clock_opt(sc),
                });
            } else {
                self.push_event(GameRecordEventPayload::TurnoverCommitted {
                    offender_roster_idx: offender_r,
                    team_side: offending_side as u8,
                    turnover_rule_code: RuleCode::VIO_OOB as u16,
                    stealer_roster_idx: 0xFF,
                    is_live_steal: 0,
                });
            }
            sc
        };

        self.push_event(GameRecordEventPayload::ViolationTriggered {
            offender_roster_idx: offender_r,
            team_side: offending_side as u8,
            rule_code: RuleCode::VIO_OOB as u16,
            footwork: self.footwork_telemetry_for(offender_r),
        });
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::VIO_OOB,
            offending_side,
            offender_roster_idx: offender_r,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(oob_y),
            restart_shot_clock_ds: restart_sc,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
    }

    /// 更新 0.3 秒规则限制标记：残余时钟不足 0.3 秒时，除空中点拨与直扣外的常规接球跳投一律无效。
    /// `dead_ball_restart` 覆盖发球与末罚触球（两联赛均适用）；`live_rebound_03s_enabled` 覆盖 NBA 活球篮板
    /// （Comments II-L），FIBA Art. 16.2.5 活球篮板不适用。
    fn refresh_live_ball_03s_restriction(&mut self, dead_ball_restart: bool) {
        let residual_ds = self
            .state
            .game_clock_ds
            .min(self.state.shot_clock_ds.unwrap_or(self.state.game_clock_ds));
        self.state.ball.live_ball_03s_restricted =
            live_ball_03s_restriction_applies(&self.ruleset, dead_ball_restart, residual_ds);
    }

    fn start_free_throw_rebound_game_clock(&mut self) {
        // A legal FT-rebound touch starts game time, but the 0.3 s shot restriction is
        // evaluated only when a player gains control (at ReboundSecured / PossessionEstablished).
        self.state.game_clock_running = true;
        if matches!(
            self.ruleset.clocks.shot_clock_policy,
            ShotClockResetPolicy::NbaRule7
        ) {
            self.state.comments_iil_origin_clocks = Some(CommentsIILOrigin {
                kind: 1,
                start_gc_rem_10us: self.state.game_clock_rem_10us,
                start_sc_rem_10us: self.state.shot_clock_rem_10us,
            });
        }
    }

    fn step_rebound_scramble(&mut self) -> Result<(), RngBudgetExceeded> {
        self.step_player_vertical_kinematics();
        self.state.scramble_ticks = self.state.scramble_ticks.saturating_add(1);
        let origin = self
            .state
            .scramble_origin
            .unwrap_or(ScrambleOrigin::FromRimContact {
                prior_offense: CommandSide::Home,
            });
        let prior_offense = origin.prior_offense();
        let prior_off_idx = prior_offense.team_index().unwrap_or(0);
        let prior_off_dir = crate::rules::attack_direction(self.state.quarter, prior_off_idx);
        let from_rim_or_ft = matches!(
            origin,
            ScrambleOrigin::FromRimContact { .. } | ScrambleOrigin::FromFreeThrowMiss { .. }
        );

        // 末罚不中的比赛时钟在球员首次合法触球时启动；此前争抢中的球路与走位不消耗比赛时间。
        let waiting_for_first_ft_touch = matches!(origin, ScrambleOrigin::FromFreeThrowMiss { .. })
            && !self.state.game_clock_running;
        let (_, gc_exp, _sc_exp) = if waiting_for_first_ft_touch {
            self.state.game_clock_ticked_this_step = false;
            (0, false, false)
        } else {
            advance_clocks_sub_ds(&mut self.state, 1.0)
        };
        if gc_exp {
            self.handle_period_expiration();
            return Ok(());
        }
        // The clock may have expired on an earlier in-flight tick; checking only `sc_exp`
        // loses the pending FIBA 29.1.2 decision once the remnant is already zero.
        let shot_clock_expired = self.state.shot_clock_rem_10us == Some(0);
        if shot_clock_expired && matches!(origin, ScrambleOrigin::FromLoosePass { .. }) {
            self.trigger_shot_clock_violation();
            return Ok(());
        }
        let airball_clock_expired =
            matches!(origin, ScrambleOrigin::FromNoRimMissOrBlock { .. }) && shot_clock_expired;
        let fiba_airball_control_pending = airball_clock_expired
            && self
                .ruleset
                .clocks
                .shot_clock_airball_defense_control_continues;
        // NBA: no rim touch always ends in a violation. FIBA: wait until a clear rebound
        // control decision is available, but do not reset the clock in the meantime.
        if airball_clock_expired && !fiba_airball_control_pending {
            self.trigger_shot_clock_violation();
            return Ok(());
        }

        self.advance_ball_with_floor();

        let bx = self.state.ball.position_m[0];
        let by = self.state.ball.position_m[1];
        let bz = self.state.ball.position_m[2];
        let is_nba = self.ruleset.fouls.goaltend_mode == 0;
        // No player has control while the engine remains in ReboundScramble. A missed
        // field goal / last free throw going out before recovery is a team rebound regardless
        // of how long the loose ball was airborne or how many uncontrolled tips occurred.
        let shot_miss_oob_before_control = matches!(
            origin,
            ScrambleOrigin::FromRimContact { .. }
                | ScrambleOrigin::FromFreeThrowMiss { .. }
                | ScrambleOrigin::FromNoRimMissOrBlock { .. }
        );
        if (bz <= 0.14 && self.geom.is_out_of_bounds(bx, by))
            || libm::fabs(bx) >= self.geom.half_length_m + 0.70
            || libm::fabs(by) >= self.geom.half_width_m + 0.70
            || self.geom.is_over_or_behind_backboard(
                self.state.ball.position_m,
                prior_off_dir,
                is_nba,
            )
        {
            // FIBA Art. 29.1.2 only disregards an expired signal when the defense gains
            // immediate, clear control. A loose airball going out before such control is
            // still a shot-clock violation, not an ordinary out-of-bounds restart.
            if fiba_airball_control_pending {
                self.trigger_shot_clock_violation();
                return Ok(());
            }
            self.trigger_oob_violation(
                bx,
                by,
                self.state.ball.last_touched_by_slot,
                prior_offense,
                from_rim_or_ft,
                shot_miss_oob_before_control,
            );
            return Ok(());
        }

        // Move players aggressively toward loose ball / rebounding spots
        self.step_shot_or_rebound_kinematics(prior_off_idx, 1 - prior_off_idx, false)?;

        // Update player OOB reentry status after horizontal movement
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r != ROSTER_IDX_NONE {
                    let p = &mut self.state.players[r as usize];
                    if p.z_m <= 0.02 {
                        if self.geom.is_out_of_bounds(p.x_m, p.y_m) {
                            p.oob_reentry_pending = true;
                        } else if libm::fabs(p.x_m) <= self.geom.half_length_m - 0.05
                            && libm::fabs(p.y_m) <= self.geom.half_width_m - 0.05
                        {
                            p.oob_reentry_pending = false;
                        }
                    }
                }
            }
        }

        // Wait until ball descends into reach before resolving scramble
        let still_rising_or_high = (self.state.ball.velocity_m_s[2] > 0.35 || bz > 3.15)
            && (fiba_airball_control_pending || self.state.scramble_ticks < 14);
        let too_soon = self.state.scramble_ticks < 3
            && !(self.state.scramble_ticks >= 2
                && bz <= 2.30
                && self.state.ball.velocity_m_s[2] <= 0.0);
        // Even with FIBA's expired-clock exception pending, do not resolve an empty
        // candidate set while the ball is still physically unreachable. Wait for a real
        // rebound/control opportunity before deciding whether the defense can continue play.
        if still_rising_or_high || too_soon {
            return Ok(());
        }

        // Hard physical reach cutoff + true geometric box-out detection (NO cross-court teleports)
        let bx = self.state.ball.position_m[0];
        let by = self.state.ball.position_m[1];
        let bz = self.state.ball.position_m[2];
        let reach_lim = if self.state.scramble_ticks >= 26 {
            2.20
        } else if self.state.scramble_ticks >= 18 && bz <= 2.40 {
            1.95
        } else {
            1.55
        };

        // At most ten active players can reach one rebound; keep the hot-path candidate set on stack.
        let mut cands = [(0xFF, 0xFF, 0.0_f64, 0.0_f64); MAX_CCD_ACTORS];
        let mut cands_len = 0usize;
        let mut best_fallback: Option<(u8, u8, f64, f64)> = None;
        for team_idx in 0..2 {
            let is_off = (team_idx == 0 && prior_offense == CommandSide::Home)
                || (team_idx == 1 && prior_offense == CommandSide::Away);
            let offset = team_idx * 15;
            for p_pos in 0..5 {
                let slot = (team_idx * 5 + p_pos) as u8;
                let r_idx = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r_idx == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = (r_idx as usize) - offset;
                let p = &self.state.players[r_idx as usize];
                let snap = &self.teams[team_idx].players[rank];
                let hand_reach_z = (snap.physical.standing_reach_cm / 100.0) + p.z_m.max(0.35);
                let d2 = libm::hypot(p.x_m - bx, p.y_m - by);
                let d3 = libm::sqrt(d2 * d2 + (bz - 1.5) * (bz - 1.5));
                let cid = canonical_actor_id(self.canonical_team_ids[team_idx], rank);

                if d2 <= 2.25 && bz <= hand_reach_z + 0.25 && best_fallback.is_none_or(|b| d2 < b.3)
                {
                    best_fallback = Some((slot, cid, 1.0, d2));
                }

                if d2 > reach_lim || bz > hand_reach_z + 0.18 {
                    continue;
                }

                let boxout_disadv = is_off
                    && self.state.team_states[1 - team_idx]
                        .active_lineup_slots
                        .iter()
                        .copied()
                        .filter(|&r| r != ROSTER_IDX_NONE)
                        .any(|r| {
                            let defender = &self.state.players[usize::from(r)];
                            crate::physics::shot::wedged_between_ball_and_rebounder(
                                (p.x_m, p.y_m),
                                (defender.x_m, defender.y_m),
                                (bx, by),
                            )
                        });

                let reb_attr = if is_off {
                    snap.attributes[AttrIdx::OffensiveRebound]
                } else {
                    snap.attributes[AttrIdx::DefensiveRebound]
                };
                let vert = snap.attributes[AttrIdx::Vertical];
                let hustle = snap.attributes[AttrIdx::Hustle];
                let fat_pen = player_fatigue(p, &self.tunables);
                let w = compute_rebound_weight(
                    d2,
                    reb_attr,
                    vert,
                    hustle,
                    boxout_disadv,
                    fat_pen,
                    &self.tunables,
                );
                let w = if !is_off && p.action_state == PlayerActionState::BoxOut {
                    apply_badges_for_hook(w, 7, &snap.badge_indices, &self.badges)
                } else {
                    w
                };
                let w = if is_off && self.shot_kinematics.is_some() {
                    w * if boxout_disadv { 0.40 } else { 0.54 }
                } else {
                    w
                };
                assert!(
                    cands_len < MAX_CCD_ACTORS,
                    "rebound candidate capacity exceeded"
                );
                cands[cands_len] = (slot, cid, w.max(0.0), d3);
                cands_len += 1;
            }
        }
        if fiba_airball_control_pending
            && cands[..cands_len]
                .iter()
                .any(|candidate| (candidate.0 as usize) / 5 == prior_off_idx)
        {
            self.trigger_shot_clock_violation();
            return Ok(());
        }
        if cands_len == 0 {
            if self.state.scramble_ticks >= 26 {
                if let Some(fb) = best_fallback {
                    cands[cands_len] = fb;
                    cands_len += 1;
                }
            }
            if cands_len == 0 {
                if fiba_airball_control_pending {
                    self.trigger_shot_clock_violation();
                }
                return Ok(());
            }
        }
        cands[..cands_len].sort_unstable_by_key(|c| c.1);
        // Check loose-ball foul when opponents collide inside rebound pocket
        if fiba_airball_control_pending {
            let defensive_cand = cands[..cands_len]
                .iter()
                .any(|candidate| (candidate.0 as usize) / 5 != prior_off_idx);
            let offensive_cand = cands[..cands_len]
                .iter()
                .any(|candidate| (candidate.0 as usize) / 5 == prior_off_idx);
            if !defensive_cand || offensive_cand {
                // A contested rebound or an offensive recovery is not immediate, clear defensive control.
                self.trigger_shot_clock_violation();
                return Ok(());
            }
        }

        let candidates = &cands[..cands_len];
        let has_home_cand = candidates.iter().any(|c| c.0 < 5);
        let has_away_cand = candidates.iter().any(|c| c.0 >= 5);
        if has_home_cand && has_away_cand {
            let contact_cand = candidates
                .iter()
                .find(|c| self.state.slot_contact_timer_ds[c.0 as usize] > 0)
                .copied();
            if let Some((f_slot, f_cid, _, _)) = contact_cand {
                let u_lb = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    f_cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                if u_lb < 0.032 {
                    let off_t = (f_slot as usize) / 5;
                    let def_t = 1 - off_t;
                    let off_r =
                        self.state.team_states[off_t].active_lineup_slots[(f_slot as usize) % 5];
                    let opp_cand = candidates
                        .iter()
                        .find(|c| (c.0 as usize) / 5 == def_t)
                        .copied();
                    let opp_r = opp_cand
                        .map_or(self.state.team_states[def_t].active_lineup_slots[4], |c| {
                            self.state.team_states[def_t].active_lineup_slots[(c.0 as usize) % 5]
                        });
                    let f_side = if off_t == 0 {
                        CommandSide::Home
                    } else {
                        CommandSide::Away
                    };
                    let restart_sc = if f_side.opponent() == prior_offense && from_rim_or_ft {
                        compute_shot_clock_reset(
                            ShotClockScenario::ScrambleFoulOrOobKeepFrontcourt,
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        )
                    } else {
                        compute_shot_clock_reset(
                            ShotClockScenario::LiveStealOrDefRebound,
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        )
                    };
                    self.state.oob_spot_xy = [bx, by];
                    self.state.oob_is_endline = false;
                    let rid = self.state.next_ruling_id;
                    self.state.next_ruling_id += 1;
                    let call = RuleCallSnapshot {
                        rule_code: RuleCode::FOUL_LOOSE_BALL,
                        offending_side: f_side,
                        offender_roster_idx: off_r,
                        victim_roster_idx: Some(opp_r),
                        ball_in_frontcourt_at_call: true,
                        interruption_spot: InboundSpot::NearestToInterruption,
                        stoppage_sideline_side: CourtSideLine::from_y_m(by),
                        restart_shot_clock_ds: restart_sc,
                        foul_category: 0,
                        ..RuleCallSnapshot::default()
                    };
                    self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                    return Ok(());
                }
            }
        }

        let from_loose_pass = matches!(origin, ScrambleOrigin::FromLoosePass { .. });
        let u_tip = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            0xFF,
            RngPurpose::ReboundBounce,
        )?;
        if u_tip < self.tunables.resolution.rebound_tip_continue_prob
            && self.state.scramble_ticks < 9
            && bz > 1.35
        {
            if waiting_for_first_ft_touch {
                self.start_free_throw_rebound_game_clock();
            }
            if fiba_airball_control_pending {
                self.trigger_shot_clock_violation();
                return Ok(());
            }
            let tip_slot = candidates
                .iter()
                .min_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(core::cmp::Ordering::Equal))
                .map(|c| c.0)
                .unwrap_or(candidates[0].0);
            let tip_team = (tip_slot as usize) / 5;
            let tip_r =
                self.state.team_states[tip_team].active_lineup_slots[(tip_slot as usize) % 5];
            if tip_r != ROSTER_IDX_NONE && !from_loose_pass {
                let tp = &mut self.state.players[tip_r as usize];
                if tp.z_m <= 0.01 {
                    tp.vz_m_s = 2.5;
                }
                tp.action_state = PlayerActionState::ReboundJump;
                tp.action_timer_ds = 5;
            }
            self.state.ball.last_touched_by_slot = Some(tip_slot);
            self.state.ball.velocity_m_s[2] = 2.15;
            self.state.ball.velocity_m_s[0] *= 0.55;
            self.state.ball.velocity_m_s[1] += (u_tip - 0.15) * 1.4;
            return Ok(());
        }

        if let Some((win_slot, _)) = select_rebound_winner(
            candidates,
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
        )? {
            let win_team_idx = (win_slot as usize) / 5;
            let win_side = if win_team_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            };
            let is_off = win_side == prior_offense;
            if waiting_for_first_ft_touch {
                self.start_free_throw_rebound_game_clock();
            }
            if fiba_airball_control_pending && is_off {
                self.trigger_shot_clock_violation();
                return Ok(());
            }
            let win_r =
                self.state.team_states[win_team_idx].active_lineup_slots[(win_slot as usize) % 5];
            let win_attack_dir = crate::rules::attack_direction(self.state.quarter, win_team_idx);
            let (wx, wy, wz) = {
                let wp = &self.state.players[win_r as usize];
                (wp.x_m, wp.y_m, wp.z_m)
            };

            // Grounded rebounder stepping out-of-bounds triggers immediate VIO_OOB!
            if wz <= 0.02
                && (self.geom.is_out_of_bounds(wx, wy)
                    || self.state.players[win_r as usize].oob_reentry_pending)
            {
                self.state.ball.last_touched_by_slot = Some(win_slot);
                self.trigger_oob_violation(
                    wx,
                    wy,
                    Some(win_slot),
                    prior_offense,
                    from_rim_or_ft,
                    false,
                );
                return Ok(());
            }

            let loose_pass_offender = origin.passer_roster_idx().unwrap_or(0xFF);

            let scenario = if is_off && from_loose_pass {
                // A loose pass recovery is not a rebound: keep the current clock.
                ShotClockScenario::OffReboundNoRimAirballOrBlock
            } else if is_off {
                match origin {
                    ScrambleOrigin::FromNoRimMissOrBlock { .. } => {
                        ShotClockScenario::OffReboundNoRimAirballOrBlock
                    }
                    _ => ShotClockScenario::OffReboundAfterRimOrFtMiss,
                }
            } else {
                ShotClockScenario::LiveStealOrDefRebound
            };

            let new_sc = compute_shot_clock_reset(
                scenario,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            );

            // Check NBA Rule 7 §II-III: airball defense recovery after 24s expired
            if !is_off
                && matches!(origin, ScrambleOrigin::FromNoRimMissOrBlock { .. })
                && shot_clock_expired
                && !self
                    .ruleset
                    .clocks
                    .shot_clock_airball_defense_control_continues
            {
                self.trigger_shot_clock_violation();
                return Ok(());
            }

            if !is_off || !from_loose_pass {
                let gc_ds = self.state.game_clock_ds;
                set_clocks_exact_ds(&mut self.state, gc_ds, new_sc);
                self.state.shot_clock_running = new_sc.is_some();
            }
            self.state.possession_side = Some(win_side);
            if !is_off {
                self.reset_possession_epoch();
                self.record_defense_possession_outcome(win_team_idx, 1 - win_team_idx, 0);
                if from_loose_pass {
                    self.start_offensive_possession(win_team_idx, false, true);
                }
            } else {
                self.state.play_phase_idx[win_team_idx] = 0;
                self.state.play_phase_elapsed_ds[win_team_idx] = 0;
                self.state.play_screen_contact_ds[win_team_idx] = 0;
                self.state.transition_window_ds[win_team_idx] = 0;
                self.state.ball.last_passer_roster_idx = None;
            }
            self.state.game_phase = GamePhase::LiveBall;
            self.state.ball.ball_state = BallState::Held;
            self.state.ball.owner_slot = Some(win_slot);
            self.state.ball.last_touched_by_slot = Some(win_slot);
            self.state.ball.last_team_control_side = Some(win_side);
            {
                let wp = &mut self.state.players[win_r as usize];
                if !from_loose_pass && bz > 2.05 && wp.z_m <= 0.01 && wp.vz_m_s <= 0.0 {
                    wp.vz_m_s = 2.6;
                }
                let made_aerial_rebound = !from_loose_pass && (wp.z_m > 0.02 || wp.vz_m_s > 0.0);
                wp.action_state = if made_aerial_rebound {
                    PlayerActionState::ReboundJump
                } else {
                    PlayerActionState::Catch
                };
                wp.action_timer_ds = 5;
                wp.feet_set_ticks = 0;
                wp.dribbles_since_catch = 0;
                wp.caught_ball_inside_ldb = self.geom.is_in_ldb(wx, wy, win_attack_dir);
                wp.footwork = footwork_for_catch(
                    wp.z_m > 0.02 || wp.vz_m_s > 0.0,
                    self.state.sim_tick,
                    self.state.game_clock_ds,
                );
            };
            self.state.scramble_ticks = 0;
            // 捕获瞬间保留球的连续物理位置；下一拍持球手部同步再跟随球员身体。
            self.state.ball.position_m = [bx, by, bz];
            self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
            self.state.ball_in_frontcourt =
                self.player_control_is_in_frontcourt(win_team_idx, win_r, bx);
            self.state.backcourt_8s_timer_ds = 0;
            self.state.scramble_origin = None;
            if from_loose_pass {
                // Temporary bad-pass attribution must not leak into assist attribution.
                self.state.ball.last_passer_roster_idx = None;
            }
            self.refresh_live_ball_03s_restriction(matches!(
                origin,
                ScrambleOrigin::FromFreeThrowMiss { .. }
            ));
            // A defensive board starts a new offense only after live control is committed.
            if !is_off && !from_loose_pass {
                self.start_offensive_possession(win_team_idx, false, true);
            }

            let sc_wire = match (is_off, origin) {
                (true, ScrambleOrigin::FromNoRimMissOrBlock { .. })
                | (true, ScrambleOrigin::FromLoosePass { .. }) => 0xFFFE,
                _ => encode_shot_clock_opt(self.state.shot_clock_ds),
            };
            let no_rebound_stat = from_loose_pass;
            let loose_pass_defensive_recovery = !is_off && from_loose_pass;

            if loose_pass_defensive_recovery {
                self.push_event(GameRecordEventPayload::TurnoverCommitted {
                    offender_roster_idx: loose_pass_offender,
                    team_side: prior_off_idx as u8,
                    turnover_rule_code: RuleCode::NONE as u16,
                    stealer_roster_idx: 0xFF,
                    is_live_steal: 0,
                });
            } else if !no_rebound_stat {
                self.push_event(GameRecordEventPayload::ReboundSecured {
                    rebounder_roster_idx: win_r,
                    rebound_team: win_team_idx as u8,
                    is_offensive: if is_off { 1 } else { 0 },
                    is_deadball_team_reb: 0,
                    scramble_origin: origin.tag(),
                    new_shot_clock_ds: sc_wire,
                });
            }

            if is_off {
                // 同一回合内重新拿到控制（进攻篮板、救回散球）不是新的回合：不发
                // PossessionEstablished（ISS-013），新的进攻计时由 ReboundSecured 携带。
                // 若救回者正是传球的接球目标，记为险些失手的传球完成。
                if from_loose_pass
                    && self.intent.loose_pass_target == Some(win_r)
                    && loose_pass_offender != win_r
                {
                    self.push_event(GameRecordEventPayload::PassCompleted {
                        passer_roster_idx: loose_pass_offender,
                        catcher_roster_idx: win_r,
                        bobbled_recovered: 1,
                    });
                }
            } else {
                self.push_event(GameRecordEventPayload::PossessionEstablished {
                    possession_id: self.state.possession_id,
                    side: win_team_idx as u8,
                    handler_roster_idx: win_r,
                    trigger_kind: if loose_pass_defensive_recovery { 3 } else { 2 },
                    new_shot_clock_ds: sc_wire,
                });
            }
            self.intent.loose_pass_target = None;
        }
        Ok(())
    }

    /// 记录一次延后投篮犯规：投篮动作已启动但球尚未离手时，防守人接触投篮人
    /// （NBA Rule 4 §XI / Case Book 51、54；FIBA Art. 15.1.2–15.1.5、OBRI 15-4/15-7）。
    /// 犯规在飞行结算时按命中与否转成 `1` 次或 `2/3` 次罚球，两表在犯规瞬间停止。
    fn record_deferred_shooting_foul(
        &mut self,
        off_idx: usize,
        shooter_r: u8,
        defender_r: u8,
        shooter_xy: (f64, f64),
    ) {
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_SHOOTING,
            offending_side: def_side,
            offender_roster_idx: defender_r,
            victim_roster_idx: Some(shooter_r),
            points_if_made: 0,
            ft_count: 0,
            is_shooting_foul: true,
            in_shooting_motion_before_whistle: true,
            foul_occurred_after_shooting_motion_started: true,
            whistle_after_shooting_motion_started: true,
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::FrontcourtSideline28ft,
            stoppage_sideline_side: CourtSideLine::from_y_m(shooter_xy.1),
            restart_shot_clock_ds: Some(self.ruleset.clocks.reset_shot_clock_ds),
            foul_category: 0,
            ..RuleCallSnapshot::default()
        };
        let Some(mut pending) = self.state.ball.pending_release else {
            return;
        };
        if pending.deferred_foul.is_some() {
            return;
        }
        pending.deferred_foul = Some(DeferredShotFoul {
            call,
            whistle_tick: self.state.sim_tick,
            whistle_game_clock_ds: self.state.game_clock_ds,
        });
        self.state.ball.pending_release = Some(pending);
        // 鸣哨即停表：两表在犯规瞬间停止，罚球数于投篮终结时确定。
        self.state.game_clock_running = false;
        self.state.shot_clock_running = false;
    }

    /// Inadvertent whistle (Rule 6 §V(a)(8)): play stops with no infraction; the
    /// team in control keeps the ball and its shot clock, a loose ball goes to a
    /// center-circle jump ball (NBA) or the arrow (FIBA) at the commit point.
    fn inadvertent_whistle_fires(&mut self) -> Result<bool, RngBudgetExceeded> {
        let forced = self.debug_referee_override == Some(RefereeOverride::InadvertentWhistle);
        let u = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            0xFF,
            RngPurpose::RefereeNoise,
        )?;
        if !forced && u >= INADVERTENT_WHISTLE_PROB_PER_LIVE_TICK {
            return Ok(false);
        }
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        self.state.oob_spot_xy = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        self.state.oob_is_endline = false;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::WHISTLE_INADVERTENT,
            offending_side: CommandSide::System,
            offender_roster_idx: ROSTER_IDX_NONE,
            victim_roster_idx: None,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(self.state.ball.position_m[1]),
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
        Ok(true)
    }

    /// Flopping: body contact on the ball handler that drew no call (reached only
    /// after every contact-foul roll declined) is sold as a foul; the handler's
    /// team is assessed a technical foul (one free throw, no personal foul,
    /// possession unchanged).
    fn flopping_fires(&mut self, contact_pairs: &[(u8, u8)]) -> Result<bool, RngBudgetExceeded> {
        let Some(handler_slot) = self.state.ball.owner_slot else {
            return Ok(false);
        };
        let marginal_contact = contact_pairs
            .iter()
            .any(|&(a, b)| a == handler_slot || b == handler_slot);
        if !marginal_contact {
            return Ok(false);
        }
        let forced = self.debug_referee_override == Some(RefereeOverride::Flopping);
        let u = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            0x0F,
            RngPurpose::RefereeNoise,
        )?;
        if !forced && u >= FLOPPING_PROB_PER_UNCALLED_CONTACT {
            return Ok(false);
        }
        let handler_r = self.state.team_states[usize::from(handler_slot) / 5].active_lineup_slots
            [usize::from(handler_slot) % 5];
        if handler_r == ROSTER_IDX_NONE {
            return Ok(false);
        }
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        self.state.oob_spot_xy = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        self.state.oob_is_endline = false;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_TECH_FLOPPING,
            offending_side: if usize::from(handler_slot) / 5 == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            },
            offender_roster_idx: handler_r,
            victim_roster_idx: None,
            ft_count: 1,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(self.state.ball.position_m[1]),
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
        Ok(true)
    }

    fn evaluate_live_contact_fouls(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        contact_pairs: &[(u8, u8)],
    ) -> Result<bool, RngBudgetExceeded> {
        if contact_pairs.is_empty() {
            return Ok(false);
        }
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let owner_slot_opt = self.state.ball.owner_slot;
        let is_nba = self.ruleset.fouls.goaltend_mode == 0;

        // Sort contact pairs deterministically in a fixed-capacity scratch array.
        let mut sorted = [(u8::MAX, u8::MAX, u8::MAX); MAX_CONTACT_PAIRS_PER_TICK];
        let mut sorted_len = 0usize;
        for &(sa, sb) in contact_pairs {
            let ta = usize::from(sa) / 5;
            let tb = usize::from(sb) / 5;
            if ta == tb {
                continue;
            }
            let (off_s, def_s) = if ta == off_idx { (sa, sb) } else { (sb, sa) };
            let dr = self.state.team_states[def_idx].active_lineup_slots[usize::from(def_s % 5)];
            if dr == ROSTER_IDX_NONE {
                continue;
            }
            let d_rank = (dr as usize).saturating_sub(def_idx * 15);
            let d_cid = canonical_actor_id(self.canonical_team_ids[def_idx], d_rank);
            sorted[sorted_len] = (off_s, def_s, d_cid);
            sorted_len += 1;
        }
        sorted[..sorted_len].sort_unstable_by_key(|x| x.2);

        for &(off_s, def_s, d_cid) in &sorted[..sorted_len] {
            let off_s = usize::from(off_s);
            let def_s = usize::from(def_s);
            let or_idx = self.state.team_states[off_idx].active_lineup_slots[off_s % 5];
            let dr_idx = self.state.team_states[def_idx].active_lineup_slots[def_s % 5];
            if or_idx == ROSTER_IDX_NONE || dr_idx == ROSTER_IDX_NONE {
                continue;
            }
            let op = self.state.players[or_idx as usize];
            let dp = self.state.players[dr_idx as usize];
            let o_spd = libm::hypot(op.vx_m_s, op.vy_m_s);

            // 投篮动作已启动（NBA Rule 4 §XI / FIBA Art. 15.1.2–15.1.3）：此后防守人接触投篮人
            // 一律按投篮犯规处理，并让该次投篮延续至飞行结算（OBRI 15-4/15-7：罚球数与命中与否
            // 在投篮终结时确定）。仅当防守人已建立合法防守位置（构成进攻撞人）时仍按撞人处理。
            // `GroundPrep` 不单凭 `pending_release` 转为投篮犯规；`AirRise` 与历史无 `SHL1`
            // 前摇检查点（`ShotPhase::None`）沿用既有投篮动作判罚语义。
            let shooting_motion_started = self.player_has_pending_shot(or_idx)
                && self.state.shot_lifecycle.phase != ShotPhase::GroundPrep;
            if owner_slot_opt == Some(off_s as u8) && shooting_motion_started {
                let has_lgp = dp
                    .lgp_established_tick
                    .is_some_and(|t| self.state.sim_tick.saturating_sub(t) >= 2);
                let charge_legal_position = has_lgp
                    && charge_contact_is_legal(
                        ChargeAttacker {
                            xy: (op.x_m, op.y_m),
                            velocity: (op.vx_m_s, op.vy_m_s),
                            jump_tick: op.footwork.jump_tick,
                        },
                        ChargeDefender {
                            xy: (dp.x_m, dp.y_m),
                            velocity: (dp.vx_m_s, dp.vy_m_s),
                            facing_rad: dp.facing_rad,
                            lgp_established_tick: dp.lgp_established_tick,
                        },
                        self.state.sim_tick,
                    );
                if !charge_legal_position {
                    let already_called = self
                        .state
                        .ball
                        .pending_release
                        .is_some_and(|pending| pending.deferred_foul.is_some());
                    if !already_called {
                        let o_rank = (or_idx as usize).saturating_sub(off_idx * 15);
                        let d_rank = (dr_idx as usize).saturating_sub(def_idx * 15);
                        let draw_foul = self.teams[off_idx]
                            .players
                            .get(o_rank)
                            .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::DrawFoul]));
                        let def_interior = self.teams[def_idx]
                            .players
                            .get(d_rank)
                            .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::InteriorDefense]));
                        let contact_dist = libm::hypot(op.x_m - dp.x_m, op.y_m - dp.y_m);
                        let p_shoot_foul = shooting_motion_foul_probability(
                            self.tunables.referee.shooting_foul_contact_base,
                            draw_foul,
                            def_interior,
                            contact_dist,
                        );
                        let u = sample_u53_checked(
                            self.philox_key,
                            self.state.possession_id,
                            self.state.possession_tick,
                            &mut self.state.rng_sample_counters.0,
                            d_cid,
                            RngPurpose::ContactAndFoulRoll,
                        )?;
                        let in_gray_zone = self.decision_router.has_custom_referee_provider()
                            || (p_shoot_foul > 0.04
                                && u >= p_shoot_foul * 0.65
                                && u <= p_shoot_foul * 1.35);
                        let call_shoot_foul = if in_gray_zone {
                            let view_conf = self.compute_referee_view_confidence(op.x_m, op.y_m);
                            let intensity = (p_shoot_foul / 0.35).clamp(0.15, 0.95);
                            let gz_ev = self::referee_decision::GrayZoneContactEvent::new(
                                self.state.sim_tick,
                                &self.referee_profile,
                                self::referee_decision::GrayZoneKind::ShootingContact,
                                or_idx,
                                dr_idx,
                                intensity,
                                view_conf,
                                def_idx,
                            );
                            self.adjudicate_gray_zone(&gz_ev)
                                == self::referee_decision::RefereeVerdict::ShootingFoul
                        } else {
                            u < p_shoot_foul
                        };
                        if call_shoot_foul {
                            self.record_deferred_shooting_foul(
                                off_idx,
                                or_idx,
                                dr_idx,
                                (op.x_m, op.y_m),
                            );
                        }
                    }
                    // 投篮动作已启动且防守人未建立合法防守位置：不再判阻挡，
                    // 命中与否在投篮终结时确定（OBRI 15-4/15-7）。
                    continue;
                }
                // 防守人已建立合法防守位置：仍按进攻撞人 / 阻挡分支处理。
            }

            // 1. Illegal moving screen (`SetScreen` while still moving > 0.75 m/s)
            if op.action_state == PlayerActionState::SetScreen
                && (o_spd > 0.75 || self.moving_screen_attempt[off_s])
            {
                let o_rank = (or_idx as usize).saturating_sub(off_idx * 15);
                let scr_attr = self.teams[off_idx]
                    .players
                    .get(o_rank)
                    .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::ScreenSetting]));
                let p_ill = (0.025 * (1.25 - scr_attr / 99.0)).clamp(0.008, 0.036);
                let u = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    d_cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                let forced = self.debug_referee_override == Some(RefereeOverride::MovingScreen);
                let screen_gray_zone = !forced
                    && (self.decision_router.has_custom_referee_provider()
                        || (u >= p_ill * 0.65 && u <= p_ill * 1.35));
                let call_illegal_screen = if forced {
                    true
                } else if screen_gray_zone {
                    let view_conf = self.compute_referee_view_confidence(op.x_m, op.y_m);
                    let intensity = ((o_spd - 0.5) / 1.5).clamp(0.2, 0.95);
                    let gz_ev = self::referee_decision::GrayZoneContactEvent::new(
                        self.state.sim_tick,
                        &self.referee_profile,
                        self::referee_decision::GrayZoneKind::MovingScreen,
                        or_idx,
                        dr_idx,
                        intensity,
                        view_conf,
                        off_idx,
                    );
                    self.adjudicate_gray_zone(&gz_ev)
                        == self::referee_decision::RefereeVerdict::IllegalScreen
                } else {
                    u < p_ill
                };
                if call_illegal_screen {
                    if forced {
                        self.debug_referee_override = None;
                    }
                    self.record_defense_possession_outcome(def_idx, off_idx, 0);
                    self.push_event(GameRecordEventPayload::TurnoverCommitted {
                        offender_roster_idx: or_idx,
                        team_side: off_idx as u8,
                        turnover_rule_code: RuleCode::FOUL_ILLEGAL_SCREEN as u16,
                        stealer_roster_idx: 0xFF,
                        is_live_steal: 0,
                    });
                    self.state.oob_spot_xy = [op.x_m, op.y_m];
                    self.state.oob_is_endline = false;
                    let rid = self.state.next_ruling_id;
                    self.state.next_ruling_id += 1;
                    let call = RuleCallSnapshot {
                        rule_code: RuleCode::FOUL_ILLEGAL_SCREEN,
                        offending_side: off_side,
                        offender_roster_idx: or_idx,
                        victim_roster_idx: Some(dr_idx),
                        ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                        interruption_spot: InboundSpot::NearestToInterruption,
                        stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                        restart_shot_clock_ds: compute_shot_clock_reset(
                            if (op.x_m * (-attack_dir)) > 0.0 {
                                ShotClockScenario::TurnoverOpponentToOwnFrontcourt
                            } else {
                                ShotClockScenario::TurnoverOpponentToOwnBackcourt
                            },
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        ),
                        foul_category: 0,
                        ..RuleCallSnapshot::default()
                    };
                    self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                    return Ok(true);
                }
            }

            // 2. Drive contact: LGP Charge vs Blocking Foul (respecting NBA RA/LDB & FIBA NCSC)
            if owner_slot_opt == Some(off_s as u8)
                && charge_contact_candidate(op.action_state, o_spd, op.z_m, op.vz_m_s)
            {
                let has_lgp = dp
                    .lgp_established_tick
                    .is_some_and(|t| self.state.sim_tick.saturating_sub(t) >= 2);
                let charge_legal_position = has_lgp
                    && charge_contact_is_legal(
                        ChargeAttacker {
                            xy: (op.x_m, op.y_m),
                            velocity: (op.vx_m_s, op.vy_m_s),
                            jump_tick: op.footwork.jump_tick,
                        },
                        ChargeDefender {
                            xy: (dp.x_m, dp.y_m),
                            velocity: (dp.vx_m_s, dp.vy_m_s),
                            facing_rad: dp.facing_rad,
                            lgp_established_tick: dp.lgp_established_tick,
                        },
                        self.state.sim_tick,
                    );
                let defender_rank = usize::from(dr_idx) % 15;
                let defender_radius = self.teams[def_idx].players[defender_rank]
                    .physical
                    .collision_radius_m();
                // The NBA arc test uses foot/cylinder geometry in either state; FIBA NCSC
                // separately requires grounded contact with the marked semi-circle.
                let defender_projected_foot_in_ra = player_has_foot_in_restricted_area(
                    &self.geom,
                    (dp.x_m, dp.y_m),
                    dp.facing_rad,
                    defender_radius * 0.8,
                    attack_dir,
                );
                let defender_foot_in_contact =
                    defender_projected_foot_in_ra && dp.z_m <= 0.02 && dp.vz_m_s <= 0.0;
                let attacker_airborne = op.z_m > 0.02 || op.vz_m_s > 0.05;
                let attacker_shooting_or_passing = matches!(
                    op.action_state,
                    PlayerActionState::ShootJumper
                        | PlayerActionState::Layup
                        | PlayerActionState::Dunk
                        | PlayerActionState::Pass
                );
                let is_primary_defender =
                    usize::from(self.state.defense_plans[def_idx].matchups()[def_s % 5])
                        == off_s % 5;
                let defender_had_legal_guard_before_jump =
                    dp.lgp_established_tick.is_some_and(|lgp_tick| {
                        op.footwork
                            .jump_tick
                            .is_none_or(|jump_tick| lgp_tick < jump_tick)
                    });
                let defender_vertical_shot_contest = defender_is_vertical_shot_contest(
                    attacker_airborne,
                    attacker_shooting_or_passing,
                    dp.z_m > 0.02 || dp.vz_m_s > 0.05,
                    dp.action_state,
                    libm::hypot(dp.vx_m_s, dp.vy_m_s),
                    defender_had_legal_guard_before_jump,
                );
                let nba_ra_forbids_charge = is_nba
                    && nba_restricted_area_forbids_charge(
                        is_primary_defender,
                        defender_projected_foot_in_ra,
                        op.caught_ball_inside_ldb,
                        attacker_path_direct_to_rim(
                            (op.x_m, op.y_m),
                            (op.vx_m_s, op.vy_m_s),
                            self.geom.rim_xy(attack_dir),
                        ),
                    );
                let to_rim = (
                    self.geom.rim_xy(attack_dir).0 - op.x_m,
                    self.geom.rim_xy(attack_dir).1 - op.y_m,
                );
                let attacker_speed = libm::hypot(op.vx_m_s, op.vy_m_s);
                let rim_distance = libm::hypot(to_rim.0, to_rim.1);
                let attacking_into_ncsc =
                    self.geom.is_in_restricted_area(op.x_m, op.y_m, attack_dir)
                        && attacker_speed > 0.5
                        && rim_distance > 1.0e-6
                        && (op.vx_m_s * to_rim.0 + op.vy_m_s * to_rim.1)
                            / (attacker_speed * rim_distance)
                            > 0.0;
                let fiba_ncsc_suppresses_charge = !is_nba
                    && fiba_ncsc_suppresses_charge(
                        defender_foot_in_contact,
                        owner_slot_opt == Some(off_s as u8),
                        attacker_airborne,
                        attacker_shooting_or_passing,
                        attacking_into_ncsc,
                    );
                let restricted_area_blocks_charge =
                    nba_ra_forbids_charge || fiba_ncsc_suppresses_charge;
                let play_on_vertical_or_ncsc = (fiba_ncsc_suppresses_charge
                    && charge_legal_position)
                    || (nba_ra_forbids_charge && defender_vertical_shot_contest);
                if charge_legal_position && !restricted_area_blocks_charge {
                    let u = sample_u53_checked(
                        self.philox_key,
                        self.state.possession_id,
                        self.state.possession_tick,
                        &mut self.state.rng_sample_counters.0,
                        d_cid,
                        RngPurpose::ContactAndFoulRoll,
                    )?;
                    let p_charge = (self.tunables.referee.charge_block_contact_scale * 0.157)
                        .clamp(0.0, 1.0);
                    let in_charge_gray_zone = self.decision_router.has_custom_referee_provider()
                        || (p_charge > 0.03 && u >= p_charge * 0.55 && u <= p_charge * 1.45);
                    let call_charge = if in_charge_gray_zone {
                        let contact_xy = [(op.x_m + dp.x_m) * 0.5, (op.y_m + dp.y_m) * 0.5];
                        let view_conf =
                            self.compute_referee_view_confidence(contact_xy[0], contact_xy[1]);
                        let intensity = (p_charge / 0.22).clamp(0.20, 0.95);
                        let gz_ev = referee_decision::GrayZoneContactEvent::new(
                            self.state.sim_tick,
                            &self.referee_profile,
                            referee_decision::GrayZoneKind::BlockOrCharge,
                            or_idx,
                            dr_idx,
                            intensity,
                            view_conf,
                            off_idx,
                        );
                        self.adjudicate_gray_zone(&gz_ev)
                            == referee_decision::RefereeVerdict::ChargeFoul
                    } else {
                        u < p_charge
                    };
                    if call_charge {
                        self.record_defense_possession_outcome(def_idx, off_idx, 0);
                        self.push_event(GameRecordEventPayload::TurnoverCommitted {
                            offender_roster_idx: or_idx,
                            team_side: off_idx as u8,
                            turnover_rule_code: RuleCode::FOUL_CHARGE as u16,
                            stealer_roster_idx: 0xFF,
                            is_live_steal: 0,
                        });
                        self.state.oob_spot_xy = [op.x_m, op.y_m];
                        self.state.oob_is_endline = false;
                        let rid = self.state.next_ruling_id;
                        self.state.next_ruling_id += 1;
                        let call = RuleCallSnapshot {
                            rule_code: RuleCode::FOUL_CHARGE,
                            offending_side: off_side,
                            offender_roster_idx: or_idx,
                            victim_roster_idx: Some(dr_idx),
                            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                            interruption_spot: InboundSpot::NearestToInterruption,
                            stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                            restart_shot_clock_ds: compute_shot_clock_reset(
                                if (op.x_m * (-attack_dir)) > 0.0 {
                                    ShotClockScenario::TurnoverOpponentToOwnFrontcourt
                                } else {
                                    ShotClockScenario::TurnoverOpponentToOwnBackcourt
                                },
                                self.state.shot_clock_ds,
                                self.state.game_clock_ds,
                                &self.ruleset,
                            ),
                            foul_category: 0,
                            ..RuleCallSnapshot::default()
                        };
                        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                        return Ok(true);
                    }
                } else if play_on_vertical_or_ncsc {
                    // NBA verticality and FIBA Art. 33.10 suppress the charge outcome only
                    // when the defender has maintained a legal guarding position; legal defense
                    // is not automatically a block either.
                    continue;
                } else if !charge_legal_position || nba_ra_forbids_charge {
                    let o_rank = (or_idx as usize).saturating_sub(off_idx * 15);
                    let draw_foul = self.teams[off_idx]
                        .players
                        .get(o_rank)
                        .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::DrawFoul]));
                    let fatigue = player_fatigue(&dp, &self.tunables);
                    let p_block = (self.tunables.referee.charge_block_contact_scale
                        * (0.257 + 0.171 * (draw_foul / 99.0) + 0.12 * fatigue))
                        .clamp(0.0, 0.20);
                    let u = sample_u53_checked(
                        self.philox_key,
                        self.state.possession_id,
                        self.state.possession_tick,
                        &mut self.state.rng_sample_counters.0,
                        d_cid,
                        RngPurpose::ContactAndFoulRoll,
                    )?;
                    let in_block_gray_zone = self.decision_router.has_custom_referee_provider()
                        || (p_block > 0.04 && u >= p_block * 0.60 && u <= p_block * 1.40);
                    let call_block = if in_block_gray_zone {
                        let contact_xy = [(op.x_m + dp.x_m) * 0.5, (op.y_m + dp.y_m) * 0.5];
                        let view_conf =
                            self.compute_referee_view_confidence(contact_xy[0], contact_xy[1]);
                        let intensity = (p_block / 0.25).clamp(0.20, 0.95);
                        let gz_ev = referee_decision::GrayZoneContactEvent::new(
                            self.state.sim_tick,
                            &self.referee_profile,
                            referee_decision::GrayZoneKind::BlockOrCharge,
                            or_idx,
                            dr_idx,
                            intensity,
                            view_conf,
                            def_idx,
                        );
                        self.adjudicate_gray_zone(&gz_ev)
                            == referee_decision::RefereeVerdict::BlockFoul
                    } else {
                        u < p_block
                    };
                    if call_block {
                        let restart_sc = compute_shot_clock_reset(
                            if self.state.ball_in_frontcourt {
                                ShotClockScenario::OffenseFrontcourtNonShotDefFoul
                            } else {
                                ShotClockScenario::OffenseBackcourtRetain {
                                    is_foul_or_kick: true,
                                }
                            },
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        );
                        self.state.oob_spot_xy = [op.x_m, op.y_m];
                        self.state.oob_is_endline = false;
                        let rid = self.state.next_ruling_id;
                        self.state.next_ruling_id += 1;
                        let call = RuleCallSnapshot {
                            rule_code: RuleCode::FOUL_BLOCKING,
                            offending_side: def_side,
                            offender_roster_idx: dr_idx,
                            victim_roster_idx: Some(or_idx),
                            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                            interruption_spot: InboundSpot::NearestToInterruption,
                            stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                            restart_shot_clock_ds: restart_sc,
                            foul_category: 0,
                            ..RuleCallSnapshot::default()
                        };
                        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    pub(super) fn active_play_graph(&self, off_idx: usize) -> Option<&CompiledPlaybookGraphV2> {
        let play_id = self.state.active_play_id[off_idx];
        self.playbook_graphs
            .iter()
            .find(|graph| graph.play_id == play_id)
    }

    pub(super) fn active_play_graph_node(&self, off_idx: usize) -> Option<&CompiledPlayNodeV2> {
        let node_id = self.state.play_phase_idx[off_idx];
        self.active_play_graph(off_idx)?
            .nodes
            .iter()
            .find(|node| node.node_id == node_id)
    }

    pub(super) fn active_play_graph_action(
        &self,
        off_idx: usize,
        player_pos: usize,
    ) -> Option<CompiledActionV2> {
        let role_idx = self.state.slot_bindings[off_idx].role_for_slot_or_default(player_pos);
        self.active_play_graph_node(off_idx)
            .map(|node| node.actions[role_idx])
    }

    pub(super) fn active_play_phase(&self, off_idx: usize) -> Option<CompiledPlayPhase> {
        if let Some(node) = self.active_play_graph_node(off_idx) {
            return Some(CompiledPlayPhase {
                base_epv: 1.0,
                max_duration_ds: node.max_duration_ds,
                exit_trigger_kind: PhaseExitTriggerKind::TimerFallbackOnly,
                exit_target_role: 0,
                exit_fallback_ds: node.max_duration_ds,
                actions: node.actions.map(CompiledActionV2::as_legacy_action),
            });
        }
        let play_id = self.state.active_play_id[off_idx];
        let play = self.playbooks.iter().find(|play| play.play_id == play_id)?;
        let phase_index = usize::from(self.state.play_phase_idx[off_idx])
            .min(play.phases.len().saturating_sub(1));
        play.phases.get(phase_index).copied()
    }

    /// Locate the live on-ball screen of a graph node. The ball handler's
    /// playbook role is the role bound to the handler's lineup position, so a
    /// screen whose `target_role` is that role is the ball screen; the role
    /// performing the screen supplies the screener position.
    fn graph_screen_positions(
        &self,
        off_idx: usize,
        node: &CompiledPlayNodeV2,
    ) -> Option<((f64, f64), (f64, f64))> {
        let owner_slot = self.state.ball.owner_slot?;
        if usize::from(owner_slot) / 5 != off_idx {
            return None;
        }
        let handler_pos = usize::from(owner_slot) % 5;
        let handler_r = self.state.team_states[off_idx].active_lineup_slots[handler_pos];
        if handler_r == ROSTER_IDX_NONE {
            return None;
        }
        let handler_role = self.state.slot_bindings[off_idx].role_for_slot(handler_pos)?;
        let handler = &self.state.players[usize::from(handler_r)];
        for (role, action) in node.actions.iter().enumerate() {
            if !matches!(
                action.action_kind,
                PlayActionKindV2::SetScreen
                    | PlayActionKindV2::GhostScreen
                    | PlayActionKindV2::GortatSeal
            ) {
                continue;
            }
            if usize::from(action.target_role).min(4) != handler_role {
                continue;
            }
            // An unassigned role has no screener on court: this screen edge cannot
            // be evaluated, so skip it instead of indexing past the lineup.
            let Some(screen_pos) = self.state.slot_bindings[off_idx].slot_for_role(role) else {
                continue;
            };
            let screen_r = self.state.team_states[off_idx].active_lineup_slots[screen_pos];
            if screen_r == ROSTER_IDX_NONE {
                continue;
            }
            let screen = &self.state.players[usize::from(screen_r)];
            return Some(((handler.x_m, handler.y_m), (screen.x_m, screen.y_m)));
        }
        None
    }

    /// The lineup slot bound to a playbook role, or `None` when that role is
    /// unassigned (`0xFF`). Short-handed lineups legitimately leave roles open,
    /// so every consumer must skip them rather than index past the lineup or
    /// fold them onto another slot.
    fn bound_role_slot(&self, off_idx: usize, role: usize) -> Option<u8> {
        self.state.slot_bindings[off_idx]
            .slot_for_role(role)
            .map(|slot| slot as u8)
    }

    fn graph_condition_matches(
        &self,
        off_idx: usize,
        def_idx: usize,
        node: &CompiledPlayNodeV2,
        condition: PlayEdgeConditionV2,
        elapsed_ds: u16,
    ) -> bool {
        match condition {
            PlayEdgeConditionV2::Always => true,
            PlayEdgeConditionV2::AfterDs { ds } => elapsed_ds >= ds,
            PlayEdgeConditionV2::ScreenReady => self.state.screen_ready_ticks[off_idx] >= 2,
            PlayEdgeConditionV2::PassCompletedToRole { role } => {
                // An unassigned role has no receiver, so the edge cannot be met.
                let Some(target_slot) = self.bound_role_slot(off_idx, usize::from(role)) else {
                    return false;
                };
                let target_pos = usize::from(target_slot);
                let owner_matches = self.state.ball.owner_slot.is_some_and(|slot| {
                    usize::from(slot) / 5 == off_idx && usize::from(slot) % 5 == target_pos
                });
                owner_matches
                    && self.state.ball.last_pass_completed_tick != 0
                    && self
                        .state
                        .sim_tick
                        .saturating_sub(self.state.ball.last_pass_completed_tick)
                        <= 1
            }
            PlayEdgeConditionV2::ObservedCoverage { coverage } => {
                let Some((handler, screen)) = self.graph_screen_positions(off_idx, node) else {
                    return false;
                };
                let defenders = core::array::from_fn(|position| {
                    let roster = self.state.team_states[def_idx].active_lineup_slots[position];
                    (roster != ROSTER_IDX_NONE).then(|| {
                        let player = &self.state.players[usize::from(roster)];
                        (player.x_m, player.y_m)
                    })
                });
                crate::tactics::observe_pnr_coverage(
                    handler,
                    screen,
                    &defenders,
                    crate::rules::attack_direction(self.state.quarter, off_idx),
                ) == Some(coverage)
            }
            PlayEdgeConditionV2::TargetAdvantage {
                role,
                min_separation_m,
            } => {
                // An unassigned role has no target player, so the edge cannot be met.
                let Some(target_slot) = self.bound_role_slot(off_idx, usize::from(role)) else {
                    return false;
                };
                let target_pos = usize::from(target_slot);
                let roster = self.state.team_states[off_idx].active_lineup_slots[target_pos];
                if roster == ROSTER_IDX_NONE {
                    return false;
                }
                let target = &self.state.players[usize::from(roster)];
                self.state.team_states[def_idx]
                    .active_lineup_slots
                    .iter()
                    .copied()
                    .filter(|&defender| defender != ROSTER_IDX_NONE)
                    .map(|defender| {
                        let player = &self.state.players[usize::from(defender)];
                        libm::hypot(player.x_m - target.x_m, player.y_m - target.y_m)
                    })
                    .fold(f64::INFINITY, f64::min)
                    >= min_separation_m
            }
            PlayEdgeConditionV2::DefenderOverplaysScreen {
                side_tag,
                min_cosine,
            } => {
                let Some((handler, screen)) = self.graph_screen_positions(off_idx, node) else {
                    return false;
                };
                if side_tag != 0
                    && ((side_tag == 1 && screen.1 < handler.1)
                        || (side_tag == 2 && screen.1 >= handler.1))
                {
                    return false;
                }
                let screen_vec = (screen.0 - handler.0, screen.1 - handler.1);
                let screen_len = libm::hypot(screen_vec.0, screen_vec.1);
                if screen_len <= 1.0e-6 {
                    return false;
                }
                let nearest = self.state.team_states[def_idx]
                    .active_lineup_slots
                    .iter()
                    .copied()
                    .filter(|&defender| defender != ROSTER_IDX_NONE)
                    .map(|defender| {
                        let player = &self.state.players[usize::from(defender)];
                        (
                            libm::hypot(player.x_m - handler.0, player.y_m - handler.1),
                            player.x_m,
                            player.y_m,
                        )
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let Some((distance, defender_x, defender_y)) = nearest else {
                    return false;
                };
                if distance <= 1.0e-6 {
                    return false;
                }
                let projection = ((defender_x - handler.0) * screen_vec.0
                    + (defender_y - handler.1) * screen_vec.1)
                    / (distance * screen_len);
                projection >= min_cosine
            }
        }
    }

    fn advance_playbook_graph(&mut self, off_idx: usize, def_idx: usize) -> Option<(u8, bool)> {
        let node_id = self.state.play_phase_idx[off_idx];
        let elapsed = self.state.play_phase_elapsed_ds[off_idx];
        let observation = self.team_policy_observation(off_idx);
        let graph = self.active_play_graph(off_idx)?;
        let node = graph.nodes.iter().find(|node| node.node_id == node_id)?;
        let mut next = None;
        let mut candidates = Vec::new();
        for edge in graph.edges.iter().filter(|edge| edge.from_node == node_id) {
            if self.graph_condition_matches(off_idx, def_idx, node, edge.condition, elapsed) {
                if next.is_none_or(|(priority, _)| edge.priority < priority) {
                    next = Some((edge.priority, edge.to_node));
                }
                if !candidates.contains(&edge.to_node) {
                    candidates.push(edge.to_node);
                }
            }
        }
        let fallback = (elapsed >= node.max_duration_ds)
            .then_some(node.fallback_node)
            .flatten();
        if next.is_none() {
            candidates.extend(fallback);
        }
        let default_target = next.map(|(_, target)| target).or(fallback);
        if candidates.len() > 1
            && self
                .decision_router
                .has_custom_provider(observation.side, crate::unified_decision::DecisionKind::PlayCall)
        {
            let legal: Vec<crate::unified_decision::LegalAction> = candidates
                .iter()
                .enumerate()
                .map(|(i, target)| {
                    let tid = format!("node_{}", target);
                    let score = if Some(*target) == default_target { 1.0 } else { 0.5 - (i as f64) * 0.01 };
                    crate::unified_decision::LegalAction {
                        id: tid.clone(),
                        label: tid,
                        description: format!("Advance playbook graph to node {}", target),
                        code_score: Some(score),
                    }
                })
                .collect();
            let mut rng = || 0.5;
            if let Some(chosen_id) = self.invoke_unified_decision(
                off_idx,
                crate::unified_decision::DecisionKind::PlayCall,
                None,
                "Choose the next playbook branch node.",
                legal,
                std::collections::BTreeMap::new(),
                &mut rng,
            ) {
                if let Some(&target) = candidates.iter().find(|t| format!("node_{}", t) == chosen_id) {
                    return Some((target, false));
                }
            }
        }
        let policy = self.policies.at::<decision::AdvancePlay>(observation.side);
        let proposed = decision::decide_without_rng(
            policy,
            &observation,
            &candidates,
            &default_target,
            |target| *target,
            |target| candidates.contains(target),
        );
        self.accept_policy::<decision::AdvancePlay>(off_idx, proposed)
            .map(|target| (target, false))
    }

    fn set_graph_initial_node(&mut self, off_idx: usize, play_id: PlayId) {
        if let Some(graph) = self
            .playbook_graphs
            .iter()
            .find(|graph| graph.play_id == play_id)
        {
            self.state.play_phase_idx[off_idx] = graph.initial_node;
            self.state.play_phase_elapsed_ds[off_idx] = 0;
        }
    }

    fn advance_legacy_playbook_phase(
        &mut self,
        off_idx: usize,
        def_idx: usize,
    ) -> Option<(u8, bool)> {
        let playbook = self
            .playbooks
            .iter()
            .find(|playbook| playbook.play_id == self.state.active_play_id[off_idx])?;
        let phase_index = usize::from(self.state.play_phase_idx[off_idx])
            .min(playbook.phases.len().saturating_sub(1));
        let phase = playbook.phases.get(phase_index).copied()?;
        let phase_count = playbook.phases.len();
        let allow_mirror = playbook.allow_mirror;
        let elapsed = self.state.play_phase_elapsed_ds[off_idx];
        let fallback = phase.exit_fallback_ds.max(8).min(phase.max_duration_ds);
        let target_role = usize::from(phase.exit_target_role).min(4);
        // A short-handed lineup can leave this phase's target role unassigned.
        // The exit conditions that need a target player then cannot be met, and
        // the phase falls through to its timer instead of indexing past the lineup.
        let target_pos = self.bound_role_slot(off_idx, target_role).map(usize::from);
        let owner_pos = self.state.ball.owner_slot.map(|slot| usize::from(slot) % 5);
        let ball_entered_target =
            elapsed >= 3 && target_pos.is_some_and(|pos| owner_pos == Some(pos));
        let screen_done = elapsed >= 5 && self.state.play_screen_contact_ds[off_idx] >= 1;
        let advantage_created = elapsed >= 8
            && target_pos
                .map(|pos| self.state.team_states[off_idx].active_lineup_slots[pos])
                .filter(|&roster| roster != ROSTER_IDX_NONE)
                .is_some_and(|target_roster| {
                    let target = &self.state.players[usize::from(target_roster)];
                    self.state.team_states[def_idx]
                        .active_lineup_slots
                        .iter()
                        .copied()
                        .filter(|&roster| roster != ROSTER_IDX_NONE)
                        .map(|roster| {
                            let defender = &self.state.players[usize::from(roster)];
                            libm::hypot(defender.x_m - target.x_m, defender.y_m - target.y_m)
                        })
                        .fold(f64::INFINITY, f64::min)
                        >= 2.25
                });
        let should_advance = elapsed >= phase.max_duration_ds
            || match phase.exit_trigger_kind {
                PhaseExitTriggerKind::OnScreenContact => screen_done || elapsed >= fallback,
                PhaseExitTriggerKind::OnPassCompleted => ball_entered_target || elapsed >= fallback,
                PhaseExitTriggerKind::OnPlayerReachedAnchor => {
                    advantage_created || elapsed >= fallback
                }
                PhaseExitTriggerKind::TimerFallbackOnly => elapsed >= fallback,
            };
        if !should_advance {
            return None;
        }
        let looping = phase_index + 1 >= phase_count;
        let next = if !looping {
            phase_index + 1
        } else if phase_count >= 3 {
            phase_count - 2
        } else {
            0
        } as u8;
        let observation = self.team_policy_observation(off_idx);
        let proposed = decision::decide_without_rng(
            self.policies.at::<decision::AdvancePlay>(observation.side),
            &observation,
            &[next],
            &next,
            |next| Some(*next),
            |target| *target == next,
        );
        let target = self
            .accept_policy::<decision::AdvancePlay>(off_idx, proposed)
            .or_else(|| (elapsed >= phase.max_duration_ds).then_some(next));
        target.map(|target| (target, looping && allow_mirror))
    }

    fn commit_pending_play_phase(&mut self, off_idx: usize) {
        let Some((to_phase, mirror, from_phase)) = self.pending_play_phase[off_idx].take() else {
            return;
        };
        // Commit the selected node only after this tick's old-phase contact and
        // movement facts have been observed. The handoff policy then reads the
        // newly committed node, while the old contact cannot be observed again.
        self.state.play_phase_idx[off_idx] = to_phase;
        if mirror {
            self.state.play_mirrored[off_idx] = !self.state.play_mirrored[off_idx];
        }
        if from_phase != to_phase {
            self.record_play_handoff(off_idx, from_phase, to_phase);
        }
        self.reset_play_phase_runtime(off_idx);
    }

    fn reset_play_phase_runtime(&mut self, off_idx: usize) {
        self.state.play_phase_elapsed_ds[off_idx] = 0;
        self.state.play_screen_contact_ds[off_idx] = 0;
        self.state.screen_ready_ticks[off_idx] = 0;
        self.state.pnr_read_branch[off_idx] = 0;
    }

    pub(super) fn player_has_pending_shot(&self, roster: u8) -> bool {
        self.state
            .ball
            .pending_release
            .is_some_and(|pending| pending.shooter_roster_idx == roster)
    }

    pub(super) fn is_player_in_shot_ground_prep(&self, roster: u8) -> bool {
        self.state.shot_lifecycle.phase == ShotPhase::GroundPrep
            && self.player_has_pending_shot(roster)
    }

    /// Transition an active `GroundPrep` shot into `AirRise` once `takeoff_at_tick`
    /// is reached, immediately before vertical kinematics integrate upward flight.
    /// Legacy mid-windup states (`pending_release.is_some()` with `ShotPhase::None`)
    /// are intentionally skipped so pre-SHL1 V2 checkpoints retain legacy behavior.
    fn advance_shot_phase_before_vertical(&mut self) {
        if self.state.shot_lifecycle.phase != ShotPhase::GroundPrep {
            return;
        }
        let Some(pending) = self.state.ball.pending_release else {
            self.clear_pending_shot();
            return;
        };
        let Some(takeoff_tick) = self.state.shot_lifecycle.takeoff_at_tick else {
            return;
        };
        if self.state.sim_tick < takeoff_tick {
            return;
        }
        let Some(owner_slot) = self.state.ball.owner_slot else {
            self.clear_pending_shot();
            return;
        };
        let owner_team = usize::from(owner_slot) / 5;
        let owner_r =
            self.state.team_states[owner_team].active_lineup_slots[usize::from(owner_slot) % 5];
        if owner_r != pending.shooter_roster_idx || usize::from(owner_r) >= self.state.players.len()
        {
            self.clear_pending_shot();
            return;
        }
        let rank = usize::from(owner_r) % 15;
        let action_state = self.state.players[usize::from(owner_r)].action_state;
        let takeoff = self
            .teams
            .get(owner_team)
            .and_then(|team| team.players.get(rank))
            .map_or(2.2, |snap| {
                shot_forms::shot_takeoff_for_action(snap, action_state)
            });
        let sim_tick = self.state.sim_tick;
        let game_clock_ds = self.state.game_clock_ds;
        let shooter = &mut self.state.players[usize::from(owner_r)];
        if shooter.footwork.foot_touched_down_while_lifted
            && shooter.footwork.release_tick.is_none()
        {
            return;
        }
        let captured_snapshot = if self.shot_kinematics.is_some() {
            let attack_dir = crate::rules::attack_direction(self.state.quarter, owner_team);
            let rim_xy = self.geom.rim_xy(attack_dir);
            let horiz_speed_m_s = libm::hypot(shooter.vx_m_s, shooter.vy_m_s);
            let rim_dx = rim_xy.0 - shooter.x_m;
            let rim_dy = rim_xy.1 - shooter.y_m;
            let facing_err_rad = if libm::hypot(rim_dx, rim_dy) > 1.0e-9 {
                let rim_angle = libm::atan2(rim_dy, rim_dx);
                crate::physics::wrap_angle_pi(rim_angle - shooter.facing_rad)
                    .abs()
                    .min(core::f64::consts::PI)
            } else {
                0.0
            };
            Some(crate::TakeoffKinematicsSnapshot {
                horiz_speed_m_s,
                facing_err_rad,
                takeoff_tick: sim_tick,
            })
        } else {
            None
        };
        self.state.shot_lifecycle.phase = ShotPhase::AirRise;
        self.state.shot_lifecycle.takeoff_snapshot = captured_snapshot;
        // The gather was already registered when the shot was committed. Keep
        // this pre-vertical transition free of a second gather side effect.
        shooter.footwork.gather_tick.get_or_insert(sim_tick);
        shooter
            .footwork
            .gather_game_clock_ds
            .get_or_insert(game_clock_ds);
        shooter.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        shooter.footwork.jump_tick = Some(sim_tick);
        if shooter.footwork.pivot_foot != PivotFoot::Unset {
            shooter.footwork.pivot_lifted_for_shot_or_pass = true;
        }
        shooter.footwork.foot_touched_down_while_lifted = false;
        shooter.footwork.release_tick = None;
        if shooter.z_m <= 0.0 && shooter.vz_m_s <= 0.0 {
            shooter.vz_m_s = takeoff;
        }
    }

    fn step_live_ball(&mut self) -> Result<(), RngBudgetExceeded> {
        // Preserve the previous tick's dribble-ball observation before owner sync rebuilds
        // the nominal bounce arc at the end of this tick.
        let previous_ball_state = self.state.ball.ball_state;
        let previous_ball_z_m = self.state.ball.position_m[2];
        self.advance_shot_phase_before_vertical();
        self.step_player_vertical_kinematics();
        // Advance clocks 1 tick (0.1 s)
        let (_, gc_exp, sc_exp) = advance_clocks_sub_ds(&mut self.state, 1.0);
        if gc_exp {
            self.handle_period_expiration();
            return Ok(());
        }
        if sc_exp {
            self.trigger_shot_clock_violation();
            return Ok(());
        }

        if self.state.possession_side.is_none() {
            self.step_loose_jump_ball();
            return Ok(());
        }

        // Handle PassFlight in progress with real 3D corridor interception, deflections, kicked balls, and bobbles
        if let Some(pass) = self.state.ball.pass_ctx.take() {
            return self.step_live_ball_pass_flight(pass);
        }

        let off_side = self.state.possession_side.unwrap_or(CommandSide::Home);
        let off_idx = off_side.team_index().unwrap_or(0);
        let def_idx = 1 - off_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);

        // Step 3: Tactical Coordinator (transition window + cut/xout timers + role assignment + synchronized phase advancement)
        self.step_live_tactical_coordinator(off_idx, def_idx, attack_dir);

        // Update player positions with Swept CCD. The old play phase remains
        // active through this call so a contact on the handoff tick is consumed
        // by its existing screen assignment before the new node is committed.
        let contact_pairs = self.step_player_kinematics_and_ccd(off_idx, def_idx)?;
        self.commit_pending_play_phase(off_idx);
        self.update_grounded_oob_tracking();

        if let Some(owner_slot) = self.state.ball.owner_slot {
            self.step_live_ball_owner_rules_and_decision(
                LiveOwnerStepContext {
                    off_side,
                    off_idx,
                    def_idx,
                    owner_slot,
                    attack_dir,
                    previous_ball_state,
                    previous_ball_z_m,
                },
                contact_pairs.as_slice(),
            )?;
            // Ownership can change inside the owner/rules stage (catch, steal,
            // or pass completion). Remove any route that became stale in this
            // same tick, rather than waiting for the next movement window.
            if usize::from(owner_slot) / 5 == off_idx {
                let roster = self.state.team_states[off_idx].active_lineup_slots
                    [usize::from(owner_slot) % 5];
                if roster != ROSTER_IDX_NONE {
                    if let Some(actor) = self
                        .intent
                        .strict_policy
                        .as_mut()
                        .and_then(|state| state.actors[usize::from(roster)].as_mut())
                    {
                        actor.movement = crate::intent::MoveCommitment::default();
                    }
                }
            }
        }

        Ok(())
    }

    fn step_live_ball_pass_flight(
        &mut self,
        mut pass: PassFlightContext,
    ) -> Result<(), RngBudgetExceeded> {
        pass.ticks_elapsed += 1;
        let pass_team = pass.passer_slot.team_index();
        let recv_team = pass.target_slot.team_index();
        let recv_r =
            self.state.team_states[recv_team].active_lineup_slots[pass.target_slot.lineup_pos()];
        let pass_r =
            self.state.team_states[pass_team].active_lineup_slots[pass.passer_slot.lineup_pos()];

        let off_side = self.state.possession_side.unwrap_or(if pass_team == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        });
        let off_idx = off_side.team_index().unwrap_or(pass_team);
        let def_idx = 1 - off_idx;
        let def_side = off_side.opponent();
        let off_attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        // A pass consumes time, but not an action/arrival gate until control exists.
        self.tick_transition_window(off_idx);

        let prev_pos = self.state.ball.position_m;
        // 落点跟随接球人的预测位置：接球人的速度在飞行期间会变化，出手瞬间锁定的落点
        // 会与之错开 1–3 m（实测每场约 60 次落空，进而伪造出额外出手与篮板）。
        let frac = ((pass.ticks_elapsed as f64) / (pass.total_flight_ticks.max(1) as f64)).min(1.0);
        let new_pos = crate::physics::pass::position(
            pass.pass_kind,
            pass.start_pos_m,
            pass.target_pos_m,
            frac,
        );
        self.state.ball.position_m = new_pos;
        self.state.ball.velocity_m_s = core::array::from_fn(|i| 10.0 * (new_pos[i] - prev_pos[i]));
        // Frontcourt control is established only upon touch/catch in the frontcourt
        // (see catch branch below), not while an airborne pass grazes the midcourt line.
        let counting_backcourt = !self.state.ball_in_frontcourt;
        if counting_backcourt
            && pass.ticks_elapsed < pass.total_flight_ticks
            && self.advance_backcourt_count(off_side, pass_r)
        {
            return Ok(());
        }

        // Per-tick Stage 5 passing corridor check sorted by canonical defender ID
        if pass.ticks_elapsed >= 1
            && self.evaluate_pass_corridor_interference(PassCorridorContext {
                pass,
                pass_team,
                def_idx,
                off_side,
                def_side,
                pass_r,
                recv_r,
                frac,
            })?
        {
            return Ok(());
        }

        if pass.ticks_elapsed >= pass.total_flight_ticks {
            if self.resolve_pass_arrival(PassArrivalContext {
                pass,
                recv_team,
                off_idx,
                def_idx,
                off_side,
                off_attack_dir,
                recv_r,
                pass_r,
                prev_pos,
                new_pos,
                counting_backcourt,
            })? {
                return Ok(());
            }
        } else {
            self.state.ball.pass_ctx = Some(pass);
        }
        let _ = self.step_player_kinematics_and_ccd(off_idx, def_idx)?;
        if let Some(new_os) = self.state.ball.owner_slot {
            let no_idx = (new_os as usize) / 5;
            let nr = self.state.team_states[no_idx].active_lineup_slots[(new_os as usize) % 5];
            if nr != ROSTER_IDX_NONE {
                let (nx, ny, nz, n_oob) = {
                    let np = &self.state.players[nr as usize];
                    (np.x_m, np.y_m, np.z_m, np.oob_reentry_pending)
                };
                if nz <= 0.02 && (self.geom.is_out_of_bounds(nx, ny) || n_oob) {
                    self.trigger_oob_violation(nx, ny, Some(new_os), off_side, false, false);
                    return Ok(());
                }
                if self.state.ball_in_frontcourt && (nx * off_attack_dir) < -0.10 && nz <= 0.02 {
                    self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, off_side, nr);
                    return Ok(());
                }
            }
        }
        self.check_paint_clocks(off_side);
        Ok(())
    }

    fn evaluate_pass_corridor_interference(
        &mut self,
        ctx: PassCorridorContext,
    ) -> Result<bool, RngBudgetExceeded> {
        let PassCorridorContext {
            pass,
            pass_team,
            def_idx,
            off_side,
            def_side,
            pass_r,
            recv_r,
            frac,
        } = ctx;
        let pass_rank = (pass_r as usize).saturating_sub(pass_team * 15);
        if let Some(pass_snap) = self.teams[pass_team].players.get(pass_rank) {
            let mut def_list: [(u8, u8, u8); 5] = [(0xFF, 0xFF, 0); 5];
            let mut dn = 0usize;
            for p_pos in 0..5 {
                let ds = (def_idx * 5 + p_pos) as u8;
                let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
                if dr != ROSTER_IDX_NONE {
                    let d_rank = (dr as usize).saturating_sub(def_idx * 15);
                    let d_cid = canonical_actor_id(self.canonical_team_ids[def_idx], d_rank);
                    def_list[dn] = (ds, dr, d_cid);
                    dn += 1;
                }
            }
            if dn > 1 {
                def_list[..dn].sort_by_key(|x| x.2);
            }
            for &(d_slot, dr, d_cid) in &def_list[..dn] {
                let d_rank = (dr as usize).saturating_sub(def_idx * 15);
                let Some(def_snap) = self.teams[def_idx].players.get(d_rank) else {
                    continue;
                };
                let dp = &self.state.players[usize::from(dr)];
                let (dp_x, dp_y, dp_z) = (dp.x_m, dp.y_m, dp.z_m);
                let reach_m = def_snap.physical.reach_radius_m();
                let hand_z = def_snap.physical.standing_reach_cm * 0.01 + dp_z;
                let base_z = if dp_z > 0.02 { dp_z + 0.65 } else { 0.65 };
                let fraction_start = (f64::from(pass.ticks_elapsed.saturating_sub(1))
                    / f64::from(pass.total_flight_ticks.max(1)))
                .min(1.0);
                let span = crate::physics::pass::PassSpan {
                    kind: pass.pass_kind,
                    start: pass.start_pos_m,
                    target: pass.target_pos_m,
                    fraction_start,
                    fraction_end: frac,
                };
                let best_reach_sample = crate::physics::pass::interception_sample(
                    (dp_x, dp_y),
                    dp.facing_rad,
                    base_z,
                    hand_z + 0.14,
                    reach_m,
                    libm::cos(self.tunables.physics.pass_intercept_cone_rad),
                    span,
                );
                let kick_sample =
                    crate::physics::pass::kick_sample((dp_x, dp_y), dp_z <= 0.02, span);
                let can_reach = best_reach_sample.is_some();
                let can_kick = kick_sample.is_some();
                if can_reach || can_kick {
                    let (d_seg, contact_point, contact_fraction) =
                        match (best_reach_sample, kick_sample) {
                            (Some(sample), _) => (sample.0, sample.1, sample.2),
                            (None, Some(sample)) => (0.38, sample.0, sample.1),
                            (None, None) => {
                                unreachable!("reachable or kickable pass requires a contact sample")
                            }
                        };
                    let (p_clean, p_defl) = crate::resolve::compute_pass_intercept_prob(
                        pass_snap,
                        def_snap,
                        d_seg,
                        reach_m,
                        &self.tunables,
                    );
                    let scale = 1.0 / (pass.total_flight_ticks.max(1) as f64);
                    let (clean_mult, clean_cap, defl_mult, defl_cap) =
                        if self.shot_kinematics.is_some() {
                            (4.00, 0.44, 3.60, 0.42)
                        } else {
                            (0.85, 0.14, 1.10, 0.18)
                        };
                    let pt_clean = if can_reach {
                        (p_clean * scale * clean_mult).min(clean_cap)
                    } else {
                        0.0
                    };
                    let pt_defl = if can_reach {
                        (p_defl * scale * defl_mult).min(defl_cap)
                    } else {
                        0.0
                    };
                    let u_st = sample_u53_checked(
                        self.philox_key,
                        self.state.possession_id,
                        self.state.possession_tick,
                        &mut self.state.rng_sample_counters.0,
                        d_cid,
                        RngPurpose::StealRoll,
                    )?;
                    if u_st < pt_clean {
                        // The interceptor becomes the offense: its own attack direction.
                        let int_attack_dir =
                            crate::rules::attack_direction(self.state.quarter, def_idx);
                        self.push_event(GameRecordEventPayload::PassIntercepted {
                            passer_roster_idx: pass_r,
                            stealer_roster_idx: dr,
                            is_deflection_loose: 0,
                        });
                        self.push_event(GameRecordEventPayload::TurnoverCommitted {
                            offender_roster_idx: pass_r,
                            team_side: pass_team as u8,
                            turnover_rule_code: RuleCode::NONE as u16,
                            stealer_roster_idx: dr,
                            is_live_steal: 1,
                        });
                        self.state.possession_side = Some(def_side);
                        self.reset_possession_epoch();
                        self.record_defense_possession_outcome(def_idx, pass_team, 0);
                        let sc = compute_shot_clock_reset(
                            ShotClockScenario::LiveStealOrDefRebound,
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        );
                        let gc_ds = self.state.game_clock_ds;
                        set_clocks_exact_ds(&mut self.state, gc_ds, sc);
                        self.state.shot_clock_running = sc.is_some();
                        self.state.ball.ball_state = BallState::Held;
                        self.state.ball.owner_slot = Some(d_slot);
                        self.state.ball.last_touched_by_slot = Some(d_slot);
                        self.state.ball.last_team_control_side = Some(def_side);
                        let (ix, iy) = {
                            let ip = &mut self.state.players[dr as usize];
                            ip.action_state = PlayerActionState::Catch;
                            ip.action_timer_ds = 4;
                            ip.feet_set_ticks = 0;
                            ip.dribbles_since_catch = 0;
                            ip.caught_ball_inside_ldb =
                                self.geom.is_in_ldb(ip.x_m, ip.y_m, int_attack_dir);
                            ip.footwork = footwork_for_catch(
                                ip.z_m > 0.02 || ip.vz_m_s > 0.0,
                                self.state.sim_tick,
                                self.state.game_clock_ds,
                            );
                            (ip.x_m, ip.y_m)
                        };
                        self.state.ball.position_m = [ix, iy, 1.25];
                        self.state.ball_in_frontcourt = self.player_control_is_in_frontcourt(
                            def_idx,
                            dr,
                            ix + libm::cos(self.state.players[dr as usize].facing_rad) * 0.28,
                        );
                        self.state.backcourt_8s_timer_ds = 0;
                        // StartPlay reads the catch and the new clock before the
                        // ensuing movement and its out-of-bounds check.
                        self.start_offensive_possession(def_idx, false, true);
                        let _ = self.step_player_kinematics_and_ccd(def_idx, 1 - def_idx)?;
                        let (ix2, iy2, iz2, ioob) = {
                            let ip = &self.state.players[dr as usize];
                            (ip.x_m, ip.y_m, ip.z_m, ip.oob_reentry_pending)
                        };
                        if iz2 <= 0.02 && (self.geom.is_out_of_bounds(ix2, iy2) || ioob) {
                            self.trigger_oob_violation(
                                ix2,
                                iy2,
                                Some(d_slot),
                                def_side,
                                false,
                                false,
                            );
                            return Ok(true);
                        }
                        self.push_event(GameRecordEventPayload::PossessionEstablished {
                            possession_id: self.state.possession_id,
                            side: def_idx as u8,
                            handler_roster_idx: dr,
                            trigger_kind: 3,
                            new_shot_clock_ds: encode_shot_clock_opt(self.state.shot_clock_ds),
                        });
                        return Ok(true);
                    } else if u_st < pt_clean + pt_defl {
                        // Deflected pass -> loose ball scramble (can be recovered or go out of bounds!)
                        let defender_velocity = [dp.vx_m_s, dp.vy_m_s, dp.vz_m_s];
                        let hand_z = def_snap.physical.standing_reach_cm * 0.01 + dp_z;
                        let normal = [
                            contact_point[0] - dp_x,
                            contact_point[1] - dp_y,
                            contact_point[2] - hand_z,
                        ];
                        let deflected_velocity = crate::physics::pass::deflect_velocity(
                            crate::physics::pass::velocity(
                                pass.pass_kind,
                                pass.start_pos_m,
                                pass.target_pos_m,
                                contact_fraction,
                                f64::from(pass.total_flight_ticks.max(1)) * 0.1,
                            ),
                            defender_velocity,
                            normal,
                        );
                        self.push_event(GameRecordEventPayload::PassIntercepted {
                            passer_roster_idx: pass_r,
                            stealer_roster_idx: dr,
                            is_deflection_loose: 1,
                        });
                        self.state.ball.ball_state = BallState::Loose;
                        self.state.ball.owner_slot = None;
                        self.state.ball.last_touched_by_slot = Some(d_slot);
                        self.state.ball.last_passer_roster_idx = None;
                        self.state.ball.position_m = contact_point;
                        self.state.ball.velocity_m_s = deflected_velocity;
                        self.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
                            prior_offense: off_side,
                            passer_roster_idx: pass_r,
                        });
                        self.intent.loose_pass_target =
                            Some(recv_r).filter(|r| *r != ROSTER_IDX_NONE);
                        self.state.game_phase = GamePhase::ReboundScramble;
                        self.state.scramble_ticks = 0;
                        return Ok(true);
                    } else if can_kick && u_st < pt_clean + pt_defl + 0.045 {
                        // Kicked ball violation: defense intentionally kicks low pass
                        self.state.oob_spot_xy = [contact_point[0], contact_point[1]];
                        self.state.oob_is_endline = false;
                        self.push_event(GameRecordEventPayload::ViolationTriggered {
                            offender_roster_idx: dr,
                            team_side: def_side as u8,
                            rule_code: RuleCode::VIO_KICKED_BALL as u16,
                            footwork: self.footwork_telemetry_for(dr),
                        });
                        let rid = self.state.next_ruling_id;
                        self.state.next_ruling_id += 1;
                        let restart_sc = compute_shot_clock_reset(
                            if self.state.ball_in_frontcourt {
                                ShotClockScenario::OffenseFrontcourtNonShotDefFoul
                            } else {
                                ShotClockScenario::OffenseBackcourtRetain {
                                    is_foul_or_kick: true,
                                }
                            },
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        );
                        let call = RuleCallSnapshot {
                            rule_code: RuleCode::VIO_KICKED_BALL,
                            offending_side: def_side,
                            offender_roster_idx: dr,
                            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                            interruption_spot: InboundSpot::NearestToInterruption,
                            stoppage_sideline_side: CourtSideLine::from_y_m(contact_point[1]),
                            restart_shot_clock_ds: restart_sc,
                            ..RuleCallSnapshot::default()
                        };
                        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn resolve_pass_arrival(&mut self, ctx: PassArrivalContext) -> Result<bool, RngBudgetExceeded> {
        let PassArrivalContext {
            pass,
            recv_team,
            off_idx,
            def_idx,
            off_side,
            off_attack_dir,
            recv_r,
            pass_r,
            prev_pos,
            new_pos,
            counting_backcourt,
        } = ctx;
        let receiver_xy = if recv_r == ROSTER_IDX_NONE {
            (new_pos[0], new_pos[1])
        } else {
            let receiver = &self.state.players[usize::from(recv_r)];
            (receiver.x_m, receiver.y_m)
        };
        let cannot_reach = recv_r == ROSTER_IDX_NONE || {
            let receiver = &self.state.players[usize::from(recv_r)];
            let snap = &self.teams[recv_team].players[usize::from(recv_r) % 15];
            let reach = snap.physical.reach_radius_m() + 0.30;
            libm::hypot(receiver.x_m - new_pos[0], receiver.y_m - new_pos[1]) > reach
                || new_pos[2] > snap.physical.standing_reach_cm * 0.01 + receiver.z_m + 0.14
        };
        if cannot_reach {
            #[cfg(test)]
            clutch_probe::loose_pass("unreachable_endpoint");
            // 传球落空：球变为无归属的散球，但不得保留传球速度——否则它会在两拍内
            // 飞出边线并被误记为界外失误（实测每场 132 次）。散球速度按地面物理接管，
            // 水平方向保留但大幅降速。
            // 依 NBA Rule 8 §II-3 / FIBA Art. 23.2.1，球最后触球人仍是传球者，
            // 故此球若出界，责任归传球方。
            self.state.ball.ball_state = BallState::Loose;
            self.state.ball.owner_slot = None;
            self.state.ball.last_touched_by_slot = Some(pass.passer_slot.raw());
            self.state.ball.last_passer_roster_idx = None;
            self.state.ball.velocity_m_s = loose_pass_velocity(self.state.ball.velocity_m_s);
            self.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
                prior_offense: off_side,
                passer_roster_idx: pass_r,
            });
            self.intent.loose_pass_target = Some(recv_r).filter(|r| *r != ROSTER_IDX_NONE);
            self.state.game_phase = GamePhase::ReboundScramble;
            self.state.scramble_ticks = 0;
            return Ok(true);
        }
        let planted_receive = {
            let r_rank = usize::from(recv_r) % 15;
            let hands = self.teams[recv_team].players[r_rank].attributes[AttrIdx::HandsCatch];
            let r_cid = canonical_actor_id(self.canonical_team_ids[recv_team], r_rank);
            let u_bob = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                r_cid,
                RngPurpose::StealRoll,
            )?;
            let pass_speed = libm::sqrt(
                self.state
                    .ball
                    .velocity_m_s
                    .iter()
                    .map(|v| v * v)
                    .sum::<f64>(),
            );
            let nearest_defender_distance = self.state.team_states[def_idx]
                .active_lineup_slots
                .iter()
                .filter(|&&roster| roster != ROSTER_IDX_NONE)
                .map(|&roster| {
                    let defender = &self.state.players[usize::from(roster)];
                    libm::hypot(defender.x_m - receiver_xy.0, defender.y_m - receiver_xy.1)
                })
                .fold(f64::INFINITY, f64::min);
            let base_loss_prob = crate::physics::pass::catch_loss_probability(
                hands,
                pass_speed,
                nearest_defender_distance,
                pass.will_bobble,
            );
            let loss_prob = if self.shot_kinematics.is_some() && nearest_defender_distance < 1.8 {
                (base_loss_prob * 1.85).clamp(0.0, 0.28)
            } else {
                base_loss_prob
            };
            if u_bob < loss_prob {
                #[cfg(test)]
                clutch_probe::loose_pass("failed_catch_roll");
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                self.state.ball.last_touched_by_slot = Some(pass.passer_slot.raw());
                self.state.ball.last_passer_roster_idx = None;
                self.state.ball.velocity_m_s = loose_pass_velocity([
                    (new_pos[0] - prev_pos[0]) * 10.0,
                    (new_pos[1] - prev_pos[1]) * 10.0,
                    1.5,
                ]);
                self.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
                    prior_offense: off_side,
                    passer_roster_idx: pass_r,
                });
                self.intent.loose_pass_target = Some(recv_r).filter(|r| *r != ROSTER_IDX_NONE);
                self.state.game_phase = GamePhase::ReboundScramble;
                self.state.scramble_ticks = 0;
                return Ok(true);
            }
            let rim = self.geom.rim_xy(off_attack_dir);
            let toward = (rim.0 - receiver_xy.0, rim.1 - receiver_xy.1);
            let player = &self.state.players[usize::from(recv_r)];
            !pass.will_bobble
                && self.state.ball_in_frontcourt
                && hands >= 75
                && nearest_defender_distance >= 2.8
                && (1.0..=1.65).contains(&(new_pos[2] - player.z_m))
                && player.z_m <= 0.02
                && player.vz_m_s <= 0.0
                && player.contact_recovery_ticks == 0
                && libm::hypot(player.vx_m_s, player.vy_m_s) <= 0.45
                && libm::cos(player.facing_rad) * toward.0 + libm::sin(player.facing_rad) * toward.1
                    >= 0.85 * libm::hypot(toward.0, toward.1)
        };

        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(pass.target_slot.raw());
        self.state.ball.last_touched_by_slot = Some(pass.target_slot.raw());
        self.state.ball.last_passer_roster_idx = Some(pass_r);
        self.state.ball.last_pass_completed_tick = self.state.sim_tick;
                    self.wake_offball_actors_on_event(0, true);
                    self.wake_offball_actors_on_event(1, true);
                    self.wake_defense_actors_on_event(0, true);
                    self.wake_defense_actors_on_event(1, true);
        if recv_r != ROSTER_IDX_NONE {
            let (rx, ry, rz, r_oob) = {
                let rp = &mut self.state.players[recv_r as usize];
                rp.dribbles_since_catch = 0;
                rp.caught_ball_inside_ldb = self.geom.is_in_ldb(rp.x_m, rp.y_m, off_attack_dir);
                rp.action_state = PlayerActionState::Catch;
                // A clean set catch can carry its stance into the regular
                // first read. Its long Catch pose is the canonical marker.
                rp.action_timer_ds = if planted_receive { 8 } else { 5 };
                rp.feet_set_ticks = 0;
                rp.footwork = footwork_for_catch(
                    rp.z_m > 0.02 || rp.vz_m_s > 0.0,
                    self.state.sim_tick,
                    self.state.game_clock_ds,
                );
                (rp.x_m, rp.y_m, rp.z_m, rp.oob_reentry_pending)
            };
            if rz <= 0.02 && (self.geom.is_out_of_bounds(rx, ry) || r_oob) {
                self.push_event(GameRecordEventPayload::PassCompleted {
                    passer_roster_idx: pass_r,
                    catcher_roster_idx: recv_r,
                    bobbled_recovered: if pass.will_bobble { 1 } else { 0 },
                });
                self.trigger_oob_violation(
                    rx,
                    ry,
                    Some(pass.target_slot.raw()),
                    off_side,
                    false,
                    false,
                );
                return Ok(true);
            }
            let catch_ball_x = new_pos[0];
            let control_frontcourt =
                self.player_control_is_in_frontcourt(recv_team, recv_r, catch_ball_x);
            if self.state.ball_in_frontcourt
                && rz <= 0.02
                && self.player_control_touches_backcourt(recv_team, recv_r, catch_ball_x)
            {
                self.push_event(GameRecordEventPayload::PassCompleted {
                    passer_roster_idx: pass_r,
                    catcher_roster_idx: recv_r,
                    bobbled_recovered: if pass.will_bobble { 1 } else { 0 },
                });
                self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, off_side, recv_r);
                return Ok(true);
            }
            if control_frontcourt {
                self.state.ball_in_frontcourt = true;
                self.state.backcourt_8s_timer_ds = 0;
            } else if counting_backcourt && self.advance_backcourt_count(off_side, pass_r) {
                return Ok(true);
            }
        }
        self.push_event(GameRecordEventPayload::PassCompleted {
            passer_roster_idx: pass_r,
            catcher_roster_idx: recv_r,
            bobbled_recovered: if pass.will_bobble { 1 } else { 0 },
        });
        // Domino rotation: when the ball changes hands, the defense
        // shifts one link along the configured rotation chain so the
        // new ball handler is picked up by the next defender.
        if recv_r != ROSTER_IDX_NONE && self.state.ball_in_frontcourt {
            let new_handler_pos = pass.target_slot.lineup_pos();
            let _moved = self.apply_domino_rotation(def_idx, new_handler_pos);
        }
        // Trigger Flow Pass & Cut on perimeter frontcourt pass
        if self.state.ball_in_frontcourt
            && pass_r != ROSTER_IDX_NONE
            && ((pass_r as usize) / 15) == off_idx
        {
            let pr_rank = (pass_r as usize).saturating_sub(off_idx * 15);
            let obm = self.teams[off_idx]
                .players
                .get(pr_rank)
                .map_or(0, |pl| pl.attributes[AttrIdx::OffBallMovement]);
            let pass_pos = pass.passer_slot.lineup_pos();
            let is_setting_screen = self
                .active_play_graph_action(off_idx, pass_pos)
                .map(|action| {
                    matches!(
                        action.action_kind,
                        PlayActionKindV2::SetScreen
                            | PlayActionKindV2::GhostScreen
                            | PlayActionKindV2::GortatSeal
                    )
                })
                .unwrap_or_else(|| {
                    let pass_role =
                        self.state.slot_bindings[off_idx].role_for_slot_or_default(pass_pos);
                    self.active_play_phase(off_idx).is_some_and(|phase| {
                        phase.actions[pass_role].0 == PlayActionKindV2::SetScreen as u8
                    })
                });
            if !is_setting_screen && !self.uses_strict_offball(off_idx, pass_r) {
                let rim_pt = self.geom.rim_xy(off_attack_dir);
                let mut active_cutters = 0usize;
                let mut paint_clear = true;
                for op_pos in 0..5 {
                    let or_s = self.state.team_states[off_idx].active_lineup_slots[op_pos];
                    if or_s != ROSTER_IDX_NONE {
                        let tp = &self.state.players[or_s as usize];
                        if tp.offball_cut_timer_ds > 0
                            && matches!(tp.offball_cut_kind, 1 | 2 | 4 | 5)
                        {
                            active_cutters += 1;
                        }
                        if or_s != pass_r && libm::hypot(tp.x_m - rim_pt.0, tp.y_m - rim_pt.1) < 2.6
                        {
                            paint_clear = false;
                        }
                    }
                }
                let pp = &self.state.players[pass_r as usize];
                let d_rim = libm::hypot(pp.x_m - rim_pt.0, pp.y_m - rim_pt.1);
                if active_cutters == 0 && paint_clear && d_rim > 4.8 && pp.offball_cut_timer_ds == 0
                {
                    use decision::PassCutChoice::{Cut, Stay};
                    let observation = self.player_policy_observation(off_idx, pass_r);
                    let proposed = decision::decide_without_rng(
                        self.policies.at_player::<decision::PassAndCut>(
                            observation,
                            self.player_policy_slot(observation.roster),
                        ),
                        &observation,
                        &[Stay, Cut],
                        &obm,
                        |&attribute| Some(if attribute >= 68 { Cut } else { Stay }),
                        |_| true,
                    );
                    if self.accept_policy::<decision::PassAndCut>(off_idx, proposed) == Some(Cut) {
                        let pp = &mut self.state.players[usize::from(pass_r)];
                        pp.offball_cut_kind = 1;
                        pp.offball_cut_timer_ds = 16;
                        pp.offball_cut_side = if pp.y_m >= 0.0 { 1 } else { -1 };
                    }
                }
            }
        }
        Ok(false)
    }

    fn step_live_tactical_coordinator(&mut self, off_idx: usize, def_idx: usize, attack_dir: f64) {
        self.tick_transition_window(off_idx);
        if self.state.xout_timer_ds[def_idx] > 0 {
            self.state.xout_timer_ds[def_idx] -= 1;
            if self.state.xout_timer_ds[def_idx] == 0 {
                self.state.xout_rotator_slot[def_idx] = None;
            }
        }
        for p_pos in 0..5 {
            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if r != ROSTER_IDX_NONE {
                let p = &mut self.state.players[r as usize];
                if p.offball_cut_timer_ds > 0 {
                    p.offball_cut_timer_ds -= 1;
                    if p.offball_cut_timer_ds == 0 {
                        p.offball_cut_kind = 0;
                    }
                }
            }
        }

        let fallback_snapshot = &self.teams[off_idx].players[0];
        let mut active_off_snaps = [(ROSTER_IDX_NONE, fallback_snapshot); 5];
        let mut active_off_snap_count = 0usize;
        for p_pos in 0..5 {
            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if r != ROSTER_IDX_NONE {
                let rank = (r as usize).saturating_sub(off_idx * 15);
                if let Some(pl) = self.teams[off_idx].players.get(rank) {
                    active_off_snaps[active_off_snap_count] = (p_pos as u8, pl);
                    active_off_snap_count += 1;
                }
            }
        }
        let active_playbook_idx = self
            .playbooks
            .iter()
            .position(|play| play.play_id == self.state.active_play_id[off_idx]);
        if let Some(playbook_idx) = active_playbook_idx {
            let playbook = &self.playbooks[playbook_idx];
            let active = &active_off_snaps[..active_off_snap_count];
            let observation = self.team_policy_observation(off_idx);
            let policy = self.policies.at::<decision::AssignRoles>(observation.side);
            let memo = &mut self.role_binding_memo;
            let proposed = decision::decide_without_rng(
                policy,
                &observation,
                &[],
                &(playbook, active),
                |&(play, players)| Some(memo.get_or_compute(play, players)),
                |roles| {
                    decision::valid_role_assignment(
                        roles,
                        &observation.lineup,
                        &playbook.role_priority,
                    )
                },
            );
            if let Some(roles) = self.accept_policy::<decision::AssignRoles>(off_idx, proposed) {
                self.state.slot_bindings[off_idx] = RoleBindings::from_raw_slots(roles);
            }
            if self.state.ball_in_frontcourt {
                if self.state.transition_window_ds[off_idx] > 0
                    && (self.state.ball.position_m[0] * attack_dir) > 4.0
                {
                    let front_count = (0..5)
                        .filter(|&p_pos| {
                            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                            r != ROSTER_IDX_NONE
                                && (self.state.players[r as usize].x_m * attack_dir) > 1.5
                        })
                        .count();
                    if self.state.ball.owner_slot.is_some() {
                        let observation = decision::TransitionObservation {
                            team: self.team_policy_observation(off_idx),
                            remaining_ds: self.state.transition_window_ds[off_idx],
                            frontcourt_players: front_count as u8,
                            defenders_ahead_of_ball: self.state.team_states[def_idx]
                                .active_lineup_slots
                                .iter()
                                .filter(|&&roster| {
                                    roster != ROSTER_IDX_NONE
                                        && self.state.players[usize::from(roster)].x_m * attack_dir
                                            > self.state.ball.position_m[0] * attack_dir + 0.25
                                })
                                .count() as u8,
                            nearest_defender_m: self.state.team_states[def_idx]
                                .active_lineup_slots
                                .iter()
                                .filter(|&&roster| roster != ROSTER_IDX_NONE)
                                .map(|&roster| {
                                    let handler = usize::from(
                                        self.state.ball.owner_slot.unwrap_or((off_idx * 5) as u8),
                                    );
                                    let hp = &self.state.players[usize::from(
                                        self.state.team_states[off_idx].active_lineup_slots
                                            [handler % 5],
                                    )];
                                    let dp = &self.state.players[usize::from(roster)];
                                    libm::hypot(hp.x_m - dp.x_m, hp.y_m - dp.y_m)
                                })
                                .fold(f64::INFINITY, f64::min),
                        };
                        let proposed = decision::decide_without_rng(
                            self.policies
                                .at::<decision::EndTransition>(observation.team.side),
                            &observation,
                            &[false, true],
                            &front_count,
                            |&count| Some(count >= 4),
                            |_| true,
                        );
                        let mut decision = if decision::should_end_transition(&observation) {
                            Some(true)
                        } else {
                            self.accept_policy::<decision::EndTransition>(off_idx, proposed)
                        };
                        if !decision::should_end_transition(&observation)
                            && self.state.possession_tick % 10 == 0
                            && self.decision_router.has_custom_provider(
                                observation.team.side,
                                crate::unified_decision::DecisionKind::PlayCall,
                            )
                        {
                            let mut tctx = std::collections::BTreeMap::new();
                            tctx.insert("situation".to_string(), "transition_pace".to_string());
                            tctx.insert("frontcourt_defenders".to_string(), front_count.to_string());
                            tctx.insert(
                                "transition_window_ds".to_string(),
                                self.state.transition_window_ds[off_idx].to_string(),
                            );
                            let default_end = decision == Some(true);
                            let legal = vec![
                                crate::unified_decision::LegalAction {
                                    id: "push_transition".to_string(),
                                    label: "Push Transition".to_string(),
                                    description: "Keep pushing fast-break pace before defense sets".to_string(),
                                    code_score: Some(if default_end { 0.35 } else { 0.85 }),
                                },
                                crate::unified_decision::LegalAction {
                                    id: "set_halfcourt_offense".to_string(),
                                    label: "Set Halfcourt Offense".to_string(),
                                    description: "Pull out of transition and organize a halfcourt set".to_string(),
                                    code_score: Some(if default_end { 0.85 } else { 0.35 }),
                                },
                            ];
                            let mut rng = || 0.5;
                            if let Some(chosen_id) = self.invoke_unified_decision(
                                off_idx,
                                crate::unified_decision::DecisionKind::PlayCall,
                                None,
                                "Decide whether to keep pushing transition or pull out into halfcourt offense.",
                                legal,
                                tctx,
                                &mut rng,
                            ) {
                                decision = Some(chosen_id == "set_halfcourt_offense");
                            }
                        }
                        if decision == Some(true) {
                            self.state.transition_window_ds[off_idx] = 0;
                            self.release_transition_plan(off_idx);
                        }
                    }
                }

                if self.state.transition_window_ds[off_idx] == 0
                    && self.state.ball.owner_slot.is_some_and(|slot| {
                        let pos = usize::from(slot);
                        pos / 5 == off_idx
                            && self
                                .state
                                .players
                                .get(usize::from(
                                    self.state.team_states[off_idx].active_lineup_slots[pos % 5],
                                ))
                                .is_some_and(|p| p.x_m * attack_dir >= 2.2)
                    })
                {
                    self.state.play_phase_elapsed_ds[off_idx] =
                        self.state.play_phase_elapsed_ds[off_idx].saturating_add(1);
                    let before = self.state.play_phase_idx[off_idx];
                    let pending_phase = if self.active_play_graph(off_idx).is_some() {
                        self.advance_playbook_graph(off_idx, def_idx)
                    } else {
                        self.advance_legacy_playbook_phase(off_idx, def_idx)
                    };
                    // Keep the old phase live through this tick's kinematics, CCD,
                    // screen observation and strict-policy consumption. The new
                    // node is committed only after those facts have been observed.
                    if let Some((after, mirror)) = pending_phase {
                        self.pending_play_phase[off_idx] = Some((after, mirror, before));
                    }
                }
            }
        }
    }

    fn update_grounded_oob_tracking(&mut self) {
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let Some(r) = self.state.team_states[team_idx].roster_at(p_pos) else {
                    continue;
                };
                let p = &mut self.state.players[usize::from(r)];
                if p.z_m <= 0.02 {
                    if self.geom.is_out_of_bounds(p.x_m, p.y_m) {
                        p.oob_reentry_pending = true;
                    } else if libm::fabs(p.x_m) <= self.geom.half_length_m - 0.05
                        && libm::fabs(p.y_m) <= self.geom.half_width_m - 0.05
                    {
                        p.oob_reentry_pending = false;
                    }
                }
            }
        }
    }

    fn step_live_ball_owner_rules_and_decision(
        &mut self,
        ctx: LiveOwnerStepContext,
        contact_pairs: &[(u8, u8)],
    ) -> Result<(), RngBudgetExceeded> {
        let LiveOwnerStepContext {
            off_side,
            off_idx,
            def_idx,
            owner_slot,
            attack_dir,
            previous_ball_state,
            previous_ball_z_m,
        } = ctx;
        let owner_team = (owner_slot as usize) / 5;
        let owner_r =
            self.state.team_states[owner_team].active_lineup_slots[(owner_slot as usize) % 5];
        let (ox, oy, oz, o_vx, o_vy, o_oob, facing) = {
            let p = &self.state.players[owner_r as usize];
            (
                p.x_m,
                p.y_m,
                p.z_m,
                p.vx_m_s,
                p.vy_m_s,
                p.oob_reentry_pending,
                p.facing_rad,
            )
        };

        // 1. Live-ball Out-of-Bounds violation (`VIO_OOB`)
        if oz <= 0.02 && (self.geom.is_out_of_bounds(ox, oy) || o_oob) {
            self.trigger_oob_violation(ox, oy, Some(owner_slot), off_side, false, false);
            return Ok(());
        }

        // 2. Backcourt violation (`VIO_BACKCOURT`) & 8-second count (`VIO_8S`)
        let held_ball_x = ox + libm::cos(facing) * 0.28;
        if self.state.ball_in_frontcourt
            && oz <= 0.02
            && self.player_control_touches_backcourt(owner_team, owner_r, held_ball_x)
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, off_side, owner_r);
            return Ok(());
        }
        if !self.state.ball_in_frontcourt
            && self.player_control_is_in_frontcourt(owner_team, owner_r, held_ball_x)
        {
            self.state.ball_in_frontcourt = true;
            self.state.backcourt_8s_timer_ds = 0;
        } else if !self.state.ball_in_frontcourt && self.advance_backcourt_count(off_side, owner_r)
        {
            return Ok(());
        }

        // 3. Physical contact fouls (Charge / Blocking / Illegal Screen)
        if self.evaluate_live_contact_fouls(off_idx, def_idx, contact_pairs)? {
            return Ok(());
        }
        // 3b. Official error and flopping: independent referee-noise slots
        // (cid 0xFF -> slot 32, cid 0x0F -> slot 15) never shift a budgeted draw.
        if self.inadvertent_whistle_fires()? {
            return Ok(());
        }
        if self.flopping_fires(contact_pairs)? {
            return Ok(());
        }

        // 4. Live dribble carry/palming (mapped to the frozen generic traveling RuleCode)
        let ball_height_above_owner = previous_ball_z_m - oz;
        if previous_ball_state == BallState::Dribble
            && dribble_carry_violation(
                self.state.players[usize::from(owner_r)]
                    .footwork
                    .dribble_status,
                ball_height_above_owner,
                oz,
            )
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
            return Ok(());
        }

        // 5. Dribble step tracking & Travel violation (`VIO_TRAVEL`)
        {
            let spd = libm::hypot(o_vx, o_vy);
            let owner_p = &mut self.state.players[owner_r as usize];
            if Self::dribble_movement_counts(self.state.ball.ball_state, spd, owner_p.action_state)
            {
                owner_p.dribbles_since_catch = owner_p.dribbles_since_catch.saturating_add(1);
            }
            if owner_p.footwork.foot_touched_down_while_lifted
                && !crate::tactics::release_clears_pivot_lift(&owner_p.footwork)
            {
                self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                return Ok(());
            }
            if tracks_held_ball_footfalls(&owner_p.footwork) {
                let (px_m, py_m) = owner_p
                    .footwork
                    .pivot_pos_mm
                    .map_or((ox, oy), |(xmm, ymm)| {
                        (xmm as f64 / 1000.0, ymm as f64 / 1000.0)
                    });
                if libm::hypot(ox - px_m, oy - py_m) >= 0.95 {
                    // 移动方向偏向哪一侧由速度与朝向的叉积符号决定
                    let moving_left = o_vx * libm::sin(owner_p.facing_rad)
                        - o_vy * libm::cos(owner_p.facing_rad)
                        > 0.0;
                    let pivot_already_lifted = owner_p.footwork.pivot_lifted_for_shot_or_pass
                        && owner_p.footwork.release_tick.is_none();
                    let (pivot_foot, steps, outcome) =
                        crate::tactics::advance_footwork_step(&owner_p.footwork, moving_left);
                    owner_p.footwork.pivot_foot = pivot_foot;
                    owner_p.footwork.steps_since_gather = steps;
                    // A legal step by the non-pivot foot does not move the pivot's anchor.
                    if !pivot_already_lifted {
                        if let (Ok((qpx, _)), Ok((qpy, _))) = (quantize_mm(ox), quantize_mm(oy)) {
                            owner_p.footwork.pivot_pos_mm = Some((qpx, qpy));
                        }
                    }
                    match outcome {
                        crate::tactics::PivotOutcome::Travel => {
                            self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                            return Ok(());
                        }
                        crate::tactics::PivotOutcome::MustRelease => {
                            owner_p.footwork.pivot_lifted_for_shot_or_pass = true;
                        }
                        crate::tactics::PivotOutcome::Legal => {}
                    }
                }
            }
        }

        // 6. NBA 5-second back-to-basket (`VIO_5S_POST`) & FIBA 5-second closely-guarded (`VIO_5S_CLOSELY_GUARDED`)
        if self.ruleset.clocks.back_to_basket_zone != 0
            && self.state.ball_in_frontcourt
            && self.state.game_clock_running
            && self.state.players[owner_r as usize].action_state == PlayerActionState::PostBackdown
            && (self.geom.half_length_m - ox * attack_dir) <= self.geom.paint_length_m
        {
            self.state.back_to_basket_timer_ds =
                self.state.back_to_basket_timer_ds.saturating_add(1);
            if self.state.back_to_basket_timer_ds >= 50 {
                self.trigger_turnover_stoppage(RuleCode::VIO_5S_POST, off_side, owner_r);
                return Ok(());
            }
        } else {
            self.state.back_to_basket_timer_ds = 0;
        }

        let mut closely_guarded_violation_pending = false;
        if self.ruleset.clocks.closely_guarded_5sec_enabled && self.state.game_clock_running {
            let is_holding = matches!(
                self.state.players[owner_r as usize].footwork.dribble_status,
                DribbleStatus::LiveTripleThreat
                    | DribbleStatus::Gathered
                    | DribbleStatus::AirborneWithBall
            );
            let mut closely_guarded = false;
            for p_pos in 0..5 {
                let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
                if dr == ROSTER_IDX_NONE {
                    continue;
                }
                let defender = &self.state.players[usize::from(dr)];
                let dx = ox - defender.x_m;
                let dy = oy - defender.y_m;
                let distance = libm::hypot(dx, dy);
                let facing_cosine = if distance > 1.0e-6 {
                    (libm::cos(defender.facing_rad) * dx + libm::sin(defender.facing_rad) * dy)
                        / distance
                } else {
                    1.0
                };
                let defender_speed = libm::hypot(defender.vx_m_s, defender.vy_m_s);
                let defender_grounded = defender.z_m <= 0.02 && defender.vz_m_s <= 0.0;
                let vertical_contest_airborne = defender.action_state
                    == PlayerActionState::ContestJump
                    && (defender.z_m > 0.02 || defender.vz_m_s > 0.05)
                    && defender_speed <= 0.75;
                let active_legal_guard = fiba_active_legal_guarding_position(
                    defender.lgp_established_tick.is_some(),
                    defender_speed,
                    facing_cosine,
                    defender_grounded,
                    vertical_contest_airborne,
                );
                closely_guarded |= fiba_closely_guarded(
                    self.state.players[usize::from(owner_r)]
                        .footwork
                        .dribble_status,
                    distance,
                    active_legal_guard,
                );
            }
            let (next_timer, violation) = advance_fiba_closely_guarded_timer(
                self.state.closely_guarded_timer_ds,
                is_holding && closely_guarded,
            );
            self.state.closely_guarded_timer_ds = next_timer;
            closely_guarded_violation_pending = violation;
        } else {
            self.state.closely_guarded_timer_ds = 0;
        }

        // Stage 3.5: Asynchronous L3 off-ball (4 attackers) & defense (5 defenders) intent decisions
        self.step_offball_decisions(off_idx);
        self.step_defense_decisions(def_idx);

        // Stage 4: Ball-handler EPV / Endgame WP decision!
        self.evaluate_ball_handler_decision(
            off_idx,
            def_idx,
            owner_slot,
            owner_r,
            (ox, oy),
            attack_dir,
        )?;
        if !self.screen_has_live_handler(off_idx, usize::from(owner_slot) % 5) {
            self.revoke_onball_screen(off_idx, usize::from(owner_slot) % 5);
        }
        if closely_guarded_violation_pending {
            let shooter_winding_up = self.player_has_pending_shot(owner_r);
            let shot_started = self.state.ball.shot_ctx.as_ref().is_some_and(|shot| {
                shot.shooter_roster_idx == owner_r && shot.release_tick == self.state.sim_tick
            });
            let dribble_started = self.state.players[usize::from(owner_r)]
                .footwork
                .dribble_status
                == DribbleStatus::Dribbling
                || matches!(
                    self.state.players[usize::from(owner_r)].action_state,
                    PlayerActionState::Drive | PlayerActionState::Dribble
                );
            let possession_still_unacted = self.state.game_phase == GamePhase::LiveBall
                && self.state.ball.owner_slot == Some(owner_slot)
                && !shooter_winding_up
                && !shot_started
                && !dribble_started;
            if possession_still_unacted {
                self.trigger_turnover_stoppage(RuleCode::VIO_5S_CLOSELY_GUARDED, off_side, owner_r);
                return Ok(());
            }
            self.state.closely_guarded_timer_ds = 0;
        }
        self.check_paint_clocks(off_side);

        Ok(())
    }

    fn tick_transition_window(&mut self, off_idx: usize) {
        let timer = &mut self.state.transition_window_ds[off_idx];
        *timer = timer.saturating_sub(1);
        if *timer == 0 {
            self.release_transition_plan(off_idx);
        }
    }

    fn release_transition_plan(&mut self, off_idx: usize) {
        let Some(plan) = self
            .state
            .transition_lanes
            .filter(|plan| usize::from(plan.side) == off_idx)
        else {
            return;
        };
        self.state.transition_lanes = None;
        if let Some(strict) = self.intent.strict_policy.as_mut() {
            for (slot, &roster) in plan.lineup.iter().enumerate() {
                if roster == ROSTER_IDX_NONE || plan.lanes[slot] == 5 {
                    continue;
                }
                if let Some(actor) = strict.actors[usize::from(roster)].as_mut() {
                    if matches!(
                        actor.movement.active().map(|active| active.route),
                        Some(crate::intent::OffBallRoute::CustomSpot { .. })
                    ) {
                        actor.movement = crate::intent::MoveCommitment::default();
                    }
                }
            }
        }
    }

    fn step_player_kinematics_and_ccd(
        &mut self,
        off_idx: usize,
        def_idx: usize,
    ) -> Result<ContactPairs, RngBudgetExceeded> {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let owner_slot_opt = self.state.ball.owner_slot;
        let ball_xy = (self.state.ball.position_m[0], self.state.ball.position_m[1]);
        let ball_vel = (
            self.state.ball.velocity_m_s[0],
            self.state.ball.velocity_m_s[1],
        );
        let receiver_pos = self
            .state
            .ball
            .pass_ctx
            .filter(|pass| {
                pass.target_slot.team_index() == off_idx && pass.target_slot != pass.passer_slot
            })
            .map(|pass| pass.target_slot.lineup_pos());
        let handler_pos_opt = owner_slot_opt.map(|slot| usize::from(slot) % 5);
        let passer_pos = self
            .state
            .ball
            .pass_ctx
            .filter(|pass| pass.passer_slot.team_index() == off_idx)
            .map(|pass| pass.passer_slot.lineup_pos());
        let handler_pos_idx = if self.state.transition_window_ds[off_idx] > 0 {
            handler_pos_opt.or(passer_pos).or(receiver_pos)
        } else {
            handler_pos_opt.or(receiver_pos)
        }
        .unwrap_or(0);
        if let Some(handler) = handler_pos_opt.or(passer_pos) {
            self.lock_transition_lanes(off_idx, handler);
        }
        let in_frontcourt = self.state.ball_in_frontcourt;
        let score_deficit = i32::from(self.state.team_states[off_idx].score_on_court)
            - i32::from(self.state.team_states[def_idx].score_on_court);
        let full_press = if self.state.full_court_press[def_idx] {
            true
        } else {
            let observation = self.team_policy_observation(def_idx);
            let proposed = decision::decide_without_rng(
                self.policies
                    .at::<decision::FullCourtPress>(observation.side),
                &observation,
                &[false, true],
                &self.teams[def_idx].tactics.full_court_press_clutch,
                |&clutch| {
                    Some(
                        clutch
                            && observation.quarter >= 4
                            && observation.game_clock_ds <= 1200
                            && (1..=12).contains(&score_deficit),
                    )
                },
                |_| true,
            );
            let mut use_press = self
                .accept_policy::<decision::FullCourtPress>(def_idx, proposed)
                .unwrap_or(false);
            if !in_frontcourt
                && self.state.possession_tick == 1
                && self.decision_router.has_custom_provider(
                    observation.side,
                    crate::unified_decision::DecisionKind::DefenseScheme,
                )
            {
                let mut pctx = std::collections::BTreeMap::new();
                pctx.insert("situation".to_string(), "full_court_press_check".to_string());
                pctx.insert("score_deficit".to_string(), score_deficit.to_string());
                let legal = vec![
                    crate::unified_decision::LegalAction {
                        id: "halfcourt_defense".to_string(),
                        label: "Halfcourt Defense".to_string(),
                        description: "Drop back into standard halfcourt defensive shell".to_string(),
                        code_score: Some(if use_press { 0.35 } else { 0.85 }),
                    },
                    crate::unified_decision::LegalAction {
                        id: "enable_full_court_press".to_string(),
                        label: "Enable Full Court Press".to_string(),
                        description: "Apply full-court pressure on backcourt ball advance".to_string(),
                        code_score: Some(if use_press { 0.85 } else { 0.25 }),
                    },
                ];
                let mut rng = || 0.5;
                if let Some(chosen_id) = self.invoke_unified_decision(
                    def_idx,
                    crate::unified_decision::DecisionKind::DefenseScheme,
                    None,
                    "Decide whether to apply a full-court press or drop into halfcourt defense.",
                    legal,
                    pctx,
                    &mut rng,
                ) {
                    use_press = chosen_id == "enable_full_court_press";
                }
            }
            use_press
        };

        let handler_r = self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx];
        let (handler_xy, handler_is_driving) = if handler_r != ROSTER_IDX_NONE {
            let hp = &self.state.players[handler_r as usize];
            (
                (hp.x_m, hp.y_m),
                owner_slot_opt.is_some()
                    && hp.action_state == PlayerActionState::Drive
                    && hp.action_timer_ds > 0,
            )
        } else {
            (ball_xy, false)
        };

        let pb_index = self
            .playbooks
            .iter()
            .position(|p| p.play_id == self.state.active_play_id[off_idx]);

        let mut off_xy = [(0.0_f64, 0.0_f64); 5];
        let mut off_active = [false; 5];
        let mut def_xy = [(0.0_f64, 0.0_f64); 5];
        let mut def_active = [false; 5];
        for i in 0..5 {
            let or = self.state.team_states[off_idx].active_lineup_slots[i];
            if or != ROSTER_IDX_NONE {
                off_active[i] = true;
                off_xy[i] = (
                    self.state.players[or as usize].x_m,
                    self.state.players[or as usize].y_m,
                );
            }
            let dr = self.state.team_states[def_idx].active_lineup_slots[i];
            if dr != ROSTER_IDX_NONE {
                def_active[i] = true;
                def_xy[i] = (
                    self.state.players[dr as usize].x_m,
                    self.state.players[dr as usize].y_m,
                );
            }
        }
        let handler_perim_ok = self
            .geom
            .dist_to_rim(handler_xy.0, handler_xy.1, attack_dir)
            > 3.6;

        let screens = self.resolve_kinematic_screens(&KinematicScreenContext {
            off_idx,
            in_frontcourt,
            handler_pos_opt,
            handler_pos_idx,
            passer_pos,
            handler_perim_ok,
            handler_xy,
            pb_index,
            off_xy: &off_xy,
            off_active: &off_active,
        });
        let active_ball_screen = screens.active_ball_screen;
        let offball_screens_buf = screens.offball_screens_buf;
        let offball_screen_count = screens.offball_screen_count;
        let active_screener_pos = screens.nearby_screen.map(|(s, _)| s);
        let active_screen_target_pos = screens.nearby_screen.map(|(_, t)| t);
        let active_screen_xy = active_screener_pos.map(|s| off_xy[s]);

        // 防守协调在防守模块内完成，这里只接收可观测结果
        let coordination = self.coordinate_defense(
            def_idx,
            off_idx,
            handler_pos_idx,
            handler_r,
            handler_xy,
            handler_is_driving,
            in_frontcourt,
            active_ball_screen,
            active_screener_pos,
            active_screen_target_pos,
            active_screen_xy,
            full_press,
            &off_xy,
            &def_xy,
            &def_active,
            attack_dir,
        );
        #[cfg(test)]
        {
            self.defense_responsibility_probe[def_idx] = Some(coordination.probe);
        }
        // Paint occupancy by non-screener offensive players (public court observation)
        let paint_occupied = (0..5)
            .filter(|&p_pos| {
                if active_screener_pos == Some(p_pos) {
                    return false;
                }
                let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                r != ROSTER_IDX_NONE
                    && self.geom.dist_to_rim(
                        self.state.players[r as usize].x_m,
                        self.state.players[r as usize].y_m,
                        attack_dir,
                    ) < 3.8
            })
            .count()
            >= 1;
        let visible_defenders = core::array::from_fn(|i| def_active[i].then_some(def_xy[i]));
        let observed_pnr_cov = active_screen_xy.and_then(|screen| {
            observe_pnr_coverage(handler_xy, screen, &visible_defenders, attack_dir)
        });
        self.intent.observed_coverage[off_idx] =
            observed_pnr_cov.map_or(SELF_COACH_NONE, |kind| kind as u8);
        let visible_handler_def_xy =
            nearest_visible_defender(&visible_defenders, handler_xy, attack_dir);
        let initial_active_cutter_count: usize = (0..5)
            .filter(|&p_pos| {
                let rr = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                rr != ROSTER_IDX_NONE
                    && self.state.players[rr as usize].offball_cut_timer_ds > 0
                    && matches!(
                        self.state.players[rr as usize].offball_cut_kind,
                        1 | 2 | 4 | 5
                    )
            })
            .count();
        let strict_offball = self.strict_offball_slots(
            off_idx,
            self.state
                .ball
                .owner_slot
                .filter(|slot| usize::from(*slot) / 5 == off_idx)
                .map(|slot| usize::from(slot) % 5)
                .or(handler_pos_opt),
        );
        // Re-check committed control from the authoritative owner slot at the
        // same boundary that builds off-ball plans; slot metadata can lag it.
        let committed_owner_pos = self
            .state
            .ball
            .owner_slot
            .filter(|slot| usize::from(*slot) / 5 == off_idx)
            .map(|slot| usize::from(slot) % 5);
        // The in-flight receiver's catch target is kernel-owned. They are still
        // asked, but the accepted route never replaces that execution target.
        let engine_owned_slots: [bool; 5] = core::array::from_fn(|slot| receiver_pos == Some(slot));

        let mut kinematic_plans = self.compute_kinematic_plans(KinematicPlanContext {
            off_idx,
            def_idx,
            in_frontcourt,
            full_press,
            owner_slot_opt,
            handler_pos_idx,
            handler_xy,
            handler_is_driving,
            receiver_pos,
            ball_xy,
            ball_vel,
            attack_dir,
            rim_xy,
            pb_index,
            paint_occupied,
            observed_pnr_cov,
            active_ball_screen,
            offball_screens: &offball_screens_buf[..offball_screen_count],
            off_xy: &off_xy,
            off_active: &off_active,
            def_xy: &def_xy,
            def_active: &def_active,
            visible_handler_def_xy,
            coordination: &coordination,
            strict_offball,
            initial_active_cutter_count,
        });
        let phase_storage = self.active_play_phase(off_idx);
        let phase_opt = phase_storage.as_ref();
        let mut is_screen_or_dho = [false; 5];
        if let Some((sp, tp)) = active_ball_screen {
            is_screen_or_dho[sp.min(4)] = true;
            is_screen_or_dho[tp.min(4)] = true;
        }
        for screen in &offball_screens_buf[..offball_screen_count] {
            is_screen_or_dho[screen.screener_pos.min(4)] = true;
            is_screen_or_dho[screen.cutter_pos.min(4)] = true;
        }
        if let Some(ph) = phase_opt {
            for r_i in 0..5 {
                let Some(pos_i) = self.state.slot_bindings[off_idx].slot_for_role(r_i) else {
                    continue;
                };
                let act_i = ph.actions[r_i];
                if act_i.0 == 5 {
                    is_screen_or_dho[pos_i] = true;
                    if let Some(tgt_i) =
                        self.state.slot_bindings[off_idx].slot_for_role(act_i.3 as usize)
                    {
                        is_screen_or_dho[tgt_i] = true;
                    }
                }
            }
        }
        if strict_offball.contains(&true) {
            self.apply_strict_offball(
                strict_policy::StrictOffballSlots {
                    off: off_idx,
                    enabled: strict_offball,
                    engine_owned: engine_owned_slots,
                    must_exit: &kinematic_plans.must_exit_paint,
                },
                active_ball_screen,
                &offball_screens_buf[..offball_screen_count],
                &mut kinematic_plans.plans,
            );
            if let Some(owner_pos) = committed_owner_pos {
                let owner_r = self.state.team_states[off_idx].active_lineup_slots[owner_pos];
                if owner_r != ROSTER_IDX_NONE {
                    self.intent
                        .strict_policy
                        .as_mut()
                        .and_then(|state| state.actors[usize::from(owner_r)].as_mut())
                        .map(|actor| actor.movement = crate::intent::MoveCommitment::default());
                }
            }
        }
        // 进攻目标分离在前后场均生效：普通队友 2.5 m，掩护 / 递手参与者 1.95 m
        #[cfg(any(test, feature = "baseline-probe"))]
        for p_pos in 0..5 {
            if let Some((x, y, _, _, _)) = kinematic_plans.plans[p_pos] {
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    0,
                    x,
                    y,
                    0.0,
                    0.0,
                );
            }
        }
        // L1 movement consumes committed L3 off-ball intent targets for free off-ball attackers
        for p_pos in 0..5 {
            if handler_pos_opt == Some(p_pos)
                || engine_owned_slots[p_pos]
                || is_screen_or_dho[p_pos]
                || kinematic_plans.must_exit_paint[p_pos]
            {
                continue;
            }
            let rr = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if rr == ROSTER_IDX_NONE {
                continue;
            }
            if let (Some([ix, iy]), Some((ref mut tx, ref mut ty, _, _, _))) = (
                self.offball_intent_target_xy(off_idx, rr),
                kinematic_plans.plans[p_pos].as_mut(),
            ) {
                *tx = (*tx * 0.35 + ix * 0.65).clamp(-13.8, 13.8);
                *ty = (*ty * 0.35 + iy * 0.65).clamp(-7.2, 7.2);
            }
        }
        self.separate_offensive_targets(
            offense::TargetSeparationContext {
                off_idx,
                handler_pos: handler_pos_opt,
                receiver_pos,
                is_screen_or_dho: &is_screen_or_dho,
                must_exit_paint: &kinematic_plans.must_exit_paint,
                off_xy: &off_xy,
                off_active: &off_active,
                attack_dir,
                in_frontcourt,
            },
            &mut kinematic_plans.plans,
        );
        #[cfg(any(test, feature = "baseline-probe"))]
        for p_pos in 0..5 {
            if let Some((x, y, _, _, _)) = kinematic_plans.plans[p_pos] {
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    1,
                    x,
                    y,
                    0.0,
                    0.0,
                );
            }
        }
        if self.shot_kinematics.is_some() {
            let prev_osh = self
                .state
                .offball_spacing_hysteresis
                .as_deref()
                .copied()
                .filter(|o| o.possession_id == self.state.possession_id);
            let mut next_osh = crate::state::OffballSpacingHysteresis {
                possession_id: self.state.possession_id,
                active_mask: 0,
                target_xy_m: [[0.0; 2]; 5],
                hold_ticks: [0; 5],
            };
            for p_pos in 0..5 {
                let slot_u8 = (off_idx * 5 + p_pos) as u8;
                let exempt = owner_slot_opt == Some(slot_u8)
                    || receiver_pos == Some(p_pos)
                    || is_screen_or_dho[p_pos]
                    || kinematic_plans.cut_triggers[p_pos].is_some()
                    || kinematic_plans.immediate_lane_exit[p_pos]
                    || kinematic_plans.must_exit_paint[p_pos];
                if exempt {
                    continue;
                }
                if let Some((nx, ny, spd, urgency, reason)) = kinematic_plans.plans[p_pos] {
                    if !nx.is_finite() || !ny.is_finite() || nx.abs() > 20.0 || ny.abs() > 15.0 {
                        continue;
                    }
                    let crowded_with_teammate = (0..5).any(|other| {
                        other != p_pos
                            && off_active[other]
                            && libm::hypot(
                                off_xy[p_pos].0 - off_xy[other].0,
                                off_xy[p_pos].1 - off_xy[other].1,
                            ) < 2.40
                    });
                    if crowded_with_teammate {
                        continue;
                    }
                    let bit = 1u8 << p_pos;
                    if let Some(prev) = prev_osh {
                        let max_hold = if handler_is_driving { 4 } else { 8 };
                        if (prev.active_mask & bit) != 0 && prev.hold_ticks[p_pos] < max_hold {
                            let [lx, ly] = prev.target_xy_m[p_pos];
                            if libm::hypot(nx - lx, ny - ly) < 0.55 {
                                kinematic_plans.plans[p_pos] =
                                    Some((lx, ly, spd, urgency, reason));
                                next_osh.active_mask |= bit;
                                next_osh.target_xy_m[p_pos] = [lx, ly];
                                next_osh.hold_ticks[p_pos] =
                                    prev.hold_ticks[p_pos].saturating_add(1);
                                continue;
                            }
                        }
                    }
                    next_osh.active_mask |= bit;
                    next_osh.target_xy_m[p_pos] = [nx, ny];
                    next_osh.hold_ticks[p_pos] = 1;
                }
            }
            self.state.offball_spacing_hysteresis = if next_osh.active_mask == 0 {
                None
            } else {
                Some(Box::new(next_osh))
            };
        }

        for (p_pos, &trigger) in kinematic_plans.cut_triggers.iter().enumerate() {
            if let Some((ck, ct, cs)) = trigger {
                let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                if r != ROSTER_IDX_NONE {
                    let op = &mut self.state.players[r as usize];
                    if op.offball_cut_timer_ds == 0 {
                        op.offball_cut_kind = ck;
                        op.offball_cut_timer_ds = ct;
                        op.offball_cut_side = cs;
                    }
                }
            }
        }

        let mut batch = self.build_ccd_actors(CcdBuildContext {
            off_idx,
            def_idx,
            in_frontcourt,
            handler_is_driving,
            owner_slot_opt,
            receiver_pos,
            ball_xy,
            attack_dir,
            rim_xy,
            coordination: &coordination,
            off_xy: &off_xy,
            off_active: &off_active,
            plans: &kinematic_plans.plans,
            immediate_lane_exit: &kinematic_plans.immediate_lane_exit,
            must_exit_paint: &kinematic_plans.must_exit_paint,
            is_screen_or_dho: &is_screen_or_dho,
        });

        // 进攻球员速度级分离在 CCD 之前施加，保证队友之间保持 2.0 m 的预测间距
        #[cfg(any(test, feature = "baseline-probe"))]
        let before_sep: [(f64, f64); 5] = core::array::from_fn(|p| {
            let i = batch.off_actor_idx[p];
            if i == usize::MAX {
                (0.0, 0.0)
            } else {
                (batch.actors[i].vx, batch.actors[i].vy)
            }
        });
        let mut exempt_pairs = offense::ActiveTeammatePairs::EMPTY;
        if self.shot_kinematics.is_some() {
            let can_exempt = |a: usize, b: usize| -> bool {
                if a >= 5 || b >= 5 || a == b || !off_active[a] || !off_active[b] {
                    return false;
                }
                let d = libm::hypot(off_xy[a].0 - off_xy[b].0, off_xy[a].1 - off_xy[b].1);
                // Preserve tight screen/DHO rubs (1.85..=2.20 m) while still letting
                // soft separation prevent crowding (< 1.85 m).
                (1.95..=2.20).contains(&d)
            };
            if let Some((scr, usr)) = active_ball_screen {
                if can_exempt(scr, usr) {
                    exempt_pairs.insert(scr, usr);
                }
            }
            for obs in &offball_screens_buf[..offball_screen_count] {
                if can_exempt(obs.screener_pos, obs.cutter_pos) {
                    exempt_pairs.insert(obs.screener_pos, obs.cutter_pos);
                }
            }
            if let Some(hp) = handler_pos_opt {
                for (p_pos, &is_dho) in is_screen_or_dho.iter().enumerate() {
                    if is_dho && p_pos != hp && can_exempt(hp, p_pos) {
                        exempt_pairs.insert(hp, p_pos);
                    }
                }
            }
        }
        self.enforce_offensive_separation(
            off_idx,
            handler_pos_opt,
            receiver_pos,
            &batch.off_holding_screen,
            &kinematic_plans.must_exit_paint,
            exempt_pairs,
            &batch.off_caps,
            &batch.off_navigation,
            &mut batch.actors[..batch.actor_count],
            &batch.off_actor_idx,
        );
        #[cfg(any(test, feature = "baseline-probe"))]
        for (p_pos, &(prev_vx, prev_vy)) in before_sep.iter().enumerate() {
            let i = batch.off_actor_idx[p_pos];
            if i != usize::MAX {
                let a = batch.actors[i];
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    baseline_probe::stage::POST_STEERING,
                    a.x,
                    a.y,
                    a.vx,
                    a.vy,
                );
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    baseline_probe::stage::VEL_SEP_DELTA,
                    a.x,
                    a.y,
                    a.vx - prev_vx,
                    a.vy - prev_vy,
                );
            }
        }
        let contact_pairs = self.run_ccd_on_actors(&mut batch.actors[..batch.actor_count]);
        if strict_offball.contains(&true) {
            self.record_strict_screen_contacts(off_idx, strict_offball, contact_pairs.as_slice());
        }
        self.observe_screen_tick(
            off_idx,
            active_ball_screen,
            &offball_screens_buf[..offball_screen_count],
            contact_pairs.as_slice(),
            &off_xy,
            &def_xy,
        );
        self.sync_ball_with_owner();
        #[cfg(any(test, feature = "baseline-probe"))]
        for p_pos in 0..5 {
            let roster = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if roster != ROSTER_IDX_NONE {
                let player = self.state.players[usize::from(roster)];
                baseline_probe::record_pipeline(
                    self.state.sim_tick,
                    (off_idx * 5 + p_pos) as u8,
                    7,
                    player.x_m,
                    player.y_m,
                    player.vx_m_s,
                    player.vy_m_s,
                );
            }
        }

        Ok(contact_pairs)
    }

    fn resolve_kinematic_screens(&mut self, ctx: &KinematicScreenContext<'_>) -> ResolvedScreens {
        let &KinematicScreenContext {
            off_idx,
            in_frontcourt,
            handler_pos_opt,
            handler_pos_idx,
            passer_pos,
            handler_perim_ok,
            handler_xy,
            pb_index,
            off_xy,
            off_active,
        } = ctx;
        let pb_opt = pb_index.map(|i| &self.playbooks[i]);
        let phase_storage = self.active_play_phase(off_idx);
        let phase_opt = phase_storage.as_ref();
        let mut active_ball_screen: Option<(usize, usize)> = None;
        let mut offball_screens_buf = [OffBallScreen {
            screener_pos: 0,
            cutter_pos: 0,
            screener_xy: (0.0, 0.0),
        }; MAX_CONCURRENT_OFFBALL_SCREENS];
        let mut offball_screen_count = 0usize;
        let mut eligible_on_ball = [None; 5];
        let mut eligible_off_ball = [None; 5];
        if let Some(phase) = phase_opt {
            if in_frontcourt {
                for (r_idx, act) in phase.actions.iter().enumerate() {
                    if act.0 != 2 {
                        continue;
                    }
                    let Some(scr_p) = self.state.slot_bindings[off_idx].slot_for_role(r_idx) else {
                        continue;
                    };
                    let raw_tgt_role = (act.3 as usize).min(4);
                    let targets_handler_role = pb_opt
                        .is_some_and(|pb| raw_tgt_role == (pb.role_priority[0] as usize).min(4))
                        || phase.actions[raw_tgt_role].0 == 1;
                    if !off_active[scr_p] || handler_pos_opt == Some(scr_p) {
                        continue;
                    }
                    let tgt_p_opt = self.state.slot_bindings[off_idx].slot_for_role(raw_tgt_role);
                    if targets_handler_role
                        || tgt_p_opt.is_some_and(|tgt_p| {
                            handler_pos_opt == Some(tgt_p) || passer_pos == Some(tgt_p)
                        })
                    {
                        if !handler_perim_ok
                            || !self.screen_has_live_handler(off_idx, handler_pos_idx)
                        {
                            continue;
                        }
                        eligible_on_ball[r_idx] = Some((scr_p as u8, handler_pos_idx as u8));
                        active_ball_screen.get_or_insert((scr_p, handler_pos_idx));
                    } else if let Some(tgt_p) = tgt_p_opt {
                        if tgt_p != scr_p
                            && self.screen_beneficiary_available(
                                self.state.team_states[off_idx].active_lineup_slots[tgt_p],
                            )
                        {
                            eligible_off_ball[r_idx] = Some((scr_p as u8, tgt_p as u8));
                            if let Some(sr_xy) = off_active[scr_p].then(|| off_xy[scr_p]) {
                                // Up to three off-ball screens may run at once, so a
                                // five-player set can present concurrent screens. A
                                // second screener for the same cutter stays legal;
                                // only an identical screener/cutter pair is dropped.
                                if offball_screen_count < MAX_CONCURRENT_OFFBALL_SCREENS
                                    && !offball_screens_buf[..offball_screen_count].iter().any(
                                        |screen| {
                                            screen.screener_pos == scr_p
                                                && screen.cutter_pos == tgt_p
                                        },
                                    )
                                {
                                    offball_screens_buf[offball_screen_count] = OffBallScreen {
                                        screener_pos: scr_p,
                                        cutter_pos: tgt_p,
                                        screener_xy: sr_xy,
                                    };
                                    offball_screen_count += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        if in_frontcourt && phase_opt.is_some() {
            let team = self.team_policy_observation(off_idx);
            let observation = decision::ScreenAssignmentObservation {
                team,
                eligible_on_ball,
                eligible_off_ball,
            };
            let legacy = decision::ScreenAssignments {
                on_ball: active_ball_screen.map(|(a, b)| (a as u8, b as u8)),
                off_ball: core::array::from_fn(|i| {
                    (i < offball_screen_count).then(|| {
                        let screen = offball_screens_buf[i];
                        (screen.screener_pos as u8, screen.cutter_pos as u8)
                    })
                }),
            };
            let policy = self.policies.at::<decision::AssignScreens>(team.side);
            let proposed = decision::decide_without_rng(
                policy,
                &observation,
                &[],
                &legacy,
                |default_plan| Some(*default_plan),
                |plan| {
                    let mut used = [false; 5];
                    if let Some(pair) = plan.on_ball {
                        if pair.0 == pair.1 || !eligible_on_ball.contains(&Some(pair)) {
                            return false;
                        }
                        used[usize::from(pair.0)] = true;
                    }
                    for pair in plan.off_ball.into_iter().flatten() {
                        if !eligible_off_ball.contains(&Some(pair)) || used[usize::from(pair.0)] {
                            return false;
                        }
                        used[usize::from(pair.0)] = true;
                    }
                    true
                },
            );
            let selected = self
                .accept_policy::<decision::AssignScreens>(off_idx, proposed)
                .unwrap_or(decision::ScreenAssignments {
                    on_ball: None,
                    off_ball: [None; 3],
                });
            active_ball_screen = selected
                .on_ball
                .map(|(a, b)| (usize::from(a), usize::from(b)));
            offball_screen_count = 0;
            for (a, b) in selected.off_ball.into_iter().flatten() {
                let screener_pos = usize::from(a);
                offball_screens_buf[offball_screen_count] = OffBallScreen {
                    screener_pos,
                    cutter_pos: usize::from(b),
                    screener_xy: off_xy[screener_pos],
                };
                offball_screen_count += 1;
            }
        }
        // Anticipation is not contact: preserve the defense's lookahead gate.
        let nearby_screen = active_ball_screen.filter(|&(screener, _)| {
            let (sx, sy) = off_xy[screener];
            libm::hypot(sx - handler_xy.0, sy - handler_xy.1) < 2.8
                || self.state.play_screen_contact_ds[off_idx] > 0
        });
        if active_ball_screen.is_none() {
            self.state.screen_ready_ticks[off_idx] = 0;
            self.state.play_screen_contact_ds[off_idx] = 0;
        }
        ResolvedScreens {
            active_ball_screen,
            offball_screens_buf,
            offball_screen_count,
            nearby_screen,
        }
    }

    fn compute_kinematic_plans(&mut self, ctx: KinematicPlanContext<'_>) -> KinematicPlans {
        let KinematicPlanContext {
            off_idx,
            def_idx,
            in_frontcourt,
            full_press,
            owner_slot_opt,
            handler_pos_idx,
            handler_xy,
            handler_is_driving,
            receiver_pos,
            ball_xy,
            ball_vel,
            attack_dir,
            rim_xy,
            pb_index,
            paint_occupied,
            observed_pnr_cov,
            active_ball_screen,
            offball_screens: offball_screens_slice,
            off_xy,
            off_active,
            def_xy,
            def_active,
            visible_handler_def_xy,
            coordination,
            strict_offball,
            initial_active_cutter_count,
        } = ctx;
        let pb_opt = pb_index.map(|i| &self.playbooks[i]);
        let phase_storage = self.active_play_phase(off_idx);
        let phase_opt = phase_storage.as_ref();
        let visible_defenders = core::array::from_fn(|i| def_active[i].then_some(def_xy[i]));
        let nearest_defender =
            |target: (f64, f64)| nearest_visible_defender(&visible_defenders, target, attack_dir);
        let mut active_cutter_count = initial_active_cutter_count;
        let mut planned_off_xy = *off_xy;

        // Compute kinematic plans across both teams cleanly before mutating player state
        let mut plans: [Option<offense::OffensePlan>; 10] = [None; 10];
        let mut immediate_lane_exit = [false; 10];
        let mut must_exit_paint = [false; 5];
        let mut cut_triggers: [Option<(u8, u8, i8)>; 5] = [None; 5];
        for team_idx in 0..2 {
            let offset = team_idx * 15;
            let is_off = team_idx == off_idx;
            for p_pos in 0..5 {
                let slot_idx = team_idx * 5 + p_pos;
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = (r as usize).saturating_sub(offset);
                let Some(snap) = self.teams[team_idx].players.get(rank) else {
                    continue;
                };
                let is_handler = is_off && owner_slot_opt == Some(slot_idx as u8);
                let plan = if is_off {
                    let my_def_xy = nearest_defender(off_xy[p_pos]);
                    let legacy_target = || {
                        self.compute_offense_kinematic_target(offense::OffenseTargetContext {
                            off_idx,
                            p_pos,
                            roster_idx: r,
                            snap,
                            is_handler,
                            in_frontcourt,
                            handler_pos_idx,
                            handler_xy,
                            handler_def_xy: visible_handler_def_xy,
                            my_def_xy,
                            handler_is_driving,
                            pb_opt,
                            phase_opt,
                            paint_occupied,
                            active_cutter_count,
                            observed_pnr_cov,
                            active_ball_screen,
                            offball_screens: offball_screens_slice,
                            action_v2_opt: self.active_play_graph_action(off_idx, p_pos),
                            off_xy: &planned_off_xy,
                            off_active,
                            def_xy,
                            def_active,
                            attack_dir,
                            rim_xy,
                        })
                    };
                    let player = &self.state.players[usize::from(r)];
                    let engine_owned_target = receiver_pos == Some(p_pos)
                        || (is_handler
                            && (player.shot_windup_ticks > 0
                                || self.player_has_pending_shot(r)
                                || (player.action_state == PlayerActionState::Drive
                                    && player.action_timer_ds > 0)));
                    let (mut tx, mut ty, mut act_ov, mut spd_scale, new_cut, handoff_error) =
                        if engine_owned_target {
                            let target = legacy_target();
                            (
                                target.x_m,
                                target.y_m,
                                target.action,
                                target.tempo,
                                target.cut_trigger,
                                target.handoff_error,
                            )
                        } else if strict_offball[p_pos] {
                            (player.x_m, player.y_m, None, 0.0, None, None)
                        } else {
                            let observation = self.player_policy_observation(off_idx, r);
                            let bounds = self.geom.inbounds_nav_bounds(0.05);
                            let to_choice = |target: offense::OffenseKinematicTarget| {
                                decision::MovementChoice {
                                    target_m: [target.x_m, target.y_m],
                                    action: target.action,
                                    tempo: target.tempo,
                                    cut: target.cut_trigger,
                                }
                            };
                            // `legacy_target` must stay lazy so custom (non-legacy)
                            // OnBallMovement / OffBallTarget policies never trigger
                            // `compute_offense_kinematic_target` or `PlayHandoff`.
                            let mut handoff_error = None;
                            let validate =
                                |point_is_handler: bool, choice: &decision::MovementChoice| {
                                    let [x, y] = choice.target_m;
                                    x.is_finite()
                                        && y.is_finite()
                                        && bounds.clamp(x, y) == (x, y)
                                        && (0.0..=1.05).contains(&choice.tempo)
                                        && choice.action.is_none_or(|action| match action {
                                            PlayerActionState::Idle
                                            | PlayerActionState::Jog
                                            | PlayerActionState::Sprint => true,
                                            PlayerActionState::SetScreen => {
                                                !point_is_handler
                                                    && (active_ball_screen
                                                        .is_some_and(|(slot, _)| slot == p_pos)
                                                        || offball_screens_slice.iter().any(
                                                            |screen| screen.screener_pos == p_pos,
                                                        ))
                                            }
                                            _ => false,
                                        })
                                        && choice.cut.is_none_or(|(kind, ticks, side)| {
                                            !point_is_handler
                                                && (1..=5).contains(&kind)
                                                && (1..=16).contains(&ticks)
                                                && matches!(side, -1 | 1)
                                                && player.offball_cut_timer_ds == 0
                                        })
                                };
                            let target = if is_handler {
                                let policy = self.policies.at_player::<decision::OnBallMovement>(
                                    observation,
                                    self.player_policy_slot(observation.roster),
                                );
                                let result = decision::decide_without_rng(
                                    policy,
                                    &observation,
                                    &[],
                                    &(),
                                    |_| {
                                        let target = legacy_target();
                                        handoff_error = target.handoff_error;
                                        let mut choice = to_choice(target);
                                        let (cx, cy) = bounds.clamp(choice.target_m[0], choice.target_m[1]);
                                        choice.target_m = [cx, cy];
                                        choice.tempo = choice.tempo.clamp(0.0, 1.05);
                                        Some(choice)
                                    },
                                    |choice| validate(true, choice),
                                );
                                Self::accept_policy_at::<decision::OnBallMovement>(
                                    &mut self.first_policy_rejection,
                                    self.state.sim_tick,
                                    off_idx,
                                    result,
                                )
                            } else {
                                let policy = self.policies.at_player::<decision::OffBallTarget>(
                                    observation,
                                    self.player_policy_slot(observation.roster),
                                );
                                let result = decision::decide_without_rng(
                                    policy,
                                    &observation,
                                    &[],
                                    &(),
                                    |_| {
                                        let target = legacy_target();
                                        handoff_error = target.handoff_error;
                                        let mut choice = to_choice(target);
                                        let (cx, cy) = bounds.clamp(choice.target_m[0], choice.target_m[1]);
                                        choice.target_m = [cx, cy];
                                        choice.tempo = choice.tempo.clamp(0.0, 1.05);
                                        Some(choice)
                                    },
                                    |choice| validate(false, choice),
                                );
                                Self::accept_policy_at::<decision::OffBallTarget>(
                                    &mut self.first_policy_rejection,
                                    self.state.sim_tick,
                                    off_idx,
                                    result,
                                )
                            };
                            target.map_or(
                                (player.x_m, player.y_m, None, 0.0, None, handoff_error),
                                |m| {
                                    (
                                        m.target_m[0],
                                        m.target_m[1],
                                        m.action,
                                        m.tempo,
                                        m.cut,
                                        handoff_error,
                                    )
                                },
                            )
                        };
                    if let Some(error) = handoff_error {
                        Self::accept_policy_at::<decision::PlayHandoff>(
                            &mut self.first_policy_rejection,
                            self.state.sim_tick,
                            off_idx,
                            Err(error),
                        );
                    }
                    if let Some((ck, _, _)) = new_cut {
                        if matches!(ck, 1 | 2 | 4 | 5) {
                            active_cutter_count += 1;
                        }
                    }
                    cut_triggers[p_pos] = new_cut;
                    if is_handler && in_frontcourt {
                        tx = if attack_dir > 0.0 {
                            tx.max(1.35)
                        } else {
                            tx.min(-1.35)
                        };
                    }
                    let receiving = receiver_pos == Some(p_pos);
                    let player_ref = &self.state.players[r as usize];
                    let handler_needs_exit = is_handler
                        && player_ref.paint_timer_ds >= 16
                        && !(player_ref.action_state == PlayerActionState::Drive
                            && player_ref.action_timer_ds > 0
                            && player_ref.vx_m_s * attack_dir > 0.0)
                        && player_ref.shot_windup_ticks == 0
                        && !self.player_has_pending_shot(r)
                        && player_ref.footwork.dribble_status != DribbleStatus::Gathered;
                    let offball_needs_exit =
                        !is_handler && !receiving && player_ref.paint_timer_ds >= 15;
                    if in_frontcourt && (offball_needs_exit || handler_needs_exit) {
                        let (ex, ey) = Self::nearest_paint_exit_target(
                            &self.geom,
                            player_ref.x_m,
                            player_ref.y_m,
                            attack_dir,
                            rim_xy.0,
                        );
                        tx = ex;
                        ty = ey;
                        act_ov = None;
                        spd_scale = spd_scale.max(0.88);
                        must_exit_paint[p_pos] = true;
                    }
                    planned_off_xy[p_pos] = (tx, ty);
                    (tx, ty, act_ov, spd_scale, false)
                } else {
                    let debug_flags = std::cell::Cell::new(0);
                    let legacy_target = || {
                        let target =
                            self.compute_defense_kinematic_target(defense::DefenseTargetContext {
                                off_idx,
                                def_idx,
                                p_pos,
                                roster_idx: r,
                                in_frontcourt,
                                full_press,
                                handler_pos_idx,
                                handler_is_driving,
                                ball_xy,
                                ball_vel,
                                active_offball_screen: offball_screens_slice,
                                attack_dir,
                                rim_xy,
                                coordination,
                            });
                        debug_flags.set(target.debug_flags);
                        (
                            (target.x_m, target.y_m, target.action, target.tempo),
                            target.on_ball_flag,
                        )
                    };
                    let legacy_sprint = std::cell::Cell::new(false);
                    let observation = self.player_policy_observation(def_idx, r);
                    let policy = self.policies.at_player::<decision::DefenseTarget>(
                        observation,
                        self.player_policy_slot(observation.roster),
                    );
                    let bounds = self.geom.inbounds_nav_bounds(0.55);
                    let proposal = decision::decide_without_rng(
                        policy,
                        &observation,
                        &[],
                        &(),
                        |_| {
                            let ((x, y, action, tempo), sprint) = legacy_target();
                            legacy_sprint.set(sprint);
                            let (cx, cy) = bounds.clamp(x, y);
                            Some(decision::MovementChoice {
                                target_m: [cx, cy],
                                action,
                                tempo: tempo.clamp(0.0, 1.05),
                                cut: None,
                            })
                        },
                        |movement| {
                            let [x, y] = movement.target_m;
                            x.is_finite()
                                && y.is_finite()
                                && bounds.clamp(x, y) == (x, y)
                                && (0.0..=1.05).contains(&movement.tempo)
                                && movement.cut.is_none()
                                && movement.action.is_none_or(|action| {
                                    matches!(
                                        action,
                                        PlayerActionState::Idle
                                            | PlayerActionState::Jog
                                            | PlayerActionState::Sprint
                                            | PlayerActionState::DefSlide
                                            | PlayerActionState::Closeout
                                    )
                                })
                        },
                    );
                    let movement = Self::accept_policy_at::<decision::DefenseTarget>(
                        &mut self.first_policy_rejection,
                        self.state.sim_tick,
                        def_idx,
                        proposal,
                    );
                    #[cfg(test)]
                    if let Some(target) = movement {
                        self.transient_target_xy[slot_idx] =
                            (target.target_m[0], target.target_m[1]);
                    }
                    self.transient_debug_flags[slot_idx] |= debug_flags.get();
                    let p = &self.state.players[usize::from(r)];
                    movement.map_or((p.x_m, p.y_m, None, 0.0, false), |m| {
                        (
                            m.target_m[0],
                            m.target_m[1],
                            m.action,
                            m.tempo,
                            legacy_sprint.get(),
                        )
                    })
                };
                if is_off {
                    plans[slot_idx] = Some(plan);
                } else {
                    let (plan, exit) = self.paint_tap_out_override(def_idx, r, in_frontcourt, plan);
                    plans[slot_idx] = Some(plan);
                    immediate_lane_exit[slot_idx] = exit;
                }
            }
        }
        KinematicPlans {
            plans,
            immediate_lane_exit,
            must_exit_paint,
            cut_triggers,
        }
    }

    fn build_ccd_actors(&mut self, ctx: CcdBuildContext<'_>) -> CcdActorBatch {
        let CcdBuildContext {
            off_idx,
            def_idx,
            in_frontcourt,
            handler_is_driving,
            owner_slot_opt,
            receiver_pos,
            ball_xy,
            attack_dir,
            rim_xy,
            coordination,
            off_xy,
            off_active,
            plans,
            immediate_lane_exit,
            must_exit_paint,
            is_screen_or_dho,
        } = ctx;
        let actor_bounds = self.geom.playable_bounds(0.0);
        let mut actors = [CcdActor::placeholder(actor_bounds); MAX_CCD_ACTORS];
        let mut actor_count = 0usize;
        let mut off_actor_idx = [usize::MAX; 5];
        let mut off_caps = [0.0_f64; 5];
        let mut off_holding_screen = [false; 5];
        let mut off_navigation = [physics::NavigationVelocity::UNRESTRICTED; 5];
        let stop_bounds = self
            .geom
            .inbounds_nav_bounds(physics::NavigationVelocity::STOP_BUFFER_M);
        let locomotion = physics::LocomotionProfile::from_tunables(&self.tunables.physics);
        for team_idx in 0..2 {
            let offset = team_idx * 15;
            let is_off = team_idx == off_idx;
            for p_pos in 0..5 {
                let slot_idx = team_idx * 5 + p_pos;
                let Some((tx, ty, desired_action, speed_scale, is_on_ball_def_slot)) =
                    plans[slot_idx]
                else {
                    continue;
                };
                #[cfg(test)]
                if !is_off {
                    self.transient_target_xy[slot_idx] = (tx, ty);
                }
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                let rank = (r as usize).saturating_sub(offset);
                let snap = &self.teams[team_idx].players[rank];
                let is_handler = is_off && owner_slot_opt == Some(slot_idx as u8);
                // Precomputed before the mutable player borrow below.
                let strict_offball_actor = is_off
                    && !is_handler
                    && r != crate::ROSTER_IDX_NONE
                    && self.uses_strict_offball(off_idx, r);
                let mut eff_tx = tx;
                let mut eff_ty = ty;
                // Consume L3 DefensiveDecision intent target into L1 defender kinematics
                // (preserving safety overrides for 3-second lane exit and screen navigation).
                if !is_off
                    && in_frontcourt
                    && r != crate::ROSTER_IDX_NONE
                    && !immediate_lane_exit[slot_idx]
                    && desired_action != Some(PlayerActionState::NavScreen)
                {
                    if let Some([dx_i, dy_i]) = self.defense_intent_target_xy(def_idx, r) {
                        let w_l3 = if is_on_ball_def_slot { 0.40 } else { 0.55 };
                        let w_l1 = 1.0 - w_l3;
                        eff_tx = (eff_tx * w_l1 + dx_i * w_l3).clamp(-13.8, 13.8);
                        eff_ty = (eff_ty * w_l1 + dy_i * w_l3).clamp(-7.2, 7.2);
                    }
                }
                let base_tx = eff_tx;
                let base_ty = eff_ty;
                {
                    let p = &mut self.state.players[r as usize];
                    if !is_off
                        && in_frontcourt
                        && !is_on_ball_def_slot
                        && coordination.is_man_to_man()
                    {
                        let is_xout = self.state.xout_rotator_slot[def_idx]
                            == CourtSlot::try_from_raw(slot_idx as u8)
                            && self.state.xout_timer_ds[def_idx] > 0;
                        if is_xout
                            || immediate_lane_exit[slot_idx]
                            || desired_action == Some(PlayerActionState::NavScreen)
                            || !p.help_target_valid
                        {
                            p.help_committed_xy = [base_tx, base_ty];
                            p.help_target_valid = true;
                            p.help_reaction_timer_ds = 0;
                        } else if libm::hypot(
                            base_tx - p.help_committed_xy[0],
                            base_ty - p.help_committed_xy[1],
                        ) > 0.75
                        {
                            if p.help_reaction_timer_ds == 0 {
                                let help_iq =
                                    f64::from(snap.attributes[AttrIdx::HelpDefenseIq]) / 99.0;
                                let [min_d, max_d] =
                                    self.tunables.physics.help_reaction_delay_min_max_ds;
                                let d_ticks = ((max_d as f64)
                                    - help_iq * ((max_d.saturating_sub(min_d)) as f64))
                                    .round()
                                    .clamp(1.0, 4.0)
                                    as u8;
                                p.help_reaction_timer_ds = d_ticks;
                            }
                            if p.help_reaction_timer_ds > 1 {
                                p.help_reaction_timer_ds -= 1;
                                eff_tx = p.help_committed_xy[0];
                                eff_ty = p.help_committed_xy[1];
                            } else {
                                p.help_reaction_timer_ds = 0;
                                p.help_committed_xy = [base_tx, base_ty];
                            }
                        } else {
                            p.help_committed_xy = [base_tx, base_ty];
                            p.help_reaction_timer_ds = 0;
                        }
                    } else if !is_off {
                        p.help_committed_xy = [base_tx, base_ty];
                        p.help_target_valid = true;
                        p.help_reaction_timer_ds = 0;
                    }
                }

                let mut eff_speed_scale = speed_scale;
                if is_off
                    && !is_handler
                    && receiver_pos != Some(p_pos)
                    && desired_action != Some(PlayerActionState::SetScreen)
                {
                    let px = self.state.players[r as usize].x_m;
                    let py = self.state.players[r as usize].y_m;
                    let mut avoid_x = 0.0_f64;
                    let mut avoid_y = 0.0_f64;
                    let mut min_mate_d = 99.0_f64;
                    for k in 0..5 {
                        if k == p_pos || !off_active[k] {
                            continue;
                        }
                        let dx_m = px - off_xy[k].0;
                        let dy_m = py - off_xy[k].1;
                        let d_m = libm::hypot(dx_m, dy_m);
                        if d_m < min_mate_d {
                            min_mate_d = d_m;
                        }
                        let screen_pair = is_screen_or_dho[p_pos] && is_screen_or_dho[k];
                        let sep_r = if screen_pair {
                            offense::OFF_SCREEN_PAIR_MIN_SEP_M + 0.1
                        } else if owner_slot_opt == Some((off_idx * 5 + k) as u8) {
                            2.55
                        } else {
                            2.35
                        };
                        if d_m < sep_r {
                            let (ux, uy) = if d_m > 0.05 {
                                (dx_m / d_m, dy_m / d_m)
                            } else {
                                (0.0, if p_pos > k { 1.0 } else { -1.0 })
                            };
                            let w = (sep_r - d_m) / sep_r;
                            let push = 2.85 * w;
                            avoid_x += ux * push;
                            avoid_y += uy * push;
                        }
                    }
                    if libm::hypot(avoid_x, avoid_y) > 0.05 {
                        let raw_ax = eff_tx + avoid_x;
                        let raw_ay = eff_ty + avoid_y;
                        let (adj_x, adj_y) = if min_mate_d < 1.75 {
                            (
                                px + (raw_ax - px) * 0.45 + avoid_x * 0.85,
                                py + (raw_ay - py) * 0.45 + avoid_y * 0.85,
                            )
                        } else {
                            (raw_ax, raw_ay)
                        };
                        let (mut cx, cy) = self.geom.inbounds_nav_bounds(0.85).clamp(adj_x, adj_y);
                        if in_frontcourt {
                            cx = if attack_dir > 0.0 {
                                cx.max(1.35)
                            } else {
                                cx.min(-1.35)
                            };
                        }
                        if !must_exit_paint[p_pos]
                            || !self
                                .geom
                                .footprint_intersects_paint(cx, cy, attack_dir, 0.0, 0.40)
                        {
                            eff_tx = cx;
                            eff_ty = cy;
                        }
                        if min_mate_d < 1.85 {
                            eff_speed_scale = eff_speed_scale.max(0.68);
                        }
                    }
                }
                #[cfg(any(test, feature = "baseline-probe"))]
                if is_off {
                    let cur = self.state.players[r as usize];
                    baseline_probe::record_pipeline(
                        self.state.sim_tick,
                        slot_idx as u8,
                        baseline_probe::stage::POST_LOCAL_AVOIDANCE,
                        eff_tx,
                        eff_ty,
                        cur.vx_m_s,
                        cur.vy_m_s,
                    );
                }
                let reentry = if !is_handler && !(is_off && receiver_pos == Some(p_pos)) {
                    physics::NavigationVelocity::reentry_target(
                        &self.geom,
                        &self.state.players[r as usize],
                    )
                } else {
                    None
                };
                if let Some(target) = reentry {
                    (eff_tx, eff_ty) = target;
                }
                self.transient_target_xy[slot_idx] = (eff_tx, eff_ty);

                let last_pass_tick = self.state.ball.last_pass_completed_tick;
                let pass_age = self.state.sim_tick.saturating_sub(last_pass_tick);
                let has_last_passer = self.state.ball.last_passer_roster_idx.is_some();
                let is_shot_ground_prep = self.is_player_in_shot_ground_prep(r);
                let p = &mut self.state.players[r as usize];
                let p_action = p.action_state;
                let p_timer = p.action_timer_ds;
                if p.exiting_paint_grace_ticks > 0 {
                    p.exiting_paint_grace_ticks -= 1;
                }
                if p.contact_recovery_ticks > 0 {
                    p.contact_recovery_ticks -= 1;
                }
                let faking = p.pump_fake_ticks > 0;
                p.pump_fake_ticks = p.pump_fake_ticks.saturating_sub(1);
                let airborne = p.z_m > 0.0 || p.vz_m_s > 0.0;
                let is_grounded_shot_prep = is_handler && !airborne && is_shot_ground_prep;
                let dx = eff_tx - p.x_m;
                let dy = eff_ty - p.y_m;
                let max_spd = self.tunables.physics.max_offball_speed_min_max_m_s[0]
                    + (f64::from(snap.attributes[AttrIdx::TopSpeed]) / 99.0)
                        * (self.tunables.physics.max_offball_speed_min_max_m_s[1]
                            - self.tunables.physics.max_offball_speed_min_max_m_s[0]);
                let is_gathered_handler =
                    is_handler && p.footwork.dribble_status == DribbleStatus::Gathered;
                // Keep residual catch motion separate from the decision to start a
                // dribble. Moving receivers still follow their adjustment trajectory;
                // only an already planted receiver preserves its stance for the read.
                let direct_catch = is_handler
                    && in_frontcourt
                    && !must_exit_paint[p_pos]
                    && reentry.is_none()
                    && p_action == PlayerActionState::Catch
                    && has_last_passer
                    && p.footwork.gather_tick == Some(last_pass_tick)
                    && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat;
                let hold_plant =
                    direct_catch && pass_age <= 7 && u32::from(p_timer) + pass_age == 9;
                let suppress_residual_dribble = direct_catch && (pass_age <= 2 || hold_plant);
                if hold_plant || is_grounded_shot_prep {
                    self.transient_target_xy[slot_idx] = (p.x_m, p.y_m);
                }
                let use_skc_ground_prep =
                    is_grounded_shot_prep && self.shot_kinematics.is_some();
                if let Some(skc) = self.shot_kinematics.as_ref().filter(|_| use_skc_ground_prep) {
                    let pos_xy = (p.x_m, p.y_m);
                    crate::physics::step_ground_prep_kinematics(
                        &mut p.vx_m_s,
                        &mut p.vy_m_s,
                        &mut p.facing_rad,
                        pos_xy,
                        rim_xy,
                        skc,
                        0.1,
                    );
                } else if !airborne
                    && (is_gathered_handler || hold_plant || faking || is_grounded_shot_prep)
                {
                    Self::brake_player(p, self.tunables.physics.shot_windup_params[4]);
                }
                let is_drive = is_handler && p_action == PlayerActionState::Drive && p_timer > 0;
                let cap_spd = if use_skc_ground_prep {
                    libm::hypot(p.vx_m_s, p.vy_m_s)
                } else if is_gathered_handler || is_grounded_shot_prep {
                    0.0
                } else if is_drive {
                    max_spd * 0.99
                } else if is_on_ball_def_slot {
                    let base_def_spd = if handler_is_driving {
                        max_spd * 0.87
                    } else {
                        max_spd * 0.96
                    };
                    base_def_spd * eff_speed_scale
                } else {
                    max_spd * eff_speed_scale
                };
                let acceleration = f64::from(snap.attributes[AttrIdx::Acceleration]) / 99.0;
                let max_acc = if is_on_ball_def_slot {
                    8.5 + acceleration * 3.0
                } else {
                    6.4 + acceleration * 3.0
                };
                let is_closeout = !is_off
                    && (p_action == PlayerActionState::Closeout
                        || desired_action == Some(PlayerActionState::Closeout));
                let closeout_slide = is_closeout
                    && libm::hypot(ball_xy.0 - p.x_m, ball_xy.1 - p.y_m) <= 1.8
                    && libm::hypot(p.vx_m_s, p.vy_m_s) > 4.2;
                let mut profile = locomotion.for_player(snap);
                let fatigue = player_fatigue(p, &self.tunables);
                profile.lateral_cap *= 1.0 - 0.22 * fatigue;
                profile.lateral_acc *= 1.0 - 0.22 * fatigue;
                let mut player_nav_bounds = stop_bounds;
                if is_handler && in_frontcourt && !airborne && (p.x_m * attack_dir) >= 0.85 {
                    if attack_dir > 0.0 {
                        player_nav_bounds.min_x = player_nav_bounds.min_x.max(0.85);
                    } else {
                        player_nav_bounds.max_x = player_nav_bounds.max_x.min(-0.85);
                    }
                }
                let navigation = physics::NavigationVelocity::for_player(
                    p,
                    player_nav_bounds,
                    max_acc,
                    &profile,
                );
                let dist = if airborne
                    || is_gathered_handler
                    || hold_plant
                    || faking
                    || is_grounded_shot_prep
                {
                    libm::hypot(dx, dy)
                } else if closeout_slide {
                    Self::brake_player(p, max_acc * 0.8);
                    p.contact_recovery_ticks = p.contact_recovery_ticks.max(3);
                    libm::hypot(dx, dy)
                } else {
                    Self::steer_player_velocity(p, dx, dy, cap_spd, max_acc, &profile, navigation)
                };
                let cur_spd = libm::hypot(p.vx_m_s, p.vy_m_s);

                // A strict off-ball actor only turns toward the ball it can
                // actually see from where it stands; the authoritative position
                // stays an execution input, never a facing cue.
                let local_ball = !(strict_offball_actor
                    && !crate::perception::sight_line_clear(
                        [p.x_m, p.y_m],
                        p.facing_rad,
                        [ball_xy.0, ball_xy.1],
                    ));
                let facing_target = if desired_action == Some(PlayerActionState::SetScreen) {
                    if local_ball {
                        libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                    } else {
                        p.facing_rad
                    }
                } else if is_handler {
                    if p_action == PlayerActionState::PostBackdown
                        || desired_action == Some(PlayerActionState::PostBackdown)
                    {
                        // 背身单打时背对篮筐
                        libm::atan2(p.y_m - rim_xy.1, p.x_m - rim_xy.0)
                    } else if cur_spd > 0.75 && !faking && !hold_plant && !is_grounded_shot_prep {
                        if !suppress_residual_dribble
                            && p.footwork.dribble_status == DribbleStatus::LiveTripleThreat
                        {
                            p.footwork.dribble_status = DribbleStatus::Dribbling;
                        }
                        libm::atan2(p.vy_m_s, p.vx_m_s)
                    } else {
                        libm::atan2(rim_xy.1 - p.y_m, rim_xy.0 - p.x_m)
                    }
                } else if !is_off {
                    if cur_spd > max_spd * 0.7 {
                        libm::atan2(p.vy_m_s, p.vx_m_s)
                    } else {
                        libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                    }
                } else if dist > 0.35 && cur_spd > 0.4 {
                    libm::atan2(p.vy_m_s, p.vx_m_s)
                } else if local_ball {
                    libm::atan2(ball_xy.1 - p.y_m, ball_xy.0 - p.x_m)
                } else {
                    p.facing_rad
                };
                if !airborne && !use_skc_ground_prep {
                    let turn_rate =
                        Self::turn_rate_for(&self.tunables.physics, snap, p.contact_recovery_ticks);
                    Self::turn_facing_toward(p, facing_target, turn_rate);
                }

                // Update defender Legal Guarding Position (LGP)
                if !is_off {
                    let bx_d = ball_xy.0 - p.x_m;
                    let by_d = ball_xy.1 - p.y_m;
                    let bd = libm::hypot(bx_d, by_d).max(1.0e-5);
                    let facing_cos = libm::cos(p.facing_rad) * (bx_d / bd)
                        + libm::sin(p.facing_rad) * (by_d / bd);
                    let grounded = p.z_m <= 0.02 && p.vz_m_s <= 0.0;
                    let vertical_contest_airborne = p.lgp_established_tick.is_some()
                        && p.action_state == PlayerActionState::ContestJump
                        && (p.z_m > 0.02 || p.vz_m_s > 0.05)
                        && cur_spd <= 0.75;
                    if is_legal_guarding_position(cur_spd, facing_cos, grounded) {
                        if p.lgp_established_tick.is_none() {
                            p.lgp_established_tick = Some(self.state.sim_tick);
                        }
                    } else if !fiba_active_legal_guarding_position(
                        p.lgp_established_tick.is_some(),
                        cur_spd,
                        facing_cos,
                        grounded,
                        vertical_contest_airborne,
                    ) {
                        p.lgp_established_tick = None;
                    }
                } else {
                    p.lgp_established_tick = None;
                }

                if !airborne
                    && !faking
                    && !is_grounded_shot_prep
                    && !(is_handler
                        && p_timer > 0
                        && matches!(
                            p_action,
                            PlayerActionState::Catch | PlayerActionState::Drive
                        ))
                {
                    p.action_state = if hold_plant {
                        PlayerActionState::Idle
                    } else if let Some(act_ov) = desired_action {
                        act_ov
                    } else if is_handler {
                        if cur_spd > 0.6 || p.footwork.dribble_status == DribbleStatus::Dribbling {
                            PlayerActionState::Dribble
                        } else {
                            PlayerActionState::Idle
                        }
                    } else if is_on_ball_def_slot && dist > 1.35 && cur_spd > 2.2 {
                        PlayerActionState::Closeout
                    } else if cur_spd > max_spd * 0.80 {
                        PlayerActionState::Sprint
                    } else if cur_spd > 0.55 {
                        if is_off {
                            PlayerActionState::Jog
                        } else {
                            PlayerActionState::DefSlide
                        }
                    } else {
                        PlayerActionState::Idle
                    };
                }

                let holding_screen = is_off && desired_action == Some(PlayerActionState::SetScreen);
                let rad = snap.physical.collision_radius_m();
                let is_grounded_ball_handler = self.state.ball.owner_slot == Some(slot_idx as u8)
                    && p.z_m <= 0.02
                    && p.vz_m_s <= 0.0
                    && !p.oob_reentry_pending
                    && !self.geom.is_out_of_bounds(p.x_m, p.y_m);
                let bounds = if is_grounded_ball_handler {
                    self.geom.inbounds_nav_bounds(rad)
                } else {
                    self.geom.playable_bounds(rad)
                };
                let cid = canonical_actor_id(self.canonical_team_ids[team_idx], rank);
                if is_off {
                    if !airborne && reentry.is_none() {
                        off_actor_idx[p_pos] = actor_count;
                        off_caps[p_pos] = cap_spd;
                        off_navigation[p_pos] = navigation;
                    }
                    off_holding_screen[p_pos] = holding_screen;
                }
                actors[actor_count] = CcdActor {
                    slot: slot_idx,
                    canonical_actor_id: cid,
                    x: p.x_m,
                    y: p.y_m,
                    vx: p.vx_m_s,
                    vy: p.vy_m_s,
                    radius: rad,
                    inv_mass: 1.0 / snap.physical.weight_kg.max(55.0),
                    bounds,
                };
                actor_count += 1;
            }
        }
        CcdActorBatch {
            actors,
            actor_count,
            off_actor_idx,
            off_caps,
            off_holding_screen,
            off_navigation,
        }
    }

    // Sync ball with owner if held/dribbled with natural dribble bounce
    fn sync_ball_with_owner(&mut self) {
        if let Some(os) = self.state.ball.owner_slot {
            let team_idx = (os as usize) / 5;
            let r = self.state.team_states[team_idx].active_lineup_slots[(os as usize) % 5];
            if r != ROSTER_IDX_NONE {
                let pr = &self.state.players[r as usize];
                let in_shot_motion = pr.shot_windup_ticks > 0 || self.player_has_pending_shot(r);
                let z = if self.is_player_in_shot_ground_prep(r) {
                    1.30
                } else if in_shot_motion || pr.action_state == PlayerActionState::PumpFake {
                    let reach = self.teams[team_idx].players[usize::from(r) % 15]
                        .physical
                        .standing_reach_cm;
                    reach * 0.009
                } else if pr.footwork.dribble_status == DribbleStatus::Dribbling {
                    0.82 + 0.30
                        * libm::fabs(libm::sin(
                            f64::from(self.state.sim_tick) * DRIBBLE_BOUNCE_PHASE_RAD_PER_TICK,
                        ))
                } else {
                    1.22
                };
                let (bx, by) = self.geom.inbounds_nav_bounds(0.08).clamp(
                    pr.x_m + libm::cos(pr.facing_rad) * 0.28,
                    pr.y_m + libm::sin(pr.facing_rad) * 0.28,
                );
                self.state.ball.position_m = [bx, by, z + pr.z_m];
                self.state.ball.ball_state = if pr.footwork.dribble_status
                    == DribbleStatus::Dribbling
                    && !in_shot_motion
                    && pr.pump_fake_ticks == 0
                {
                    BallState::Dribble
                } else {
                    BallState::Held
                };
            }
        }
    }
}

struct PassCorridorContext {
    pass: PassFlightContext,
    pass_team: usize,
    def_idx: usize,
    off_side: CommandSide,
    def_side: CommandSide,
    pass_r: RosterIdx,
    recv_r: RosterIdx,
    frac: f64,
}

struct PassArrivalContext {
    pass: PassFlightContext,
    recv_team: usize,
    off_idx: usize,
    def_idx: usize,
    off_side: CommandSide,
    off_attack_dir: f64,
    recv_r: RosterIdx,
    pass_r: RosterIdx,
    prev_pos: [f64; 3],
    new_pos: [f64; 3],
    counting_backcourt: bool,
}

struct LiveOwnerStepContext {
    off_side: CommandSide,
    off_idx: usize,
    def_idx: usize,
    owner_slot: u8,
    attack_dir: f64,
    previous_ball_state: BallState,
    previous_ball_z_m: f64,
}

struct KinematicScreenContext<'a> {
    off_idx: usize,
    in_frontcourt: bool,
    handler_pos_opt: Option<usize>,
    handler_pos_idx: usize,
    passer_pos: Option<usize>,
    handler_perim_ok: bool,
    handler_xy: (f64, f64),
    pb_index: Option<usize>,
    off_xy: &'a [(f64, f64); 5],
    off_active: &'a [bool; 5],
}

struct ResolvedScreens {
    active_ball_screen: Option<(usize, usize)>,
    offball_screens_buf: [OffBallScreen; MAX_CONCURRENT_OFFBALL_SCREENS],
    offball_screen_count: usize,
    nearby_screen: Option<(usize, usize)>,
}

struct KinematicPlanContext<'a> {
    off_idx: usize,
    def_idx: usize,
    in_frontcourt: bool,
    full_press: bool,
    owner_slot_opt: Option<u8>,
    handler_pos_idx: usize,
    handler_xy: (f64, f64),
    handler_is_driving: bool,
    receiver_pos: Option<usize>,
    ball_xy: (f64, f64),
    ball_vel: (f64, f64),
    attack_dir: f64,
    rim_xy: (f64, f64),
    pb_index: Option<usize>,
    paint_occupied: bool,
    observed_pnr_cov: Option<PnrCoverageKind>,
    active_ball_screen: Option<(usize, usize)>,
    offball_screens: &'a [OffBallScreen],
    off_xy: &'a [(f64, f64); 5],
    off_active: &'a [bool; 5],
    def_xy: &'a [(f64, f64); 5],
    def_active: &'a [bool; 5],
    visible_handler_def_xy: (f64, f64),
    coordination: &'a defense::DefenseCoordination,
    strict_offball: [bool; 5],
    initial_active_cutter_count: usize,
}

struct KinematicPlans {
    plans: [Option<offense::OffensePlan>; 10],
    immediate_lane_exit: [bool; 10],
    must_exit_paint: [bool; 5],
    cut_triggers: [Option<(u8, u8, i8)>; 5],
}

struct CcdBuildContext<'a> {
    off_idx: usize,
    def_idx: usize,
    in_frontcourt: bool,
    handler_is_driving: bool,
    owner_slot_opt: Option<u8>,
    receiver_pos: Option<usize>,
    ball_xy: (f64, f64),
    attack_dir: f64,
    rim_xy: (f64, f64),
    coordination: &'a defense::DefenseCoordination,
    off_xy: &'a [(f64, f64); 5],
    off_active: &'a [bool; 5],
    plans: &'a [Option<offense::OffensePlan>; 10],
    immediate_lane_exit: &'a [bool; 10],
    must_exit_paint: &'a [bool; 5],
    is_screen_or_dho: &'a [bool; 5],
}

struct CcdActorBatch {
    actors: [CcdActor; MAX_CCD_ACTORS],
    actor_count: usize,
    off_actor_idx: [usize; 5],
    off_caps: [f64; 5],
    off_holding_screen: [bool; 5],
    off_navigation: [physics::NavigationVelocity; 5],
}

fn nearest_visible_defender(
    visible_defenders: &[Option<(f64, f64)>; 5],
    target: (f64, f64),
    attack_dir: f64,
) -> (f64, f64) {
    visible_defenders
        .iter()
        .flatten()
        .copied()
        .min_by(|a, b| {
            let distance = |p: (f64, f64)| (p.0 - target.0).powi(2) + (p.1 - target.1).powi(2);
            distance(*a).total_cmp(&distance(*b))
        })
        .unwrap_or((target.0 + attack_dir, target.1))
}

impl SimulationEngine {
    /// Batch coaching sees the public ruling, never `PendingRuling::ground_truth`.
    /// Requesting a challenge is still exclusively an external command.
    fn batch_challenge_choice(
        &mut self,
        team_idx: usize,
        window: ChallengeWindowSnapshotV1,
    ) -> decision::ChallengeChoice {
        use decision::ChallengeChoice::NoRequest;
        let team = self.team_policy_observation(team_idx);
        let runtime = &self.state.team_states[team_idx];
        let observation = decision::ChallengeObservation {
            team,
            window,
            remaining_challenges: runtime.challenges_remaining,
            remaining_timeouts: runtime.timeouts_remaining,
        };
        let proposed = decision::decide_without_rng(
            self.policies.at::<decision::ChallengeWindow>(team.side),
            &observation,
            &[NoRequest],
            &(),
            |_| Some(NoRequest),
            |choice| *choice == NoRequest,
        );
        self.accept_policy::<decision::ChallengeWindow>(team_idx, proposed)
            .unwrap_or(NoRequest)
    }
}

/// Deterministic Batch post-whistle driver (`AiPostWhistleController`, §3.3).
pub fn step_with_batch_ai(
    engine: &mut SimulationEngine,
    sink: &mut impl SimSink,
    recorded_commands: &mut Vec<AnchoredCommand>,
) -> StepStatus {
    let mut status = engine.step(sink);
    while let StepStatus::AwaitingPostWhistle {
        ruling_id,
        window_state,
        ..
    } = status
    {
        if window_state == ChallengeWindowState::Open {
            if let Some(window) = engine.active_challenge_window_snapshot() {
                let mut challenge_submitted = false;
                for team in 0..2 {
                    let decision::ChallengeChoice::NoRequest =
                        engine.batch_challenge_choice(team, window);
                    if challenge_submitted {
                        continue;
                    }
                    let side_bit = 1u8 << team;
                    let eligible = (window.eligible_sides_mask & side_bit) != 0;
                    let has_ch = engine.state.team_states[team].challenges_remaining > 0;
                    let has_to = !engine.ruleset.challenges.requires_and_charges_timeout
                        || engine.state.team_states[team].timeouts_remaining > 0;
                    if engine.ruleset.challenges.mode > 0 && eligible && has_ch && has_to {
                        let policy_side = SimulationEngine::policy_side(team);
                        let should_eval = engine.decision_router.has_custom_provider(
                            policy_side,
                            crate::unified_decision::DecisionKind::GameManagement,
                        ) || (engine.state.quarter >= 4
                            && engine.state.game_clock_ds <= 1800
                            && (engine.state.team_states[0].score_on_court as i32
                                - engine.state.team_states[1].score_on_court as i32)
                                .abs()
                                <= 8);
                        if should_eval {
                            let mut ctx = std::collections::BTreeMap::new();
                            ctx.insert("situation".to_string(), "coach_challenge_window".to_string());
                            ctx.insert("ruling_id".to_string(), window.ruling_id.to_string());
                            ctx.insert("initial_rule_code".to_string(), window.initial_rule_code.to_string());
                            ctx.insert(
                                "challenges_remaining".to_string(),
                                engine.state.team_states[team].challenges_remaining.to_string(),
                            );
                            ctx.insert(
                                "timeouts_remaining".to_string(),
                                engine.state.team_states[team].timeouts_remaining.to_string(),
                            );
                            let late_clutch = engine.state.quarter >= 4
                                && engine.state.game_clock_ds <= 1200;
                            let legal = vec![
                                crate::unified_decision::LegalAction {
                                    id: "no_challenge".to_string(),
                                    label: "No Challenge".to_string(),
                                    description: "Let the on-court ruling stand and preserve challenge/timeout".to_string(),
                                    code_score: Some(if late_clutch { 0.45 } else { 0.80 }),
                                },
                                crate::unified_decision::LegalAction {
                                    id: "challenge_call".to_string(),
                                    label: "Challenge Call".to_string(),
                                    description: "Use a coach's challenge to trigger replay review of this ruling".to_string(),
                                    code_score: Some(if late_clutch { 0.75 } else { 0.30 }),
                                },
                            ];
                            let mut rng = || 0.5;
                            if engine
                                .invoke_unified_decision(
                                    team,
                                    crate::unified_decision::DecisionKind::GameManagement,
                                    None,
                                    "Decide whether to use a coach's challenge on the current whistle ruling.",
                                    legal,
                                    ctx,
                                    &mut rng,
                                )
                                .as_deref()
                                == Some("challenge_call")
                            {
                                let cmd_side = if team == 0 {
                                    CommandSide::Home
                                } else {
                                    CommandSide::Away
                                };
                                let ch_cmd = IngressCommand {
                                    client_request_id: engine.state.next_ingress_seq,
                                    apply_at_tick: None,
                                    phase: CommandPhase::PostWhistle,
                                    side: cmd_side,
                                    payload: CommandPayload::Player(
                                        PlayerCoachCommand::ChallengeCall {
                                            target: ChallengeTarget::Ruling(window.ruling_id),
                                            expected_window_epoch: Some(window.window_epoch),
                                        },
                                    ),
                                };
                                if let Ok(anchored) = engine.enqueue_command(ch_cmd, sink) {
                                    recorded_commands.push(anchored);
                                    challenge_submitted = true;
                                }
                            }
                        }
                    }
                }
                if challenge_submitted {
                    status = engine.step(sink);
                    continue;
                }
            }
        }
        if let Some(ruling) = engine.state.active_pending_ruling.as_ref() {
            let sys_payload = match window_state {
                ChallengeWindowState::PendingRefereeGrant { .. } => {
                    SystemCommand::ConfirmChallengeGrant {
                        ruling_id,
                        request_seq: ruling.request_seq,
                    }
                }
                _ => SystemCommand::CloseChallengeWindow {
                    ruling_id,
                    window_epoch: ruling.window_epoch,
                },
            };
            let cmd = IngressCommand {
                client_request_id: engine.state.next_ingress_seq,
                apply_at_tick: None,
                phase: CommandPhase::PostWhistle,
                side: CommandSide::System,
                payload: CommandPayload::System(sys_payload),
            };
            if let Ok(anchored) = engine.enqueue_command(cmd, sink) {
                recorded_commands.push(anchored);
            }
        }
        status = engine.step(sink);
    }
    status
}

#[cfg(test)]
mod dribble_movement_counts_tests {
    use super::{BallState, PlayerActionState, SimulationEngine};

    #[test]
    fn only_a_moving_dribble_counts_as_a_dribble() {
        // Held ball: the catch settle and the shot windup are not dribbles,
        // even when the player still moves or is in a drive gather.
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Held,
            2.0,
            PlayerActionState::Catch
        ));
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Held,
            2.0,
            PlayerActionState::Drive
        ));
        // A live dribble counts when the handler moves or drives, not when idle.
        assert!(SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            2.0,
            PlayerActionState::Idle
        ));
        assert!(SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            0.1,
            PlayerActionState::Drive
        ));
        assert!(!SimulationEngine::dribble_movement_counts(
            BallState::Dribble,
            0.1,
            PlayerActionState::Idle
        ));
    }
}
