// 进攻模块：回合开始的剧本选择、发球落位与每名进攻球员的运动学目标、持球人决策。
// 本模块只读取公开球场观测（双方场上位置、速度、动作与球）与本队剧本，不读取对方私有防守计划。

use crate::canonical_le_bytes::quantize_mm;
use crate::execution_hooks::{self, transition_window_ticks};
use crate::intent_state::SELF_COACH_NONE;
use crate::model::{FollowPlayTarget, PnrAuditEvent, ShotAuditSample, BALL_RADIUS_M, SUB_DS_UNITS};
use crate::physics::CcdActor;
use crate::physics::{pass, shot::ShotBasket};
use crate::resolve::{
    apply_badges_for_hook, compute_shot_probabilities, sample_intended_shot_outcome,
    weak_hand_finish, ShotEvalInputs, ShotForm, ShotOutcomeProbs, ShotRngContext,
};
use crate::rng::{sample_u53_checked, Philox4x32_10, RngBudgetExceeded, RngPurpose};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::rules::{
    compute_shot_clock_reset, is_team_in_bonus, set_clocks_exact_ds, ShotClockScenario,
};
use crate::tactics::{
    compute_drive_and_react_relocation, compute_offball_screen_read,
    evaluate_spacing_potential_field, evaluate_wp_hold, evaluate_wp_pass, evaluate_wp_shoot,
    follow_play_late_penalty, legal_actions_for_holder, observe_pnr_coverage, pump_fake_gain,
    pump_fake_is_legal, resolve_anchor_coord, resolve_safe_playbook_action, CandidateAction,
    EndgameWpContext, EpvEvaluator, EpvShotContext, WpPassInput,
};
use crate::{commands::*, config_ir::*, enums::*, events::*, state::*, tunables::*};

use crate::engine::{physics::NavigationVelocity, SimulationEngine};

pub(in crate::engine) struct SelfCoachDecisionRecord {
    pub(in crate::engine) decision_action: u8,
    pub(in crate::engine) handler_epv_centi: i16,
    pub(in crate::engine) pass1_slot: u8,
    pub(in crate::engine) pass1_value_centi: i16,
    pub(in crate::engine) pass1_intercept_permille: u16,
    pub(in crate::engine) pass2_slot: u8,
    pub(in crate::engine) pass2_value_centi: i16,
    pub(in crate::engine) pass2_intercept_permille: u16,
}

pub(in crate::engine) struct OffenseTargetContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) p_pos: usize,
    pub(in crate::engine) roster_idx: u8,
    pub(in crate::engine) snap: &'a CompiledPlayerSnapshot,
    pub(in crate::engine) is_handler: bool,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) handler_xy: (f64, f64),
    pub(in crate::engine) handler_def_xy: (f64, f64),
    pub(in crate::engine) my_def_xy: (f64, f64),
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) pb_opt: Option<&'a CompiledPlaybook>,
    pub(in crate::engine) phase_opt: Option<&'a CompiledPlayPhase>,
    pub(in crate::engine) paint_occupied: bool,
    pub(in crate::engine) active_cutter_count: usize,
    pub(in crate::engine) observed_pnr_cov: Option<PnrCoverageKind>,
    pub(in crate::engine) active_ball_screen: Option<(usize, usize)>,
    pub(in crate::engine) offball_screens: &'a [crate::engine::OffBallScreen],
    pub(in crate::engine) action_v2_opt: Option<CompiledActionV2>,
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) def_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) def_active: &'a [bool; 5],
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
}

pub(in crate::engine) struct OffenseTailContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) p_pos: usize,
    pub(in crate::engine) snap: &'a CompiledPlayerSnapshot,
    pub(in crate::engine) is_handler: bool,
    pub(in crate::engine) in_frontcourt: bool,
    pub(in crate::engine) handler_pos_idx: usize,
    pub(in crate::engine) handler_xy: (f64, f64),
    pub(in crate::engine) my_def_xy: (f64, f64),
    pub(in crate::engine) handler_is_driving: bool,
    pub(in crate::engine) paint_occupied: bool,
    pub(in crate::engine) active_cutter_count: usize,
    pub(in crate::engine) observed_pnr_cov: Option<PnrCoverageKind>,
    pub(in crate::engine) offball_screens: &'a [crate::engine::OffBallScreen],
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) def_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) def_active: &'a [bool; 5],
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) rim_xy: (f64, f64),
    pub(in crate::engine) akind: u8,
    pub(in crate::engine) act: (u8, u8, u8, u8, f64, f64, f64),
    pub(in crate::engine) anchor_xy: (f64, f64),
    pub(in crate::engine) bounds: crate::physics::PlayableBounds,
    pub(in crate::engine) graph_screen_role_count: usize,
    pub(in crate::engine) graph_screen_roles: [(usize, usize); 5],
    pub(in crate::engine) is_ghost_screen: bool,
    pub(in crate::engine) is_gortat_seal: bool,
    pub(in crate::engine) is_zone_high_low: bool,
    pub(in crate::engine) pr: &'a PlayerRuntimeState,
    pub(in crate::engine) px: f64,
    pub(in crate::engine) py: f64,
    pub(in crate::engine) role_idx: usize,
    pub(in crate::engine) screen_angle_rad: Option<f64>,
    pub(in crate::engine) target_pos: usize,
    pub(in crate::engine) target_xy: (f64, f64),
    pub(in crate::engine) tempo: f64,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::engine) struct OffenseKinematicTarget {
    pub(in crate::engine) x_m: f64,
    pub(in crate::engine) y_m: f64,
    pub(in crate::engine) action: Option<PlayerActionState>,
    pub(in crate::engine) tempo: f64,
    pub(in crate::engine) cut_trigger: Option<(u8, u8, i8)>,
    /// Play-handoff policy rejection to feed the first-rejection audit. It never
    /// changes the kinematic target itself, so it rides on the result instead of a
    /// `&Cell` side channel.
    pub(in crate::engine) handoff_error: Option<execution_hooks::DecisionError>,
}

impl OffenseKinematicTarget {
    pub(in crate::engine) const fn new(
        x_m: f64,
        y_m: f64,
        action: Option<PlayerActionState>,
        tempo: f64,
        cut_trigger: Option<(u8, u8, i8)>,
    ) -> Self {
        Self {
            x_m,
            y_m,
            action,
            tempo,
            cut_trigger,
            handoff_error: None,
        }
    }
}

pub(in crate::engine) struct TargetSeparationContext<'a> {
    pub(in crate::engine) off_idx: usize,
    pub(in crate::engine) handler_pos: Option<usize>,
    pub(in crate::engine) receiver_pos: Option<usize>,
    pub(in crate::engine) is_screen_or_dho: &'a [bool; 5],
    pub(in crate::engine) must_exit_paint: &'a [bool; 5],
    pub(in crate::engine) off_xy: &'a [(f64, f64); 5],
    pub(in crate::engine) off_active: &'a [bool; 5],
    pub(in crate::engine) attack_dir: f64,
    pub(in crate::engine) in_frontcourt: bool,
}

#[derive(Clone, Copy)]
struct HandlerHazardContext {
    off_idx: usize,
    def_idx: usize,
    off_side: CommandSide,
    owner_r: u8,
    nearest_def_r: u8,
    nearest_def_slot: u8,
    ox: f64,
    oy: f64,
    min_def_d: f64,
    second_def_d: f64,
    in_backcourt_phase: bool,
    handler_feet_ticks: u16,
    cid: u8,
    rank: usize,
}

struct HandlerWpScoreContext<'a> {
    off_idx: usize,
    def_idx: usize,
    owner_r: u8,
    ox: f64,
    oy: f64,
    attack_dir: f64,
    in_backcourt_phase: bool,
    min_def_d: f64,
    score_diff: i32,
    shooter_snap: &'a CompiledPlayerSnapshot,
    shot_probs: ShotOutcomeProbs,
    is_three: bool,
    windup_ticks: u8,
    follow_play_target: Option<FollowPlayTarget>,
    fake_gain: f64,
}

struct HandlerEpvScoreContext<'a> {
    off_idx: usize,
    def_idx: usize,
    owner_slot: u8,
    owner_r: u8,
    ox: f64,
    oy: f64,
    attack_dir: f64,
    in_backcourt_phase: bool,
    dist_rim: f64,
    c_geom: f64,
    sc_ds: u16,
    is_buzzer_situation: bool,
    is_three: bool,
    zone: u8,
    fat_pen: f64,
    pass_age: u32,
    last_passer_opt: Option<u8>,
    is_catch_and_shoot: bool,
    form: ShotForm,
    assist_quality: f64,
    clutch: bool,
    handler_feet_ticks: u16,
    observed_coverage: Option<PnrCoverageKind>,
    follow_play_target: Option<FollowPlayTarget>,
    fake_gain: f64,
    switch_iso_drive_bonus: f64,
    switch_iso_shot_bonus: f64,
    closeout_blowby: f64,
    second_def_d: f64,
    shooter_snap: &'a CompiledPlayerSnapshot,
    def_snap: &'a CompiledPlayerSnapshot,
    epv_eval: &'a EpvEvaluator<'a>,
    off_team_eval: &'a [(u8, &'a CompiledPlayerSnapshot, f64, f64)],
    handler_eval_idx: usize,
}

#[derive(Clone, Copy)]
struct HandlerExecutionContext {
    off_idx: usize,
    def_idx: usize,
    off_side: CommandSide,
    owner_slot: CourtSlot,
    owner_r: u8,
    rank: usize,
    def_rank: usize,
    nearest_def_slot: u8,
    nearest_def_r: u8,
    ox: f64,
    oy: f64,
    attack_dir: f64,
    min_def_d: f64,
    second_def_d: f64,
    in_backcourt_phase: bool,
    pass_age: u32,
    cid: u8,
    screener: Option<u8>,
    observed_coverage: Option<PnrCoverageKind>,
    form: ShotForm,
    shot_action: PlayerActionState,
    windup_ticks: u8,
    is_catch_and_shoot: bool,
    def_steal_attr: f64,
    handler_bh_attr: f64,
    shooter_speed_attr: f64,
}

/// 10-bit compact bitmask over the `C(5, 2) = 10` unordered offensive teammate pairs `(i, j)`.
/// Used to exempt intentional close-quarters actions (ball screens, DHOs, off-ball screens)
/// from soft teammate separation without disabling physical CCD collision resolution.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::engine) struct ActiveTeammatePairs(pub u16);

impl ActiveTeammatePairs {
    pub const EMPTY: Self = Self(0);

    #[inline]
    fn bit(a: usize, b: usize) -> u16 {
        if a >= 5 || b >= 5 || a == b {
            return 0;
        }
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        // Row offsets for lo = 0..4: 0, 4, 7, 9
        const ROW_OFFSET: [usize; 4] = [0, 4, 7, 9];
        let idx = ROW_OFFSET[lo] + (hi - lo - 1);
        1u16 << idx
    }

    #[inline]
    pub fn insert(&mut self, a: usize, b: usize) {
        self.0 |= Self::bit(a, b);
    }

    #[inline]
    pub fn contains(&self, a: usize, b: usize) -> bool {
        let b_mask = Self::bit(a, b);
        b_mask != 0 && (self.0 & b_mask) != 0
    }
}

/// 进攻目标间距（米）：普通队友目标之间至少保持该距离
const OFF_TARGET_MIN_SEP_M: f64 = 2.5;
/// 掩护 / 递手参与者在目标层面的最小间距（持球人借掩护时仍留在分离半径之外）
pub(in crate::engine) const OFF_SCREEN_PAIR_MIN_SEP_M: f64 = 1.95;
/// 进攻球员速度级分离半径与预测视界
const OFF_SEPARATION_RADIUS_M: f64 = 2.0;
const OFF_SEPARATION_HORIZON_S: f64 = 0.5;
const OFF_SEPARATION_MIN_TIME_S: f64 = 0.25;
/// 分离时的最低可动速度与相对原速度上限的放大系数
const OFF_SEPARATION_MIN_BURST_M_S: f64 = 2.5;
const OFF_SEPARATION_SPEED_SCALE: f64 = 1.12;

/// Separation response for one pair of teammates, kept in velocity space. A
/// requested separation is shared only by players allowed to yield. If a
/// boundary consumes one player's outward correction, try the remaining
/// separation on the teammate instead; whatever the pair still cannot steer
/// apart is turned into braking along each player's current motion, so a
/// runner pinned to the sideline by a teammate slows down instead of holding
/// speed into the contact. Per-tick braking cap (m/s).
const SEPARATION_BRAKE_PER_TICK_M_S: f64 = 1.0;

fn spacing_pair_response(
    (nav_i, nav_j): (NavigationVelocity, NavigationVelocity),
    (v_i, v_j): ((f64, f64), (f64, f64)),
    (ux, uy): (f64, f64),
    needed: f64,
    (w_i, w_j): (f64, f64),
) -> ((f64, f64), (f64, f64)) {
    let i_wants = (-ux * needed * w_i, -uy * needed * w_i);
    let j_wants = (ux * needed * w_j, uy * needed * w_j);
    let i = nav_i.spacing_delta(v_i, i_wants);
    let j = nav_j.spacing_delta(v_j, j_wants);
    let i_short = ((i.0 - i_wants.0) * ux + (i.1 - i_wants.1) * uy).max(0.0);
    let j_short = ((j_wants.0 - j.0) * ux + (j_wants.1 - j.1) * uy).max(0.0);
    let i = if w_i > 0.0 && j_short > 0.0 {
        nav_i.spacing_delta(v_i, (i.0 - ux * j_short, i.1 - uy * j_short))
    } else {
        i
    };
    let j = if w_j > 0.0 && i_short > 0.0 {
        nav_j.spacing_delta(v_j, (j.0 + ux * i_short, j.1 + uy * i_short))
    } else {
        j
    };
    let achieved = (j.0 - i.0) * ux + (j.1 - i.1) * uy;
    let unmet = needed - achieved;
    let brake = |v: (f64, f64), share: f64| -> (f64, f64) {
        let speed = libm::hypot(v.0, v.1);
        if share <= 0.0 || unmet <= 0.0 || speed <= 1.0e-3 {
            return (0.0, 0.0);
        }
        let amount = (unmet * share / (w_i + w_j))
            .min(SEPARATION_BRAKE_PER_TICK_M_S)
            .min(speed);
        (-v.0 / speed * amount, -v.1 / speed * amount)
    };
    let bi = brake(v_i, w_i);
    let bj = brake(v_j, w_j);
    ((i.0 + bi.0, i.1 + bi.1), (j.0 + bj.0, j.1 + bj.1))
}

/// Referee miss probability for a borderline three-point line call.
/// `referee_base_error_rate` controls overall uncertainty; a positive
/// `home_whistle_bias` makes ambiguous outcomes more likely to favor the home team.
fn borderline_three_call_error_probability(
    tunables: &EngineTunables,
    attacking_side: CommandSide,
    actual_is_three: bool,
) -> f64 {
    let base = tunables.referee.referee_base_error_rate.clamp(0.0, 1.0);
    // Flipping a true three to two favors the defense; flipping a true two to
    // three favors the offense. Apply home bias according to which side benefits.
    let error_favors_home = if actual_is_three {
        attacking_side == CommandSide::Away
    } else {
        attacking_side == CommandSide::Home
    };
    let bias = tunables.referee.home_whistle_bias.clamp(-1.0, 1.0);
    (base + if error_favors_home { bias } else { -bias }).clamp(0.0, 1.0)
}

/// The shot-clock window in which the ATO quick-three play is favoured.
pub const ATO_SELECTION_MAX_SHOT_CLOCK_DS: u16 = 105;

/// The play id that the ATO window favours.
pub const ATO_PLAY_ID: &str = "ato_quick_three";

/// Multiplier applied to the ATO play weight inside the ATO window.
pub const ATO_WEIGHT_MULTIPLIER: f64 = 2.8;

/// Whether the ATO (after-time-out) window is open for a new possession.
///
/// The window opens on a short shot clock or on an ATO inbound.
pub fn ato_window_is_open(shot_clock_ds: u16, is_ato_inbound: bool) -> bool {
    shot_clock_ds <= ATO_SELECTION_MAX_SHOT_CLOCK_DS || is_ato_inbound
}

pub(in crate::engine) fn select_initial_play(
    playbooks: &[CompiledPlaybook],
    weights: &[(String, f64)],
    default_play: PlayId,
) -> PlayId {
    for (id, weight) in weights {
        if *weight > 0.0 {
            if let Some(play) = playbooks.iter().find(|play| play.play_id.as_str() == id) {
                return play.play_id;
            }
        }
    }
    default_play
}

/// Select the offensive play for a new possession.
///
/// The selection is a deterministic weighted draw over the compiled playbooks.
/// Inside the ATO window (a short shot clock or an ATO inbound) the quick-three
/// ATO play is weighted up so it is actually run; otherwise the previous play
/// is damped to avoid immediate repetition.
pub fn select_offensive_play(
    playbooks: &[CompiledPlaybook],
    play_weights: &[(String, f64)],
    previous_play: PlayId,
    shot_clock_ds: u16,
    is_ato_window: bool,
    unit_sample: f64,
) -> PlayId {
    let weight_for = |pb: &CompiledPlaybook, fallback: bool| -> f64 {
        if !fallback && shot_clock_ds < pb.min_shot_clock_ds {
            return 0.0;
        }
        let base_w = play_weights
            .iter()
            .find(|(pid, _)| pid == pb.play_id.as_str())
            .map(|(_, w)| *w)
            .unwrap_or(if fallback { 0.1 } else { 0.05 });
        if fallback {
            let w = base_w.max(0.01);
            if pb.play_id == previous_play && playbooks.len() > 1 {
                w * 0.4
            } else {
                w
            }
        } else if base_w > 0.0 {
            if is_ato_window && pb.play_id.as_str() == ATO_PLAY_ID {
                base_w * ATO_WEIGHT_MULTIPLIER
            } else if pb.play_id == previous_play {
                base_w * 0.35
            } else {
                base_w
            }
        } else {
            0.0
        }
    };

    let mut total_w = playbooks
        .iter()
        .map(|pb| weight_for(pb, false))
        .sum::<f64>();
    let fallback = total_w <= 0.0;
    if fallback {
        total_w = playbooks.iter().map(|pb| weight_for(pb, true)).sum();
    }
    let mut chosen = playbooks[0].play_id;
    if total_w > 0.0 {
        let target = unit_sample.clamp(0.0, 1.0) * total_w;
        let mut acc = 0.0;
        for pb in playbooks {
            let weight = weight_for(pb, fallback);
            if weight <= 0.0 {
                continue;
            }
            acc += weight;
            if target <= acc {
                chosen = pb.play_id;
                break;
            }
        }
    }
    chosen
}

/// Decide the trajectory kind of a pass from the live geometry.
///
/// `is_dho_candidate` marks a close pass to the handler's DHO target, and
/// `fake_dho_keep` marks the case where the graph asks the handler to keep the
/// ball instead of handing it off. A real hand-off therefore requires a DHO
/// action *and* the absence of the fake keep.
#[allow(clippy::too_many_arguments)]
pub fn select_pass_kind(
    is_dho_candidate: bool,
    fake_dho_keep: bool,
    best_lane_d: f64,
    dist_m: f64,
    pass_accuracy: f64,
    in_backcourt_phase: bool,
    forward_delta_m: f64,
) -> u8 {
    if is_dho_candidate && !fake_dho_keep {
        return pass::HANDOFF;
    }
    if best_lane_d < 0.85 && dist_m >= 7.0 && pass_accuracy >= 0.68 {
        return pass::LOB;
    }
    if best_lane_d < 0.65 && (2.8..=8.0).contains(&dist_m) {
        return pass::BOUNCE;
    }
    if in_backcourt_phase && dist_m > 8.0 && forward_delta_m > 6.0 {
        return pass::OUTLET;
    }
    pass::CHEST
}

/// 进攻球员单拍运动计划：`(目标 x, 目标 y, 动作状态, 速度节拍, 是否冲刺)`
pub(in crate::engine) type OffensePlan = (f64, f64, Option<PlayerActionState>, f64, bool);

// Preserve the established public path while state lives outside engine execution.
pub use crate::intent_state::SwitchIsoState;

