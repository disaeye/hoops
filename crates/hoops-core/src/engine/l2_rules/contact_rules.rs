//! L2 — 接触、走步/翻腕、紧逼与合理冲撞区规则判定原语及单元测试。

#[cfg(test)]
use crate::config_ir::RuleSet;
#[cfg(test)]
use crate::engine::l1_physics::shot_hand::{
    reflect_ball_from_hand, shot_hand_contacts, ShotHandTrack,
};
#[cfg(test)]
use crate::engine::l2_rules::free_throws::free_throw_lane_positions_active;
#[cfg(test)]
use crate::engine::l2_rules::rebound::{
    is_aerial_rebound_tap, live_ball_03s_allows_shot, live_ball_03s_restriction_applies,
};
#[cfg(test)]
use crate::engine::l2_rules::shot_flight::should_call_shot_clock_violation_after_airball;
#[cfg(test)]
use crate::enums::BackboardContact;
use crate::enums::{DribbleStatus, PlayerActionState};
#[cfg(test)]
use crate::model::GRAVITY_M_S2;
#[cfg(test)]
use crate::physics::shot::ShotSegment;
use crate::physics::CourtGeometry;
use crate::state::FootworkRecord;

/// Carry/palming proxy for a grounded dribbler whose ball rises beyond the engine's legal bounce arc.
/// Held/gathered balls and airborne players are excluded; violations map to the frozen VIO_TRAVEL code.
pub(in crate::engine) fn dribble_carry_violation(
    dribble_status: DribbleStatus,
    ball_z_above_player_m: f64,
    player_z_m: f64,
) -> bool {
    dribble_status == DribbleStatus::Dribbling && player_z_m <= 0.02 && ball_z_above_player_m > 1.14
}

/// Keep physical footfall accounting active for a live triple-threat only when
/// an airborne catch has already landed and established its first pivot step.
#[inline]
pub(in crate::engine) fn tracks_held_ball_footfalls(footwork: &FootworkRecord) -> bool {
    footwork.dribble_status == DribbleStatus::Gathered
        || (footwork.dribble_status == DribbleStatus::LiveTripleThreat
            && footwork.gather_on_air_catch
            && footwork.steps_since_gather > 0)
}