impl SimulationEngine {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn endgame_wp_pass_value(
        &self,
        ctx: &EndgameWpContext<'_>,
        off_idx: usize,
        def_idx: usize,
        target_slot: u8,
        ox: f64,
        oy: f64,
        attack_dir: f64,
        in_backcourt_phase: bool,
        shooter_snap: &CompiledPlayerSnapshot,
    ) -> f64 {
        let target_pos = usize::from(target_slot) % 5;
        let target_r = self.state.team_states[off_idx].active_lineup_slots[target_pos];
        if target_r == ROSTER_IDX_NONE || usize::from(target_slot) / 5 != off_idx {
            return -100.0;
        }
        let receiver = &self.state.players[usize::from(target_r)];
        let (tx, ty) = (receiver.x_m, receiver.y_m);
        if receiver.oob_reentry_pending
            || (self.state.ball_in_frontcourt && tx * attack_dir <= 0.45)
            || self.geom.half_length_m - libm::fabs(tx) < 0.40
            || self.geom.half_width_m - libm::fabs(ty) < 0.40
        {
            return -100.0;
        }

        let mut lane_distance = f64::INFINITY;
        let mut lane_defender = ROSTER_IDX_NONE;
        let mut nearest_defender = f64::INFINITY;
        for &defender_r in &self.state.team_states[def_idx].active_lineup_slots {
            if defender_r == ROSTER_IDX_NONE {
                continue;
            }
            let defender = &self.state.players[usize::from(defender_r)];
            let segment_distance =
                Self::point_to_segment_dist(defender.x_m, defender.y_m, ox, oy, tx, ty);
            if segment_distance < lane_distance {
                lane_distance = segment_distance;
                lane_defender = defender_r;
            }
            nearest_defender =
                nearest_defender.min(libm::hypot(defender.x_m - tx, defender.y_m - ty));
        }
        let lane_snapshot = &self.teams[def_idx].players[usize::from(lane_defender) % 15];
        let (p_clean, p_bobble) = crate::resolve::compute_pass_intercept_prob(
            shooter_snap,
            lane_snapshot,
            lane_distance,
            1.55,
            &self.tunables,
        );
        let distance = libm::hypot(tx - ox, ty - oy).max(0.5);
        let pass_accuracy = f64::from(shooter_snap.attributes[AttrIdx::PassAccuracy]) / 99.0;
        let [min_speed, max_speed] = self.tunables.physics.pass_speed_min_max;
        let speed = min_speed + pass_accuracy * (max_speed - min_speed);
        let flight_ticks = (10.0 * distance / speed).round().clamp(2.0, 24.0) as u16;
        let receiver_rank = usize::from(target_r).saturating_sub(off_idx * 15);
        let receiver_snapshot = &self.teams[off_idx].players[receiver_rank];
        let catch_loss = crate::physics::pass::catch_loss_probability(
            receiver_snapshot.attributes[AttrIdx::HandsCatch],
            speed,
            nearest_defender,
            p_bobble > 0.0,
        );
        let receiver_steal_per_ds = if nearest_defender < 2.0 {
            0.002 * (1.0 - nearest_defender / 2.0)
        } else {
            0.0
        };
        let mut after = *ctx;
        let flight_units = u32::from(flight_ticks) * SUB_DS_UNITS;
        after.gc_rem_10us = after.gc_rem_10us.saturating_sub(flight_units);
        after.sc_rem_10us = after
            .sc_rem_10us
            .map(|remaining| remaining.saturating_sub(flight_units));
        let distance_cost = 0.05 + 0.008 * distance;
        let return_cost = if self.state.ball.last_passer_roster_idx == Some(target_r)
            && self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick)
                < 16
        {
            0.20 + 0.008
                * f64::from(
                    16u32.saturating_sub(
                        self.state
                            .sim_tick
                            .saturating_sub(self.state.ball.last_pass_completed_tick),
                    ),
                )
        } else {
            0.0
        };
        after.delta_s -= distance_cost + return_cost;
        after.lambda_steal_per_ds = receiver_steal_per_ds;
        let value = evaluate_wp_pass(
            ctx,
            WpPassInput {
                flight_ds: flight_ticks,
                distance_m: distance,
                p_clean_intercept: p_clean,
                p_bobble,
                p_catch_loss: catch_loss,
                receiver_steal_per_ds,
                return_cost_points: return_cost,
                backcourt_phase: in_backcourt_phase,
                receiver_shot_wp: Some(evaluate_wp_shoot(
                    &after,
                    {
                        let radius = self.geom.dist_to_rim(tx, ty, attack_dir);
                        let form = crate::resolve::shot_form_at(receiver_snapshot, radius);
                        compute_shot_probabilities(
                            receiver_snapshot,
                            &self.tunables,
                            &self.badges,
                            ShotEvalInputs {
                                form,
                                weak_hand_finish: weak_hand_finish(
                                    receiver_snapshot.physical.dominant_hand,
                                    ty,
                                    attack_dir,
                                ),
                                clutch: true,
                                assist_quality: 0.0,
                                zone: self.geom.shot_zone(tx, ty, attack_dir),
                                is_three: self.geom.is_three_pointer(tx, ty, attack_dir),
                                dist_to_rim_m: radius,
                                is_catch_and_shoot: receiver.footwork.dribble_status
                                    == DribbleStatus::LiveTripleThreat,
                                c_geom: (1.0 - nearest_defender / 2.6).clamp(0.0, 1.0),
                                backboard_angle_factor: self.geom.backboard_angle_factor(
                                    tx,
                                    ty,
                                    attack_dir,
                                    self.geom.is_three_pointer(tx, ty, attack_dir),
                                ),
                                fatigue_penalty: player_fatigue(receiver, &self.tunables),
                                rhythm_score: receiver.rhythm_score,
                                release_foul: false,
                                imbalance_logit_pen: 0.0,
                            },
                            nearest_defender * 12.0,
                            nearest_defender * 10.0,
                        )
                    },
                    if self.geom.is_three_pointer(tx, ty, attack_dir) {
                        3
                    } else {
                        2
                    },
                    0,
                    15,
                )),
            },
        );
        #[cfg(test)]
        crate::engine::clutch_probe::wp_pass_detail(crate::engine::clutch_probe::WpPassDetail {
            target_slot,
            score: ctx.delta_s,
            receiver_value: value,
            hold_value: evaluate_wp_hold(ctx).unwrap_or(f64::NAN),
            shot_wp: value,
            lane_distance_m: lane_distance,
            nearest_defender_m: nearest_defender,
            p_clean,
            p_deflect: p_bobble,
            catch_loss,
            flight_ticks,
            return_pass_cost: return_cost,
        });
        value
    }

    /// ARCH §5.3 uses 14 cm as the mismatch (错位) height difference.
    pub const SWITCH_ISO_HEIGHT_DELTA_CM: f64 = 14.0;
    /// A defender within this distance of the handler counts as the on-ball guard.
    pub const SWITCH_ISO_GUARD_DIST_M: f64 = 2.0;
    /// The window in which the handler keeps attacking the switch (4 s).
    pub const SWITCH_ISO_MAX_TICKS: u8 = 40;
    /// Bounded value added to the handler's own Drive (小打大) or Shoot (大打小) options
    /// while the isolation window is open; `FollowPlay` is unavailable during the window.
    pub const SWITCH_ISO_EPV_BONUS: f64 = 0.10;

    /// Track the handler's on-ball guard and open a `SwitchIso` window when a recent screen
    /// ends with a new guard at least [`Self::SWITCH_ISO_HEIGHT_DELTA_CM`] taller or shorter
    /// than the handler. Runs on every handler tick before any cadence gate. Returns whether
    /// a window is open after this tick.
    pub(in crate::engine) fn update_switch_iso(
        st: &mut SwitchIsoState,
        state: &GameState,
        teams: &[CompiledTeamSnapshot; 2],
        off_idx: usize,
        owner_r: u8,
        guard_probe: (u8, f64),
    ) -> bool {
        let def_idx = 1 - off_idx;
        let (nearest_def_r, min_def_d) = guard_probe;
        let possession = state.possession_id;
        if st.possession != possession || st.handler != Some(owner_r) {
            *st = SwitchIsoState {
                possession,
                handler: Some(owner_r),
                ..SwitchIsoState::default()
            };
        }
        let guard_now = (nearest_def_r != ROSTER_IDX_NONE
            && min_def_d <= Self::SWITCH_ISO_GUARD_DIST_M)
            .then_some(nearest_def_r);
        if st.ticks_left > 0 {
            if guard_now == st.guard {
                st.ticks_left -= 1;
            } else {
                st.ticks_left = 0;
            }
        }
        let screen_recent =
            state.screen_ready_ticks[off_idx] > 0 || state.play_screen_contact_ds[off_idx] > 0;
        if state.ball_in_frontcourt && screen_recent {
            if let (Some(prev), Some(now)) = (st.prev_guard, guard_now) {
                if prev != now && st.ticks_left == 0 {
                    let h_now = teams[def_idx].players[(now as usize) % 15]
                        .physical
                        .height_cm;
                    let h_handler = teams[off_idx].players[(owner_r as usize) % 15]
                        .physical
                        .height_cm;
                    // The mismatch is between the handler and the new guard, not between
                    // the two guards: a same-size helper taking over closes the window.
                    if (h_handler - h_now).abs() >= Self::SWITCH_ISO_HEIGHT_DELTA_CM {
                        st.ticks_left = Self::SWITCH_ISO_MAX_TICKS;
                        st.small_vs_big = h_handler < h_now;
                        st.guard = Some(now);
                    }
                }
            }
        }
        st.prev_guard = guard_now;
        st.ticks_left > 0
    }

    /// Reflect a `SwitchIso` window on the documented read marker (ARCH §5.2), withdrawing
    /// only a marker this window wrote itself.
    fn flag_switch_iso_read(st: &mut SwitchIsoState, branch: &mut u8) {
        if st.ticks_left > 0 {
            *branch = 5;
            st.flagged = true;
        } else if st.flagged {
            *branch = 0;
            st.flagged = false;
        }
    }

    /// Value bonus for the handler's own option under an active `SwitchIso` window whose
    /// mismatched guard is still the nearest defender; zero otherwise.
    pub(in crate::engine) fn switch_iso_bonus(
        &self,
        off_idx: usize,
        nearest_def_r: u8,
        small_vs_big_option: bool,
    ) -> f64 {
        let st = self.intent.switch_iso[off_idx];
        let active = st.ticks_left > 0 && st.guard == Some(nearest_def_r);
        if active && st.small_vs_big == small_vs_big_option {
            Self::SWITCH_ISO_EPV_BONUS
        } else {
            0.0
        }
    }

    /// Open-look Shoot bonus. A recent pass alone earns it, even for a pull-up after dribbling.
    /// Restricting quick look to catch-and-shoot brought 3PA into band in prior checks, but pushed
    /// FTR/TOV/PPG out of target; tracked in `docs/CODE_ISSUES.md` (`ISS-008`).
    pub const SCREEN_OPEN_BONUS: f64 = 0.30;
    pub const SCREEN_OPEN_DROP_SHOOTER_BONUS: f64 = 0.36;
    pub const QUICK_LOOK_MAX_PASS_AGE_TICKS: u32 = 14;

    pub(in crate::engine) fn screen_open_bonus(
        open_look: bool,
        in_backcourt: bool,
        has_screen_advantage: bool,
        screen_ready: bool,
        pass_age: u32,
        catch_and_shoot: bool,
        drop_and_shooter: bool,
    ) -> f64 {
        // `catch_and_shoot` is part of the signature so the measured variant can be re-adopted
        // without touching the call site; it does not gate the quick look today.
        let _ = catch_and_shoot;
        let quick_look = pass_age <= Self::QUICK_LOOK_MAX_PASS_AGE_TICKS;
        if in_backcourt || !open_look || !(has_screen_advantage || screen_ready || quick_look) {
            return 0.0;
        }
        if (has_screen_advantage || screen_ready) && drop_and_shooter {
            Self::SCREEN_OPEN_DROP_SHOOTER_BONUS
        } else {
            Self::SCREEN_OPEN_BONUS
        }
    }

    /// Data for the own-side coach sidecar after one handler decision: the chosen action kind,
    /// the handler's best value, and the top-2 pass candidates with their intercept risk
    /// (same formula as the pass resolution, without consuming RNG).
    pub(in crate::engine) fn self_coach_decision_record(
        &self,
        off_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        chosen: CandidateAction,
        scored: &[(CandidateAction, f64)],
        owner_xy: (f64, f64),
    ) -> SelfCoachDecisionRecord {
        let def_idx = 1 - off_idx;
        let (ox, oy) = owner_xy;
        let mut best: [(u8, f64); 2] = [(SELF_COACH_NONE, f64::NEG_INFINITY); 2];
        for (act, value) in scored {
            let CandidateAction::Pass { target_slot, .. } = act else {
                continue;
            };
            if *value > best[0].1 {
                best[1] = best[0];
                best[0] = (*target_slot, *value);
            } else if *value > best[1].1 {
                best[1] = (*target_slot, *value);
            }
        }
        let none = (SELF_COACH_NONE, 0i16, 0u16);
        let describe = |slot: u8, value: f64| -> (u8, i16, u16) {
            if slot == SELF_COACH_NONE {
                return none;
            }
            let target_r =
                self.state.team_states[off_idx].active_lineup_slots[usize::from(slot) % 5];
            let target = &self.state.players[usize::from(target_r)];
            let shooter_snap = &self.teams[off_idx].players[(owner_r as usize) % 15];
            let permille = self.pass_intercept_permille(
                def_idx,
                shooter_snap,
                (ox, oy),
                (target.x_m, target.y_m),
            );
            (
                slot,
                (100.0 * value).round().clamp(-32768.0, 32767.0) as i16,
                permille,
            )
        };
        let p1 = describe(best[0].0, best[0].1);
        let p2 = describe(best[1].0, best[1].1);
        SelfCoachDecisionRecord {
            decision_action: chosen.order_key().0,
            handler_epv_centi: self.transient_epv_centi[usize::from(owner_slot)],
            pass1_slot: p1.0,
            pass1_value_centi: p1.1,
            pass1_intercept_permille: p1.2,
            pass2_slot: p2.0,
            pass2_value_centi: p2.1,
            pass2_intercept_permille: p2.2,
        }
    }

    /// Deflection probability of a pass from (ox, oy) to (tx, ty), mirroring the pass
    /// resolution's lane search; returns permille (0..=1000). Pure, no RNG.
    pub(in crate::engine) fn pass_intercept_permille(
        &self,
        def_idx: usize,
        shooter_snap: &CompiledPlayerSnapshot,
        (ox, oy): (f64, f64),
        (tx, ty): (f64, f64),
    ) -> u16 {
        let mut best_lane_d = 9.0_f64;
        let mut lane_def_r = self.state.team_states[def_idx].active_lineup_slots[0];
        for p_pos in 0..5 {
            let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
            if dr != ROSTER_IDX_NONE {
                let dp = &self.state.players[usize::from(dr)];
                let d_seg = Self::point_to_segment_dist(dp.x_m, dp.y_m, ox, oy, tx, ty);
                if d_seg < best_lane_d {
                    best_lane_d = d_seg;
                    lane_def_r = dr;
                }
            }
        }
        let lane_def_snap = &self.teams[def_idx].players[(lane_def_r as usize) % 15];
        let (_, p_defl) = crate::resolve::compute_pass_intercept_prob(
            shooter_snap,
            lane_def_snap,
            best_lane_d,
            1.55,
            &self.tunables,
        );
        (1000.0 * p_defl).round().clamp(0.0, 1000.0) as u16
    }

    fn make_transition_lanes(&self, off: usize, handler: usize) -> TransitionLanes {
        let lineup = self.state.team_states[off].active_lineup_slots;
        let dir = crate::rules::attack_direction(self.state.quarter, off);
        let player = |slot: usize| self.state.players[usize::from(lineup[slot])];
        let mut runners = [usize::MAX; 4];
        let mut count = 0;
        for (slot, roster) in lineup.into_iter().enumerate() {
            if roster != ROSTER_IDX_NONE && slot != handler {
                runners[count] = slot;
                count += 1;
            }
        }
        let mut lanes = [0xff; 5];
        lanes[handler] = 5;
        if count > 0 {
            let leading = runners[..count]
                .iter()
                .copied()
                .min_by(|&a, &b| {
                    (player(b).x_m * dir)
                        .total_cmp(&(player(a).x_m * dir))
                        .then_with(|| a.cmp(&b))
                })
                .unwrap();
            lanes[leading] = 4;
            runners[..count].sort_unstable_by(|&a, &b| {
                player(a)
                    .y_m
                    .total_cmp(&player(b).y_m)
                    .then_with(|| a.cmp(&b))
            });
            for (lane, &slot) in runners[..count]
                .iter()
                .filter(|&&s| s != leading)
                .enumerate()
            {
                lanes[slot] = lane as u8;
            }
        }
        TransitionLanes {
            possession_id: self.state.possession_id,
            side: off as u8,
            lineup,
            lanes,
            rim_y_positive: player(handler).y_m < 0.0,
        }
    }

    pub(in crate::engine) fn lock_transition_lanes(&mut self, off: usize, handler: usize) {
        let lineup = self.state.team_states[off].active_lineup_slots;
        if self.state.transition_window_ds[off] == 0 || lineup[handler] == ROSTER_IDX_NONE {
            return;
        }
        if let Some(mut plan) = self.state.transition_lanes.filter(|plan| {
            Self::transition_plan_matches(plan, self.state.possession_id, off, lineup)
        }) {
            // A successful pass transfers only the two involved duties, not the whole floor.
            let old_handler = plan.lanes.iter().position(|&lane| lane == 5).unwrap();
            plan.lanes.swap(old_handler, handler);
            self.state.transition_lanes = Some(plan);
            return;
        }
        let mut plan = self.make_transition_lanes(off, handler);
        let team = self.team_policy_observation(off);
        let observation = execution_hooks::TransitionLaneObservation {
            team,
            handler_slot: handler as u8,
            positions_m: lineup.map(|r| {
                self.state
                    .players
                    .get(usize::from(r))
                    .map(|p| [p.x_m, p.y_m])
            }),
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::TransitionLaneAssignment>(team.side),
            &observation,
            &[],
            &plan.lanes,
            |lanes| Some(*lanes),
            |lanes| {
                let mut used = [false; 6];
                for (slot, (&r, &lane)) in lineup.iter().zip(lanes).enumerate() {
                    if r == ROSTER_IDX_NONE {
                        if lane != ROSTER_IDX_NONE {
                            return false;
                        }
                    } else {
                        if (lane == 5) != (slot == handler) {
                            return false;
                        }
                        let Some(taken) = used.get_mut(usize::from(lane)) else {
                            return false;
                        };
                        if *taken {
                            return false;
                        }
                        *taken = true;
                    }
                }
                lineup.iter().filter(|&&r| r != ROSTER_IDX_NONE).count() == 1 || used[4]
            },
        );
        if let Some(lanes) = self.accept_policy::<execution_hooks::TransitionLaneAssignment>(off, proposed)
        {
            plan.lanes = lanes;
        }
        self.state.transition_lanes = Some(plan);
    }

    fn transition_plan_matches(
        plan: &TransitionLanes,
        possession: u32,
        off: usize,
        lineup: [u8; 5],
    ) -> bool {
        plan.possession_id == possession && usize::from(plan.side) == off && plan.lineup == lineup
    }

    /// Assign from the initial live geometry, then keep the runner, lanes and ball side.
    /// Without a live lock this returns a provisional read for the inspection API.
    pub(in crate::engine) fn transition_lane_target(
        &self,
        off_idx: usize,
        p_pos: usize,
        handler_pos_idx: usize,
        handler_y: f64,
        attack_dir: f64,
        rim_xy: (f64, f64),
    ) -> (f64, f64) {
        let nav = self.geom.inbounds_nav_bounds(0.85);
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        if lineup[handler_pos_idx] == ROSTER_IDX_NONE || lineup[p_pos] == ROSTER_IDX_NONE {
            return nav.clamp(rim_xy.0 - attack_dir * 2.1, handler_y.signum() * 1.55);
        }
        let locked = self.state.transition_lanes.filter(|plan| {
            self.state.transition_window_ds[off_idx] > 0
                && Self::transition_plan_matches(plan, self.state.possession_id, off_idx, lineup)
        });
        let plan = locked.unwrap_or_else(|| self.make_transition_lanes(off_idx, handler_pos_idx));
        let designated_handler = plan.lanes.iter().position(|&lane| lane == 5).unwrap();
        let lane = if p_pos == handler_pos_idx {
            5
        } else if p_pos == designated_handler {
            plan.lanes[handler_pos_idx]
        } else {
            plan.lanes[p_pos]
        };
        let corner_x = rim_xy.0 - attack_dir * 1.15;
        let wing_x = rim_xy.0 - attack_dir * 5.4;
        let corner_y = self.geom.half_width_m - 1.15;
        let wing_y = self.geom.three_arc_radius_m * 0.80;
        let (tx, ty) = match lane {
            0 => (corner_x, -corner_y),
            1 => (wing_x, -wing_y),
            2 if locked.is_some() => {
                let handler = &self.state.players[usize::from(lineup[handler_pos_idx])];
                let depth = (handler.x_m * attack_dir + 2.8).min(wing_x * attack_dir);
                (depth * attack_dir, wing_y)
            }
            2 => (wing_x, wing_y),
            3 => (corner_x, corner_y),
            4 => (
                rim_xy.0 - attack_dir * 0.45,
                if plan.rim_y_positive { 1.85 } else { -1.85 },
            ),
            _ => (attack_dir * 4.5, handler_y.clamp(-3.2, 3.2)),
        };
        nav.clamp(tx, ty)
    }

    /// The actor's own locked transition lane, or `None` outside a committed
    /// transition. Each actor only ever sees its own lane and current target.
    pub(in crate::engine) fn transition_lane_cue(
        &self,
        off_idx: usize,
        p_pos: usize,
    ) -> Option<crate::offball::TransitionLaneCue> {
        if self.state.transition_window_ds[off_idx] == 0 {
            return None;
        }
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        if lineup[p_pos] == ROSTER_IDX_NONE {
            return None;
        }
        let plan = self.state.transition_lanes.filter(|plan| {
            Self::transition_plan_matches(plan, self.state.possession_id, off_idx, lineup)
        })?;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let handler = self
            .state
            .ball
            .owner_slot
            .or(self.state.ball.pass_ctx.map(|pass| pass.passer_slot.raw()))
            .filter(|slot| usize::from(*slot) / 5 == off_idx)
            .map_or(0, |slot| usize::from(slot) % 5);
        let handler_y = self
            .state
            .players
            .get(usize::from(lineup[handler]))
            .map_or(0.0, |p| p.y_m);
        // The handler carries the ball, not an off-ball lane duty.
        if p_pos == handler {
            return None;
        }
        let designated = plan.lanes.iter().position(|&lane| lane == 5)?;
        let lane = if p_pos == designated {
            plan.lanes[handler]
        } else {
            plan.lanes[p_pos]
        };
        let (x, y) =
            self.transition_lane_target(off_idx, p_pos, handler, handler_y, attack_dir, rim_xy);
        Some(crate::offball::TransitionLaneCue {
            lane,
            anchor_m: [x, y],
        })
    }

    pub(in crate::engine) fn start_offensive_possession(
        &mut self,
        off_idx: usize,
        is_ato_inbound: bool,
        is_fast_break: bool,
    ) {
        self.clear_follow_play_carry(off_idx);
        self.state.play_phase_idx[off_idx] = 0;
        self.state.play_phase_elapsed_ds[off_idx] = 0;
        self.state.play_screen_contact_ds[off_idx] = 0;
        self.state.active_drive_corridor = 0;
        self.state.screen_ready_ticks[off_idx] = 0;
        self.state.active_drive_target_xy = [0.0, 0.0];
        self.state.pnr_read_branch[off_idx] = 0;
        self.state.xout_rotator_slot[1 - off_idx] = None;
        self.state.xout_timer_ds[1 - off_idx] = 0;
        self.assign_team_matchups_for_defense(1 - off_idx);

        let observation = self.team_policy_observation(off_idx);
        let transition = if is_fast_break {
            let handler_slot = self
                .state
                .ball
                .owner_slot
                .filter(|slot| usize::from(*slot) / 5 == off_idx)
                .map(|slot| slot % 5)
                .unwrap_or(0);
            let lineup = self.state.team_states[off_idx].active_lineup_slots;
            let handler_roster = lineup[usize::from(handler_slot)];
            let handler = self.state.players.get(usize::from(handler_roster));
            let direction = crate::rules::attack_direction(self.state.quarter, off_idx);
            let ball_progress = self.state.ball.position_m[0] * direction;
            let ahead = (0..5)
                .filter(|&slot| {
                    let roster = lineup[slot];
                    roster != ROSTER_IDX_NONE
                        && slot != usize::from(handler_slot)
                        && self.state.players[usize::from(roster)].x_m * direction
                            > ball_progress + 0.25
                })
                .count() as u8;
            let def_lineup = self.state.team_states[1 - off_idx].active_lineup_slots;
            let defenders_ahead = def_lineup
                .iter()
                .filter(|&&roster| {
                    roster != ROSTER_IDX_NONE
                        && self.state.players[usize::from(roster)].x_m * direction
                            > ball_progress + 0.25
                })
                .count() as u8;
            let nearest_defender_m = handler.map_or(0.0, |handler| {
                def_lineup
                    .iter()
                    .filter(|&&roster| roster != ROSTER_IDX_NONE)
                    .map(|&roster| {
                        let defender = &self.state.players[usize::from(roster)];
                        libm::hypot(defender.x_m - handler.x_m, defender.y_m - handler.y_m)
                    })
                    .fold(f64::INFINITY, f64::min)
            });
            let transition_observation = execution_hooks::TransitionWindowObservation {
                team: observation,
                handler_slot,
                ball_position_m: self.state.ball.position_m,
                attack_direction: direction,
                attackers_ahead_of_ball: ahead,
                defenders_ahead_of_ball: defenders_ahead,
                nearest_defender_m,
            };
            let proposal = execution_hooks::decide_without_rng(
                self.policies
                    .at::<execution_hooks::TransitionWindow>(observation.side),
                &transition_observation,
                &[],
                &(),
                |_| {
                    Some(transition_window_ticks(
                        &transition_observation,
                        self.teams[off_idx].tactics.transition_push,
                    ))
                },
                |ticks| *ticks == 0 || (14..=48).contains(ticks),
            );
            self.accept_policy::<execution_hooks::TransitionWindow>(off_idx, proposal)
                .unwrap_or(0)
        } else {
            0
        };
        self.state.transition_window_ds[off_idx] = transition;
        self.state.transition_window_ds[1 - off_idx] = 0;
        self.state.transition_lanes = None;

        if self.playbooks.is_empty() {
            return;
        }

        let words = Philox4x32_10::generate(
            self.philox_key,
            [
                self.state.possession_id,
                ((self.canonical_team_ids[off_idx] as u32) << 24) | 0x0050_4C59,
                self.state.quarter as u32,
                self.state.sim_tick,
            ],
        );
        let u = Philox4x32_10::words_to_u53_low(words);
        let mirror_u = Philox4x32_10::words_to_u53_high(words);

        if let Some(pending_pid) = self.state.pending_next_play_id[off_idx].take() {
            if let Some(pb) = self.playbooks.iter().find(|p| p.play_id == pending_pid) {
                self.state.active_play_id[off_idx] = pb.play_id;
                self.state.play_mirrored[off_idx] = pb.allow_mirror && mirror_u >= 0.5;
                self.set_graph_initial_node(off_idx, pb.play_id);
                return;
            }
        }

        let sc_ds = self
            .state
            .shot_clock_ds
            .unwrap_or_else(|| self.state.game_clock_ds.min(240));
        let is_ato_window = ato_window_is_open(sc_ds, is_ato_inbound);

        let side = Self::policy_side(off_idx);
        if self
            .decision_router
            .has_custom_provider(side, crate::decision::DecisionKind::PlayCall)
        {
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert("is_ato_window".to_string(), is_ato_window.to_string());
            ctx.insert("shot_clock_ds".to_string(), sc_ds.to_string());
            let legal: Vec<crate::decision::LegalAction> = self
                .playbooks
                .iter()
                .filter(|play| sc_ds >= play.min_shot_clock_ds)
                .map(|play| crate::decision::LegalAction {
                    id: play.play_id.as_str().to_string(),
                    label: play.play_id.as_str().to_string(),
                    description: format!(
                        "Run offensive play '{}' (min_shot_clock={}ds, mirrorable={})",
                        play.play_id.as_str(), play.min_shot_clock_ds, play.allow_mirror
                    ),
                    code_score: None,
                })
                .collect();
            let mut u_rng = || u;
            if let Some(chosen_id) = self.invoke_unified_decision(
                off_idx,
                crate::decision::DecisionKind::PlayCall,
                None,
                "Select the offensive play for this possession.",
                legal,
                ctx,
                &mut u_rng,
            ) {
                if let Some(play) = self.playbooks.iter().find(|p| p.play_id.as_str() == chosen_id) {
                    let play_id = play.play_id;
                    let mirrored = play.allow_mirror && mirror_u >= 0.5;
                    self.state.active_play_id[off_idx] = play_id;
                    self.state.play_mirrored[off_idx] = mirrored;
                    self.set_graph_initial_node(off_idx, play_id);
                    return;
                }
            }
        }
        let policy = self.policies.at::<execution_hooks::StartPlay>(observation.side);
        let previous_play = self.state.active_play_id[off_idx];
        let candidates: Vec<_> = self
            .playbooks
            .iter()
            .filter(|play| sc_ds >= play.min_shot_clock_ds)
            .flat_map(|play| {
                [
                    Some(execution_hooks::PlayChoice {
                        play: play.play_id,
                        mirrored: false,
                    }),
                    play.allow_mirror.then_some(execution_hooks::PlayChoice {
                        play: play.play_id,
                        mirrored: true,
                    }),
                ]
                .into_iter()
                .flatten()
            })
            .collect();
        let builtin_ctx = (
            &self.playbooks,
            &self.teams[off_idx].tactics.play_weights,
            previous_play,
        );
        #[cfg(test)]
        crate::engine::start_play_probe::record(
            &self.state,
            observation,
            &candidates,
            sc_ds,
            is_ato_window,
        );
        let proposed = execution_hooks::decide_without_rng(
            policy,
            &observation,
            &candidates,
            &builtin_ctx,
            |&(plays, weights, previous)| {
                let play = select_offensive_play(plays, weights, previous, sc_ds, is_ato_window, u);
                let mirrored = plays
                    .iter()
                    .find(|p| p.play_id == play)
                    .is_some_and(|p| p.allow_mirror && mirror_u >= 0.5);
                Some(execution_hooks::PlayChoice { play, mirrored })
            },
            |value| candidates.contains(value) || value.play == previous_play,
        );
        if let Some(chosen) = self.accept_policy::<execution_hooks::StartPlay>(off_idx, proposed) {
            self.state.active_play_id[off_idx] = chosen.play;
            self.state.play_mirrored[off_idx] = chosen.mirrored;
            self.set_graph_initial_node(off_idx, chosen.play);
        } else {
            // Retaining the current play still enters its configured initial node.
            self.set_graph_initial_node(off_idx, self.state.active_play_id[off_idx]);
        }
    }

    pub(in crate::engine) fn inbound_spot_targets(
        &self,
        inb: &InboundContext,
        attack_dir: f64,
    ) -> ((f64, f64), (f64, f64)) {
        let side_y = match inb.sideline_side {
            CourtSideLine::TableSide => -(self.geom.half_width_m + 0.45),
            CourtSideLine::OppositeTableSide => self.geom.half_width_m + 0.45,
        };
        let side_in_y = match inb.sideline_side {
            CourtSideLine::TableSide => -(self.geom.half_width_m - 2.3),
            CourtSideLine::OppositeTableSide => self.geom.half_width_m - 2.3,
        };
        let end_y = if inb.post_made_fg || inb.post_made_last_ft {
            2.3
        } else {
            -2.3
        };
        match inb.spot {
            InboundSpot::BackcourtEndline => (
                (-attack_dir * (self.geom.half_length_m + 0.45), end_y),
                (-attack_dir * (self.geom.half_length_m - 2.9), end_y * 0.35),
            ),
            InboundSpot::CenterLineExtendedOppositeTable => {
                ((0.0, side_y), (attack_dir * 1.4, side_in_y))
            }
            InboundSpot::FrontcourtSideline28ft => {
                let ix = attack_dir * (self.geom.half_length_m - 8.5344);
                ((ix, side_y), (ix + attack_dir * 1.1, side_in_y))
            }
            InboundSpot::FibaFrontcourtThrowInLine => {
                let ix = attack_dir * (self.geom.half_length_m - 8.325);
                ((ix, side_y), (ix + attack_dir * 1.0, side_in_y))
            }
            InboundSpot::FreeThrowLineExtended => {
                let ix = attack_dir * (self.geom.half_length_m - self.geom.paint_length_m);
                ((ix, side_y), (ix + attack_dir * 1.4, side_in_y))
            }
            InboundSpot::NearestToInterruption | InboundSpot::OriginalInboundSpot => {
                if self.state.oob_is_endline {
                    let sign_x = if self.state.oob_spot_xy[0] >= 0.0 {
                        1.0
                    } else {
                        -1.0
                    };
                    let mut iy = self.state.oob_spot_xy[1]
                        .clamp(-self.geom.half_width_m + 1.0, self.geom.half_width_m - 1.0);
                    if libm::fabs(iy) < 1.5 {
                        iy = if iy >= 0.0 { 1.8 } else { -1.8 };
                    }
                    let rx = sign_x * (self.geom.half_length_m - 2.4);
                    (
                        (sign_x * (self.geom.half_length_m + 0.45), iy),
                        (rx, iy * 0.65),
                    )
                } else {
                    let ix = self.state.oob_spot_xy[0].clamp(
                        -self.geom.half_length_m + 1.2,
                        self.geom.half_length_m - 1.2,
                    );
                    let receiver_x = if ix * attack_dir >= 0.0 {
                        ix + attack_dir * 1.0
                    } else {
                        ix - attack_dir * 1.0
                    };
                    ((ix, side_y), (receiver_x, side_in_y))
                }
            }
        }
    }

    pub(in crate::engine) fn preferred_handler_pos(&self, team: usize, excluded: Option<usize>) -> usize {
        let lineup = &self.state.team_states[team].active_lineup_slots;
        let eligible = |slot: usize| Some(slot) != excluded && lineup[slot] != ROSTER_IDX_NONE;
        for &rank in self.teams[team].tactics.primary_handlers.as_slice() {
            let roster_idx = team * 15 + usize::from(rank);
            if let Some(slot) =
                (0..5).find(|&slot| eligible(slot) && usize::from(lineup[slot]) == roster_idx)
            {
                return slot;
            }
        }
        (0..5).find(|&slot| eligible(slot)).unwrap_or(0)
    }

    pub(in crate::engine) fn setup_deadball_inbound_formation(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        inb_xy: (f64, f64),
        recv_xy: (f64, f64),
        inbounder_pos: usize,
        receiver_pos: usize,
    ) {
        self.reset_active_player_transient_states();
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let frontcourt_base = (inb_xy.0 * attack_dir) > -2.0;
        let nav_bounds = self.geom.inbounds_nav_bounds(0.65);
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let fixed = core::array::from_fn(|pos| {
            pos == inbounder_pos || pos == receiver_pos || lineup[pos] == ROSTER_IDX_NONE
        });
        let alignment = self.set_piece_alignment(off_idx, execution_hooks::AlignmentCue::Inbound, fixed);

        for (p_pos, formation_slot) in alignment.into_iter().enumerate() {
            let r = lineup[p_pos];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let (cx, cy) = if p_pos == inbounder_pos {
                let rad = self.teams[off_idx].players[(r as usize) % 15]
                    .physical
                    .collision_radius_m();
                self.geom.playable_bounds(rad).clamp(inb_xy.0, inb_xy.1)
            } else {
                let (tx, ty) = if p_pos == receiver_pos {
                    recv_xy
                } else if frontcourt_base {
                    match formation_slot {
                        1 => (attack_dir * (self.geom.half_length_m - 1.5), -6.2),
                        2 => (attack_dir * (self.geom.half_length_m - 1.5), 6.2),
                        3 => (rim_xy.0 - attack_dir * 5.2, -3.6),
                        _ => (rim_xy.0 - attack_dir * 4.0, 2.8),
                    }
                } else {
                    match formation_slot {
                        1 => (attack_dir * 1.8, -4.2),
                        2 => (attack_dir * 1.8, 4.2),
                        3 => (attack_dir * 6.5, -3.2),
                        _ => (attack_dir * 5.0, 2.2),
                    }
                };
                nav_bounds.clamp(tx, ty)
            };
            let p = &mut self.state.players[r as usize];
            p.x_m = cx;
            p.y_m = cy;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.facing_rad = libm::atan2(rim_xy.1 - cy, rim_xy.0 - cx);
            p.action_state = PlayerActionState::Idle;
            p.action_timer_ds = 0;
        }

        // Defense owns its private matchup plan; the offense setup only delegates
        // defender placement and never reads that plan itself.
        self.setup_defensive_inbound_formation(crate::engine::defense::InboundDefenseSetup {
            off_idx,
            def_idx,
            inb_xy,
            attack_dir,
            rim_xy,
            frontcourt_base,
            inbounder_pos,
        });
    }

    /// 把点 `(x, y)` 推到以 `(cx, cy)` 为圆心、半径 `radius` 的圆外，已在圆外时原样返回
    #[inline]
    fn push_outside_radius(x: f64, y: f64, cx: f64, cy: f64, radius: f64) -> (f64, f64) {
        let dx = x - cx;
        let dy = y - cy;
        let d = libm::hypot(dx, dy);
        if d >= radius {
            return (x, y);
        }
        if d > 1.0e-6 {
            (cx + dx / d * radius, cy + dy / d * radius)
        } else {
            (cx + radius, cy)
        }
    }

    /// 进攻目标分离：普通队友目标之间至少 `OFF_TARGET_MIN_SEP_M`，掩护 / 递手参与者之间至少
    /// `OFF_SCREEN_PAIR_MIN_SEP_M`；接球落点不可被队形挤走，其次保护持球人与掩护。
    #[allow(clippy::too_many_arguments)]
    /// Return the nearest legal inbounds point outside the offensive 3-second paint footprint.
    pub(in crate::engine) fn nearest_paint_exit_target(
        geom: &crate::physics::CourtGeometry,
        px: f64,
        py: f64,
        attack_dir: f64,
        rim_x: f64,
    ) -> (f64, f64) {
        let nav = geom.inbounds_nav_bounds(0.85);
        let side_sign = if py >= 0.0 { 1.0 } else { -1.0 };
        let lat = nav.clamp(px, side_sign * (geom.paint_width_m * 0.5 + 1.05));
        let front = nav.clamp(rim_x - attack_dir * (geom.paint_length_m + 0.95), py);
        if libm::hypot(front.0 - px, front.1 - py) < libm::hypot(lat.0 - px, lat.1 - py) {
            front
        } else {
            lat
        }
    }

    pub(in crate::engine) fn separate_offensive_targets(
        &self,
        ctx: TargetSeparationContext<'_>,
        plans: &mut [Option<OffensePlan>; 10],
    ) {
        let TargetSeparationContext {
            off_idx,
            handler_pos,
            receiver_pos,
            is_screen_or_dho,
            must_exit_paint,
            off_xy,
            off_active,
            attack_dir,
            in_frontcourt,
        } = ctx;
        let rim_x = self.geom.rim_xy(attack_dir).0;
        let bounds = self.geom.inbounds_nav_bounds(0.85);
        let inside = |x: f64, y: f64, exit_paint: bool| {
            let (mut cx, mut cy) = bounds.clamp(x, y);
            if in_frontcourt {
                cx = if attack_dir > 0.0 {
                    cx.max(1.35)
                } else {
                    cx.min(-1.35)
                };
            }
            if exit_paint
                && self
                    .geom
                    .footprint_intersects_paint(cx, cy, attack_dir, 0.0, 0.40)
            {
                (cx, cy) = Self::nearest_paint_exit_target(&self.geom, cx, cy, attack_dir, rim_x);
            }
            (cx, cy)
        };
        let priority = |p: usize| {
            if must_exit_paint[p] || receiver_pos == Some(p) || handler_pos == Some(p) {
                0
            } else if is_screen_or_dho[p] {
                1
            } else {
                2
            }
        };
        for _pass in 0..3 {
            let mut moved = false;
            for a in 0..5 {
                if !off_active[a] {
                    continue;
                }
                let sa = off_idx * 5 + a;
                for b in (a + 1)..5 {
                    if !off_active[b] {
                        continue;
                    }
                    let sb = off_idx * 5 + b;
                    let (Some(pa), Some(pb)) = (plans[sa], plans[sb]) else {
                        continue;
                    };
                    let min_sep = if is_screen_or_dho[a] && is_screen_or_dho[b] {
                        OFF_SCREEN_PAIR_MIN_SEP_M
                    } else {
                        OFF_TARGET_MIN_SEP_M
                    };
                    let td = libm::hypot(pb.0 - pa.0, pb.1 - pa.1);
                    let cd = libm::hypot(off_xy[b].0 - off_xy[a].0, off_xy[b].1 - off_xy[a].1);
                    if td >= min_sep && !(cd < 2.1 && td < min_sep + 0.3) {
                        continue;
                    }
                    let move_b = if receiver_pos == Some(b) || must_exit_paint[b] {
                        false
                    } else if receiver_pos == Some(a) || must_exit_paint[a] {
                        true
                    } else {
                        priority(a) <= priority(b)
                    };
                    let dst_pos = if move_b { b } else { a };
                    let (src, dst_slot) = if move_b { (pa, sb) } else { (pb, sa) };
                    let dst = plans[dst_slot].unwrap();
                    let mut vx = dst.0 - src.0;
                    let mut vy = dst.1 - src.1;
                    let vn = libm::hypot(vx, vy);
                    if vn < 0.25 {
                        vx = -attack_dir * 0.45;
                        vy = if ((a + b) & 1) == 0 { 1.0 } else { -1.0 };
                    } else {
                        vx /= vn;
                        vy /= vn;
                    }
                    let reach = min_sep + 0.15;
                    let (mut cx, mut cy) = inside(
                        src.0 + vx * reach,
                        src.1 + vy * reach,
                        must_exit_paint[dst_pos],
                    );
                    if libm::hypot(cx - src.0, cy - src.1) < min_sep {
                        // 被边界挡住时改沿指向场内的切向退出
                        let (mut tx, mut ty) = (-vy, vx);
                        if tx * attack_dir > 0.0 {
                            tx = -tx;
                            ty = -ty;
                        }
                        let (ox, oy) = inside(
                            src.0 + tx * reach,
                            src.1 + ty * reach,
                            must_exit_paint[dst_pos],
                        );
                        if libm::hypot(ox - src.0, oy - src.1) > libm::hypot(cx - src.0, cy - src.1)
                        {
                            cx = ox;
                            cy = oy;
                        }
                    }
                    if let Some(ref mut d_plan) = plans[dst_slot] {
                        d_plan.0 = cx;
                        d_plan.1 = cy;
                    }
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
    }

    /// 进攻球员速度级分离：对当前距离或 0.5 s 预测最近距离小于 2.0 m 的队友对施加分离速度。
    /// 接球者保留来球落点；掩护者与紧急退三秒球员不让路；持球人只对设掩护者/退区者让路；
    /// `exempt_pairs` 中的主动配合队友对（挡拆、手递手、无球掩护）豁免软排斥。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn enforce_offensive_separation(
        &mut self,
        off_idx: usize,
        handler_pos: Option<usize>,
        receiver_pos: Option<usize>,
        holding_screen: &[bool; 5],
        must_exit_paint: &[bool; 5],
        exempt_pairs: ActiveTeammatePairs,
        caps: &[f64; 5],
        navigation: &[NavigationVelocity; 5],
        actors: &mut [CcdActor],
        actor_idx: &[usize; 5],
    ) {
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        let mut pos = [(0.0_f64, 0.0_f64); 5];
        let mut vel = [(0.0_f64, 0.0_f64); 5];
        let mut active = [false; 5];
        for p in 0..5 {
            let r = lineup[p];
            if r != ROSTER_IDX_NONE && actor_idx[p] != usize::MAX {
                active[p] = true;
                let pl = &self.state.players[usize::from(r)];
                pos[p] = (pl.x_m, pl.y_m);
                vel[p] = (pl.vx_m_s, pl.vy_m_s);
            }
        }
        for _pass in 0..3 {
            let mut corr = [(0.0_f64, 0.0_f64); 5];
            for i in 0..5 {
                if !active[i] {
                    continue;
                }
                for j in (i + 1)..5 {
                    if !active[j] || exempt_pairs.contains(i, j) {
                        continue;
                    }
                    let (hold_i, hold_j) = (
                        holding_screen[i] || receiver_pos == Some(i) || must_exit_paint[i],
                        holding_screen[j] || receiver_pos == Some(j) || must_exit_paint[j],
                    );
                    if hold_i && hold_j {
                        continue;
                    }
                    let (h_i, h_j) = (handler_pos == Some(i), handler_pos == Some(j));
                    let (w_i, w_j) = if hold_i {
                        (0.0, 1.0)
                    } else if hold_j {
                        (1.0, 0.0)
                    } else if h_i {
                        (0.0, 1.0)
                    } else if h_j {
                        (1.0, 0.0)
                    } else {
                        (0.5, 0.5)
                    };
                    let rx = pos[j].0 - pos[i].0;
                    let ry = pos[j].1 - pos[i].1;
                    let vrx = vel[j].0 - vel[i].0;
                    let vry = vel[j].1 - vel[i].1;
                    let vv = vrx * vrx + vry * vry;
                    let t_star = if vv > 1.0e-9 {
                        (-(rx * vrx + ry * vry) / vv).clamp(0.0, OFF_SEPARATION_HORIZON_S)
                    } else {
                        0.0
                    };
                    let cx = rx + vrx * t_star;
                    let cy = ry + vry * t_star;
                    let d_pred = libm::hypot(cx, cy);
                    if d_pred >= OFF_SEPARATION_RADIUS_M {
                        continue;
                    }
                    let needed =
                        (OFF_SEPARATION_RADIUS_M - d_pred) / t_star.max(OFF_SEPARATION_MIN_TIME_S);
                    let (ux, uy) = if d_pred > 1.0e-6 {
                        (cx / d_pred, cy / d_pred)
                    } else {
                        let d = libm::hypot(rx, ry);
                        if d > 1.0e-6 {
                            (rx / d, ry / d)
                        } else if i < j {
                            (1.0, 0.0)
                        } else {
                            (-1.0, 0.0)
                        }
                    };
                    let pair_base = |p: usize| (vel[p].0 + corr[p].0, vel[p].1 + corr[p].1);
                    let (di, dj) = spacing_pair_response(
                        (navigation[i], navigation[j]),
                        (pair_base(i), pair_base(j)),
                        (ux, uy),
                        needed,
                        (w_i, w_j),
                    );
                    corr[i].0 += di.0;
                    corr[i].1 += di.1;
                    corr[j].0 += dj.0;
                    corr[j].1 += dj.1;
                }
            }
            let mut any = false;
            for p in 0..5 {
                if active[p] && (corr[p].0 != 0.0 || corr[p].1 != 0.0) {
                    vel[p].0 += corr[p].0;
                    vel[p].1 += corr[p].1;
                    any = true;
                }
            }
            if !any {
                break;
            }
        }
        for p in 0..5 {
            if !active[p] {
                continue;
            }
            let sp = libm::hypot(vel[p].0, vel[p].1);
            let cap = (caps[p] * OFF_SEPARATION_SPEED_SCALE).max(OFF_SEPARATION_MIN_BURST_M_S);
            if sp > cap {
                let k = cap / sp;
                vel[p].0 *= k;
                vel[p].1 *= k;
            }
            let pl = &mut self.state.players[usize::from(lineup[p])];
            pl.vx_m_s = vel[p].0;
            pl.vy_m_s = vel[p].1;
            let a = &mut actors[actor_idx[p]];
            a.vx = vel[p].0;
            a.vy = vel[p].1;
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Speed factor for the ball handler's backcourt advance when no fast-break
    /// window is open (made-basket inbound, dead-ball restart): the guard walks
    /// the ball up (NBA ≈ 3.5–4.5 s to half court) instead of sprinting. A live
    /// transition (steal / rebound) keeps the full push speed.
    pub(in crate::engine) const WALK_UP_ADVANCE_SPEED_FACTOR: f64 = 0.42;

    /// Assist crediting windows (NBA Rule 13 §V-a: a pass that leads directly
    /// to a field goal; the scorer may take several dribbles). The receiver may
    /// dribble up to this many movement ticks after the catch, and must release
    /// within this many ticks of the catch, for the last passer to be credited.
    pub(in crate::engine) const ASSIST_MAX_DRIBBLE_TICKS: u8 = 8;
    pub(in crate::engine) const ASSIST_MAX_PASS_AGE_TICKS: u32 = 25;

    /// The passer to credit for an assist on a released shot, if any.
    pub(in crate::engine) fn assist_candidate(
        owner_r: u8,
        last_passer_r: Option<u8>,
        dribbles_since_catch: u8,
        pass_age_ticks: u32,
        off_idx: usize,
    ) -> Option<u8> {
        match last_passer_r {
            Some(pr)
                if pr != owner_r
                    && ((pr as usize) / 15) == off_idx
                    && dribbles_since_catch <= Self::ASSIST_MAX_DRIBBLE_TICKS
                    && pass_age_ticks <= Self::ASSIST_MAX_PASS_AGE_TICKS =>
            {
                Some(pr)
            }
            _ => None,
        }
    }

    pub(in crate::engine) fn compute_offense_kinematic_target(
        &self,
        ctx: OffenseTargetContext<'_>,
    ) -> OffenseKinematicTarget {
        let OffenseTargetContext {
            off_idx,
            p_pos,
            roster_idx: r,
            snap,
            is_handler,
            in_frontcourt,
            handler_pos_idx,
            handler_xy,
            handler_def_xy,
            my_def_xy,
            handler_is_driving,
            pb_opt,
            phase_opt,
            paint_occupied,
            active_cutter_count,
            observed_pnr_cov,
            active_ball_screen,
            offball_screens,
            action_v2_opt,
            off_xy,
            off_active,
            def_xy,
            def_active,
            attack_dir,
            rim_xy,
        } = ctx;
        let pr = &self.state.players[r as usize];
        let px = pr.x_m;
        let py = pr.y_m;
        let role_idx = self.state.slot_bindings[off_idx].role_for_slot_or_default(p_pos);
        let in_trans = self.state.transition_window_ds[off_idx] > 0;

        // The screen roles of the play node that is currently active. In a V2
        // graph these come from the node's actions; in a V1 playbook they come
        // from the phase's action tuples. Secondary (stagger) screens are the
        // screeners that share a target with an earlier screener.
        let mut graph_screen_roles: [(usize, usize); 5] = [(0, 0); 5];
        let mut graph_screen_role_count = 0usize;
        if let Some(node) = self.active_play_graph_node(off_idx) {
            for (role, action) in node.actions.iter().enumerate() {
                if matches!(
                    action.action_kind,
                    PlayActionKindV2::SetScreen | PlayActionKindV2::GhostScreen
                ) && graph_screen_role_count < graph_screen_roles.len()
                {
                    graph_screen_roles[graph_screen_role_count] =
                        (role, usize::from(action.target_role).min(4));
                    graph_screen_role_count += 1;
                }
            }
        } else if let Some(phase) = phase_opt {
            for (role, action) in phase.actions.iter().enumerate() {
                if action.0 == PlayActionKindV2::SetScreen as u8
                    && graph_screen_role_count < graph_screen_roles.len()
                {
                    graph_screen_roles[graph_screen_role_count] =
                        (role, usize::from(action.3).min(4));
                    graph_screen_role_count += 1;
                }
            }
        }

        // 传球飞行中的接球人走向传球落点并停下接球：落点在出手瞬间固定，
        // 球飞向该点、接球人也走到该点，两者必然收敛（否则球会落在其身后，
        // 依 NBA Rule 8 §II-3 / FIBA Art. 23.2.1 归责为传球方失误）。
        if let Some(pass) = self.state.ball.pass_ctx {
            if let Some(receiver_slot) = CourtSlot::from_team_pos(off_idx, p_pos) {
                if pass.target_slot == receiver_slot && pass.passer_slot != receiver_slot {
                    let land = pass.target_pos_m;
                    let (cx, cy) = self.geom.inbounds_nav_bounds(1.20).clamp(land[0], land[1]);
                    return OffenseKinematicTarget::new(cx, cy, None, 0.7, None);
                }
            }
        }

        // 1. Keep a nearby moving option on walk-ups. Find the outlet once from
        // this tick's fixed player snapshot, not from already advanced actors.
        let nav = self.geom.inbounds_nav_bounds(0.85);
        let handler_depth = handler_xy.0 * attack_dir;
        if !is_handler && !in_trans && !in_frontcourt {
            let preferred = (0..5)
                .filter(|&pos| pos != handler_pos_idx && off_active[pos])
                .min_by(|&a, &b| {
                    let cost = |i: usize| {
                        let dx = (off_xy[i].0 - handler_xy.0) * attack_dir;
                        let dy = (off_xy[i].1 - handler_xy.1).abs();
                        (dx - 2.5).abs() + 0.75 * (dy - 2.7).abs()
                    };
                    cost(a).total_cmp(&cost(b)).then_with(|| a.cmp(&b))
                });
            if preferred == Some(p_pos) {
                let y_sign = if handler_xy.1 > 3.8 {
                    -1.0
                } else if handler_xy.1 < -3.8 || py >= handler_xy.1 {
                    1.0
                } else {
                    -1.0
                };
                let depth = handler_depth + 2.6;
                let (x, y) = nav.clamp(depth * attack_dir, handler_xy.1 + 2.7 * y_sign);
                return OffenseKinematicTarget::new(x, y, None, 0.60, None);
            }
        }
        if !in_frontcourt
            || (is_handler
                && (px * attack_dir) < 2.2
                && !(pr.action_state == PlayerActionState::Drive && pr.action_timer_ds > 0))
        {
            if is_handler {
                let (cx, cy) = nav.clamp(attack_dir * 4.5, py.clamp(-3.2, 3.2));
                let speed = if in_trans {
                    0.88
                } else {
                    Self::WALK_UP_ADVANCE_SPEED_FACTOR
                };
                return OffenseKinematicTarget::new(cx, cy, None, speed, None);
            }
            if in_trans || (px * attack_dir) < 1.5 {
                let (lx, ly) = self.transition_lane_target(
                    off_idx,
                    p_pos,
                    handler_pos_idx,
                    handler_xy.1,
                    attack_dir,
                    rim_xy,
                );
                let (cx, cy) = nav.clamp(lx, ly);
                return OffenseKinematicTarget::new(
                    cx,
                    cy,
                    if in_trans {
                        Some(PlayerActionState::Sprint)
                    } else {
                        None
                    },
                    if in_trans { 0.90 } else { 0.74 },
                    None,
                );
            }
        } else if in_trans
            && !is_handler
            && !(pr.action_state == PlayerActionState::Drive && pr.action_timer_ds > 0)
        {
            let (lx, ly) = self.transition_lane_target(
                off_idx,
                p_pos,
                handler_pos_idx,
                handler_xy.1,
                attack_dir,
                rim_xy,
            );
            let (cx, cy) = nav.clamp(lx, ly);
            return OffenseKinematicTarget::new(
                cx,
                cy,
                Some(PlayerActionState::Sprint),
                0.88,
                None,
            );
        }

        // 2. Active physical drive along dynamic screen/lane target or corridor
        if is_handler && pr.action_state == PlayerActionState::Drive && pr.action_timer_ds > 0 {
            let has_dyn_tgt = libm::hypot(
                self.state.active_drive_target_xy[0],
                self.state.active_drive_target_xy[1],
            ) > 0.1;
            let (raw_tx, raw_ty, spd_scale) = if has_dyn_tgt {
                let dt = self.state.active_drive_target_xy;
                let s_scale = if self.state.active_drive_corridor == 3 {
                    0.92
                } else {
                    0.98
                };
                (dt[0], dt[1], s_scale)
            } else {
                match self.state.active_drive_corridor {
                    0 => (
                        rim_xy.0 - attack_dir * 1.15,
                        (py + 1.45).clamp(-1.8, 2.3),
                        0.98,
                    ),
                    1 => (
                        rim_xy.0 - attack_dir * 1.15,
                        (py - 1.45).clamp(-2.3, 1.8),
                        0.98,
                    ),
                    2 => (rim_xy.0 - attack_dir * 1.05, py * 0.25, 0.99),
                    _ => (
                        px - attack_dir * 1.65,
                        py + if py >= 0.0 { 0.85 } else { -0.85 },
                        0.92,
                    ),
                }
            };
            let (mut cx, cy) = nav.clamp(raw_tx, raw_ty);
            if in_frontcourt {
                cx = if attack_dir > 0.0 {
                    cx.max(1.35)
                } else {
                    cx.min(-1.35)
                };
            }
            return OffenseKinematicTarget::new(cx, cy, None, spd_scale, None);
        }

        // 3. Playbook phase actions + Read & React + Off-Ball Spacing Field
        let Some(pb) = pb_opt else {
            return OffenseKinematicTarget::new(
                rim_xy.0 - attack_dir * 6.2,
                (p_pos as f64 - 2.0) * 2.8,
                None,
                0.66,
                None,
            );
        };
        let Some(phase) = phase_opt else {
            return OffenseKinematicTarget::new(
                rim_xy.0 - attack_dir * 6.2,
                (p_pos as f64 - 2.0) * 2.8,
                None,
                0.66,
                None,
            );
        };

        let act = action_v2_opt
            .map(CompiledActionV2::as_legacy_action)
            .unwrap_or(phase.actions[role_idx]);
        let screen_angle_rad = action_v2_opt.map(|action| action.screen_angle_rad);
        let action_kind = action_v2_opt.map(|action| action.action_kind);
        // A Ghost Screen is a legal screen that the defender may not switch on:
        // the screener sets the screen but stays out of the defender's path, so
        // the screen only delays the matchup instead of freeing the screener.
        let is_ghost_screen = action_kind == Some(PlayActionKindV2::GhostScreen);
        // A Gortat Seal is a roll that stops short of the rim to seal the
        // help defender's lane instead of going all the way.
        let is_gortat_seal = action_kind == Some(PlayActionKindV2::GortatSeal);
        // A zone high-low action reads the public defense shape: the player
        // takes the high or the low lane depending on where the help is.
        let is_zone_high_low = action_kind == Some(PlayActionKindV2::ZoneHighLow);
        let primary_role = pb.role_priority[0].min(4);
        let (akind, resolved_target) = resolve_safe_playbook_action(
            role_idx as u8,
            act.0,
            act.3,
            primary_role,
            &self.state.slot_bindings[off_idx],
            is_handler,
        );
        let mirrored = self.state.play_mirrored[off_idx];
        let anchor_xy =
            resolve_anchor_coord(&self.geom, act.1, act.2, act.4, act.5, attack_dir, mirrored);
        let tempo = act.6.clamp(0.55, 1.05);
        let bounds = self.geom.inbounds_nav_bounds(0.85);

        if let Some(action) = action_v2_opt.filter(|action| {
            matches!(
                action.action_kind,
                PlayActionKindV2::OffballCut | PlayActionKindV2::Backdoor
            ) && !is_handler
        }) {
            let cut_side = if py >= 0.0 { 1 } else { -1 };
            // A backdoor is the explosive version of an off-ball cut: it attacks
            // the rim behind an overplaying defender instead of relocating.
            let cut_kind = match action.action_kind {
                PlayActionKindV2::Backdoor => 2,
                _ => action.cut_kind,
            };
            return OffenseKinematicTarget::new(
                anchor_xy.0,
                anchor_xy.1,
                None,
                tempo,
                Some((cut_kind, 14, cut_side)),
            );
        }

        // An unassigned target role has no player to aim at: keep the action at the
        // handler instead of folding the open role onto another lineup slot.
        let mut target_pos = match self.bound_role_slot(off_idx, usize::from(resolved_target)) {
            Some(slot) => usize::from(slot),
            None => handler_pos_idx,
        };
        if akind == 2 && active_ball_screen.is_some_and(|(s, _)| s == p_pos) {
            target_pos = handler_pos_idx;
        }
        let target_r = self.state.team_states[off_idx].active_lineup_slots[target_pos];
        let target_xy = if target_r != ROSTER_IDX_NONE {
            (
                self.state.players[target_r as usize].x_m,
                self.state.players[target_r as usize].y_m,
            )
        } else {
            handler_xy
        };

        if akind == 2 {
            let raw_target_role = usize::from(act.3).min(4);
            let on_ball = raw_target_role == usize::from(primary_role)
                || phase.actions[raw_target_role].0 == 1
                || (self.state.ball.owner_slot == Some((off_idx * 5 + target_pos) as u8));
            let assigned = active_ball_screen.is_some_and(|(s, _)| s == p_pos)
                || (!on_ball
                    && offball_screens
                        .iter()
                        .any(|screen| screen.screener_pos == p_pos));
            if !assigned || !self.screen_beneficiary_available(target_r) {
                return OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.66, None);
            }
        }

        // Active stateful off-ball cut execution (Pass&Cut, Backdoor, V-Cut, Curl, Flare)
        if !is_handler
            && pr.offball_cut_kind > 0
            && pr.offball_cut_timer_ds > 0
            && akind != 2
            && akind != 5
        {
            let cs = if pr.offball_cut_side >= 0 { 1.0 } else { -1.0 };
            let ct = pr.offball_cut_timer_ds;
            match pr.offball_cut_kind {
                1 => {
                    // Pass & Cut: dive toward basket arc, then clear out cleanly to weak corner
                    let (cx, cy, spd) = if ct >= 10 {
                        let (tx, ty) = bounds.clamp(rim_xy.0 - attack_dir * 2.1, cs * 1.45);
                        (tx, ty, 0.86)
                    } else {
                        let (tx, ty) = bounds.clamp(
                            rim_xy.0 - attack_dir * 1.4,
                            -cs * (self.geom.corner_three_dist_m - 0.20),
                        );
                        (tx, ty, 0.64)
                    };
                    return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                }
                2 => {
                    // Backdoor: explosive dive behind overplaying defender, then peel out
                    let (cx, cy, spd) = if ct >= 6 {
                        let (tx, ty) = bounds.clamp(rim_xy.0 - attack_dir * 1.75, cs * 1.15);
                        (tx, ty, 0.90)
                    } else {
                        let (tx, ty) = bounds.clamp(rim_xy.0 - attack_dir * 1.6, -cs * 2.25);
                        (tx, ty, 0.68)
                    };
                    return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                }
                3 => {
                    // V-Cut / L-Cut: jab slow toward elbow then pop cleanly back to perimeter anchor
                    if ct >= 8 {
                        let (tx, ty) = bounds.clamp(px + attack_dir * 1.1, py * 0.65);
                        return OffenseKinematicTarget::new(
                            tx,
                            ty,
                            Some(PlayerActionState::Jog),
                            0.52,
                            None,
                        );
                    } else {
                        return OffenseKinematicTarget::new(
                            anchor_xy.0,
                            anchor_xy.1,
                            None,
                            0.78,
                            None,
                        );
                    }
                }
                4 | 5 => {
                    if let Some(screen) = offball_screens.first() {
                        let s_xy = screen.screener_xy;
                        let (_, rxy, rspd) = compute_offball_screen_read(
                            (px, py),
                            s_xy,
                            my_def_xy,
                            handler_xy,
                            attack_dir,
                            snap.attributes[AttrIdx::ThreePoint],
                            &self.geom,
                        );
                        let (rxy, ry) =
                            Self::push_outside_radius(rxy.0, rxy.1, s_xy.0, s_xy.1, 2.0);
                        return OffenseKinematicTarget::new(
                            rxy,
                            ry,
                            Some(PlayerActionState::Jog),
                            rspd,
                            None,
                        );
                    }
                }
                _ => {}
            }
        }

        // Handler synchronized setup / rub-off when an active on-ball screen targets this handler
        if is_handler && in_frontcourt {
            if let Some((b_scr_p, b_tgt_p)) = active_ball_screen {
                if b_tgt_p == p_pos && akind != 5 {
                    let s_xy = off_xy[b_scr_p];
                    if libm::hypot(s_xy.0 - px, s_xy.1 - py) < 5.5 {
                        let s_sign = if s_xy.1 >= 0.0 { 1.0 } else { -1.0 };
                        let (raw_hx, raw_hy, spd) = if self.state.screen_ready_ticks[off_idx] < 2 {
                            // Calmly set up opposite the screen so screener reaches hip
                            (s_xy.0 - attack_dir * 0.55, s_xy.1 - s_sign * 1.05, 0.48)
                        } else if (handler_def_xy.1 - py) * s_sign > 0.35 {
                            // Reject screen when on-ball defender overplays screen side
                            (px + attack_dir * 1.15, py - s_sign * 1.15, 0.72)
                        } else {
                            // Tight rub off screener's outer shoulder
                            (s_xy.0 + attack_dir * 0.55, s_xy.1 + s_sign * 0.88, 0.68)
                        };
                        let (raw_hx, raw_hy) =
                            Self::push_outside_radius(raw_hx, raw_hy, s_xy.0, s_xy.1, 1.95);
                        let (mut cx, cy) = bounds.clamp(raw_hx, raw_hy);
                        cx = if attack_dir > 0.0 {
                            cx.max(1.35)
                        } else {
                            cx.min(-1.35)
                        };
                        return OffenseKinematicTarget::new(cx, cy, None, spd, None);
                    }
                }
            }
        }

        let handoff_error = if is_handler && in_frontcourt {
            match self.plan_play_handoff(off_idx, phase, active_ball_screen.is_some()) {
                Ok(Some(plan)) if plan.mode != crate::model::PlayHandoffMode::Continue => {
                    return OffenseKinematicTarget::new(
                        plan.target.0,
                        plan.target.1,
                        None,
                        if plan.mode == crate::model::PlayHandoffMode::Release {
                            0.62
                        } else {
                            0.0
                        },
                        None,
                    );
                }
                Err(error) => Some(error),
                _ => None,
            }
        } else {
            None
        };
        let mut target = self.offense_kinematic_target_tail(OffenseTailContext {
            off_idx,
            p_pos,
            snap,
            is_handler,
            in_frontcourt,
            handler_pos_idx,
            handler_xy,
            my_def_xy,
            handler_is_driving,
            paint_occupied,
            active_cutter_count,
            observed_pnr_cov,
            offball_screens,
            off_xy,
            off_active,
            def_xy,
            def_active,
            attack_dir,
            rim_xy,
            akind,
            act,
            anchor_xy,
            bounds,
            graph_screen_role_count,
            graph_screen_roles,
            is_ghost_screen,
            is_gortat_seal,
            is_zone_high_low,
            pr,
            px,
            py,
            role_idx,
            screen_angle_rad,
            target_pos,
            target_xy,
            tempo,
        });
        target.handoff_error = handoff_error;
        target
    }

    /// Continuation of [`Self::compute_offense_kinematic_target`] after the play-handoff
    /// check. Destructures `ctx` into the caller's local names so the body reads the
    /// same as before the split.
    fn offense_kinematic_target_tail(&self, ctx: OffenseTailContext<'_>) -> OffenseKinematicTarget {
        let OffenseTailContext {
            off_idx,
            p_pos,
            snap,
            is_handler,
            in_frontcourt,
            handler_pos_idx,
            handler_xy,
            my_def_xy,
            handler_is_driving,
            paint_occupied,
            active_cutter_count,
            observed_pnr_cov,
            offball_screens,
            off_xy,
            off_active,
            def_xy,
            def_active,
            attack_dir,
            rim_xy,
            akind,
            act,
            anchor_xy,
            bounds,
            graph_screen_role_count,
            graph_screen_roles,
            is_ghost_screen,
            is_gortat_seal,
            is_zone_high_low,
            pr,
            px,
            py,
            role_idx,
            screen_angle_rad,
            target_pos,
            target_xy,
            tempo,
        } = ctx;

        match akind {
            // SetScreen: screen directly on target's defender outer hip (never averaged with static anchor)
            2 => {
                let sdef_xy = (0..5)
                    .filter(|&i| def_active[i])
                    .map(|i| def_xy[i])
                    .min_by(|a, b| {
                        let distance = |p: (f64, f64)| {
                            (p.0 - target_xy.0).powi(2) + (p.1 - target_xy.1).powi(2)
                        };
                        distance(*a).total_cmp(&distance(*b))
                    })
                    .unwrap_or((target_xy.0 + attack_dir * 0.85, target_xy.1 * 0.88));

                let dx_h = sdef_xy.0 - target_xy.0;
                let dy_h = sdef_xy.1 - target_xy.1;
                let dn = libm::hypot(dx_h, dy_h).max(0.25);
                let hip_side = if target_xy.1 >= 0.0 { 1.0 } else { -1.0 };
                let mut sx = sdef_xy.0 - (dx_h / dn) * 0.45;
                let mut sy = sdef_xy.1 + hip_side * 0.78;
                if let Some(angle) = screen_angle_rad.filter(|angle| angle.abs() > 1.0e-9) {
                    sx = sdef_xy.0 - (dx_h / dn) * 0.45 + 0.78 * libm::cos(angle);
                    sy = sdef_xy.1 + 0.78 * libm::sin(angle);
                }

                let is_second_stagger = (0..role_idx).any(|prev| {
                    graph_screen_roles[..graph_screen_role_count].iter().any(
                        |(screener_role, target_role)| {
                            *screener_role == prev && *target_role == usize::from(act.3)
                        },
                    )
                });
                if is_second_stagger {
                    let vx = anchor_xy.0 - sx;
                    let vy = anchor_xy.1 - sy;
                    let vn = libm::hypot(vx, vy).max(0.1);
                    sx += (vx / vn) * 1.25;
                    sy += (vy / vn) * 1.25;
                }
                // A Ghost Screen is set out of the defender's path: the screener
                // shows the screen from the hip but leaves the switch lane open,
                // so the defense may legally trail over the top.
                if is_ghost_screen {
                    let ghost_offset = 0.55;
                    sx += (dx_h / dn) * ghost_offset;
                    sy += (dy_h / dn) * ghost_offset;
                }
                // 持球掩护的落位与持球人保持 2.05 m 以上，持球人借掩护时仍留在分离半径之外
                if target_pos == handler_pos_idx {
                    (sx, sy) = Self::push_outside_radius(sx, sy, handler_xy.0, handler_xy.1, 2.05);
                }
                let (mut cx, cy) = bounds.clamp(sx, sy);
                if in_frontcourt {
                    cx = if attack_dir > 0.0 {
                        cx.max(1.35)
                    } else {
                        cx.min(-1.35)
                    };
                }
                let dist_spot = libm::hypot(cx - px, cy - py);
                if dist_spot < 0.70 {
                    // Request the plant now. The physics observation still rejects
                    // a moving or airborne setter; attempted moving contact remains foulable.
                    OffenseKinematicTarget::new(
                        cx,
                        cy,
                        Some(PlayerActionState::SetScreen),
                        0.0,
                        None,
                    )
                } else {
                    let ov = if dist_spot > 3.6 {
                        Some(PlayerActionState::Sprint)
                    } else {
                        Some(PlayerActionState::Jog)
                    };
                    let app_spd = if dist_spot < 2.2 {
                        0.74 * tempo
                    } else {
                        0.82 * tempo
                    };
                    OffenseKinematicTarget::new(cx, cy, ov, app_spd, None)
                }
            }
            // DHO: handler waits calmly at hub while cutter wraps tightly around ball shoulder
            5 => {
                if is_handler {
                    OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.54 * tempo, None)
                } else {
                    // 递手伙伴与持球人保持 2.0 m 以上，以短传完成递手
                    let brush_y = handler_xy.1 + if handler_xy.1 >= 0.0 { 2.0 } else { -2.0 };
                    let (cx, cy) = bounds.clamp(handler_xy.0 - attack_dir * 0.25, brush_y);
                    let (bx, by) = Self::push_outside_radius(
                        cx * 0.75 + anchor_xy.0 * 0.25,
                        cy * 0.75 + anchor_xy.1 * 0.25,
                        handler_xy.0,
                        handler_xy.1,
                        2.0,
                    );
                    OffenseKinematicTarget::new(
                        bx,
                        by,
                        Some(PlayerActionState::Jog),
                        0.74 * tempo,
                        None,
                    )
                }
            }
            // RollToRim: coverage-aware Short-Roll vs Blitz/Show, Pick & Pop, or curved Roll
            3 => {
                // A Gortat Seal rolls only far enough to occupy the help
                // defender's lane, then stops short of the rim.
                if is_gortat_seal {
                    let seal_y = if handler_xy.1 >= 0.0 { -1.35 } else { 1.35 };
                    let (cx, cy) = bounds.clamp(rim_xy.0 - attack_dir * 2.85, seal_y);
                    let (rx, ry) =
                        Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                    return OffenseKinematicTarget::new(rx, ry, None, 0.80 * tempo, None);
                }
                // 顺下 / 短顺下 / 外弹落位均与持球人保持 2.0 m 以上
                if matches!(
                    observed_pnr_cov,
                    Some(PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover)
                ) {
                    let (cx, cy) = bounds.clamp(rim_xy.0 - attack_dir * 4.4, 0.0);
                    let (rx, ry) =
                        Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                    OffenseKinematicTarget::new(rx, ry, None, 0.78 * tempo, None)
                } else if snap.attributes[AttrIdx::ThreePoint] >= 80
                    && snap.tendencies.pnr_roll_vs_pop < 0.45
                    && (paint_occupied || observed_pnr_cov == Some(PnrCoverageKind::Drop))
                {
                    let pop_y = if py >= 0.0 { 3.4 } else { -3.4 };
                    let (cx, cy) = bounds.clamp(rim_xy.0 - attack_dir * 7.5, pop_y);
                    let (rx, ry) =
                        Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                    OffenseKinematicTarget::new(rx, ry, None, 0.70 * tempo, None)
                } else {
                    // 顺下落在持球人驱动车道的另一侧
                    let roll_y = if handler_xy.1 >= 0.0 { -2.05 } else { 2.05 };
                    let (cx, cy) = bounds.clamp(rim_xy.0 - attack_dir * 1.65, roll_y);
                    let (rx, ry) =
                        Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                    OffenseKinematicTarget::new(rx, ry, None, 0.84 * tempo, None)
                }
            }
            // Off-ball Cut / Curl / Flare
            4 => {
                if let Some(screen) = offball_screens
                    .iter()
                    .find(|screen| screen.cutter_pos == p_pos)
                {
                    let s_xy = screen.screener_xy;
                    {
                        let (rk, rxy, rspd) = compute_offball_screen_read(
                            (px, py),
                            s_xy,
                            my_def_xy,
                            handler_xy,
                            attack_dir,
                            snap.attributes[AttrIdx::ThreePoint],
                            &self.geom,
                        );
                        let cside = if py >= 0.0 { 1 } else { -1 };
                        let (rxy, ry) =
                            Self::push_outside_radius(rxy.0, rxy.1, s_xy.0, s_xy.1, 2.0);
                        return OffenseKinematicTarget::new(
                            rxy,
                            ry,
                            Some(PlayerActionState::Jog),
                            rspd,
                            Some((rk, 11, cside)),
                        );
                    }
                }
                OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.82 * tempo, None)
            }
            // DribbleHold / LowPost PostBackdown
            1 => {
                if act.1 == 6 {
                    if is_handler {
                        let (bx, by) = bounds
                            .clamp(rim_xy.0 - attack_dir * 2.15, (py * 0.65).clamp(-2.8, 2.8));
                        OffenseKinematicTarget::new(
                            bx,
                            by,
                            Some(PlayerActionState::PostBackdown),
                            0.50 * tempo,
                            None,
                        )
                    } else {
                        let dist_post = libm::hypot(anchor_xy.0 - px, anchor_xy.1 - py);
                        let ov = if dist_post < 1.25 {
                            Some(PlayerActionState::PostBackdown)
                        } else {
                            None
                        };
                        OffenseKinematicTarget::new(
                            anchor_xy.0,
                            anchor_xy.1,
                            ov,
                            0.72 * tempo,
                            None,
                        )
                    }
                } else {
                    OffenseKinematicTarget::new(anchor_xy.0, anchor_xy.1, None, 0.54 * tempo, None)
                }
            }
            // SpaceAnchor + Drive & Reaction + Off-Ball Cuts + Continuous Spacing Potential Field
            _ => {
                if !is_handler {
                    if let Some(screen) = offball_screens
                        .iter()
                        .find(|screen| screen.cutter_pos == p_pos)
                    {
                        let s_xy = screen.screener_xy;
                        {
                            let (rk, rxy, rspd) = compute_offball_screen_read(
                                (px, py),
                                s_xy,
                                my_def_xy,
                                handler_xy,
                                attack_dir,
                                snap.attributes[AttrIdx::ThreePoint],
                                &self.geom,
                            );
                            let cside = if py >= 0.0 { 1 } else { -1 };
                            let (rxy, ry) =
                                Self::push_outside_radius(rxy.0, rxy.1, s_xy.0, s_xy.1, 2.0);
                            return OffenseKinematicTarget::new(
                                rxy,
                                ry,
                                Some(PlayerActionState::Jog),
                                rspd,
                                Some((rk, 11, cside)),
                            );
                        }
                    }
                    if handler_is_driving {
                        let d_my_rim = self.geom.dist_to_rim(my_def_xy.0, my_def_xy.1, attack_dir);
                        let (rx, ry, rspd) = compute_drive_and_react_relocation(
                            px,
                            py,
                            handler_xy,
                            (
                                self.state.active_drive_target_xy[0],
                                self.state.active_drive_target_xy[1],
                            ),
                            attack_dir,
                            snap.attributes[AttrIdx::ThreePoint],
                            d_my_rim,
                            &self.geom,
                        );
                        return OffenseKinematicTarget::new(rx, ry, None, rspd, None);
                    }
                    if in_frontcourt && (px * attack_dir) > 3.0 && active_cutter_count == 0 {
                        let d_my = libm::hypot(my_def_xy.0 - px, my_def_xy.1 - py);
                        let d_ball_off = libm::hypot(handler_xy.0 - px, handler_xy.1 - py);
                        let d_ball_def =
                            libm::hypot(handler_xy.0 - my_def_xy.0, handler_xy.1 - my_def_xy.1);
                        let cside = if py >= 0.0 { 1 } else { -1 };
                        let obm = snap.attributes[AttrIdx::OffBallMovement];
                        let iq = snap.attributes[AttrIdx::ShotSelectionIq];
                        if !paint_occupied
                            && d_my
                                <= self
                                    .tunables
                                    .decision
                                    .backdoor_cut_overplay_dist_m
                                    .min(1.65)
                            && d_ball_def + 0.85 < d_ball_off
                            && (obm as u16 + iq as u16) >= 145
                        {
                            let bd_y = if py >= 0.0 { 1.35 } else { -1.35 };
                            let (cx, cy) = bounds.clamp(rim_xy.0 - attack_dir * 1.75, bd_y);
                            return OffenseKinematicTarget::new(
                                cx,
                                cy,
                                None,
                                0.88,
                                Some((2, 14, cside)),
                            );
                        }
                        if d_my < 1.25 && pr.feet_set_ticks >= 22 && obm >= 68 {
                            let (jx, jy) = bounds.clamp(px + attack_dir * 1.1, py * 0.65);
                            return OffenseKinematicTarget::new(
                                jx,
                                jy,
                                Some(PlayerActionState::Jog),
                                0.52,
                                Some((3, 13, cside)),
                            );
                        }
                    }
                    if in_frontcourt {
                        // A zone high-low action reads the public defense shape:
                        // if the help defender is up at the high slot, take the
                        // low lane under the zone; if the help is low, lift to
                        // the high slot. This is the only "scouting" the
                        // offense is allowed, and it uses court positions only.
                        if is_zone_high_low {
                            let def_team = 1 - off_idx;
                            let help_is_high =
                                def_active.iter().enumerate().any(|(pos, &active)| {
                                    if !active {
                                        return false;
                                    }
                                    let roster =
                                        self.state.team_states[def_team].active_lineup_slots[pos];
                                    roster != ROSTER_IDX_NONE
                                        && self.state.players[usize::from(roster)].y_m.abs() > 3.0
                                });
                            let (hx, hy) = if help_is_high {
                                // Low lane: dive under the high help.
                                (
                                    rim_xy.0 - attack_dir * 2.45,
                                    if py >= 0.0 { -2.05 } else { 2.05 },
                                )
                            } else {
                                // High slot: lift above the zone.
                                (
                                    rim_xy.0 - attack_dir * 7.2,
                                    if py >= 0.0 { 3.2 } else { -3.2 },
                                )
                            };
                            let (cx, cy) = bounds.clamp(hx, hy);
                            let (rx, ry) =
                                Self::push_outside_radius(cx, cy, handler_xy.0, handler_xy.1, 2.0);
                            return OffenseKinematicTarget::new(rx, ry, None, 0.78 * tempo, None);
                        }
                        let spread = 1.0
                            + (f64::from(self.teams[off_idx].tactics.default_spacing) - 75.0)
                                * 0.004;
                        let spacing_anchor = (
                            handler_xy.0 + (anchor_xy.0 - handler_xy.0) * spread,
                            handler_xy.1 + (anchor_xy.1 - handler_xy.1) * spread,
                        );
                        let spaced = evaluate_spacing_potential_field(
                            p_pos,
                            snap,
                            spacing_anchor,
                            off_xy,
                            off_active,
                            def_xy,
                            def_active,
                            handler_xy,
                            handler_is_driving,
                            attack_dir,
                            &self.geom,
                            &self.tunables,
                        );
                        let d_sp = libm::hypot(spaced.0 - px, spaced.1 - py);
                        let sp_spd = if d_sp > 2.2 {
                            0.66 * tempo
                        } else if d_sp > 0.55 {
                            0.50 * tempo
                        } else {
                            0.0
                        };
                        return OffenseKinematicTarget::new(spaced.0, spaced.1, None, sp_spd, None);
                    }
                }
                OffenseKinematicTarget::new(
                    anchor_xy.0,
                    anchor_xy.1,
                    None,
                    (0.62 * tempo).clamp(0.46, 0.72),
                    None,
                )
            }
        }
    }

    pub(in crate::engine) fn holder_can_choose_follow_play(
        &self,
        off: usize,
        handler_pos: usize,
        owner: u8,
    ) -> bool {
        let player = &self.state.players[usize::from(owner)];
        self.state.team_states[off].active_lineup_slots[handler_pos] == owner
            && player.shot_windup_ticks == 0
            && !self.player_has_pending_shot(owner)
            && !(player.action_state == PlayerActionState::Drive && player.action_timer_ds > 0)
            && matches!(
                player.footwork.dribble_status,
                DribbleStatus::LiveTripleThreat | DribbleStatus::Dribbling
            )
    }

    fn handler_play_role(&self, off: usize, handler_pos: usize) -> Option<usize> {
        self.state.slot_bindings[off].role_for_slot(handler_pos)
    }

    pub(in crate::engine) fn current_legacy_play(&self, off: usize) -> Option<&CompiledPlaybook> {
        self.playbooks
            .iter()
            .find(|play| play.play_id == self.state.active_play_id[off])
    }

    pub(in crate::engine) fn executable_follow_play_target(
        &self,
        off_idx: usize,
        owner_slot: u8,
        owner_r: u8,
    ) -> Option<FollowPlayTarget> {
        if usize::from(owner_slot) / 5 != off_idx
            || self.state.ball.owner_slot != Some(owner_slot)
            || self.state.game_phase != GamePhase::LiveBall
            || !self.state.ball_in_frontcourt
            || self.state.transition_window_ds[off_idx] > 0
        {
            return None;
        }
        let handler_pos = usize::from(owner_slot) % 5;
        if self.state.team_states[off_idx].active_lineup_slots[handler_pos] != owner_r {
            return None;
        }
        if !self.holder_can_choose_follow_play(off_idx, handler_pos, owner_r) {
            return None;
        }
        let role = self.handler_play_role(off_idx, handler_pos)?;
        if let Some(graph) = self.active_play_graph(off_idx) {
            let node = self.active_play_graph_node(off_idx)?;
            let action = node.actions[role];
            // These are already-defined on-ball play actions with an executable
            // path for the current holder; static spacing/screen duties are not
            // proof that choosing FollowPlay does any work for the handler.
            if matches!(
                action.action_kind,
                PlayActionKindV2::DribbleHold
                    | PlayActionKindV2::RollToRim
                    | PlayActionKindV2::Dho
                    | PlayActionKindV2::FakeDhoKeep
            ) && graph
                .nodes
                .iter()
                .any(|candidate| candidate.node_id == node.node_id)
            {
                return Some(FollowPlayTarget {
                    play_id: graph.play_id,
                    phase_idx: node.node_id,
                    handler_role: role as u8,
                    handler_action_kind: action.action_kind as u8,
                    task_role: role as u8,
                    task_action_kind: action.action_kind as u8,
                });
            }
            return None;
        }
        let play = self.current_legacy_play(off_idx)?;
        let phase = play
            .phases
            .get(usize::from(self.state.play_phase_idx[off_idx]))?;
        let action = phase.actions[role].0;
        if matches!(
            action,
            x if x == PlayActionKindV2::DribbleHold as u8
                || x == PlayActionKindV2::RollToRim as u8
                || x == PlayActionKindV2::Dho as u8
        ) {
            Some(FollowPlayTarget {
                play_id: play.play_id,
                phase_idx: self.state.play_phase_idx[off_idx],
                handler_role: role as u8,
                handler_action_kind: action,
                task_role: role as u8,
                task_action_kind: action,
            })
        } else {
            None
        }
    }

    pub(in crate::engine) fn evaluate_ball_handler_decision(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        (ox, oy): (f64, f64),
        attack_dir: f64,
    ) -> Result<(), RngBudgetExceeded> {
        // Validate the handler slot once at entry; `HandlerExecutionContext` and
        // `PassFlightContext` carry the typed `CourtSlot` cleanly without re-checking.
        let owner_slot_checked =
            CourtSlot::try_from_raw(owner_slot).expect("ball handler must be a court slot 0..10");
        let owner_slot = owner_slot_checked.raw();
        #[cfg(test)]
        crate::engine::clutch_probe::entered(owner_r);
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let rank = (owner_r as usize) - off_idx * 15;
        let cid = canonical_actor_id(self.canonical_team_ids[off_idx], rank);

        {
            let clutch_active = self.state.quarter >= 4
                && self.state.game_clock_ds <= 1200
                && self.state.team_states[0]
                    .score_on_court
                    .abs_diff(self.state.team_states[1].score_on_court)
                    <= 5;
            let onball_attrs = self.teams[off_idx]
                .players
                .get(rank)
                .map(|p| p.attributes.0);
            let jitter_u = (((self.state.sim_tick.wrapping_mul(31) ^ u32::from(owner_r)) % 100)
                as f64)
                / 100.0;
            let owner_p = &mut self.state.players[owner_r as usize];
            owner_p.feet_set_ticks = owner_p.feet_set_ticks.saturating_add(1);
            if owner_p.action_timer_ds > 0 {
                owner_p.action_timer_ds -= 1;
            }
            if let Some(attrs) = onball_attrs {
                let cadence = owner_p.decision_clock.compute_cadence(
                    &attrs,
                    crate::decision::DecisionRoleContext::OnBall,
                    owner_p.cumulative_stamina,
                    owner_p.burst_energy,
                    owner_p.contact_recovery_ticks,
                    clutch_active,
                    jitter_u,
                );
                owner_p.decision_clock.last_cadence_ticks = cadence;
                if self.state.sim_tick >= owner_p.decision_clock.next_eval_tick {
                    owner_p.decision_clock.next_eval_tick =
                        self.state.sim_tick.saturating_add(u32::from(cadence));
                }
            }
        }

        if self.maybe_commit_intentional_foul(
            off_idx,
            def_idx,
            off_side,
            owner_slot,
            owner_r,
            (ox, oy),
        ) {
            return Ok(());
        }

        let mut min_def_d = 9.0_f64;
        let mut second_def_d = 9.0_f64;
        let mut nearest_def_slot = (def_idx * 5) as u8;
        let mut nearest_def_r = self.state.team_states[def_idx].active_lineup_slots[0];
        for p_pos in 0..5 {
            let d_slot = (def_idx * 5 + p_pos) as u8;
            let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
            if dr != ROSTER_IDX_NONE {
                let d = libm::hypot(
                    self.state.players[dr as usize].x_m - ox,
                    self.state.players[dr as usize].y_m - oy,
                );
                if d < min_def_d {
                    second_def_d = min_def_d;
                    min_def_d = d;
                    nearest_def_slot = d_slot;
                    nearest_def_r = dr;
                } else if d < second_def_d {
                    second_def_d = d;
                }
            }
        }
        Self::update_switch_iso(
            &mut self.intent.switch_iso[off_idx],
            &self.state,
            &self.teams,
            off_idx,
            owner_r,
            (nearest_def_r, min_def_d),
        );
        let read = self.intent.switch_iso[off_idx];
        let switch_iso_active = if read.ticks_left > 0 && read.guard == Some(nearest_def_r) {
            let observation = execution_hooks::SwitchReadObservation {
                player: self.player_policy_observation(off_idx, owner_r),
                ticks_left: read.ticks_left,
                small_vs_big: read.small_vs_big,
            };
            let proposed = execution_hooks::decide_without_rng(
                self.policies.at_player::<execution_hooks::OnBallRead>(
                    observation.player,
                    self.player_policy_slot(observation.player.roster),
                ),
                &observation,
                &[false, true],
                &(),
                |_| Some(true),
                |_| true,
            );
            self.accept_policy::<execution_hooks::OnBallRead>(off_idx, proposed)
                .unwrap_or(false)
        } else {
            false
        };
        let mut branch = self.state.pnr_read_branch[off_idx];
        if switch_iso_active || read.ticks_left == 0 {
            Self::flag_switch_iso_read(&mut self.intent.switch_iso[off_idx], &mut branch);
        } else if read.flagged {
            branch = 0;
            self.intent.switch_iso[off_idx].flagged = false;
        }
        self.state.pnr_read_branch[off_idx] = branch;
        let dist_rim = self.geom.dist_to_rim(ox, oy, attack_dir);
        let rim_help = if dist_rim <= 3.0 {
            (1.0 - second_def_d / 3.4).clamp(0.0, 1.0) * 0.35
        } else {
            0.0
        };
        let (base_primary_c, closeout_blowby) = if self.shot_kinematics.is_some()
            && nearest_def_r != ROSTER_IDX_NONE
        {
            let nd = &self.state.players[usize::from(nearest_def_r)];
            let assess = crate::resolve::assess_defender_contest_kinematics(
                (nd.x_m, nd.y_m),
                (nd.vx_m_s, nd.vy_m_s),
                nd.facing_rad,
                nd.z_m,
                nd.vz_m_s,
                (ox, oy),
            );
            (
                (1.0 - min_def_d / 2.6).clamp(0.0, 1.0) * assess.contest_scale,
                assess.closeout_blowby,
            )
        } else {
            ((1.0 - min_def_d / 2.6).clamp(0.0, 1.0), 0.0)
        };
        let c_geom = (base_primary_c + rim_help).clamp(0.0, 1.0);
        let in_backcourt_phase = !self.state.ball_in_frontcourt || (ox * attack_dir) < 0.9;

        if let Some(pending) = self.state.ball.pending_release {
            assert_eq!(pending.shooter_roster_idx, owner_r);
            if self.state.players[usize::from(owner_r)]
                .footwork
                .foot_touched_down_while_lifted
                && self.state.players[usize::from(owner_r)]
                    .footwork
                    .release_tick
                    .is_none()
            {
                self.clear_pending_shot();
                self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                return Ok(());
            }
            let windup_finished = match (
                self.state.shot_lifecycle.phase,
                self.state.shot_lifecycle.release_at_tick,
            ) {
                (ShotPhase::GroundPrep | ShotPhase::AirRise, Some(release_at_tick)) => {
                    let remaining = release_at_tick
                        .saturating_sub(self.state.sim_tick)
                        .min(u32::from(u8::MAX)) as u8;
                    self.state.players[usize::from(owner_r)].shot_windup_ticks = remaining;
                    self.state.sim_tick >= release_at_tick
                }
                _ => {
                    // Explicit legacy mid-windup fallback (pre-SHL1 V2 checkpoints or
                    // direct pending_release fixtures with ShotPhase::None).
                    let shooter = &mut self.state.players[usize::from(owner_r)];
                    shooter.shot_windup_ticks = shooter.shot_windup_ticks.saturating_sub(1);
                    shooter.shot_windup_ticks == 0
                }
            };
            if self.landing_zone_foul_during_windup(off_idx, owner_r)? {
                return Ok(());
            }
            if windup_finished {
                let takeoff_snapshot = self.state.shot_lifecycle.takeoff_snapshot;
                self.clear_pending_shot();
                return self.release_field_goal(
                    off_idx,
                    owner_slot,
                    owner_r,
                    nearest_def_slot,
                    nearest_def_r,
                    min_def_d,
                    pending.is_catch_and_shoot,
                    pending.deferred_foul,
                    takeoff_snapshot,
                );
            }
            return Ok(());
        }
        if self.state.players[usize::from(owner_r)].pump_fake_ticks > 0 {
            let defender = &self.state.players[usize::from(nearest_def_r)];
            let defender_committed = defender.action_state == PlayerActionState::ContestJump
                || defender.z_m > 0.05
                || defender.vz_m_s > 0.05;
            if crate::engine::rip_through_foul_window(in_backcourt_phase, min_def_d, defender_committed) {
                let def_rank = usize::from(nearest_def_r) % 15;
                let def_snap = &self.teams[def_idx].players[def_rank];
                let reach_foul = apply_badges_for_hook(
                    self.tunables.referee.reach_foul_contact_base
                        * (0.9 + 0.6 * f64::from(def_snap.attributes[AttrIdx::Steal]) / 99.0),
                    3,
                    &def_snap.badge_indices,
                    &self.badges,
                )
                .clamp(0.0, 0.18);
                let u_rip = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                if u_rip < reach_foul {
                    self.open_rip_through_foul(off_idx, owner_r, nearest_def_r, ox, oy);
                    return Ok(());
                }
            }
            return Ok(());
        }

        // Continue an active physical drive smoothly to finish at rim/stepback, unless collapsed help forces kick-out read
        let drive_collapsed =
            self.state.active_drive_corridor <= 2 && dist_rim < 5.5 && second_def_d < 2.25;
        if self.state.players[owner_r as usize].action_state == PlayerActionState::Drive
            && self.state.players[owner_r as usize].action_timer_ds > 0
            && dist_rim > 2.30
            && !drive_collapsed
            && self.state.shot_clock_ds.is_none_or(|sc| sc > 18)
        {
            return Ok(());
        }

        let score_diff = (self.state.team_states[off_idx].score_on_court as i32)
            - (self.state.team_states[def_idx].score_on_court as i32);
        let endgame_wp = self.state.quarter >= 4
            && ((self.state.game_clock_ds <= self.tunables.decision.wp_mode_max_game_clock_ds
                && score_diff.unsigned_abs()
                    <= (self.tunables.decision.wp_mode_max_abs_score_diff as u32))
                || self.state.shot_clock_ds.is_none());

        let handler_feet_ticks = self.state.players[owner_r as usize].feet_set_ticks;
        #[cfg(test)]
        crate::engine::clutch_probe::mode(endgame_wp, handler_feet_ticks);
        let last_passer_opt = self.state.ball.last_passer_roster_idx;
        let pass_age = self
            .state
            .sim_tick
            .saturating_sub(self.state.ball.last_pass_completed_tick);
        let sc_ds = self
            .state
            .shot_clock_ds
            .unwrap_or(self.state.game_clock_ds.min(240));
        let is_buzzer_situation = self.state.game_clock_ds <= 25 || sc_ds <= 25;
        let screener = self
            .playbooks
            .iter()
            .find(|play| play.play_id == self.state.active_play_id[off_idx])
            .and_then(|play| {
                play.phases
                    .get(usize::from(self.state.play_phase_idx[off_idx]))
            })
            .and_then(|phase| {
                phase
                    .actions
                    .iter()
                    .position(|action| action.0 == 2 || action.0 == 3)
            })
            .and_then(|role| {
                self.state.slot_bindings[off_idx]
                    .slot_for_role(role)
                    .and_then(|pos| self.state.team_states[off_idx].active_lineup_slots.get(pos))
            })
            .copied()
            .filter(|&r| r != ROSTER_IDX_NONE && r != owner_r);
        let observed_coverage = if in_backcourt_phase {
            None
        } else {
            screener.and_then(|r| {
                let screen = &self.state.players[usize::from(r)];
                let defenders = self.state.team_states[def_idx]
                    .active_lineup_slots
                    .map(|d| {
                        self.state
                            .players
                            .get(usize::from(d))
                            .map(|p| (p.x_m, p.y_m))
                    });
                observe_pnr_coverage((ox, oy), (screen.x_m, screen.y_m), &defenders, attack_dir)
            })
        };

        let hazard_ctx = HandlerHazardContext {
            off_idx,
            def_idx,
            off_side,
            owner_r,
            nearest_def_r,
            nearest_def_slot,
            ox,
            oy,
            min_def_d,
            second_def_d,
            in_backcourt_phase,
            handler_feet_ticks,
            cid,
            rank,
        };
        if self.check_handler_pressure_hazards(&hazard_ctx)? {
            return Ok(());
        }

        // This replaces only the ordinary cadence. Urgent opportunities and
        // in-progress actions are still governed by the existing engine gates.
        // A previously accepted Hold stays in force: the window stays closed while
        // the same holder still controls the ball and nothing has invalidated the
        // commitment. Persisting is not standing still — the holder keeps its
        // ordinary movement and remains exposed to steals (ISS-040).
        let hold_status =
            self.hold_commitment_status(off_idx, owner_r, owner_slot, dist_rim, sc_ds);
        if hold_status == crate::engine::HoldCommitmentStatus::Active {
            #[cfg(test)]
            crate::engine::clutch_probe::no_request("hold_continuation");
            return Ok(());
        }
        if hold_status == crate::engine::HoldCommitmentStatus::Reevaluate {
            self.clear_hold_commitment(off_idx);
        }

        let follow_play_target = self.executable_follow_play_target(off_idx, owner_slot, owner_r);
        let follow_play_continuing =
            self.intent.follow_play_carry[off_idx].is_some_and(|(target, _accepted_tick)| {
                Some(target) == follow_play_target
                    && !switch_iso_active
                    && self.follow_play_carry_is_active(off_idx, target)
            });
        let follow_play_interrupted =
            self.intent.follow_play_carry[off_idx].is_some() && !follow_play_continuing;
        if follow_play_interrupted {
            self.clear_follow_play_carry(off_idx);
        }
        let handler = &self.state.players[usize::from(owner_r)];
        let urgent = dist_rim <= 2.45
            || sc_ds <= 45
            || self.state.game_clock_ds <= 35
            || handler.footwork.dribble_status == DribbleStatus::Gathered
            || handler.paint_timer_ds >= 16;
        if follow_play_continuing && !urgent {
            #[cfg(test)]
            crate::engine::clutch_probe::no_request("follow_play_continuation");
            return Ok(());
        }
        if follow_play_continuing && urgent {
            self.clear_follow_play_carry(off_idx);
        }

        // One window contract for ordinary and win-probability play. Urgency is an
        // objective re-evaluation, so it opens the window immediately; otherwise the
        // window policy decides. Win-probability play is asked more often by the
        // legacy default, but it no longer skips the gate (ISS-041).
        {
            let handler = &self.state.players[usize::from(owner_r)];
            let urgent = dist_rim <= 2.45
                || sc_ds <= 45
                || self.state.game_clock_ds <= 35
                || handler.footwork.dribble_status == DribbleStatus::Gathered
                || handler.paint_timer_ds >= 16;
            if !urgent
                && hold_status != crate::engine::HoldCommitmentStatus::Reevaluate
                && !follow_play_interrupted
            {
                let observation = execution_hooks::CadenceObservation {
                    player: self.player_policy_observation(off_idx, owner_r),
                    feet_set_ticks: handler_feet_ticks,
                    recovering_from_fake: handler.action_state == PlayerActionState::PumpFake,
                    endgame_wp,
                };
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at_player::<execution_hooks::OnBallCadence>(
                        observation.player,
                        self.player_policy_slot(observation.player.roster),
                    ),
                    &observation,
                    &[false, true],
                    &observation,
                    |obs| {
                        Some(if obs.endgame_wp {
                            // Late-game play re-reads the situation every tick unless
                            // the window policy closes it.
                            true
                        } else {
                            obs.recovering_from_fake
                                || obs.feet_set_ticks == 7
                                || (obs.feet_set_ticks > 7 && obs.feet_set_ticks.is_multiple_of(12))
                        })
                    },
                    |_| true,
                );
                if self.accept_policy::<execution_hooks::OnBallCadence>(off_idx, proposed) != Some(true) {
                    #[cfg(test)]
                    crate::engine::clutch_probe::no_request("window_closed");
                    return Ok(());
                }
            }
        }
        let shooter_snap = &self.teams[off_idx].players[rank];

        // Fixed-size lineup scratch avoids heap allocation in each active possession decision.
        let fallback_snap = &self.teams[off_idx].players[0];
        let mut teammates = [(0u8, 0u8); 4];
        let mut teammate_count = 0usize;
        let mut off_team_eval = [(0u8, fallback_snap, 0.0, 0.0); 5];
        let mut off_team_eval_count = 0usize;
        let mut handler_eval_idx = 0usize;
        for p_pos in 0..5 {
            let slot = (off_idx * 5 + p_pos) as u8;
            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let r_rank = (r as usize) - off_idx * 15;
            let t_snap = &self.teams[off_idx].players[r_rank];
            let t_cid = canonical_actor_id(self.canonical_team_ids[off_idx], r_rank);
            if slot == owner_slot {
                handler_eval_idx = off_team_eval_count;
            } else {
                teammates[teammate_count] = (slot, t_cid);
                teammate_count += 1;
            }
            off_team_eval[off_team_eval_count] = (
                slot,
                t_snap,
                self.state.players[r as usize].x_m,
                self.state.players[r as usize].y_m,
            );
            off_team_eval_count += 1;
        }

        let mut legal = legal_actions_for_holder(
            &self.state.players[owner_r as usize].footwork,
            &teammates[..teammate_count],
            follow_play_target.is_some(),
        );
        let owner = &self.state.players[usize::from(owner_r)];
        let has_unused_dribble = owner.footwork.dribble_status == DribbleStatus::LiveTripleThreat;
        // Reuse the ordinary read. A prepared receiver can use the existing
        // catch-and-shoot windup; no additional action-policy sample is needed.
        let facing_rim = self.geom.rim_xy(attack_dir);
        let rim_vec = (facing_rim.0 - ox, facing_rim.1 - oy);
        let direct_catch = last_passer_opt.is_some()
            && owner.footwork.gather_tick == Some(self.state.ball.last_pass_completed_tick);
        let prepared_catch = has_unused_dribble
            && direct_catch
            && !in_backcourt_phase
            && pass_age == 7
            && owner.action_state == PlayerActionState::Catch
            && owner.action_timer_ds == 1
            && owner.z_m <= 0.02
            && owner.vz_m_s <= 0.0
            && !owner.footwork.foot_touched_down_while_lifted
            && owner.contact_recovery_ticks == 0
            && libm::hypot(owner.vx_m_s, owner.vy_m_s) <= 0.45
            && min_def_d >= 2.4
            && libm::cos(owner.facing_rad) * rim_vec.0 + libm::sin(owner.facing_rad) * rim_vec.1
                >= 0.85 * dist_rim;
        // Legal triple threat is not sufficient evidence of catch-and-shoot
        // preparation. In particular, preserving Held through a moving catch
        // must not add stationary-shot attributes, badges or assist quality.
        let is_catch_and_shoot = has_unused_dribble && (!direct_catch || prepared_catch);
        let pivot_release_required = owner.footwork.pivot_lifted_for_shot_or_pass;
        let immediate = self.state.ball.live_ball_03s_restricted || pivot_release_required;
        let form = if immediate {
            crate::engine::shot_forms::field_goal_form(
                shooter_snap,
                owner,
                &self.geom,
                attack_dir,
                owner.z_m,
            )
        } else {
            crate::engine::shot_forms::planned_field_goal_form(
                shooter_snap,
                owner,
                &self.geom,
                attack_dir,
                self.tunables.physics.shot_windup_params[1],
            )
        };
        let shot_action = shot_action_for(form);
        let windup_ticks = if immediate {
            0
        } else {
            shot_windup_for(&self.tunables, shot_action, is_catch_and_shoot)
        };
        let clock_remaining = self
            .state
            .shot_clock_rem_10us
            .map_or(self.state.game_clock_rem_10us, |sc| {
                sc.min(self.state.game_clock_rem_10us)
            });
        let fake_ticks = self.tunables.physics.shot_windup_params[2] as u8;
        legal.retain(|act| match act {
            CandidateAction::FollowPlay => !switch_iso_active && follow_play_target.is_some(),
            CandidateAction::Drive { corridor: 3 } => {
                !in_backcourt_phase && (ox * attack_dir) >= 4.5
            }
            CandidateAction::Shoot => clock_remaining > u32::from(windup_ticks) * SUB_DS_UNITS,
            CandidateAction::PumpFake => pump_fake_is_legal(
                in_backcourt_phase,
                self.state.ball.live_ball_03s_restricted,
                owner.action_state == PlayerActionState::PumpFake,
                clock_remaining > (u32::from(fake_ticks) + u32::from(windup_ticks)) * SUB_DS_UNITS,
            ),
            _ => true,
        });
        if legal.is_empty() {
            #[cfg(test)]
            crate::engine::clutch_probe::no_request("no_feasible_candidate");
            return Ok(());
        }

        let is_three = self.geom.is_three_pointer(ox, oy, attack_dir);
        let zone = self.geom.shot_zone(ox, oy, attack_dir);
        let fat_pen = player_fatigue(&self.state.players[usize::from(owner_r)], &self.tunables);
        let def_rank = (nearest_def_r as usize) % 15;
        let def_snap = &self.teams[def_idx].players[def_rank];

        let assist_quality = self.shot_assist_quality(off_idx, is_catch_and_shoot);
        let rhythm = self.state.players[usize::from(owner_r)].rhythm_score
            + self.state.team_states[off_idx].team_momentum * 0.25;
        let shot_inp = ShotEvalInputs {
            clutch: endgame_wp,
            assist_quality,
            form,
            weak_hand_finish: weak_hand_finish(shooter_snap.physical.dominant_hand, oy, attack_dir),
            zone,
            is_three,
            dist_to_rim_m: dist_rim,
            is_catch_and_shoot,
            c_geom,
            backboard_angle_factor: self
                .geom
                .backboard_angle_factor(ox, oy, attack_dir, is_three),
            fatigue_penalty: fat_pen,
            rhythm_score: rhythm,
            release_foul: false,
            imbalance_logit_pen: 0.0,
        };
        let shot_probs = compute_shot_probabilities(
            shooter_snap,
            &self.tunables,
            &self.badges,
            shot_inp,
            f64::from(def_snap.attributes[AttrIdx::InteriorDefense]),
            f64::from(def_snap.attributes[AttrIdx::Block]),
        );

        let epv_eval = EpvEvaluator {
            geom: &self.geom,
            tunables: &self.tunables,
            badges: &self.badges,
            shot_clock_ds: self.state.shot_clock_ds,
            attack_dir,
            shot_kinematics: self.shot_kinematics.as_ref(),
        };

        let (switch_iso_drive_bonus, switch_iso_shot_bonus) = if switch_iso_active {
            (
                self.switch_iso_bonus(off_idx, nearest_def_r, true),
                self.switch_iso_bonus(off_idx, nearest_def_r, false),
            )
        } else {
            (0.0, 0.0)
        };
        // A pump fake that cannot sell is legal but scored down, never removed
        // from the legal set (ISS-038). Observable facts only: range, the holder's
        // own feet, and whether the nearest defender is close and still grounded.
        let fake_gain = pump_fake_gain(
            dist_rim,
            handler_feet_ticks.min(u16::from(u8::MAX)) as u8,
            (nearest_def_r != ROSTER_IDX_NONE).then_some(min_def_d),
            nearest_def_r != ROSTER_IDX_NONE
                && self.state.players[usize::from(nearest_def_r)].z_m > 0.02,
            &self.tunables,
        );

        let (scored_buf, scored_len) = if endgame_wp {
            let wp_ctx = HandlerWpScoreContext {
                off_idx,
                def_idx,
                owner_r,
                ox,
                oy,
                attack_dir,
                in_backcourt_phase,
                min_def_d,
                score_diff,
                shooter_snap,
                shot_probs,
                is_three,
                windup_ticks,
                follow_play_target,
                fake_gain,
            };
            self.score_endgame_wp_actions(&wp_ctx, &legal)
        } else {
            let epv_ctx = HandlerEpvScoreContext {
                off_idx,
                def_idx,
                owner_slot,
                owner_r,
                ox,
                oy,
                attack_dir,
                in_backcourt_phase,
                dist_rim,
                c_geom,
                sc_ds,
                is_buzzer_situation,
                is_three,
                zone,
                fat_pen,
                pass_age,
                last_passer_opt,
                is_catch_and_shoot,
                form,
                assist_quality,
                clutch: endgame_wp,
                handler_feet_ticks,
                observed_coverage,
                follow_play_target,
                fake_gain,
                switch_iso_drive_bonus,
                switch_iso_shot_bonus,
                closeout_blowby,
                second_def_d,
                shooter_snap,
                def_snap,
                epv_eval: &epv_eval,
                off_team_eval: &off_team_eval[..off_team_eval_count],
                handler_eval_idx,
            };
            let (buf, len, handoff_err) = self.score_regular_epv_actions(&epv_ctx, &legal);
            if let Some(error) = handoff_err {
                Self::accept_policy_at::<execution_hooks::PlayHandoff>(
                    &mut self.first_policy_rejection,
                    self.state.sim_tick,
                    off_idx,
                    Err(error),
                );
            }
            (buf, len)
        };

        let scored = &scored_buf[..scored_len];
        if !endgame_wp {
            let epv = scored
                .iter()
                .map(|(_, value)| *value)
                .fold(f64::NEG_INFINITY, f64::max);
            self.transient_epv_centi[usize::from(owner_slot)] =
                (100.0 * epv).round().clamp(-32767.0, 32767.0) as i16;
        }

        let unified_side = Self::policy_side(off_idx);
        let unified_chosen: Option<CandidateAction> = if self.decision_router.has_custom_provider_for_actor(
            unified_side,
            Some(owner_r),
            crate::decision::DecisionKind::OnBallDecision,
        ) {
            let mut uctx = std::collections::BTreeMap::new();
            uctx.insert("endgame_wp".to_string(), endgame_wp.to_string());
            uctx.insert(
                "dribble_status".to_string(),
                format!(
                    "{:?}",
                    self.state.players[usize::from(owner_r)]
                        .footwork
                        .dribble_status
                ),
            );
            let legal: Vec<crate::decision::LegalAction> = scored
                .iter()
                .map(|&(action, val)| {
                    let (id, label, desc) = match action {
                        CandidateAction::Shoot => (
                            "shoot".to_string(),
                            "Shoot".to_string(),
                            "Attempt a field goal from current position".to_string(),
                        ),
                        CandidateAction::Drive { corridor } => (
                            format!("drive_{corridor}"),
                            format!("Drive Corridor {corridor}"),
                            format!("Attack the basket along driving lane {corridor}"),
                        ),
                        CandidateAction::Pass { target_slot, .. } => (
                            format!("pass_slot_{target_slot}"),
                            format!("Pass to Slot {target_slot}"),
                            format!("Pass the ball to teammate in lineup slot {target_slot}"),
                        ),
                        CandidateAction::Pivot { dir_idx } => (
                            format!("pivot_{dir_idx}"),
                            format!("Pivot {dir_idx}"),
                            format!("Pivot to create separation in direction {dir_idx}"),
                        ),
                        CandidateAction::PumpFake => (
                            "pump_fake".to_string(),
                            "Pump Fake".to_string(),
                            "Shot fake to get the defender airborne".to_string(),
                        ),
                        CandidateAction::Hold => (
                            "hold".to_string(),
                            "Hold / Wait".to_string(),
                            "Hold the ball and read the defense or wait for a screen".to_string(),
                        ),
                        CandidateAction::FollowPlay => (
                            "follow_play".to_string(),
                            "Follow Play".to_string(),
                            "Continue executing the active offensive play".to_string(),
                        ),
                    };
                    crate::decision::LegalAction {
                        id,
                        label,
                        description: desc,
                        code_score: Some(val),
                    }
                })
                .collect();
            let mut fixed_rng = || 0.5;
            self.invoke_unified_decision(
                off_idx,
                crate::decision::DecisionKind::OnBallDecision,
                Some(owner_r),
                "Choose the optimal on-ball basketball action from the legal candidates.",
                legal,
                uctx,
                &mut fixed_rng,
            )
            .and_then(|chosen_id| {
                scored.iter().map(|&(a, _)| a).find(|a| match a {
                    CandidateAction::Shoot => chosen_id == "shoot",
                    CandidateAction::Drive { corridor } => {
                        chosen_id == format!("drive_{corridor}")
                    }
                    CandidateAction::Pass { target_slot, .. } => {
                        chosen_id == format!("pass_slot_{target_slot}")
                    }
                    CandidateAction::Pivot { dir_idx } => {
                        chosen_id == format!("pivot_{dir_idx}")
                    }
                    CandidateAction::PumpFake => chosen_id == "pump_fake",
                    CandidateAction::Hold => chosen_id == "hold",
                    CandidateAction::FollowPlay => chosen_id == "follow_play",
                })
            })
        } else {
            None
        };
        let chosen = if let Some(u_chosen) = unified_chosen {
            u_chosen
        } else {
        let observation = self.on_ball_observation(off_idx, owner_r, attack_dir, def_idx);
        let policy = self.policies.at_player::<execution_hooks::OnBallAction>(
            observation.player,
            self.player_policy_slot(observation.player.roster),
        );
        let mut candidates = [CandidateAction::Hold; 16];
        for (slot, &(action, _)) in candidates.iter_mut().zip(scored) {
            *slot = action;
        }
        let candidates = &candidates[..scored.len()];
        let use_argmax = endgame_wp
            && self.state.game_clock_ds <= self.tunables.decision.wp_argmax_clock_threshold_ds;
        let key = self.philox_key;
        let possession = self.state.possession_id;
        let tick = self.state.possession_tick;
        let counters = &mut self.state.rng_sample_counters.0;
        let mut draw = || execution_hooks::sample_legacy_on_ball(key, possession, tick, counters, cid);
        let mut rng = execution_hooks::DecisionRng::engine_source(&mut draw);
        let proposed = policy.decide(
            execution_hooks::DecisionRequest {
                observation: &observation,
                candidates,
            },
            &mut rng,
            &scored,
            |scored_input, rng| {
                execution_hooks::select_scored_on_ball(
                    scored_input,
                    use_argmax,
                    endgame_wp,
                    self.tunables.decision.decision_softmax_temp_base,
                    self.tunables.decision.wp_prune_delta,
                    rng,
                )
            },
            |proposed| candidates.contains(proposed),
        );
        #[cfg(test)]
        crate::engine::clutch_probe::dispatch(observation, scored, use_argmax, proposed);
        if let Err(execution_hooks::DecisionError::Random(execution_hooks::DecisionRandomError::Budget(error))) =
            proposed
        {
            return Err(error);
        }
        let Some(chosen) = self.accept_policy::<execution_hooks::OnBallAction>(off_idx, proposed) else {
            if follow_play_target.is_some() {
                self.clear_follow_play_carry(off_idx);
            }
            return Ok(());
        };
        chosen
        };

        if chosen != CandidateAction::FollowPlay {
            self.clear_follow_play_carry(off_idx);
        }

        // Own-side coach sidecar: bind the snapshot to the actual decision maker.
        // Stage 8 invalidates it as soon as possession or control changes.
        let record =
            self.self_coach_decision_record(off_idx, owner_slot, owner_r, chosen, scored, (ox, oy));
        self.intent.decision_owner[off_idx] = Some((self.state.possession_id, owner_slot, owner_r));
        {
            let sc = &mut self.intent.self_coach[off_idx];
            sc.decision_action = record.decision_action;
            sc.handler_epv_centi = record.handler_epv_centi;
            sc.pass1_slot = record.pass1_slot;
            sc.pass1_value_centi = record.pass1_value_centi;
            sc.pass1_intercept_permille = record.pass1_intercept_permille;
            sc.pass2_slot = record.pass2_slot;
            sc.pass2_value_centi = record.pass2_value_centi;
            sc.pass2_intercept_permille = record.pass2_intercept_permille;
            sc.decision_tick = self.state.sim_tick;
        }

        // Any newly selected action supersedes the previous Hold. A Hold is
        // refreshed below; a different accepted intent must not inherit it.
        if !matches!(chosen, CandidateAction::Hold) {
            self.clear_hold_commitment(off_idx);
        }

        let exec_ctx = HandlerExecutionContext {
            off_idx,
            def_idx,
            off_side,
            owner_slot: owner_slot_checked,
            owner_r,
            rank,
            def_rank,
            nearest_def_slot,
            nearest_def_r,
            ox,
            oy,
            attack_dir,
            min_def_d,
            second_def_d,
            in_backcourt_phase,
            pass_age,
            cid,
            screener,
            observed_coverage,
            form,
            shot_action,
            windup_ticks,
            is_catch_and_shoot,
            def_steal_attr: f64::from(
                self.teams[def_idx].players[def_rank].attributes[AttrIdx::Steal],
            ),
            handler_bh_attr: f64::from(
                self.teams[off_idx].players[rank].attributes[AttrIdx::BallHandle],
            ),
            shooter_speed_attr: f64::from(
                self.teams[off_idx].players[rank].attributes[AttrIdx::TopSpeed],
            ),
        };
        if self.shot_kinematics.is_some() && !matches!(chosen, CandidateAction::Hold) {
            self.state.screen_read_persistence = None;
        }
        match chosen {
            CandidateAction::Hold => {
                if self.shot_kinematics.is_some() {
                    if self.state.game_phase == GamePhase::LiveBall
                        && self.state.possession_side == Some(off_side)
                        && self.state.screen_ready_ticks[off_idx] > 0
                    {
                        let prev_ticks = self
                            .state
                            .screen_read_persistence
                            .filter(|s| s.side == off_side)
                            .map_or(0, |s| s.hold_ticks);
                        self.state.screen_read_persistence =
                            Some(crate::state::ScreenReadPersistence {
                                side: off_side,
                                hold_ticks: prev_ticks.saturating_add(1).min(20),
                            });
                    } else {
                        self.state.screen_read_persistence = None;
                    }
                }
                self.record_hold_commitment(off_idx, owner_slot, owner_r);
                #[cfg(test)]
                crate::engine::clutch_probe::accepted_without_action();
            }
            CandidateAction::FollowPlay => {
                if let Some(target) = follow_play_target {
                    self.set_follow_play_carry(off_idx, target);
                    self.pending_audit.follow_play_target = Some(target);
                    #[cfg(test)]
                    crate::engine::clutch_probe::follow_play_accepted(target);
                }
            }
            CandidateAction::Pivot { dir_idx } => {
                let shooter = &mut self.state.players[usize::from(owner_r)];
                let pivot_foot =
                    crate::tactics::pivot_foot_for_action(shooter.footwork.pivot_foot, dir_idx)
                        .expect("legal action mask must exclude pivot while both feet are locked");
                shooter.footwork.pivot_foot = pivot_foot;
                shooter.footwork.dribble_status = DribbleStatus::Gathered;
                shooter
                    .footwork
                    .gather_tick
                    .get_or_insert(self.state.sim_tick);
                shooter
                    .footwork
                    .gather_game_clock_ds
                    .get_or_insert(self.state.game_clock_ds);
                let (pivot_x, _) =
                    quantize_mm(ox).expect("in-court pivot location must fit frame coordinates");
                let (pivot_y, _) =
                    quantize_mm(oy).expect("in-court pivot location must fit frame coordinates");
                shooter.footwork.pivot_pos_mm = Some((pivot_x, pivot_y));
                let turn = if dir_idx == 0 { -1.0 } else { 1.0 } * (core::f64::consts::PI / 3.0);
                shooter.facing_rad = libm::atan2(
                    libm::sin(shooter.facing_rad + turn),
                    libm::cos(shooter.facing_rad + turn),
                );
                shooter.vx_m_s = 0.0;
                shooter.vy_m_s = 0.0;
            }
            CandidateAction::PumpFake => {
                let shooter = &mut self.state.players[usize::from(owner_r)];
                shooter.pump_fake_ticks = fake_ticks;
                shooter.action_state = PlayerActionState::PumpFake;
                self.react_to_shot_motion(def_idx, nearest_def_r, ox, oy, min_def_d);
            }
            CandidateAction::Drive { corridor } => {
                self.execute_handler_drive(&exec_ctx, corridor)?;
            }
            CandidateAction::Pass { target_slot, .. } => {
                let target_slot = CourtSlot::try_from_raw(target_slot)
                    .expect("pass target must be a court slot 0..10");
                self.execute_handler_pass(&exec_ctx, target_slot)?;
            }
            CandidateAction::Shoot => {
                self.execute_handler_shoot(&exec_ctx)?;
            }
        }

        Ok(())
    }

    fn maybe_commit_intentional_foul(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        off_side: CommandSide,
        owner_slot: u8,
        owner_r: u8,
        (ox, oy): (f64, f64),
    ) -> bool {
        // Intentional-foul mode targets the actual on-ball defender. When a
        // per-opponent HackTarget is configured, only foul when that target has
        // the ball, and assign the foul to the defender currently guarding it.
        let handler_pos = usize::from(owner_slot) % 5;
        let hack_target = self.hack_target_slot(def_idx, self.teams[off_idx].team_id.as_str());
        if self.state.team_states[def_idx].intentional_foul_mode
            && self.state.possession_tick >= 4
            && hack_target.is_none_or(|target| target == handler_pos)
        {
            let guard_pos = (0..5).find(|&dp| {
                self.state.defense_plans[def_idx].matchups()[dp] as usize == handler_pos
            });
            let def_r = guard_pos
                .map(|dp| self.state.team_states[def_idx].active_lineup_slots[dp])
                .filter(|&roster| roster != ROSTER_IDX_NONE)
                .unwrap_or(self.state.team_states[def_idx].active_lineup_slots[0]);
            let def_policy_side = Self::policy_side(def_idx);
            if self.decision_router.has_custom_provider(
                def_policy_side,
                crate::decision::DecisionKind::GameManagement,
            ) {
                let mut gm_ctx = std::collections::BTreeMap::new();
                gm_ctx.insert("situation".to_string(), "intentional_foul_window".to_string());
                let legal = vec![
                    crate::decision::LegalAction {
                        id: "commit_intentional_foul".to_string(),
                        label: "Commit Intentional Foul".to_string(),
                        description: "Foul the ball handler immediately to stop the clock.".to_string(),
                        code_score: Some(1.0),
                    },
                    crate::decision::LegalAction {
                        id: "play_straight_defense".to_string(),
                        label: "Play Straight Defense".to_string(),
                        description: "Defend without fouling and force a tough shot or turnover.".to_string(),
                        code_score: Some(0.2),
                    },
                ];
                let mut rng = || 0.5;
                if let Some(chosen) = self.invoke_unified_decision(
                    def_idx,
                    crate::decision::DecisionKind::GameManagement,
                    None,
                    "Decide whether to commit an intentional foul or play straight defense.",
                    legal,
                    gm_ctx,
                    &mut rng,
                ) {
                    if chosen == "play_straight_defense" {
                        return false;
                    }
                }
            }
            let def_side = off_side.opponent();
            let mut victim_r = owner_r;
            let mut offender_r = def_r;
            let observation = self.team_policy_observation(def_idx);
            let policy = self
                .policies
                .at::<execution_hooks::SelectFoulActors>(observation.side);
            let mut choices = [execution_hooks::FoulActors {
                defender: def_r,
                opponent: owner_r,
            }; 26];
            let mut choice_count = usize::from(def_r != ROSTER_IDX_NONE);
            // Without a named HackTarget the trailing defense takes the nearest
            // foulable opponent; off the ball in Q4/OT L2M that is an
            // away-from-the-play foul (NBA Rule 12B §X: one free throw, ball stays).
            if hack_target.is_none() {
                let guard_dist = libm::hypot(
                    self.state.players[usize::from(def_r)].x_m - ox,
                    self.state.players[usize::from(def_r)].y_m - oy,
                );
                let mut nearest: Option<(f64, u8, u8)> = None;
                for o_pos in 0..5 {
                    let o_r = self.state.team_states[off_idx].active_lineup_slots[o_pos];
                    if o_r == ROSTER_IDX_NONE || o_r == owner_r {
                        continue;
                    }
                    for d_pos in 0..5 {
                        let d_r = self.state.team_states[def_idx].active_lineup_slots[d_pos];
                        if d_r == ROSTER_IDX_NONE {
                            continue;
                        }
                        let op = &self.state.players[usize::from(o_r)];
                        let dp = &self.state.players[usize::from(d_r)];
                        let d = libm::hypot(op.x_m - dp.x_m, op.y_m - dp.y_m);
                        if d <= 1.1 {
                            if nearest.is_none_or(|n| d < n.0) {
                                nearest = Some((d, o_r, d_r));
                            }
                            if guard_dist > 3.0 {
                                choices[choice_count] = execution_hooks::FoulActors {
                                    defender: d_r,
                                    opponent: o_r,
                                };
                                choice_count += 1;
                            }
                        }
                    }
                }
                if let Some((_, o_r, d_r)) = nearest {
                    if guard_dist > 3.0 {
                        victim_r = o_r;
                        offender_r = d_r;
                    }
                }
            }
            let legacy = execution_hooks::FoulActors {
                defender: offender_r,
                opponent: victim_r,
            };
            let choices = &choices[..choice_count];
            let proposed = execution_hooks::decide_without_rng(
                policy,
                &observation,
                choices,
                &legacy,
                |default| Some(*default),
                |choice| choices.contains(choice) || (choice.defender == offender_r && choice.opponent == victim_r),
            );
            if let Some(actors) =
                self.accept_policy::<execution_hooks::SelectFoulActors>(def_idx, proposed)
            {
                let away_from_play = actors.opponent != owner_r
                    && self.state.quarter >= 4
                    && self.state.game_clock_ds <= 1200;
                let rule_code = if away_from_play {
                    RuleCode::FOUL_AWAY_FROM_PLAY
                } else {
                    RuleCode::FOUL_REACH_COMMON
                };
                let ft_count = u8::from(away_from_play);
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                let call = RuleCallSnapshot {
                    rule_code,
                    offending_side: def_side,
                    offender_roster_idx: actors.defender,
                    victim_roster_idx: Some(actors.opponent),
                    ft_count,
                    ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                    interruption_spot: InboundSpot::NearestToInterruption,
                    stoppage_sideline_side: CourtSideLine::from_y_m(oy),
                    restart_shot_clock_ds: compute_shot_clock_reset(
                        ShotClockScenario::OffenseFrontcourtNonShotDefFoul,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    ),
                    foul_category: 0,
                    ..RuleCallSnapshot::default()
                };
                self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                return true;
            }
        }
        false
    }

    fn check_handler_pressure_hazards(
        &mut self,
        ctx: &HandlerHazardContext,
    ) -> Result<bool, RngBudgetExceeded> {
        let shooter_snap = &self.teams[ctx.off_idx].players[ctx.rank];

        // Hard double-team trap pressure -> Held Ball or occasional forced pickup (DribbleStatus::Gathered)
        if !ctx.in_backcourt_phase
            && ctx.min_def_d < 0.85
            && ctx.second_def_d < 1.15
            && ctx.handler_feet_ticks >= 12
            && ctx.handler_feet_ticks.is_multiple_of(5)
        {
            let u_trap = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                ctx.cid,
                RngPurpose::ContactAndFoulRoll,
            )?;
            if u_trap < 0.009 {
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                self.state.oob_spot_xy = [ctx.ox, ctx.oy];
                self.state.oob_is_endline = false;
                let call = RuleCallSnapshot {
                    rule_code: RuleCode::HELD_BALL,
                    offending_side: ctx.off_side,
                    offender_roster_idx: ctx.owner_r,
                    victim_roster_idx: Some(ctx.nearest_def_r),
                    ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                    interruption_spot: InboundSpot::NearestToInterruption,
                    stoppage_sideline_side: CourtSideLine::from_y_m(ctx.oy),
                    ..RuleCallSnapshot::default()
                };
                self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                return Ok(true);
            } else if u_trap < 0.14 {
                let owner_p = &mut self.state.players[ctx.owner_r as usize];
                crate::engine::frames::register_gather(
                    &mut owner_p.footwork,
                    ctx.ox,
                    ctx.oy,
                    self.state.sim_tick,
                    self.state.game_clock_ds,
                );
            }
        }

        // 合球后被贴防的持球人面临更高的剥球风险
        if !ctx.in_backcourt_phase
            && ctx.min_def_d < 0.85
            && self.state.players[usize::from(ctx.owner_r)]
                .footwork
                .dribble_status
                == DribbleStatus::Gathered
        {
            let def_rank = (ctx.nearest_def_r as usize) % 15;
            let def_snap = &self.teams[ctx.def_idx].players[def_rank];
            let ball_handle = f64::from(shooter_snap.attributes[AttrIdx::BallHandle]) / 99.0;
            let def_steal = f64::from(def_snap.attributes[AttrIdx::Steal]) / 99.0;
            let p_strip = (self.tunables.resolution.steal_hazard_base
                * self.tunables.resolution.gathered_steal_hazard_mult
                * if self.shot_kinematics.is_some() { 4.20 } else { 1.4 }
                * (0.4 + 0.8 * def_steal)
                * (1.0 - 0.5 * ball_handle))
                .clamp(0.0, if self.shot_kinematics.is_some() { 0.24 } else { 0.08 });
            let u_strip = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                ctx.cid,
                RngPurpose::StealRoll,
            )?;
            if u_strip < p_strip {
                self.award_live_steal(
                    ctx.off_idx,
                    ctx.owner_r,
                    ctx.nearest_def_r,
                    ctx.nearest_def_slot,
                );
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn score_endgame_wp_actions(
        &self,
        ctx: &HandlerWpScoreContext<'_>,
        legal: &[CandidateAction],
    ) -> ([(CandidateAction, f64); 16], usize) {
        let mut scored = [(CandidateAction::Hold, 0.0); 16];
        let mut scored_len = 0usize;
        let wp_ctx = EndgameWpContext {
            delta_s: ctx.score_diff as f64,
            gc_rem_10us: self.state.game_clock_rem_10us,
            sc_rem_10us: self.state.shot_clock_rem_10us,
            is_deadball_restart: false,
            opp_in_bonus_on_next_foul: is_team_in_bonus(
                &self.state.team_states[ctx.def_idx],
                self.state.quarter,
                self.state.game_clock_ds,
                &self.ruleset.fouls,
                1,
            ),
            intentional_foul_policy: self.intentional_foul_policy,
            lambda_steal_per_ds: if ctx.min_def_d >= 2.0 {
                0.0
            } else {
                0.002 * (1.0 - ctx.min_def_d / 2.0)
            },
            lambda_foul_per_ds: if self.state.team_states[ctx.def_idx].intentional_foul_mode {
                0.08
            } else {
                0.0
            },
            p_ft: (0.50
                + 0.42 * (f64::from(ctx.shooter_snap.attributes[AttrIdx::FreeThrow]) / 99.0))
                .clamp(0.45, 0.95),
            p_orb: 0.24,
            p_orb_ft: 0.14,
            ruleset: &self.ruleset,
            tunables: &self.tunables,
        };
        let wp_paint_urgent = self.state.players[ctx.owner_r as usize].paint_timer_ds >= 16;
        for &act in legal {
            let val = match act {
                CandidateAction::Hold => {
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.0);
                    if wp_paint_urgent {
                        base - 10.0
                    } else {
                        base
                    }
                }
                CandidateAction::Shoot => evaluate_wp_shoot(
                    &wp_ctx,
                    ctx.shot_probs,
                    if ctx.is_three { 3 } else { 2 },
                    u16::from(ctx.windup_ticks),
                    15,
                ),
                CandidateAction::Pass { target_slot, .. } => self.endgame_wp_pass_value(
                    &wp_ctx,
                    ctx.off_idx,
                    ctx.def_idx,
                    target_slot,
                    ctx.ox,
                    ctx.oy,
                    ctx.attack_dir,
                    ctx.in_backcourt_phase,
                    ctx.shooter_snap,
                ),
                CandidateAction::Drive { corridor } => {
                    let shoot_val = if corridor == 3 { 3 } else { 2 };
                    evaluate_wp_shoot(&wp_ctx, ctx.shot_probs, shoot_val, 8, 16) * 0.96
                }
                CandidateAction::Pivot { .. } => {
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.4) * 0.94;
                    if wp_paint_urgent {
                        base - 10.0
                    } else {
                        base
                    }
                }
                CandidateAction::FollowPlay => {
                    debug_assert!(ctx.follow_play_target.is_some());
                    // Preference, not eligibility: continuing a set play buys
                    // no time once the shot clock is nearly gone, so it is
                    // scored down rather than removed from the legal set.
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.4) * 0.94;
                    let late = follow_play_late_penalty(self.state.shot_clock_ds, &self.tunables);
                    let val = base - late;
                    if wp_paint_urgent {
                        val - 10.0
                    } else {
                        val
                    }
                }
                CandidateAction::PumpFake => {
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.4) * 0.94;
                    let val = base + ctx.fake_gain;
                    if wp_paint_urgent {
                        val - 10.0
                    } else {
                        val
                    }
                }
            };
            assert!(scored_len < scored.len(), "scored action capacity exceeded");
            scored[scored_len] = (act, val);
            scored_len += 1;
        }
        (scored, scored_len)
    }

    fn score_regular_epv_actions(
        &self,
        ctx: &HandlerEpvScoreContext<'_>,
        legal: &[CandidateAction],
    ) -> (
        [(CandidateAction, f64); 16],
        usize,
        Option<execution_hooks::DecisionError>,
    ) {
        let mut scored = [(CandidateAction::Hold, 0.0); 16];
        let mut scored_len = 0usize;
        let def_c_geom_fn = |x: f64, y: f64| -> f64 {
            let mut bd = 8.0_f64;
            for p_pos in 0..5 {
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots[p_pos];
                if dr != ROSTER_IDX_NONE {
                    let d = libm::hypot(
                        self.state.players[dr as usize].x_m - x,
                        self.state.players[dr as usize].y_m - y,
                    );
                    if d < bd {
                        bd = d;
                    }
                }
            }
            (1.0 - bd / 2.6).clamp(0.0, 1.0)
        };
        let off_team_eval_count = ctx.off_team_eval.len();
        let mut pass_cache = [f64::NEG_INFINITY; 5];
        let mut best_pass_all = f64::NEG_INFINITY;
        for (j, cache_slot) in pass_cache.iter_mut().enumerate().take(off_team_eval_count) {
            if j == ctx.handler_eval_idx {
                continue;
            }
            let pv = ctx.epv_eval.epv_pass(
                ctx.handler_eval_idx,
                j,
                2,
                ctx.off_team_eval,
                &def_c_geom_fn,
            );
            *cache_slot = pv;
            if pv > best_pass_all {
                best_pass_all = pv;
            }
        }

        // Pace half-court set execution scaled by active_pace, transition window, and playbook triggers
        let handler_pos_idx = (ctx.owner_slot as usize) % 5;
        let handler_role_idx =
            self.state.slot_bindings[ctx.off_idx].role_for_slot_or_default(handler_pos_idx);
        let active_phase = self.active_play_phase(ctx.off_idx);
        let handler_act = self
            .active_play_graph_action(ctx.off_idx, handler_pos_idx)
            .map(CompiledActionV2::as_legacy_action)
            .or_else(|| {
                active_phase
                    .as_ref()
                    .map(|phase| phase.actions[handler_role_idx])
            });
        let in_transition =
            !ctx.in_backcourt_phase && self.state.transition_window_ds[ctx.off_idx] > 0;
        let has_screen_advantage = !ctx.in_backcourt_phase && self.screen_used_this_tick;
        let screen_ready =
            !ctx.in_backcourt_phase && self.state.screen_ready_ticks[ctx.off_idx] >= 2;
        let active_pnr_cov = if screen_ready || has_screen_advantage {
            ctx.observed_coverage.unwrap_or(PnrCoverageKind::Drop)
        } else {
            PnrCoverageKind::Drop
        };
        let handoff_proposal = active_phase.as_ref().map_or(Ok(None), |phase| {
            self.plan_play_handoff(ctx.off_idx, phase, screen_ready || has_screen_advantage)
        });
        let mut handoff_error = None;
        let handoff = match handoff_proposal {
            Ok(plan) => plan,
            Err(error) => {
                handoff_error = Some(error);
                None
            }
        };
        let is_post_handler = handler_act.is_some_and(|a| a.0 == 1 && a.1 == 6);
        let paint_timer_ds = self.state.players[ctx.owner_r as usize].paint_timer_ds;
        let paint_urgent = paint_timer_ds >= 16;
        let paint_passive_penalty = if paint_urgent {
            1.15 + 0.10 * f64::from(paint_timer_ds.saturating_sub(16))
        } else {
            0.0
        };
        let is_active_drive =
            self.state.players[ctx.owner_r as usize].action_state == PlayerActionState::Drive;

        let pace_inv = (1.45 - 0.006 * f64::from(self.state.active_pace[ctx.off_idx]))
            * self.tunables.decision.pace_tempo_scale;
        let set_play_rhythm = if ctx.in_backcourt_phase {
            1.62
        } else if in_transition {
            if ctx.dist_rim <= 4.4 || (ctx.c_geom < 0.22 && ctx.dist_rim <= 8.2) {
                0.58
            } else {
                1.02
            }
        } else if ctx.sc_ds > 140 {
            1.44 * pace_inv
        } else if ctx.sc_ds > 85 {
            1.08 * pace_inv
        } else if ctx.sc_ds > 50 {
            0.84
        } else {
            0.42
        };

        for &act in legal {
            let mut val = match act {
                CandidateAction::Shoot => {
                    let base = if self.shot_kinematics.is_some() {
                        let shoot_ctx = EpvShotContext {
                            x_m: ctx.ox,
                            y_m: ctx.oy,
                            c_geom: ctx.c_geom,
                            def_interior: f64::from(
                                ctx.def_snap.attributes[AttrIdx::InteriorDefense],
                            ),
                            def_block: f64::from(ctx.def_snap.attributes[AttrIdx::Block]),
                            fatigue_pen: ctx.fat_pen,
                            rhythm: self.state.players[ctx.owner_r as usize].rhythm_score
                                + self.state.team_states[ctx.off_idx].team_momentum * 0.25,
                            p_orb: 0.24,
                            p_orb_ft: 0.14,
                        };
                        let imbalance_pen = if let Some(skc) = self.shot_kinematics.as_ref() {
                            let shooter_state = &self.state.players[usize::from(ctx.owner_r)];
                            let rim_xy = self.geom.rim_xy(ctx.attack_dir);
                            let prep_ticks = if shooter_state.z_m <= 0.0
                                && shooter_state.vz_m_s <= 0.0
                                && matches!(ctx.form, ShotForm::Jumper | ShotForm::Floater)
                            {
                                2u8
                            } else {
                                0u8
                            };
                            let pred = crate::physics::predict_ground_prep_takeoff(
                                ctx.ox,
                                ctx.oy,
                                shooter_state.vx_m_s,
                                shooter_state.vy_m_s,
                                shooter_state.facing_rad,
                                rim_xy,
                                prep_ticks,
                                skc,
                                self.state.sim_tick.saturating_add(u32::from(prep_ticks)),
                            );
                            crate::resolve::compute_imbalance_logit_pen(
                                pred,
                                ctx.form,
                                ctx.is_catch_and_shoot,
                                skc,
                            )
                        } else {
                            0.0
                        };
                        let shoot_inputs = ctx.epv_eval.build_current_handler_shot_inputs(
                            ctx.shooter_snap,
                            shoot_ctx,
                            ctx.is_catch_and_shoot,
                            Some(ctx.form),
                            ctx.assist_quality,
                            ctx.clutch,
                            imbalance_pen,
                        );
                        ctx.epv_eval.epv_shoot_with_inputs(
                            ctx.shooter_snap,
                            shoot_inputs,
                            shoot_ctx,
                        )
                    } else {
                        ctx.epv_eval.epv_shoot_at(
                            ctx.shooter_snap,
                            EpvShotContext {
                                x_m: ctx.ox,
                                y_m: ctx.oy,
                                c_geom: ctx.c_geom,
                                def_interior: f64::from(
                                    ctx.def_snap.attributes[AttrIdx::InteriorDefense],
                                ),
                                def_block: f64::from(ctx.def_snap.attributes[AttrIdx::Block]),
                                fatigue_pen: ctx.fat_pen,
                                rhythm: self.state.players[ctx.owner_r as usize].rhythm_score,
                                p_orb: 0.24,
                                p_orb_ft: 0.14,
                            },
                        )
                    };
                    let urgent = self.state.shot_clock_ds.map_or(0.0, |sc| {
                        if sc <= 50 {
                            1.20 * (1.0 - (sc as f64) / 50.0) + 0.22
                        } else if sc <= self.tunables.decision.epv_urgent_shot_clock_ds {
                            self.tunables.decision.epv_urgent_shot_bonus_max
                                * (1.0
                                    - (sc as f64)
                                        / (self.tunables.decision.epv_urgent_shot_clock_ds.max(1)
                                            as f64))
                        } else {
                            0.0
                        }
                    });
                    let rim_bonus = if ctx.dist_rim <= 2.5 {
                        0.45
                    } else if ctx.c_geom < 0.25
                        && ctx.dist_rim <= 7.8
                        && !ctx.in_backcourt_phase
                        && ctx.sc_ds <= 135
                    {
                        0.08
                    } else {
                        0.0
                    };
                    let screen_open_bonus = Self::screen_open_bonus(
                        ctx.c_geom < 0.28,
                        ctx.in_backcourt_phase,
                        has_screen_advantage,
                        screen_ready,
                        ctx.pass_age,
                        ctx.is_catch_and_shoot,
                        active_pnr_cov == PnrCoverageKind::Drop
                            && ctx.shooter_snap.attributes[AttrIdx::ThreePoint] >= 80,
                    );
                    let paint_clock_bonus = if paint_urgent { 0.28 } else { 0.0 };
                    let early_discipline = if ctx.in_backcourt_phase && !ctx.is_buzzer_situation {
                        -2.5
                    } else if ctx.sc_ds > 140
                        && ctx.dist_rim > 2.5
                        && !in_transition
                        && !has_screen_advantage
                        && !screen_ready
                    {
                        -0.42
                    } else if ctx.sc_ds > 170 && ctx.dist_rim <= 2.5 && ctx.c_geom > 0.25 {
                        -0.20
                    } else if ctx.is_three && ctx.c_geom > 0.30 && ctx.sc_ds > 45 {
                        -0.18
                    } else {
                        0.0
                    };
                    base + urgent
                        + rim_bonus
                        + screen_open_bonus
                        + paint_clock_bonus
                        + early_discipline
                        + ctx.switch_iso_shot_bonus
                }
                CandidateAction::Pass { target_slot, .. } => {
                    let t_idx = ctx
                        .off_team_eval
                        .iter()
                        .position(|&(s, _, _, _)| s == target_slot)
                        .unwrap_or(0);
                    if t_idx == ctx.handler_eval_idx {
                        -1.0
                    } else {
                        let target_pos = (target_slot as usize) % 5;
                        let target_x = ctx.off_team_eval[t_idx].2;
                        let target_y = ctx.off_team_eval[t_idx].3;
                        let target_r =
                            self.state.team_states[ctx.off_idx].active_lineup_slots[target_pos];
                        let target_c = def_c_geom_fn(target_x, target_y);
                        let target_dist_rim =
                            self.geom.dist_to_rim(target_x, target_y, ctx.attack_dir);
                        let target_role_idx = self.state.slot_bindings[ctx.off_idx]
                            .role_for_slot_or_default(target_pos);
                        let target_act = active_phase.map(|ph| ph.actions[target_role_idx]);
                        let mut v = pass_cache[t_idx];
                        if handoff.is_some_and(|plan| plan.outlet == Some(target_slot)) {
                            v += 0.25;
                        }
                        if target_r != ROSTER_IDX_NONE {
                            let tp = &self.state.players[target_r as usize];
                            if tp.oob_reentry_pending
                                || self.geom.half_length_m - libm::fabs(tp.x_m) < 0.40
                                || self.geom.half_width_m - libm::fabs(tp.y_m) < 0.40
                            {
                                v -= 5.0;
                            }
                        }
                        if ctx.handler_feet_ticks < 6 {
                            v -= 0.26;
                        }
                        if ctx.last_passer_opt == Some(target_r) && ctx.pass_age < 16 {
                            v -= 0.35;
                        }
                        if ctx.in_backcourt_phase {
                            if (target_x - ctx.ox) * ctx.attack_dir > 3.0
                                && ctx.handler_feet_ticks >= 4
                            {
                                v += if in_transition { 0.12 } else { -0.05 };
                            } else {
                                v -= 0.85;
                            }
                        } else {
                            if self.state.ball_in_frontcourt && (target_x * ctx.attack_dir) <= 0.35
                            {
                                v -= 6.0;
                            }
                            if (target_x * ctx.attack_dir) > 0.5 && ctx.sc_ds > 45 {
                                v += 0.04;
                            }
                            if in_transition
                                && (target_x - ctx.ox) * ctx.attack_dir > 3.5
                                && target_c < 0.35
                            {
                                v += 0.35;
                            }
                            if let Some(ph) = active_phase {
                                if ph.exit_trigger_kind == PhaseExitTriggerKind::OnPassCompleted
                                    && handler_role_idx != (ph.exit_target_role as usize).min(4)
                                    && target_role_idx == (ph.exit_target_role as usize).min(4)
                                    && ctx.handler_feet_ticks >= 5
                                    && (target_x * ctx.attack_dir) > 0.5
                                {
                                    v += 0.32;
                                }
                                if ph
                                    .actions
                                    .iter()
                                    .any(|a| a.0 == 2 && (a.3 as usize).min(4) == target_role_idx)
                                    && target_c < 0.26
                                {
                                    v += 0.30;
                                }
                            }
                            // DHO hand-off bonus when cutter wraps tightly past hub
                            if let Some(ha) = handler_act {
                                let pass_dist = libm::hypot(target_x - ctx.ox, target_y - ctx.oy);
                                if ha.0 == 5
                                    && (ha.3 as usize).min(4) == target_role_idx
                                    && pass_dist <= 2.45
                                {
                                    v += 0.48;
                                }
                            }
                            // Pocket/lob pass to active rim roller or backdoor cutter
                            if target_act.is_some_and(|ta| ta.0 == 3 || ta.0 == 4)
                                && target_dist_rim < 4.5
                                && target_c < 0.38
                            {
                                v += 0.38;
                            }
                            // Blitz/Show short-roll outlet to screener/roll man
                            if (screen_ready || has_screen_advantage)
                                && matches!(
                                    active_pnr_cov,
                                    PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover
                                )
                                && (target_act.is_some_and(|ta| ta.0 == 3 || ta.0 == 2)
                                    || (target_dist_rim < 5.8 && target_y.abs() < 3.4))
                                && target_c < 0.42
                            {
                                v += 0.42;
                            }
                            // Open off-ball cutter read (Pass&Cut, Backdoor, Curl, Flare)
                            if target_r != ROSTER_IDX_NONE
                                && matches!(
                                    self.state.players[target_r as usize].offball_cut_kind,
                                    1 | 2 | 4 | 5
                                )
                                && target_c < 0.34
                            {
                                v += 0.36;
                            }
                            // Drive-and-kick / Post kick-out to open 3PT shooter
                            let target_is_three = self
                                .geom
                                .is_three_pointer(target_x, target_y, ctx.attack_dir);
                            if (is_active_drive || is_post_handler || paint_urgent)
                                && target_c < 0.25
                                && target_is_three
                            {
                                v += 0.35;
                            } else if paint_urgent {
                                v += 0.20;
                            }
                            if self.shot_kinematics.is_some() {
                                // Phase J: Feed post/roll size-strength mismatch near the paint
                                if target_r != ROSTER_IDX_NONE
                                    && target_dist_rim <= 4.8
                                    && target_c < 0.45
                                {
                                    let target_snap = ctx.off_team_eval[t_idx].1;
                                    let mut best_td = f64::INFINITY;
                                    let mut best_dr = ROSTER_IDX_NONE;
                                    for &dr in &self.state.team_states[ctx.def_idx].active_lineup_slots
                                    {
                                        if dr == ROSTER_IDX_NONE {
                                            continue;
                                        }
                                        let dp = &self.state.players[dr as usize];
                                        let d = libm::hypot(target_x - dp.x_m, target_y - dp.y_m);
                                        if d < best_td {
                                            best_td = d;
                                            best_dr = dr;
                                        }
                                    }
                                    if best_dr != ROSTER_IDX_NONE {
                                        let td_snap = &self.teams[ctx.def_idx].players
                                            [usize::from(best_dr) % 15];
                                        let mm = crate::tactics::assess_mismatch_advantage(
                                            target_snap,
                                            td_snap,
                                            target_dist_rim,
                                        );
                                        if mm.post_seal_edge > 0.08 {
                                            v += mm.post_seal_edge;
                                        }
                                    }
                                }
                                // Phase K: Finite-sight advantage-transfer ("one-more") pass on help collapse
                                let help_collapsed = ctx.second_def_d < 2.7
                                    || self.state.xout_timer_ds[ctx.def_idx] > 0
                                    || (is_active_drive && ctx.dist_rim < 4.5);
                                let handler_facing = self.state.players[usize::from(ctx.owner_r)].facing_rad;
                                v += crate::tactics::assess_advantage_transfer_pass(
                                    (ctx.ox, ctx.oy),
                                    handler_facing,
                                    ctx.shooter_snap.attributes[AttrIdx::PassVision],
                                    (target_x, target_y),
                                    target_c,
                                    target_is_three,
                                    help_collapsed,
                                );
                            }
                        }
                        v
                    }
                }
                CandidateAction::Drive { corridor } => {
                    let mut dv = ctx.epv_eval.epv_drive_with_cached_best_pass(
                        ctx.handler_eval_idx,
                        corridor,
                        2,
                        ctx.off_team_eval,
                        &def_c_geom_fn,
                        if best_pass_all.is_finite() {
                            Some(best_pass_all)
                        } else {
                            None
                        },
                    );
                    if ctx.in_backcourt_phase {
                        dv -= 0.45;
                    } else if ctx.sc_ds > 145
                        && ctx.c_geom >= 0.12
                        && !in_transition
                        && !has_screen_advantage
                        && !screen_ready
                    {
                        dv -= 0.22;
                    } else if ctx.handler_feet_ticks < 5 {
                        dv -= 0.16;
                    } else {
                        if ctx.dist_rim > 2.8
                            && ctx.dist_rim < 10.5
                            && corridor <= 2
                            && ctx.sc_ds <= 135
                        {
                            dv += 0.20;
                        }
                        if in_transition && corridor <= 2 && ctx.dist_rim > 2.6 {
                            dv += 0.26;
                        }
                        let screen_adv = has_screen_advantage || screen_ready;
                        if screen_adv && corridor <= 2 {
                            dv += if matches!(
                                active_pnr_cov,
                                PnrCoverageKind::Drop
                                    | PnrCoverageKind::Switch
                                    | PnrCoverageKind::Ice
                            ) {
                                0.26
                            } else {
                                0.20
                            };
                        } else if screen_adv
                            && corridor == 3
                            && ctx.shooter_snap.attributes[AttrIdx::ThreePoint] >= 80
                        {
                            dv += 0.18;
                        }
                        if is_post_handler && corridor <= 2 {
                            dv += 0.25;
                        }
                    }
                    // 小打大: attack the switched-on big off the dribble (any corridor,
                    // including a retreat dribble into a pull-up).
                    let paint_drive_boost = if paint_urgent && corridor != 3 {
                        0.22
                    } else {
                        0.0
                    };
                    let closeout_drive_boost = if !ctx.in_backcourt_phase && corridor <= 2 {
                        0.26 * ctx.closeout_blowby
                    } else {
                        0.0
                    };
                    let mismatch_screen_boost = if self.shot_kinematics.is_some()
                        && !ctx.in_backcourt_phase
                        && corridor <= 2
                    {
                        let mm = crate::tactics::assess_mismatch_advantage(
                            ctx.shooter_snap,
                            ctx.def_snap,
                            ctx.dist_rim,
                        );
                        let corner_turn = if (has_screen_advantage || screen_ready) && ctx.c_geom < 0.35 {
                            0.10
                        } else {
                            0.0
                        };
                        mm.perimeter_drive_edge + corner_turn
                    } else {
                        0.0
                    };
                    dv + ctx.switch_iso_drive_bonus
                        + paint_drive_boost
                        + closeout_drive_boost
                        + mismatch_screen_boost
                }
                CandidateAction::Pivot { .. } => {
                    ctx.epv_eval.epv_hold(0.004)
                        - self.tunables.decision.epv_pivot_delay_cost
                        - 0.12
                        - paint_passive_penalty
                }
                CandidateAction::FollowPlay => {
                    debug_assert!(ctx.follow_play_target.is_some());
                    let base_follow = if !ctx.in_backcourt_phase
                        && (screen_ready
                            || active_phase.is_some_and(|ph| {
                                ph.exit_trigger_kind == PhaseExitTriggerKind::OnPassCompleted
                                    && handler_role_idx != (ph.exit_target_role as usize).min(4)
                            })) {
                        set_play_rhythm - 0.18
                    } else {
                        set_play_rhythm
                    };
                    let handoff_wait = if handoff
                        .is_some_and(|p| p.mode != crate::model::PlayHandoffMode::Continue)
                    {
                        0.30
                    } else {
                        0.0
                    };
                    let late = follow_play_late_penalty(self.state.shot_clock_ds, &self.tunables);
                    base_follow - paint_passive_penalty - handoff_wait - late
                }
                CandidateAction::Hold => {
                    let screen_wait_bonus = if self.shot_kinematics.is_some()
                        && !ctx.in_backcourt_phase
                        && ctx.sc_ds > 50
                        && (self.state.screen_ready_ticks[ctx.off_idx] > 0 || has_screen_advantage)
                    {
                        let held = self
                            .state
                            .screen_read_persistence
                            .filter(|s| usize::from(s.side == CommandSide::Away) == ctx.off_idx)
                            .map_or(0, |s| s.hold_ticks);
                        if held < 3 {
                            0.07 * (1.0 - f64::from(held) / 3.0)
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    };
                    ctx.epv_eval.epv_hold(0.004).max(set_play_rhythm - 0.22)
                        - paint_passive_penalty
                        + screen_wait_bonus
                }
                CandidateAction::PumpFake => {
                    ctx.epv_eval.epv_hold(0.004) + 0.18 * ctx.c_geom - paint_passive_penalty
                        + ctx.fake_gain
                        + 0.22 * ctx.closeout_blowby
                }
            };
            let tendencies = &ctx.shooter_snap.tendencies;
            let tendency_cap = self.tunables.decision.epv_tendency_bias_cap;
            match act {
                CandidateAction::Shoot => {
                    let iq =
                        f64::from(ctx.shooter_snap.attributes[AttrIdx::ShotSelectionIq]) / 99.0;
                    val -= self.tunables.decision.epv_bad_shot_iq_penalty_scale
                        * (1.0 - iq)
                        * ctx.c_geom;
                    let zone_weight = tendencies.zone_weights[usize::from(ctx.zone)];
                    val += tendency_cap
                        * ((zone_weight - 0.2) * 2.0 + 0.5 - tendencies.pass_vs_shoot + 0.5
                            - tendencies.drive_vs_pullup)
                            .clamp(-1.0, 1.0);
                    if self.shot_kinematics.is_some() {
                        // Phase L: High ShotSelectionIq avoids heavily contested looks;
                        // elite ThreePoint specialists press open 3PT windows.
                        if iq > 0.75 {
                            val -= 0.10 * ((iq - 0.75) / 0.25) * ctx.c_geom;
                        }
                        if ctx.is_three
                            && ctx.c_geom < 0.20
                            && ctx.shooter_snap.attributes[AttrIdx::ThreePoint] >= 88
                        {
                            val += 0.04;
                        }
                    }
                }
                CandidateAction::Drive { .. } => {
                    val += tendency_cap * (tendencies.drive_vs_pullup - 0.5);
                    if self.shot_kinematics.is_some()
                        && !ctx.in_backcourt_phase
                        && ctx.c_geom < 0.48
                    {
                        let bh = f64::from(ctx.shooter_snap.attributes[AttrIdx::BallHandle]);
                        let spd = f64::from(ctx.shooter_snap.attributes[AttrIdx::TopSpeed]);
                        let create = (((bh + spd) * 0.5 - 76.0) / 20.0).clamp(0.0, 1.0);
                        val += 0.14 * create;
                    }
                }
                CandidateAction::Pass { .. } => {
                    val += tendency_cap * (tendencies.pass_vs_shoot - 0.5);
                    if self.shot_kinematics.is_some() && !ctx.in_backcourt_phase {
                        let pv = f64::from(ctx.shooter_snap.attributes[AttrIdx::PassVision]);
                        val += 0.04 * ((pv - 78.0) / 21.0).clamp(-0.8, 1.0);
                    }
                }
                _ => {}
            }
            assert!(scored_len < scored.len(), "scored action capacity exceeded");
            scored[scored_len] = (act, val);
            scored_len += 1;
        }
        (scored, scored_len, handoff_error)
    }

    fn execute_handler_drive(
        &mut self,
        ctx: &HandlerExecutionContext,
        corridor: u8,
    ) -> Result<(), RngBudgetExceeded> {
        if crate::tactics::violates_double_dribble(
            &self.state.players[usize::from(ctx.owner_r)].footwork,
            PlayerActionState::Drive,
        ) {
            self.trigger_turnover_stoppage(RuleCode::VIO_DOUBLE_DRIBBLE, ctx.off_side, ctx.owner_r);
            return Ok(());
        }
        // On-ball strip turnover or reach-in foul risk during frontcourt drive
        if !ctx.in_backcourt_phase && ctx.min_def_d < 1.5 {
            let def_snap = &self.teams[ctx.def_idx].players[ctx.def_rank];
            let ball_handle = ctx.handler_bh_attr / 99.0;
            let gamble = def_snap.tendencies.gamble_steal.clamp(0.0, 1.0);
            let p_strip = apply_badges_for_hook(
                self.tunables.resolution.steal_hazard_base
                    * (0.45 + 0.55 * ctx.def_steal_attr / 99.0)
                    * (1.0 - 0.5 * ball_handle)
                    * (0.75 + 0.5 * gamble),
                4,
                &def_snap.badge_indices,
                &self.badges,
            )
            .clamp(0.0, 0.15);
            let fatigue = player_fatigue(
                &self.state.players[usize::from(ctx.nearest_def_r)],
                &self.tunables,
            );
            let p_strip = if self.shot_kinematics.is_some() {
                (p_strip * 4.80).clamp(0.0, 0.34)
            } else {
                p_strip
            };
            let p_reach = (self.tunables.referee.reach_foul_contact_base
                * (1.1 + 0.65 * (1.0 - ctx.def_steal_attr / 99.0) + fatigue + 0.25 * gamble)
                * if self.shot_kinematics.is_some() { 1.22 } else { 1.0 })
                .clamp(0.0, if self.shot_kinematics.is_some() { 0.22 } else { 0.18 });
            let u_strip = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                ctx.cid,
                RngPurpose::StealRoll,
            )?;
            if u_strip < p_strip {
                self.award_live_steal(
                    ctx.off_idx,
                    ctx.owner_r,
                    ctx.nearest_def_r,
                    ctx.nearest_def_slot,
                );
                return Ok(());
            } else if u_strip < p_strip + p_reach {
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                self.state.oob_spot_xy = [ctx.ox, ctx.oy];
                self.state.oob_is_endline = false;
                let call = RuleCallSnapshot {
                    rule_code: RuleCode::FOUL_REACH_COMMON,
                    offending_side: ctx.off_side.opponent(),
                    offender_roster_idx: ctx.nearest_def_r,
                    victim_roster_idx: Some(ctx.owner_r),
                    ball_in_frontcourt_at_call: true,
                    interruption_spot: InboundSpot::NearestToInterruption,
                    stoppage_sideline_side: CourtSideLine::from_y_m(ctx.oy),
                    restart_shot_clock_ds: compute_shot_clock_reset(
                        ShotClockScenario::OffenseFrontcourtNonShotDefFoul,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    ),
                    foul_category: 0,
                    ..RuleCallSnapshot::default()
                };
                self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                return Ok(());
            }
        }

        self.state.active_drive_corridor = corridor;
        self.state.players[ctx.owner_r as usize]
            .footwork
            .dribble_status = DribbleStatus::Dribbling;
        self.state.players[ctx.owner_r as usize].action_state = PlayerActionState::Drive;
        self.state.players[ctx.owner_r as usize].action_timer_ds = 10;

        let handler_pos_idx = ctx.owner_slot.lineup_pos();
        let valid_scr_r = ctx.screener.unwrap_or(ctx.owner_r);
        let cov = ctx.observed_coverage.unwrap_or(PnrCoverageKind::Drop);

        // Steer initial velocity cleanly off screen / toward driving corridor
        let rim_xy = self.geom.rim_xy(ctx.attack_dir);
        let (raw_tx, raw_ty) = if self.state.ball_in_frontcourt
            && self.state.screen_ready_ticks[ctx.off_idx] >= 2
            && corridor <= 2
            && valid_scr_r != ctx.owner_r
        {
            let sx = self.state.players[valid_scr_r as usize].x_m;
            let sy = self.state.players[valid_scr_r as usize].y_m;
            let scr_dist = libm::hypot(sx - ctx.ox, sy - ctx.oy);
            match cov {
                PnrCoverageKind::Switch => {
                    self.state.pnr_read_branch[ctx.off_idx] = 5;
                    (rim_xy.0 - ctx.attack_dir * 1.35, ctx.oy * 0.65)
                }
                PnrCoverageKind::Ice => {
                    self.state.pnr_read_branch[ctx.off_idx] = 2;
                    (rim_xy.0 - ctx.attack_dir * 1.65, ctx.oy * 0.55)
                }
                _ => {
                    self.state.pnr_read_branch[ctx.off_idx] = 1;
                    if scr_dist > 1.35 {
                        (
                            sx + ctx.attack_dir * 1.15,
                            if ctx.oy.abs() > 1.5 {
                                ctx.oy * 0.55
                            } else {
                                sy * 0.7
                            },
                        )
                    } else {
                        (rim_xy.0 - ctx.attack_dir * 2.1, ctx.oy * 0.42)
                    }
                }
            }
        } else {
            match corridor {
                0 => (
                    rim_xy.0 - ctx.attack_dir * 1.15,
                    (ctx.oy + 1.4).clamp(-1.8, 2.3),
                ),
                1 => (
                    rim_xy.0 - ctx.attack_dir * 1.15,
                    (ctx.oy - 1.4).clamp(-2.3, 1.8),
                ),
                2 => (rim_xy.0 - ctx.attack_dir * 1.05, ctx.oy * 0.35),
                _ => (
                    ctx.ox - ctx.attack_dir * 1.5,
                    ctx.oy + if ctx.oy >= 0.0 { 0.85 } else { -0.85 },
                ),
            }
        };
        let (mut tx, ty) = self.geom.inbounds_nav_bounds(0.85).clamp(raw_tx, raw_ty);
        if self.state.ball_in_frontcourt {
            tx = if ctx.attack_dir > 0.0 {
                tx.max(1.35)
            } else {
                tx.min(-1.35)
            };
        }
        self.state.active_drive_target_xy = [tx, ty];
        let max_spd = self.tunables.physics.max_offball_speed_min_max_m_s[0]
            + (ctx.shooter_speed_attr / 99.0)
                * (self.tunables.physics.max_offball_speed_min_max_m_s[1]
                    - self.tunables.physics.max_offball_speed_min_max_m_s[0]);
        let dir_x = if self.state.ball_in_frontcourt
            && (ctx.ox * ctx.attack_dir) < 2.2
            && (tx - ctx.ox) * ctx.attack_dir < 0.0
        {
            0.0
        } else {
            tx - ctx.ox
        };
        let dir_y = ty - ctx.oy;
        let dn = libm::hypot(dir_x, dir_y).max(0.1);
        self.state.players[ctx.owner_r as usize].vx_m_s = (dir_x / dn) * (max_spd * 0.72);
        self.state.players[ctx.owner_r as usize].vy_m_s = (dir_y / dn) * (max_spd * 0.72);

        // Log PnR audit event with actual screener & coverage context
        if self.state.ball_in_frontcourt
            && (self.state.play_screen_contact_ds[ctx.off_idx] >= 2
                || self.state.screen_ready_ticks[ctx.off_idx] >= 2
                || (corridor <= 1 && self.state.possession_tick.is_multiple_of(10)))
        {
            self.pending_audit.pnr_events.push(PnrAuditEvent {
                tick: self.state.sim_tick,
                possession_id: self.state.possession_id,
                offense_side: ctx.off_side,
                coverage: cov,
                handler_pullup_3: false,
                passed_out_of_blitz: false,
                roller_drew_help: ctx.second_def_d < 2.6,
                extra_pass_to_corner: false,
                open_corner_3_attempt: false,
                handler_tov: false,
                pre_switch_triggered: cov == PnrCoverageKind::Switch,
                big_forced_iso: handler_pos_idx >= 3 && ctx.min_def_d < 2.0,
            });
        }
        Ok(())
    }

    fn execute_handler_pass(
        &mut self,
        ctx: &HandlerExecutionContext,
        target_slot: CourtSlot,
    ) -> Result<(), RngBudgetExceeded> {
        let target_team = target_slot.team_index();
        let target_r =
            self.state.team_states[target_team].active_lineup_slots[target_slot.lineup_pos()];
        let receiver = self.state.players[usize::from(target_r)];
        let (tx, ty) = (receiver.x_m, receiver.y_m);
        let dist = libm::hypot(tx - ctx.ox, ty - ctx.oy);
        let shooter_snap = &self.teams[ctx.off_idx].players[ctx.rank];
        let pass_accuracy = f64::from(shooter_snap.attributes[AttrIdx::PassAccuracy]) / 99.0;
        let [min_speed, max_speed] = self.tunables.physics.pass_speed_min_max;
        let speed = min_speed + pass_accuracy * (max_speed - min_speed);

        // Evaluate passing lane bobble risk against closest defender to pass segment
        let mut best_lane_d = 9.0_f64;
        let mut lane_def_r = self.state.team_states[ctx.def_idx].active_lineup_slots[0];
        for p_pos in 0..5 {
            let dr = self.state.team_states[ctx.def_idx].active_lineup_slots[p_pos];
            if dr != ROSTER_IDX_NONE {
                let dp = &self.state.players[dr as usize];
                let d_seg = Self::point_to_segment_dist(dp.x_m, dp.y_m, ctx.ox, ctx.oy, tx, ty);
                if d_seg < best_lane_d {
                    best_lane_d = d_seg;
                    lane_def_r = dr;
                }
            }
        }
        let lane_def_snap = &self.teams[ctx.def_idx].players[(lane_def_r as usize) % 15];
        let (_, p_defl) = crate::resolve::compute_pass_intercept_prob(
            shooter_snap,
            lane_def_snap,
            best_lane_d,
            1.55,
            &self.tunables,
        );
        let handler_pos_idx = ctx.owner_slot.lineup_pos();
        let handler_role_idx =
            self.state.slot_bindings[ctx.off_idx].role_for_slot_or_default(handler_pos_idx);
        let target_pos_idx = target_slot.lineup_pos();
        let target_role_idx =
            self.state.slot_bindings[ctx.off_idx].role_for_slot_or_default(target_pos_idx);
        let handler_action = self.active_play_graph_action(ctx.off_idx, handler_pos_idx);
        let is_dho_pass = !ctx.in_backcourt_phase
            && dist <= 2.45
            && handler_action
                .map(|action| {
                    matches!(
                        action.action_kind,
                        PlayActionKindV2::Dho | PlayActionKindV2::FakeDhoKeep
                    ) && usize::from(action.target_role).min(4) == target_role_idx
                })
                .unwrap_or_else(|| {
                    self.active_play_phase(ctx.off_idx).is_some_and(|phase| {
                        let action = phase.actions[handler_role_idx];
                        action.0 == PlayActionKindV2::Dho as u8
                            && usize::from(action.3).min(4) == target_role_idx
                    })
                });
        // A "fake DHO keep" is a DHO action the handler declines to hand
        // off: the cutter keeps the ball and the handler keeps space.
        // It is a real hand-off only when the graph says so.
        let fake_dho_keep = handler_action.is_some_and(|action| {
            action.action_kind == PlayActionKindV2::FakeDhoKeep
                && usize::from(action.target_role).min(4) == target_role_idx
        });
        let forward_delta = (tx - ctx.ox) * ctx.attack_dir;
        let observation = execution_hooks::PassStyleObservation {
            player: self.player_policy_observation(ctx.off_idx, ctx.owner_r),
            target_slot: target_slot.raw(),
            receiver_distance_m: dist,
        };
        let options = if is_dho_pass && !fake_dho_keep {
            &[PassKind::Handoff][..]
        } else if ctx.in_backcourt_phase && dist > 8.0 && forward_delta > 6.0 {
            &[
                PassKind::Chest,
                PassKind::Bounce,
                PassKind::Lob,
                PassKind::Outlet,
            ][..]
        } else {
            &[PassKind::Chest, PassKind::Bounce, PassKind::Lob][..]
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies.at_player::<execution_hooks::PassStyle>(
                observation.player,
                self.player_policy_slot(observation.player.roster),
            ),
            &observation,
            options,
            &(
                is_dho_pass,
                fake_dho_keep,
                best_lane_d,
                dist,
                pass_accuracy,
                ctx.in_backcourt_phase,
                forward_delta,
            ),
            |&(dho, fake, lane, distance, accuracy, backcourt, ahead)| {
                PassKind::from_u8(select_pass_kind(
                    dho, fake, lane, distance, accuracy, backcourt, ahead,
                ))
            },
            |kind| options.contains(kind),
        );
        let Some(kind) = self.accept_policy::<execution_hooks::PassStyle>(ctx.off_idx, proposed) else {
            return Ok(());
        };
        let pass_kind_u8 = kind as u8;
        // The physics draw remains after a successful legal pass choice;
        // a rejected pass style must not spend the StealRoll budget.
        let u_steal = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            ctx.cid,
            RngPurpose::StealRoll,
        )?;
        let intercepted_by = None;
        let will_bobble = u_steal < p_defl * 0.28;
        let flight_scale = match pass_kind_u8 {
            pass::LOB => 0.60,
            pass::BOUNCE => 0.85,
            _ => 1.0,
        };
        let final_flight_ticks = if is_dho_pass && !fake_dho_keep {
            2
        } else {
            let min_ticks = if pass_kind_u8 == pass::LOB { 6.0 } else { 2.0 };
            (10.0 * dist / (speed * flight_scale))
                .round()
                .clamp(min_ticks, 24.0) as u16
        };
        // 传球必须瞄准接球人在飞行结束时所在的位置：接球人整段飞行时间都在移动，
        // 只提前 0.45 s 会让球落到接球人身后的空处（实测每场约 100 次落空）。
        // 传球必须瞄准接球人在整段飞行时间结束时所在的位置：接球人全程都在移动，
        // 只提前不足半秒会让球落到接球人身后的空处（实测每场约 60 次落空）。
        let lead_s = (f64::from(final_flight_ticks) * 0.1) * 0.25;
        let bounds = self.geom.inbounds_nav_bounds(1.20);
        let (catch_x, catch_y) =
            bounds.clamp(tx + receiver.vx_m_s * lead_s, ty + receiver.vy_m_s * lead_s);
        let start = [
            ctx.ox,
            ctx.oy,
            1.4 + self.state.players[usize::from(ctx.owner_r)].z_m,
        ];
        let target = [catch_x, catch_y, 1.35 + receiver.z_m];
        let is_extra = self.state.ball.last_passer_roster_idx.is_some() && ctx.pass_age <= 12;

        // Activate weak-side X-Out rotation on penetration/PnR kickout to corner
        if self.state.ball_in_frontcourt
            && (self.geom.dist_to_rim(ctx.ox, ctx.oy, ctx.attack_dir) < 5.8
                || self.state.screen_ready_ticks[ctx.off_idx] >= 2)
        {
            let tgt_rim_d = self.geom.dist_to_rim(tx, ty, ctx.attack_dir);
            if tgt_rim_d > 5.8 && ty.abs() > 4.8 && (ty * ctx.oy < 0.0 || ctx.oy.abs() < 2.2) {
                let on_ball_dp = (ctx.nearest_def_r != ROSTER_IDX_NONE)
                    .then_some(usize::from(ctx.nearest_def_slot) % 5);
                let mut best_dp = None;
                let mut eligible = [0; 5];
                let mut count = 0;
                let mut best_d = 6.5_f64;
                for dp in 0..5 {
                    if Some(dp) == on_ball_dp {
                        continue;
                    }
                    let dr = self.state.team_states[ctx.def_idx].active_lineup_slots[dp];
                    if dr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let d_corner = libm::hypot(
                        self.state.players[dr as usize].x_m - tx,
                        self.state.players[dr as usize].y_m - ty,
                    );
                    if d_corner > 1.6 && d_corner < 6.5 {
                        eligible[count] = dp as u8;
                        count += 1;
                        if d_corner < best_d {
                            best_d = d_corner;
                            best_dp = Some(dp as u8);
                        }
                    }
                }
                let team = self.team_policy_observation(ctx.def_idx);
                let eligible = &eligible[..count];
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at::<execution_hooks::XOut>(team.side),
                    &team,
                    eligible,
                    &best_dp,
                    |slot| *slot,
                    |slot| eligible.contains(slot),
                );
                if let Some(rot_dp) = self
                    .accept_policy::<execution_hooks::XOut>(ctx.def_idx, proposed)
                    .map(usize::from)
                {
                    self.transient_debug_flags[ctx.def_idx * 5 + rot_dp] |= 1 << 4;
                    self.state.xout_rotator_slot[ctx.def_idx] =
                        CourtSlot::from_team_pos(ctx.def_idx, rot_dp);
                    self.state.xout_timer_ds[ctx.def_idx] = 14;
                }
            }
            if self.state.screen_ready_ticks[ctx.off_idx] >= 2 {
                let cov = self.audit_defensive_coverage(ctx.def_idx);
                if matches!(
                    cov,
                    PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover
                ) {
                    self.pending_audit.pnr_events.push(PnrAuditEvent {
                        tick: self.state.sim_tick,
                        possession_id: self.state.possession_id,
                        offense_side: ctx.off_side,
                        coverage: cov,
                        handler_pullup_3: false,
                        passed_out_of_blitz: true,
                        roller_drew_help: ctx.second_def_d < 2.8,
                        extra_pass_to_corner: is_extra && ty.abs() > 5.2,
                        open_corner_3_attempt: false,
                        handler_tov: false,
                        pre_switch_triggered: false,
                        big_forced_iso: false,
                    });
                }
            }
        }

        {
            let passer = &mut self.state.players[usize::from(ctx.owner_r)];
            crate::engine::frames::register_gather(
                &mut passer.footwork,
                ctx.ox,
                ctx.oy,
                self.state.sim_tick,
                self.state.game_clock_ds,
            );
            passer.action_state = PlayerActionState::Pass;
            passer.facing_rad = libm::atan2(ty - ctx.oy, tx - ctx.ox);
            passer.footwork.release_tick = Some(self.state.sim_tick);
        }
        self.state.ball.ball_state = BallState::PassFlight;
        self.state.ball.owner_slot = None;
        self.state.ball.position_m = start;
        self.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: ctx.owner_slot,
            target_slot,
            pass_kind: pass_kind_u8,
            is_extra_pass: is_extra,
            ticks_elapsed: 0,
            total_flight_ticks: final_flight_ticks,
            start_pos_m: start,
            target_pos_m: target,
            intercepted_by,
            will_bobble,
        });
        self.push_event(GameRecordEventPayload::PassReleased {
            passer_roster_idx: ctx.owner_r,
            target_roster_idx: target_r,
            pass_kind: pass_kind_u8,
            is_extra_pass: if is_extra { 1 } else { 0 },
            flight_ticks: final_flight_ticks,
        });
        Ok(())
    }

    fn execute_handler_shoot(
        &mut self,
        ctx: &HandlerExecutionContext,
    ) -> Result<(), RngBudgetExceeded> {
        let shooter = &self.state.players[usize::from(ctx.owner_r)];
        let is_aerial_tap = crate::engine::is_aerial_rebound_tap(shooter.z_m, shooter.action_state);
        if self.state.ball.live_ball_03s_restricted
            && !crate::engine::live_ball_03s_allows_shot(ctx.form, is_aerial_tap)
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_03S_EXPIRED, ctx.off_side, ctx.owner_r);
            return Ok(());
        }
        if ctx.windup_ticks == 0 {
            self.clear_pending_shot();
            let immediate_snapshot = if self.shot_kinematics.is_some() {
                let owner = &self.state.players[usize::from(ctx.owner_r)];
                let attack_dir = crate::rules::attack_direction(self.state.quarter, ctx.off_idx);
                let rim_xy = self.geom.rim_xy(attack_dir);
                let rim_dx = rim_xy.0 - owner.x_m;
                let rim_dy = rim_xy.1 - owner.y_m;
                let facing_err_rad = if libm::hypot(rim_dx, rim_dy) > 1.0e-9 {
                    crate::physics::wrap_angle_pi(
                        libm::atan2(rim_dy, rim_dx) - owner.facing_rad,
                    )
                    .abs()
                    .min(core::f64::consts::PI)
                } else {
                    0.0
                };
                Some(crate::TakeoffKinematicsSnapshot {
                    horiz_speed_m_s: libm::hypot(owner.vx_m_s, owner.vy_m_s),
                    facing_err_rad,
                    takeoff_tick: self.state.sim_tick,
                })
            } else {
                None
            };
            return self.release_field_goal(
                ctx.off_idx,
                ctx.owner_slot.raw(),
                ctx.owner_r,
                ctx.nearest_def_slot,
                ctx.nearest_def_r,
                ctx.min_def_d,
                ctx.is_catch_and_shoot,
                None,
                immediate_snapshot,
            );
        }
        let start_tick = self.state.sim_tick;
        let release_at_tick = start_tick.saturating_add(u32::from(ctx.windup_ticks));
        let takeoff =
            crate::engine::shot_forms::shot_takeoff(&self.teams[ctx.off_idx].players[ctx.rank], ctx.form);
        let can_ground_prep = !is_aerial_tap
            && matches!(ctx.form, ShotForm::Jumper | ShotForm::Floater)
            && shooter.z_m <= 0.0
            && shooter.vz_m_s <= 0.0
            && !shooter.footwork.pivot_lifted_for_shot_or_pass
            && !shooter.footwork.foot_touched_down_while_lifted
            && matches!(
                shooter.footwork.dribble_status,
                DribbleStatus::LiveTripleThreat
                    | DribbleStatus::Dribbling
                    | DribbleStatus::Gathered
            );
        let shooter = &mut self.state.players[usize::from(ctx.owner_r)];
        crate::engine::frames::register_gather(
            &mut shooter.footwork,
            ctx.ox,
            ctx.oy,
            start_tick,
            self.state.game_clock_ds,
        );
        shooter.shot_windup_ticks = ctx.windup_ticks;
        shooter.action_state = ctx.shot_action;
        if can_ground_prep {
            // A one-tick windup has no full preparation tick available: it
            // takes off on the next tick. Longer windups reserve one complete
            // grounded kinematic tick before takeoff.
            let takeoff_at_tick = if ctx.windup_ticks >= 2 {
                start_tick.saturating_add(2)
            } else {
                start_tick.saturating_add(1)
            };
            self.state.shot_lifecycle = ShotLifecycleState {
                phase: ShotPhase::GroundPrep,
                takeoff_at_tick: Some(takeoff_at_tick),
                release_at_tick: Some(release_at_tick),
                takeoff_snapshot: None,
            };
        } else {
            shooter.footwork.gather_tick.get_or_insert(start_tick);
            shooter.footwork.dribble_status = DribbleStatus::AirborneWithBall;
            shooter.footwork.jump_tick = Some(start_tick);
            shooter
                .footwork
                .gather_game_clock_ds
                .get_or_insert(self.state.game_clock_ds);
            // 起跳离手前抬起中枢脚合法，但球必须在重新触地前离手
            if shooter.footwork.pivot_foot != PivotFoot::Unset {
                shooter.footwork.pivot_lifted_for_shot_or_pass = true;
            }
            shooter.footwork.foot_touched_down_while_lifted = false;
            shooter.footwork.release_tick = None;
            if shooter.z_m == 0.0 && shooter.vz_m_s == 0.0 {
                shooter.vz_m_s = takeoff;
            }
            self.state.shot_lifecycle = ShotLifecycleState {
                phase: ShotPhase::AirRise,
                takeoff_at_tick: None,
                release_at_tick: Some(release_at_tick),
                takeoff_snapshot: None,
            };
        }
        self.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: ctx.owner_r,
            is_catch_and_shoot: ctx.is_catch_and_shoot,
            deferred_foul: None,
        });
        // Wind-up starts after the normal owner-sync phase for this tick; explicitly
        // freeze the live dribble state and attach the ball to the shooter's hand now.
        let release_facing = self.state.players[usize::from(ctx.owner_r)].facing_rad;
        let standing_reach_cm = self.teams[ctx.off_idx].players[ctx.rank]
            .physical
            .standing_reach_cm;
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.position_m = [
            ctx.ox + libm::cos(release_facing) * 0.28,
            ctx.oy + libm::sin(release_facing) * 0.28,
            if can_ground_prep {
                1.30
            } else {
                standing_reach_cm * 0.009
            } + self.state.players[usize::from(ctx.owner_r)].z_m,
        ];
        self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
        self.react_to_shot_motion(
            ctx.def_idx,
            ctx.nearest_def_r,
            ctx.ox,
            ctx.oy,
            ctx.min_def_d,
        );
        Ok(())
    }

    /// 活球抢断：球权交给防守方并以其抢断人位置建立新的进攻回合
    fn award_live_steal(&mut self, off_idx: usize, victim_r: u8, stealer_r: u8, stealer_slot: u8) {
        let def_idx = 1 - off_idx;
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        self.push_event(GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx: victim_r,
            team_side: off_idx as u8,
            turnover_rule_code: RuleCode::NONE as u16,
            stealer_roster_idx: stealer_r,
            is_live_steal: 1,
        });
        self.state.possession_side = Some(def_side);
        self.reset_possession_epoch();
        self.record_defense_possession_outcome(def_idx, off_idx, 0);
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
        self.state.ball.owner_slot = Some(stealer_slot);
        self.state.ball.last_touched_by_slot = Some(stealer_slot);
        self.state.ball.last_team_control_side = Some(def_side);
        let gather_tick = self.state.sim_tick;
        let gather_game_clock_ds = self.state.game_clock_ds;
        let (dx, dy) = {
            let dp = &mut self.state.players[usize::from(stealer_r)];
            dp.action_state = PlayerActionState::Catch;
            dp.action_timer_ds = 4;
            dp.feet_set_ticks = 0;
            dp.footwork = crate::engine::frames::footwork_for_catch(
                dp.z_m > 0.02 || dp.vz_m_s > 0.0,
                gather_tick,
                gather_game_clock_ds,
            );
            (dp.x_m, dp.y_m)
        };
        self.state.ball.position_m = [dx, dy, 1.25];
        self.state.ball_in_frontcourt =
            self.player_control_is_in_frontcourt(def_idx, stealer_r, dx);
        self.state.backcourt_8s_timer_ds = 0;
        // StartPlay and its setup policies must read the committed steal, not the victim's clock.
        self.start_offensive_possession(def_idx, false, true);
        self.push_event(GameRecordEventPayload::PossessionEstablished {
            possession_id: self.state.possession_id,
            side: def_idx as u8,
            handler_roster_idx: stealer_r,
            trigger_kind: 3,
            new_shot_clock_ds: encode_shot_clock_opt(self.state.shot_clock_ds),
        });
    }

    fn shot_assist_quality(&self, off_idx: usize, catch_and_shoot: bool) -> f64 {
        if !catch_and_shoot
            || self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick)
                > 14
        {
            return 0.0;
        }
        let Some(passer) = self
            .state
            .ball
            .last_passer_roster_idx
            .filter(|&r| usize::from(r) / 15 == off_idx)
        else {
            return 0.0;
        };
        let snap = &self.teams[off_idx].players[usize::from(passer) % 15];
        let dimer = apply_badges_for_hook(1.0, 3, &snap.badge_indices, &self.badges) - 1.0;
        dimer * self.state.team_states[off_idx].on_court_chemistry
    }

    /// Rip-Through 判罚：假动作期间防守人伸手接触，按普通防守犯规停表，进攻方保留球权
    fn open_rip_through_foul(
        &mut self,
        off_idx: usize,
        owner_r: u8,
        defender_r: u8,
        ox: f64,
        oy: f64,
    ) {
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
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
        self.state.oob_spot_xy = [ox, oy];
        self.state.oob_is_endline = false;
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: def_side,
            offender_roster_idx: defender_r,
            victim_roster_idx: Some(owner_r),
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(oy),
            restart_shot_clock_ds: restart_sc,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
    }

    /// 前摇期间投篮人腾空后，贴地防守人进入其解析落地点圆柱体即构成着陆区侵犯（NBA Rule 12B §VI / FIBA Art. 33.7）
    /// 返回 `true` 表示已开启判罚窗口，本拍决策终止
    fn landing_zone_foul_during_windup(
        &mut self,
        off_idx: usize,
        shooter_r: u8,
    ) -> Result<bool, RngBudgetExceeded> {
        if self.state.shot_lifecycle.phase == ShotPhase::GroundPrep {
            return Ok(false);
        }
        let def_idx = 1 - off_idx;
        let shooter = &self.state.players[usize::from(shooter_r)];
        if shooter.z_m <= 0.05 && shooter.vz_m_s <= 0.05 {
            return Ok(false);
        }
        let landing = crate::physics::projectile::landing_spot(
            [shooter.x_m, shooter.y_m, shooter.z_m],
            [shooter.vx_m_s, shooter.vy_m_s, shooter.vz_m_s],
            crate::model::GRAVITY_M_S2,
        );
        let shooter_radius = self.teams[off_idx].players[usize::from(shooter_r) % 15]
            .physical
            .collision_radius_m();
        let speed_sq = shooter.vx_m_s * shooter.vx_m_s + shooter.vy_m_s * shooter.vy_m_s;
        let mut intruder = None;
        for &roster in &self.state.team_states[def_idx].active_lineup_slots {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let defender = &self.state.players[usize::from(roster)];
            let combined = shooter_radius
                + self.teams[def_idx].players[usize::from(roster) % 15]
                    .physical
                    .collision_radius_m();
            // 投篮人主动跳向防守人（水平速度指向防守人）时属进攻方责任，不判侵犯
            let toward = (defender.x_m - shooter.x_m) * shooter.vx_m_s
                + (defender.y_m - shooter.y_m) * shooter.vy_m_s;
            let shooter_jumping_into = speed_sq > 0.25 && toward / libm::sqrt(speed_sq) > 0.0;
            if crate::physics::projectile::landing_zone_intrusion(
                landing,
                [defender.x_m, defender.y_m],
                defender.z_m <= 0.05 && defender.vz_m_s <= 0.05,
                combined,
                shooter_jumping_into,
            )
            .is_some()
            {
                intruder = Some(roster);
                break;
            }
        }
        let Some(offender_r) = intruder else {
            return Ok(false);
        };
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        let (ox, oy) = (shooter.x_m, shooter.y_m);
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
        self.state.oob_spot_xy = [ox, oy];
        self.state.oob_is_endline = false;
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_BLOCKING,
            offending_side: def_side,
            offender_roster_idx: offender_r,
            victim_roster_idx: Some(shooter_r),
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(oy),
            restart_shot_clock_ds: restart_sc,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
        Ok(true)
    }

    fn react_to_shot_motion(
        &mut self,
        def_idx: usize,
        defender: u8,
        x: f64,
        y: f64,
        distance: f64,
    ) {
        if defender == ROSTER_IDX_NONE {
            return;
        }
        // Strict defenders get their own locally derived offer, not the result
        // of the legacy geometry/eligibility checks below.
        let strict = self.strict_shot_motion(def_idx, defender);
        if strict == Some(false) || distance > self.tunables.physics.shot_windup_params[3] {
            return;
        }
        let player = &self.state.players[usize::from(defender)];
        let alignment = (x - player.x_m) * libm::cos(player.facing_rad)
            + (y - player.y_m) * libm::sin(player.facing_rad);
        if player.z_m > 0.0 || player.vz_m_s != 0.0 || alignment < 0.35 * distance {
            return;
        }
        if strict.is_none()
            && !self.choose_contest(def_idx, defender, execution_hooks::ShotCue::MotionObserved)
        {
            return;
        }
        let snap = &self.teams[def_idx].players[usize::from(defender) % 15];
        let player = &mut self.state.players[usize::from(defender)];
        player.action_state = PlayerActionState::ContestJump;
        player.vz_m_s = 2.5 + 0.9 * f64::from(snap.attributes[AttrIdx::Vertical]) / 99.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn release_field_goal(
        &mut self,
        off_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        nearest_def_slot: u8,
        nearest_def_r: u8,
        min_def_d: f64,
        is_catch_and_shoot: bool,
        windup_deferred_foul: Option<DeferredShotFoul>,
        takeoff_snapshot: Option<crate::TakeoffKinematicsSnapshot>,
    ) -> Result<(), RngBudgetExceeded> {
        {
            let shooter = &mut self.state.players[usize::from(owner_r)];
            crate::engine::frames::register_gather(
                &mut shooter.footwork,
                shooter.x_m,
                shooter.y_m,
                self.state.sim_tick,
                self.state.game_clock_ds,
            );
        }
        let def_idx = 1 - off_idx;
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rank = usize::from(owner_r) % 15;
        let cid = canonical_actor_id(self.canonical_team_ids[off_idx], rank);
        let shooter_snap = &self.teams[off_idx].players[rank];
        let def_snap = &self.teams[def_idx].players[usize::from(nearest_def_r) % 15];
        let owner = &self.state.players[usize::from(owner_r)];
        let (ox, oy) = (owner.x_m, owner.y_m);
        let dist_rim = self.geom.dist_to_rim(ox, oy, attack_dir);
        let is_three = self.geom.is_three_pointer(ox, oy, attack_dir);
        let zone = self.geom.shot_zone(ox, oy, attack_dir);
        let in_backcourt_phase = !self.state.ball_in_frontcourt || ox * attack_dir < 0.9;
        let shooter_vert_attr = f64::from(shooter_snap.attributes[AttrIdx::Vertical]);
        let def_vert_attr = f64::from(def_snap.attributes[AttrIdx::Vertical]);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let form = crate::engine::shot_forms::field_goal_form(
            shooter_snap,
            owner,
            &self.geom,
            attack_dir,
            owner.z_m,
        );
        let release = crate::engine::shot_forms::field_goal_release(shooter_snap, owner, rim_xy, form);
        let z0 = release[2];
        let mut contest = [0.0_f64; 2];
        for &roster in &self.state.team_states[def_idx].active_lineup_slots {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let defender = &self.state.players[usize::from(roster)];
            let snap = &self.teams[def_idx].players[usize::from(roster) % 15];
            let hand_z = snap.physical.standing_reach_cm * 0.01
                + defender.z_m
                + if defender.action_state == PlayerActionState::ContestJump {
                    0.10
                } else {
                    0.0
                };
            let mut pressure = shot_contest_3d(
                (ox - defender.x_m, oy - defender.y_m),
                z0,
                hand_z,
                defender.facing_rad,
            );
            if self.shot_kinematics.is_some() {
                let assess = crate::resolve::assess_defender_contest_kinematics(
                    (defender.x_m, defender.y_m),
                    (defender.vx_m_s, defender.vy_m_s),
                    defender.facing_rad,
                    defender.z_m,
                    defender.vz_m_s,
                    (ox, oy),
                );
                pressure *= assess.contest_scale;
            }
            let pressure = apply_badges_for_hook(
                pressure,
                if dist_rim <= 3.0 { 5 } else { 4 },
                &snap.badge_indices,
                &self.badges,
            );
            if pressure > contest[0] {
                contest = [pressure, contest[0]];
            } else if pressure > contest[1] {
                contest[1] = pressure;
            }
        }
        let c_geom = (contest[0]
            + if dist_rim <= 3.0 {
                contest[1] * 0.35
            } else {
                0.0
            })
        .min(1.0);
        let mut shot_inp = ShotEvalInputs {
            clutch: self.state.quarter >= 4
                && self.state.game_clock_ds <= self.tunables.decision.wp_mode_max_game_clock_ds
                && self.state.team_states[off_idx]
                    .score_on_court
                    .abs_diff(self.state.team_states[def_idx].score_on_court)
                    <= u16::from(self.tunables.decision.wp_mode_max_abs_score_diff),
            assist_quality: self.shot_assist_quality(off_idx, is_catch_and_shoot),
            form,
            weak_hand_finish: weak_hand_finish(shooter_snap.physical.dominant_hand, oy, attack_dir),
            zone,
            is_three,
            dist_to_rim_m: dist_rim,
            is_catch_and_shoot,
            c_geom,
            backboard_angle_factor: if form == ShotForm::Dunk {
                0.0
            } else {
                self.geom
                    .backboard_angle_factor(ox, oy, attack_dir, is_three)
            },
            fatigue_penalty: player_fatigue(owner, &self.tunables),
            rhythm_score: owner.rhythm_score + self.state.team_states[off_idx].team_momentum * 0.25,
            // 前摇期间已判定投篮犯规时，本次出手按犯规结算（Art. 15.1.5 / OBRI 15-7）。
            release_foul: windup_deferred_foul.is_some(),
            imbalance_logit_pen: match (takeoff_snapshot, self.shot_kinematics.as_ref()) {
                (Some(snap), Some(skc)) => crate::resolve::compute_imbalance_logit_pen(
                    snap,
                    form,
                    is_catch_and_shoot,
                    skc,
                ),
                _ => 0.0,
            },
        };
        let release_block = min_def_d <= 0.85 && c_geom >= 0.35;
        let shot_probs = compute_shot_probabilities(
            shooter_snap,
            &self.tunables,
            &self.badges,
            shot_inp,
            f64::from(def_snap.attributes[AttrIdx::InteriorDefense]),
            if release_block {
                f64::from(def_snap.attributes[AttrIdx::Block])
            } else {
                0.0
            },
        );
        self.state.players[usize::from(owner_r)]
            .footwork
            .release_tick = Some(self.state.sim_tick);
        {
            // Check shooting foul BEFORE sampling ShotOutcome (uses ContactAndFoulRoll budget = 64)
            let p_foul = if self.shot_kinematics.is_some() {
                if zone == 0 {
                    ((shot_probs.p_and1 + shot_probs.p_foul_miss) * 1.50).clamp(0.0, 0.44)
                } else {
                    ((shot_probs.p_and1 + shot_probs.p_foul_miss) * 1.24).clamp(0.0, 0.44)
                }
            } else if zone == 0 {
                ((shot_probs.p_and1 + shot_probs.p_foul_miss) * 1.45).clamp(0.0, 0.42)
            } else {
                (shot_probs.p_and1 + shot_probs.p_foul_miss).clamp(0.0, 0.42)
            };
            if ((zone == 0 && min_def_d < 2.2) || (c_geom > 0.16 && min_def_d < 1.95))
                && p_foul > 0.001
                && windup_deferred_foul.is_none()
            {
                let u_foul = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                if u_foul < p_foul {
                    shot_inp.release_foul = true;
                }
            }

            let (outcome, _) = sample_intended_shot_outcome(
                ShotRngContext {
                    philox_key: self.philox_key,
                    possession_id: self.state.possession_id,
                    possession_tick: self.state.possession_tick,
                    counters: &mut self.state.rng_sample_counters.0,
                    canonical_actor_id: cid,
                },
                shot_probs,
                &self.tunables,
                shot_inp,
            )?;

            let shot_id = self.state.next_shot_id;
            self.state.next_shot_id += 1;
            let mut called_three = is_three;
            if self.ruleset.challenges.mode == 2 {
                let rim = self.geom.rim_xy(attack_dir);
                let dx = ox - rim.0;
                let dy = oy - rim.1;
                let radial = libm::hypot(dx, dy);
                if radial > 0.0 {
                    let toward_rim = self.geom.is_three_pointer(
                        ox - 0.08 * dx / radial,
                        oy - 0.08 * dy / radial,
                        attack_dir,
                    );
                    let away_from_rim = self.geom.is_three_pointer(
                        ox + 0.08 * dx / radial,
                        oy + 0.08 * dy / radial,
                        attack_dir,
                    );
                    if toward_rim != away_from_rim {
                        let noise = sample_u53_checked(
                            self.philox_key,
                            self.state.possession_id,
                            self.state.possession_tick,
                            &mut self.state.rng_sample_counters.0,
                            cid,
                            RngPurpose::RefereeNoise,
                        )?;
                        let error_probability = borderline_three_call_error_probability(
                            &self.tunables,
                            off_side,
                            is_three,
                        );
                        if noise < error_probability {
                            called_three = !is_three;
                        }
                    }
                }
            }
            let shot_val = if called_three { 3 } else { 2 };
            let (rx_mm, _) = quantize_mm(ox).unwrap_or((0, true));
            let (ry_mm, _) = quantize_mm(oy).unwrap_or((0, true));
            let def_dist_mm = (min_def_d * 1000.0).round().clamp(0.0, 65535.0) as u16;
            let c_centi = (c_geom * 100.0).round().clamp(0.0, 65535.0) as u16;

            let dribbles_since_catch = self.state.players[usize::from(owner_r)].dribbles_since_catch;
            let pass_age_ticks = self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick);
            let assist_roster_idx = Self::assist_candidate(
                owner_r,
                self.state.ball.last_passer_roster_idx,
                dribbles_since_catch,
                pass_age_ticks,
                off_idx,
            )
            .filter(|_| {
                self.shot_kinematics.is_none()
                    || (dribbles_since_catch <= 2 && pass_age_ticks <= 14)
            });

            self.push_event(GameRecordEventPayload::ShotReleased {
                shot_id,
                shooter_roster_idx: owner_r,
                shot_value: shot_val,
                release_zone: zone,
                defender_slot: nearest_def_slot,
                nearest_def_dist_mm: def_dist_mm,
                c_geom_centi: c_centi,
                release_x_mm: rx_mm,
                release_y_mm: ry_mm,
            });

            self.pending_audit.shots.push(ShotAuditSample {
                tick: self.state.sim_tick,
                shooter_slot: owner_slot,
                is_three,
                c_geom,
                dist_to_rim_m: dist_rim,
                outcome,
                is_rim_or_close: zone == 0,
            });

            // Immediate release block (never if release_foul) -> LiveBall -> ReboundScramble
            if outcome == IntendedOutcomeClass::Blocked {
                self.push_event(GameRecordEventPayload::ShotResolved {
                    shot_id,
                    shooter_roster_idx: owner_r,
                    scorer_team: 0xFF,
                    points_awarded: 0,
                    outcome_class: IntendedOutcomeClass::Blocked as u8,
                    rim_touched: 0,
                    backboard_contact: BackboardContact::None as u8,
                    is_blocked: 1,
                    blocker_roster_idx: nearest_def_r,
                    is_goaltend: 0,
                    assist_roster_idx: 0xFF,
                    foul_on_shot: 0,
                    telemetry: ShotTelemetryPublic {
                        release_tick: self.state.sim_tick,
                        release_game_clock_ds: self.state.game_clock_ds,
                        whistle_game_clock_ds: 0xFFFF,
                        whistle_tick: 0xFFFF_FFFF,
                        flight_resolved_tick: self.state.sim_tick,
                        basket_scored_tick: 0xFFFF_FFFF,
                    },
                });
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                self.state.ball.last_passer_roster_idx = None;
                self.state.ball.position_m = [ox, oy, z0];
                self.state.ball.velocity_m_s =
                    [attack_dir * 1.5, if oy >= 0.0 { 4.4 } else { -4.4 }, 2.0];
                self.state.ball_fx_flags |= 0x04;
                self.state.ball_fx_timer_ds = 5;
                if nearest_def_r != ROSTER_IDX_NONE {
                    self.state.players[nearest_def_r as usize].action_state =
                        PlayerActionState::ContestJump;
                    self.state.players[nearest_def_r as usize].action_timer_ds = 5;
                }
                self.state.scramble_origin = Some(ScrambleOrigin::FromNoRimMissOrBlock {
                    prior_offense: off_side,
                });
                self.state.game_phase = GamePhase::ReboundScramble;
                self.state.scramble_ticks = 0;
                return Ok(());
            }

            // Wake off-ball attackers & defenders on shot release (respecting individual t_min_ticks)
            self.wake_offball_actors_on_event(off_idx, true);
            self.wake_defense_actors_on_event(def_idx, true);

            let ref_release_foul = if windup_deferred_foul.is_none()
                && nearest_def_r != ROSTER_IDX_NONE
                && (shot_inp.release_foul
                    || (self.decision_router.has_custom_referee_provider() && min_def_d < 1.85))
            {
                let view_conf = self.compute_referee_view_confidence(ox, oy);
                let intensity = if shot_inp.release_foul {
                    0.75
                } else {
                    (1.0 - (min_def_d / 1.85)).clamp(0.15, 0.70)
                };
                let gz_ev = crate::engine::referee_decision::GrayZoneContactEvent::new(
                    self.state.sim_tick,
                    &self.referee_profile,
                    crate::engine::referee_decision::GrayZoneKind::ShootingContact,
                    owner_r,
                    nearest_def_r,
                    intensity,
                    view_conf,
                    def_idx,
                );
                self.adjudicate_gray_zone(&gz_ev)
                    == crate::engine::referee_decision::RefereeVerdict::ShootingFoul
            } else {
                shot_inp.release_foul
            };

            let deferred_foul_call = if let Some(mut windup_foul) = windup_deferred_foul {
                // 前摇期已判投篮犯规：分值在离手时确定，罚球数在飞行结算时确定。
                windup_foul.call.points_if_made = shot_val;
                windup_foul.call.ft_count = shot_val;
                Some(windup_foul)
            } else if ref_release_foul {
                Some(DeferredShotFoul {
                    call: RuleCallSnapshot {
                        rule_code: RuleCode::FOUL_SHOOTING,
                        offending_side: off_side.opponent(),
                        offender_roster_idx: nearest_def_r,
                        victim_roster_idx: Some(owner_r),
                        points_if_made: shot_val,
                        ft_count: shot_val,
                        is_shooting_foul: true,
                        in_shooting_motion_before_whistle: true,
                        foul_occurred_after_shooting_motion_started: true,
                        whistle_after_shooting_motion_started: true,
                        ball_in_frontcourt_at_call: true,
                        interruption_spot: InboundSpot::FrontcourtSideline28ft,
                        stoppage_sideline_side: CourtSideLine::from_y_m(oy),
                        restart_shot_clock_ds: Some(self.ruleset.clocks.reset_shot_clock_ds),
                        foul_category: 0,
                        ..RuleCallSnapshot::default()
                    },
                    whistle_tick: self.state.sim_tick,
                    whistle_game_clock_ds: self.state.game_clock_ds,
                })
            } else {
                None
            };

            // All forms still use swept ball, board, rim and hand-contact resolution.
            let basket = ShotBasket {
                rim_xy,
                rim_z: self.geom.rim_height_m,
                attack_dir,
            };
            self.state.ball.position_m = release;
            self.state.ball.velocity_m_s = basket.launch_field_goal(release, outcome, form);
            self.state.ball.ball_state = BallState::ShotFlight;
            self.state.ball.owner_slot = None;
            self.state.ball.rim_touched_this_shot = false;
            self.state.ball.backboard_contact_this_shot = BackboardContact::None;
            self.state.shot_sub_stage = 0;
            self.state.shot_stage_ticks = 0;
            self.state.shot_gc_expired_pending = false;
            self.state.ball.shot_ctx = Some(ShotContext {
                shot_id,
                shooter_roster_idx: owner_r,
                assist_roster_idx,
                blocker_roster_idx: None,
                shot_value: shot_val,
                ground_truth_is_three_pointer: is_three,
                release_zone: zone,
                release_x_mm: rx_mm,
                release_y_mm: ry_mm,
                intended_outcome: outcome,
                release_tick: self.state.sim_tick,
                release_game_clock_ds: self.state.game_clock_ds,
                whistle_tick: deferred_foul_call.as_ref().map(|df| df.whistle_tick),
                whistle_game_clock_ds: deferred_foul_call
                    .as_ref()
                    .map(|df| df.whistle_game_clock_ds),
                deferred_foul_call,
                flight_resolved_tick: None,
                basket_scored_tick: None,
                rim_touched: false,
                backboard_contact: BackboardContact::None,
                released_before_shot_clock_zero: true,
            });
            self.state.game_phase = GamePhase::ShotInFlight;
            self.state.players[owner_r as usize].facing_rad =
                libm::atan2(rim_xy.1 - oy, rim_xy.0 - ox);
            self.state.players[owner_r as usize].action_state = shot_action_for(form);
            self.state.players[owner_r as usize].action_timer_ds = 5;
            if self.state.players[owner_r as usize].z_m <= 0.01 {
                self.state.players[owner_r as usize].vz_m_s =
                    2.2 + (shooter_vert_attr / 99.0) * 1.35;
            }
            if min_def_d <= 2.15
                && nearest_def_r != ROSTER_IDX_NONE
                && self.choose_contest(def_idx, nearest_def_r, execution_hooks::ShotCue::Released)
            {
                let dp = &mut self.state.players[nearest_def_r as usize];
                dp.action_state = PlayerActionState::ContestJump;
                dp.action_timer_ds = 5;
                dp.facing_rad = libm::atan2(oy - dp.y_m, ox - dp.x_m);
                if dp.z_m <= 0.01 {
                    dp.vz_m_s = 2.1 + (def_vert_attr / 99.0) * 1.3;
                }
            }
            if !in_backcourt_phase && is_three && self.state.play_screen_contact_ds[off_idx] >= 2 {
                let cov = self.audit_defensive_coverage(def_idx);
                self.pending_audit.pnr_events.push(PnrAuditEvent {
                    tick: self.state.sim_tick,
                    possession_id: self.state.possession_id,
                    offense_side: off_side,
                    coverage: cov,
                    handler_pullup_3: !is_catch_and_shoot,
                    passed_out_of_blitz: false,
                    roller_drew_help: false,
                    extra_pass_to_corner: false,
                    open_corner_3_attempt: c_geom < 0.25 && oy.abs() > 5.5,
                    handler_tov: false,
                    pre_switch_triggered: cov == PnrCoverageKind::Switch,
                    big_forced_iso: false,
                });
            }
        }
        Ok(())
    }
}

fn shot_action_for(form: ShotForm) -> PlayerActionState {
    match form {
        ShotForm::Dunk => PlayerActionState::Dunk,
        ShotForm::Layup => PlayerActionState::Layup,
        ShotForm::Floater | ShotForm::Jumper => PlayerActionState::ShootJumper,
    }
}

fn shot_contest_3d(delta: (f64, f64), release_z: f64, hand_z: f64, facing: f64) -> f64 {
    let horizontal = libm::hypot(delta.0, delta.1);
    let distance = libm::hypot(horizontal, (release_z + BALL_RADIUS_M - hand_z).max(0.0));
    let alignment = if horizontal > 1.0e-6 {
        (delta.0 * libm::cos(facing) + delta.1 * libm::sin(facing)) / horizontal
    } else {
        1.0
    };
    (1.0 - distance / 2.6).max(0.0) * (0.35 + 0.65 * alignment.clamp(0.0, 1.0))
}

fn shot_windup_for(
    tunables: &EngineTunables,
    action: PlayerActionState,
    catch_and_shoot: bool,
) -> u8 {
    match action {
        PlayerActionState::Layup => tunables.physics.shot_windup_params[0] as u8,
        PlayerActionState::Dunk => tunables.physics.shot_windup_params[1] as u8,
        _ if catch_and_shoot => tunables
            .physics
            .shot_release_duration_ds
            .saturating_sub(1)
            .clamp(2, 3) as u8,
        _ => tunables
            .physics
            .shot_release_duration_ds
            .clamp(1, u16::from(u8::MAX)) as u8,
    }
}