/// 投篮动作已启动后，防守人接触投篮人判投篮犯规的概率（NBA Rule 12B §I / FIBA Art. 34.1）：
/// 接触越近、进攻方越容易造犯规，防守人内线防守越强则越难吹罚。
pub(in crate::engine) fn shooting_motion_foul_probability(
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

pub(in crate::engine) struct ChargeAttacker {
    pub(in crate::engine) xy: (f64, f64),
    pub(in crate::engine) velocity: (f64, f64),
    pub(in crate::engine) jump_tick: Option<u32>,
}

pub(in crate::engine) struct ChargeDefender {
    pub(in crate::engine) xy: (f64, f64),
    pub(in crate::engine) velocity: (f64, f64),
    pub(in crate::engine) facing_rad: f64,
    pub(in crate::engine) lgp_established_tick: Option<u32>,
}

/// NBA/FIBA charge screening from the detected contact cylinder. A defender must already
/// have legal guarding position, face the dribbler, and not be moving into the collision;
/// the attacker must be the player closing the gap. Sideways/backward defender movement is legal.
pub(in crate::engine) fn charge_contact_is_legal(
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

/// 第一性原理阻挡犯规侵占强度（严格 180° 主客场对称）：
/// 基于合法防守位置（LGP）与圆柱体原则，防守人面对持球人正常横移/后撤滑步时的躯干接触
/// 返回 `0.0`（归类为合法身体对抗与 L1 降速吸收）；仅当防守人未建立合法位置且非法切入/扑撞
/// 突破路径并造成明显相对冲击位移时，返回 `(0.0, 1.0]` 连续侵占强度。
pub(in crate::engine) fn illegal_blocking_intrusion_severity(
    attacker: ChargeAttacker,
    defender: ChargeDefender,
) -> f64 {
    let to_attacker = (attacker.xy.0 - defender.xy.0, attacker.xy.1 - defender.xy.1);
    let distance = libm::hypot(to_attacker.0, to_attacker.1);
    if distance <= 1.0e-6 {
        return 0.0;
    }
    let ux = to_attacker.0 / distance;
    let uy = to_attacker.1 / distance;
    let facing_toward_attacker =
        libm::cos(defender.facing_rad) * ux + libm::sin(defender.facing_rad) * uy;
    let def_closing_speed = defender.velocity.0 * ux + defender.velocity.1 * uy;
    let atk_speed = libm::hypot(attacker.velocity.0, attacker.velocity.1);
    let rel_impact = (defender.velocity.0 - attacker.velocity.0) * ux
        + (defender.velocity.1 - attacker.velocity.1) * uy;
    let def_lateral_cut = if atk_speed > 0.5 {
        let aux = attacker.velocity.0 / atk_speed;
        let auy = attacker.velocity.1 / atk_speed;
        libm::fabs(defender.velocity.0 * auy - defender.velocity.1 * aux)
    } else {
        0.0
    };

    // 1. 防守人正向面对持球人（>= 0.72）、未向前扑撞且未高速横切截断突破路径：合法滑步躯干接触（L1 降速吸收）
    if atk_speed < 1.35 && def_closing_speed <= 0.25 {
        return 0.0;
    }
    let forward_lunge = (def_closing_speed - 0.35).max(0.0) * 0.75;
    let off_angle_bump = if facing_toward_attacker < 0.65 && atk_speed > 1.65 {
        (0.65 - facing_toward_attacker) * 1.30 + ((atk_speed - 1.65) * 0.10).min(0.30)
    } else {
        0.0
    };
    let late_cross_cut = if def_lateral_cut > 1.15 && atk_speed > 1.80 {
        (def_lateral_cut - 1.15) * 0.40 + rel_impact.max(0.0) * 0.16
    } else {
        0.0
    };

    let raw = forward_lunge + off_angle_bump + late_cross_cut;
    if raw <= 0.04 {
        0.0
    } else {
        raw.clamp(0.0, 1.0)
    }
}

/// 第一性原理垂直起跳原则（Verticality）圆柱体侵占强度（严格 180° 主客场对称）：
/// 防守人垂直起跳或原地正面高举双手干扰（水平闭合速度低且未侵入投篮人躯干圆柱体）返回 `0.0`，
/// 优先体现为投篮干扰而非投篮犯规；仅当出手上升阶段发生向前扑撞或近身手臂/躯干非法侵占圆柱体时返回 `(0.0, 1.0]`。
pub(in crate::engine) fn defender_verticality_intrusion(
    shooter_xy: (f64, f64),
    def_xy: (f64, f64),
    def_vel: (f64, f64),
    def_z_m: f64,
    def_vz_m_s: f64,
    def_action: PlayerActionState,
) -> f64 {
    let to_shooter = (shooter_xy.0 - def_xy.0, shooter_xy.1 - def_xy.1);
    let dist = libm::hypot(to_shooter.0, to_shooter.1);
    if dist <= 1.0e-6 {
        return 1.0;
    }
    let ux = to_shooter.0 / dist;
    let uy = to_shooter.1 / dist;
    let def_closing_v = def_vel.0 * ux + def_vel.1 * uy;
    let def_horiz_speed = libm::hypot(def_vel.0, def_vel.1);
    let is_vertical_jump = def_action == PlayerActionState::ContestJump
        || def_z_m > 0.02
        || def_vz_m_s > 0.05;

    // 垂直起跳原则：垂直腾空且水平闭合速度低、未撞入投篮人核心躯干 -> 合法垂直干扰
    if is_vertical_jump && def_closing_v <= 0.65 && def_horiz_speed <= 1.25 && dist >= 0.68 {
        return 0.0;
    }
    // 地面正面站立未扑撞且保持手臂/躯干圆柱体净空（>= 1.22m） -> 合法干扰
    if !is_vertical_jump && def_closing_v <= 0.08 && dist >= 1.32 {
        return 0.0;
    }

    let lunge_term = ((def_closing_v - 0.08).max(0.0) / 1.6).clamp(0.0, 1.0);
    let body_overlap = ((1.32 - dist).max(0.0) / 0.62).clamp(0.0, 1.0);
    (lunge_term * 0.65 + body_overlap * 0.85).clamp(0.0, 1.0)
}

pub(in crate::engine) fn player_has_foot_in_restricted_area(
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

pub(in crate::engine) fn nba_restricted_area_forbids_charge(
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

pub(in crate::engine) fn attacker_path_direct_to_rim(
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

pub(in crate::engine) fn defender_is_vertical_shot_contest(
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

pub(in crate::engine) fn fiba_ncsc_suppresses_charge(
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

pub(in crate::engine) fn charge_contact_candidate(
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

pub(in crate::engine) fn is_legal_guarding_position(
    defender_speed_m_s: f64,
    facing_cosine: f64,
    defender_grounded: bool,
) -> bool {
    defender_grounded && defender_speed_m_s <= 2.35 && facing_cosine >= 0.45
}

pub(in crate::engine) fn fiba_active_legal_guarding_position(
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

pub(in crate::engine) fn fiba_closely_guarded(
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

pub(in crate::engine) fn advance_fiba_closely_guarded_timer(
    timer_ds: u8,
    is_closely_guarded: bool,
) -> (u8, bool) {
    let next = if is_closely_guarded {
        timer_ds.saturating_add(1)
    } else {
        0
    };
    (next, next >= 50)
}

#[allow(dead_code)]
pub(in crate::engine) fn rip_through_foul_window(
    in_backcourt_phase: bool,
    defender_distance_m: f64,
    defender_committed_to_contest: bool,
) -> bool {
    !in_backcourt_phase && defender_distance_m < 1.05 && defender_committed_to_contest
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
        let contact = shot_hand_contacts(grounded, &[Some(track), None, None, None, None], None)[0];
        assert!(contact.is_none());
        let contacts =
            shot_hand_contacts(before_landing, &[Some(track), None, None, None, None], None);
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
            shot_hand_contacts(before_landing, &[Some(track), None, None, None, None], None)[0]
                .is_none()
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

    #[test]
    fn trailing_blocker_cannot_reach_through_shooter_torso_but_high_or_front_can() {
        // Shooter at (1.0, 0.0), ball released ahead at (1.30, 0.0, 3.10) moving toward rim (+x).
        // Trailing guard at (0.55, 0.0) facing +x with hand at (0.90, 0.0, 3.10) tries to reach through shooter.
        let segment = ShotSegment {
            position: [1.30, 0.0, 3.10],
            velocity: [1.5, 0.0, 0.4],
            start_s: 0.0,
            duration_s: 0.1,
            board: BackboardContact::None,
            rim_touched: false,
        };
        let trailing_guard = ShotHandTrack {
            slot: 5,
            roster: 15,
            start: [1.20, 0.0, 3.10], // body at x=0.85, hand reaches +0.35 to x=1.20
            end: [1.35, 0.0, 3.12],
            player_z: 0.50,
            player_vz: 0.2,
            standing_reach_m: 2.60,
            facing_start_rad: 0.0,
            facing_end_rad: 0.0,
            airborne: true,
        };
        // Same-height airborne shooter (head_z = 2.85m, so blocker hand_z 3.10m < head_z + 0.35m).
        let shooter_body = Some(([1.0, 0.0], 0.25, 2.85));
        assert!(
            shot_hand_contacts(
                segment,
                &[Some(trailing_guard), None, None, None, None],
                shooter_body
            )[0]
            .is_none(),
            "trailing guard at similar height must not block through shooter torso"
        );
        // Front-facing rim protector standing in front of the ball at x=1.95 (facing -x, hand at x=1.60)
        // is NOT occluded by shooter_body and cleanly blocks the shot:
        let front_blocker = ShotHandTrack {
            slot: 6,
            roster: 16,
            start: [1.60, 0.0, 3.12],
            end: [1.45, 0.0, 3.15],
            player_z: 0.50,
            player_vz: 0.2,
            standing_reach_m: 2.62,
            facing_start_rad: core::f64::consts::PI,
            facing_end_rad: core::f64::consts::PI,
            airborne: true,
        };
        assert!(
            shot_hand_contacts(
                segment,
                &[None, Some(front_blocker), None, None, None],
                shooter_body
            )[1]
            .is_some(),
            "front-facing rim protector must not be occluded by shooter torso behind the ball"
        );
        // Tall shot-blocker reaching >= 0.35m over shooter head_z (3.10 >= 2.60 + 0.35) CAN block:
        let short_shooter = Some(([1.0, 0.0], 0.25, 2.60));
        assert!(shot_hand_contacts(
            segment,
            &[Some(trailing_guard), None, None, None, None],
            short_shooter
        )[0]
        .is_some());
    }
}

#[cfg(test)]
mod pr2_l2_foul_symmetry_tests {
    use super::*;
    use crate::enums::PlayerActionState;

    #[test]
    fn blocking_intrusion_legal_slide_vs_illegal_cut_and_180_symmetry() {
        // 合法正面滑步跟防：面向持球人、无前扑、无高速横切 -> 0.0（合法对抗/降速吸收）
        let legal_h = illegal_blocking_intrusion_severity(
            ChargeAttacker { xy: (5.0, 1.0), velocity: (2.2, 0.2), jump_tick: None },
            ChargeDefender { xy: (6.0, 1.0), velocity: (-0.1, 0.2), facing_rad: std::f64::consts::PI, lgp_established_tick: None },
        );
        let legal_a = illegal_blocking_intrusion_severity(
            ChargeAttacker { xy: (-5.0, -1.0), velocity: (-2.2, -0.2), jump_tick: None },
            ChargeDefender { xy: (-6.0, -1.0), velocity: (0.1, -0.2), facing_rad: 0.0, lgp_established_tick: None },
        );
        assert_eq!(legal_h, 0.0);
        assert_eq!(legal_a, 0.0);

        // 非法侧向横切截断突破路径：180° 旋转完全对称且 > 0
        let cut_h = illegal_blocking_intrusion_severity(
            ChargeAttacker { xy: (5.0, 1.0), velocity: (4.2, 0.0), jump_tick: None },
            ChargeDefender { xy: (5.8, 1.4), velocity: (-0.5, -2.4), facing_rad: 2.3, lgp_established_tick: None },
        );
        let cut_a = illegal_blocking_intrusion_severity(
            ChargeAttacker { xy: (-5.0, -1.0), velocity: (-4.2, 0.0), jump_tick: None },
            ChargeDefender { xy: (-5.8, -1.4), velocity: (0.5, 2.4), facing_rad: 2.3 - std::f64::consts::PI, lgp_established_tick: None },
        );
        assert!(cut_h > 0.25, "illegal cross-cut must register positive intrusion, got {cut_h}");
        assert!((cut_h - cut_a).abs() < 1e-9, "180-deg symmetry violated: {cut_h} vs {cut_a}");
    }

    #[test]
    fn verticality_intrusion_legal_vertical_jump_vs_lunge_and_180_symmetry() {
        // 垂直起跳原则：垂直腾空、水平闭合低、未撞入核心躯干 -> 0.0
        let vert_h = defender_verticality_intrusion((11.0, 0.5), (11.9, 0.5), (-0.2, 0.1), 0.35, 1.2, PlayerActionState::ContestJump);
        let vert_a = defender_verticality_intrusion((-11.0, -0.5), (-11.9, -0.5), (0.2, -0.1), 0.35, 1.2, PlayerActionState::ContestJump);
        assert_eq!(vert_h, 0.0);
        assert_eq!(vert_a, 0.0);

        // 前扑侵占圆柱体：180° 旋转完全对称且 > 0.5
        let lunge_h = defender_verticality_intrusion((11.0, 0.5), (11.75, 0.5), (-1.8, 0.0), 0.10, 0.5, PlayerActionState::Closeout);
        let lunge_a = defender_verticality_intrusion((-11.0, -0.5), (-11.75, -0.5), (1.8, 0.0), 0.10, 0.5, PlayerActionState::Closeout);
        assert!(lunge_h > 0.5, "lunge into cylinder must register high intrusion, got {lunge_h}");
        assert!((lunge_h - lunge_a).abs() < 1e-9, "180-deg symmetry violated: {lunge_h} vs {lunge_a}");
    }
}