#[cfg(test)]
mod offensive_play_selection_tests {
    use super::select_offensive_play;
    use crate::test_common::make_playbook;
    use crate::PlayId;

    fn fixture() -> (Vec<crate::CompiledPlaybook>, Vec<(String, f64)>) {
        let ids = [
            "spread_pnr",
            "five_out_delay",
            "horns_flare",
            "spain_pnr",
            "ato_quick_three",
        ];
        let weights = [0.35, 0.30, 0.20, 0.10, 0.05];
        (
            ids.iter().map(|id| make_playbook(id)).collect(),
            ids.iter()
                .zip(weights)
                .map(|(id, w)| ((*id).to_owned(), w))
                .collect(),
        )
    }

    #[test]
    fn boston_style_weights_have_exact_repeat_discount_and_cdf() {
        let (plays, weights) = fixture();
        let previous = PlayId::new("spread_pnr").unwrap();
        let expected = [0.1225, 0.30, 0.20, 0.10, 0.05];
        let total: f64 = expected.iter().sum();
        let probabilities = expected.map(|w| w / total);
        for (i, p) in probabilities.iter().enumerate() {
            let lo = probabilities[..i].iter().sum::<f64>();
            let u = (lo + *p * 0.5).clamp(0.0, 1.0);
            assert_eq!(
                select_offensive_play(&plays, &weights, previous, 200, false, u),
                plays[i].play_id,
                "fixed sample inside play {i} CDF interval"
            );
        }
        assert_eq!(
            select_offensive_play(&plays, &weights, previous, 200, false, 0.0),
            plays[0].play_id
        );
        assert!(total < 1.0, "previous-play discount lowers the total mass");
    }

    #[test]
    fn unlisted_play_gets_normal_and_fallback_weights_separately() {
        let plays = vec![make_playbook("spread_pnr"), make_playbook("five_out_delay")];
        let only_spread = vec![("spread_pnr".to_owned(), 1.0)];
        // Normal path: unlisted play receives 0.05; fallback is entered only if
        // every configured play is filtered/zero-weight, then it receives 0.1.
        assert_eq!(
            select_offensive_play(
                &plays,
                &only_spread,
                PlayId::new("missing").unwrap(),
                200,
                false,
                0.99
            ),
            plays[1].play_id
        );
        let zero = vec![("spread_pnr".to_owned(), 0.0)];
        assert_eq!(
            select_offensive_play(
                &plays,
                &zero,
                PlayId::new("missing").unwrap(),
                20,
                false,
                0.99
            ),
            plays[1].play_id
        );
    }
}

#[cfg(test)]
mod navigation_spacing_tests {
    use super::*;
    use crate::engine::physics::LocomotionProfile;
    use crate::physics::CourtGeometry;

    #[test]
    fn spacing_makes_the_interior_teammate_yield_at_either_sideline() {
        let court = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = court.inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        let profile = LocomotionProfile::from_tunables(&PhysicsTunables::default());
        for side in [-1.0, 1.0] {
            let near_boundary = PlayerRuntimeState {
                y_m: side * bounds.max_y,
                ..PlayerRuntimeState::default()
            };
            let edge_nav = NavigationVelocity::for_player(&near_boundary, bounds, 8.0, &profile);
            let (interior, edge) = spacing_pair_response(
                (NavigationVelocity::UNRESTRICTED, edge_nav),
                ((0.0, 0.0), (0.0, 0.0)),
                (0.0, side),
                3.0,
                (0.5, 0.5),
            );
            assert_eq!(edge, (0.0, 0.0));
            assert_eq!(interior, (0.0, -3.0 * side));
            // An interior receiver/screener is committed and does not get moved.
            let held = spacing_pair_response(
                (NavigationVelocity::UNRESTRICTED, edge_nav),
                ((0.0, 0.0), (0.0, 0.0)),
                (0.0, side),
                3.0,
                (0.0, 1.0),
            );
            assert_eq!(held, ((0.0, 0.0), (0.0, 0.0)));
        }
    }

    #[test]
    fn a_runner_who_cannot_yield_brakes_instead_of_holding_speed_into_a_teammate() {
        let court = CourtGeometry::from_rules(&RuleSet::nba_default().court);
        let bounds = court.inbounds_nav_bounds(NavigationVelocity::STOP_BUFFER_M);
        let profile = LocomotionProfile::from_tunables(&PhysicsTunables::default());
        // Sprinting down the left sideline at 8 m/s with the handler 0.7 m away toward
        // the middle of the court: no room to yield outward and the handler never moves.
        let runner = PlayerRuntimeState {
            y_m: -bounds.max_y,
            vx_m_s: -8.0,
            ..PlayerRuntimeState::default()
        };
        let nav = NavigationVelocity::for_player(&runner, bounds, 8.0, &profile);
        let (edge, handler) = spacing_pair_response(
            (nav, NavigationVelocity::UNRESTRICTED),
            ((-8.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (1.0, 0.0),
        );
        let braked = (-8.0 + edge.0, edge.1);
        assert_eq!(handler, (0.0, 0.0));
        assert_eq!(edge, (1.0, 0.0), "brake along the motion, never outward");
        assert!(
            libm::hypot(braked.0, braked.1) < 7.5,
            "speed drops: {braked:?}"
        );
        // A teammate with room absorbs the whole correction: nobody brakes.
        let absorbed = spacing_pair_response(
            (nav, NavigationVelocity::UNRESTRICTED),
            ((-8.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (0.5, 0.5),
        );
        assert_eq!(absorbed, ((0.0, 0.0), (0.0, 5.0)));
        // In the open court nothing is clipped, so the shares are symmetric.
        let open = spacing_pair_response(
            (
                NavigationVelocity::UNRESTRICTED,
                NavigationVelocity::UNRESTRICTED,
            ),
            ((-8.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (0.5, 0.5),
        );
        assert_eq!(open, ((0.0, -2.5), (0.0, 2.5)));
        // A handler (weight 0) never brakes for a teammate; the teammate yields.
        let handler_pair = spacing_pair_response(
            (
                NavigationVelocity::UNRESTRICTED,
                NavigationVelocity::UNRESTRICTED,
            ),
            ((5.0, 0.0), (-6.0, 0.5)),
            (0.0, 1.0),
            5.0,
            (0.0, 1.0),
        );
        assert_eq!(handler_pair, ((0.0, 0.0), (0.0, 5.0)));
    }
}

#[cfg(test)]
mod p0_referee_tunable_tests {
    use super::{borderline_three_call_error_probability, EngineTunables};
    use crate::enums::CommandSide;

    #[test]
    fn referee_noise_probability_uses_error_rate_and_home_bias() {
        let mut tunables = EngineTunables::default();
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Home, true),
            0.08,
            "zero home bias uses the configured referee error rate"
        );
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Away, true),
            0.08
        );

        tunables.referee.referee_base_error_rate = 0.12;
        tunables.referee.home_whistle_bias = 0.03;
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Home, false) - 0.15)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Away, false) - 0.09)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Away, true) - 0.15)
                .abs()
                < f64::EPSILON
        );
        assert!(
            (borderline_three_call_error_probability(&tunables, CommandSide::Home, true) - 0.09)
                .abs()
                < f64::EPSILON
        );

        tunables.referee.referee_base_error_rate = 0.99;
        tunables.referee.home_whistle_bias = 0.99;
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Home, false),
            1.0
        );
        tunables.referee.referee_base_error_rate = 0.01;
        tunables.referee.home_whistle_bias = 0.99;
        assert_eq!(
            borderline_three_call_error_probability(&tunables, CommandSide::Away, false),
            0.0
        );
    }
}

#[cfg(test)]
mod screen_open_bonus_tests {
    use super::SimulationEngine;

    #[test]
    fn a_recent_pass_alone_earns_the_quick_look_even_after_dribbling() {
        let b = SimulationEngine::screen_open_bonus;
        // Open, frontcourt, no screen: the pass age alone opens the bonus (current behaviour).
        assert_eq!(
            b(true, false, false, false, 0, true, false),
            SimulationEngine::SCREEN_OPEN_BONUS
        );
        assert_eq!(b(true, false, false, false, 14, false, false), 0.30);
        // Past the quick-look window without a screen.
        assert_eq!(b(true, false, false, false, 15, true, false), 0.0);
    }

    #[test]
    fn screens_still_earn_the_bonus_regardless_of_dribble_or_pass_age() {
        let b = SimulationEngine::screen_open_bonus;
        assert_eq!(b(true, false, true, false, 99, false, false), 0.30);
        assert_eq!(b(true, false, false, true, 99, false, false), 0.30);
        assert_eq!(
            b(true, false, true, false, 99, false, true),
            SimulationEngine::SCREEN_OPEN_DROP_SHOOTER_BONUS
        );
        // The Drop-and-shooter uplift still needs a screen, not a mere catch.
        assert_eq!(b(true, false, false, false, 0, true, true), 0.30);
    }

    #[test]
    fn contested_or_backcourt_looks_never_earn_the_bonus() {
        let b = SimulationEngine::screen_open_bonus;
        assert_eq!(b(false, false, true, true, 0, true, true), 0.0);
        assert_eq!(b(true, true, true, true, 0, true, true), 0.0);
    }
}

#[cfg(test)]
mod assist_candidate_tests {
    use super::SimulationEngine;

    #[test]
    fn assist_windows_credit_a_teammate_passer_within_both_limits() {
        let d = SimulationEngine::ASSIST_MAX_DRIBBLE_TICKS;
        let a = SimulationEngine::ASSIST_MAX_PASS_AGE_TICKS;
        // Home offense (off_idx 0): passer 3, shooter 7, exactly on both limits.
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), d, a, 0),
            Some(3)
        );
        // One tick past either window loses the credit.
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), d + 1, a, 0),
            None
        );
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(3), d, a + 1, 0),
            None
        );
        // No passer, the scorer himself, or an opponent is never credited.
        assert_eq!(SimulationEngine::assist_candidate(7, None, 0, 0, 0), None);
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(7), 0, 0, 0),
            None
        );
        assert_eq!(
            SimulationEngine::assist_candidate(7, Some(18), 0, 0, 0),
            None
        );
        // Away offense: roster ranks 15..=29 belong to the away block.
        assert_eq!(
            SimulationEngine::assist_candidate(22, Some(19), 1, 1, 1),
            Some(19)
        );
        assert_eq!(
            SimulationEngine::assist_candidate(22, Some(4), 1, 1, 1),
            None
        );
        // The windows stay NBA-plausible: a couple of dribbles and a release
        // within a few seconds of the catch.
        assert!((6..=20).contains(&d), "dribble window {d} ticks");
        assert!((15..=50).contains(&a), "pass-age window {a} ticks");
    }
}
