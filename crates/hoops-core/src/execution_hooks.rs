//! Typed policy boundaries. No policy is given `GameState` or an engine handle.
//!
//! ```compile_fail
//! use hoops_core::decision::{DecisionRequest, OnBallAction, OffBallTarget, PolicyRegistry};
//! let mut registry = PolicyRegistry::default();
//! registry.register::<OnBallAction, _>("wrong", |_: DecisionRequest<'_, OffBallTarget>, _| Ok(None)).unwrap();
//! ```

use std::{any::Any, collections::BTreeMap, marker::PhantomData};

use crate::{
    commands::PlayId,
    enums::{DribbleStatus, PassKind, PlayerActionState, PnrCoverageKind, ROSTER_IDX_NONE},
    model::{ChallengeWindowSnapshotV1, PlayHandoffMode},
    rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose},
    state::AdaptiveCoverageState,
    tactics::CandidateAction,
};

pub const BUILTIN_POLICY_ID: &str = "heuristic_v1";

/// A configuration slot may contain multiple independently typed call points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DecisionSlot {
    OffenseStrategy,
    DefenseStrategy,
    Rotation,
    TimeoutAdvance,
    Challenge,
    SpecialSituation,
    OnBallAction,
    OffBallMovement,
    DefensePositioning,
    DefenseAction,
    ReboundAndLoose,
    SetPiece,
}

impl DecisionSlot {
    pub const ALL: [Self; 12] = [
        Self::OffenseStrategy,
        Self::DefenseStrategy,
        Self::Rotation,
        Self::TimeoutAdvance,
        Self::Challenge,
        Self::SpecialSituation,
        Self::OnBallAction,
        Self::OffBallMovement,
        Self::DefensePositioning,
        Self::DefenseAction,
        Self::ReboundAndLoose,
        Self::SetPiece,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OffenseStrategy => "coach.offense_strategy",
            Self::DefenseStrategy => "coach.defense_strategy",
            Self::Rotation => "coach.rotation",
            Self::TimeoutAdvance => "coach.timeout_advance",
            Self::Challenge => "coach.challenge",
            Self::SpecialSituation => "coach.special_situation",
            Self::OnBallAction => "player.onball_action",
            Self::OffBallMovement => "player.offball_movement",
            Self::DefensePositioning => "player.defense_positioning",
            Self::DefenseAction => "player.defense_action",
            Self::ReboundAndLoose => "player.rebound_and_loose",
            Self::SetPiece => "player.set_piece",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|slot| slot.as_str() == name)
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TeamSide {
    Home,
    Away,
}

/// The actor is supplied by the engine; it is not inferred from the policy slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TeamDecision {
    pub side: TeamSide,
    pub game_clock_ds: u16,
    pub shot_clock_ds: Option<u16>,
    pub quarter: u8,
    pub score: [u16; 2],
    /// Team-local roster identifiers in on-court slot order, not opponent plans.
    pub lineup: [Option<u8>; 5],
}

/// Public committed court facts used to decide whether to enter a transition window.
/// Counts are derived from current player/ball positions, never coach plans or hidden intents.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionWindowObservation {
    pub team: TeamDecision,
    pub handler_slot: u8,
    pub ball_position_m: [f64; 3],
    pub attack_direction: f64,
    pub attackers_ahead_of_ball: u8,
    pub defenders_ahead_of_ball: u8,
    pub nearest_defender_m: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionObservation {
    pub team: TeamDecision,
    pub remaining_ds: u8,
    pub frontcourt_players: u8,
    pub defenders_ahead_of_ball: u8,
    pub nearest_defender_m: f64,
}

/// Once the ball is in the frontcourt, end the break only when the offense is
/// established and the defense has recovered in front of the handler.
pub fn should_end_transition(observation: &TransitionObservation) -> bool {
    observation.frontcourt_players >= 4
        && observation.defenders_ahead_of_ball >= 3
        && observation.nearest_defender_m > 2.1
}

/// Baseline judgment of whether current geometry supports a fast break.
/// Baseline judgment of whether current committed geometry supports a fast break.
/// Team preference may tune urgency only after public player/ball geometry shows opportunity.
pub fn transition_window_ticks(
    observation: &TransitionWindowObservation,
    transition_push: u8,
) -> u8 {
    let defenders_ahead = observation.defenders_ahead_of_ball;
    let attack_advantage = observation
        .attackers_ahead_of_ball
        .saturating_add(1)
        .saturating_sub(defenders_ahead);
    let score_margin = i32::from(observation.team.score[0]) - i32::from(observation.team.score[1]);
    let enough_time =
        observation.team.game_clock_ds > 150 && observation.team.shot_clock_ds.unwrap_or(240) > 40;
    let reasonable_score_context = score_margin >= -18 || observation.team.quarter < 4;
    let progress = observation.ball_position_m[0] * observation.attack_direction;
    let handler_close = observation.nearest_defender_m <= 2.1;
    if progress <= -8.0 || !enough_time || !reasonable_score_context {
        return 0;
    }
    match attack_advantage {
        0 if defenders_ahead >= 1 && !handler_close => 0,
        0 if handler_close && defenders_ahead == 1 => 24,
        0 if transition_push >= 45 && progress < 2.5 => 16,
        0 => 0,
        1 if defenders_ahead >= 2 && !handler_close => 0,
        1 if handler_close => 24,
        1 => 20 + (u16::from(transition_push.min(100)) * 12 / 100) as u8,
        _ => 40,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchupObservation {
    pub team: TeamDecision,
    pub opposing_lineup: [Option<u8>; 5],
    /// An active manual lock in on-court slot coordinates.
    pub locked_pair: Option<(u8, u8)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoverageObservation {
    pub team: TeamDecision,
    pub current: AdaptiveCoverageState,
    pub points_allowed: u8,
    pub opposing_three_point_threat: bool,
}

/// Minimal personal data for a player-facing callback. Future observation
/// projection may attach point-specific perceived cues, not a team view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerDecision {
    pub side: TeamSide,
    pub roster: u8,
    pub game_clock_ds: u16,
    pub shot_clock_ds: Option<u16>,
    pub position_m: [f64; 2],
    pub facing_rad: f64,
}

/// What the ball holder can feel about its own footwork and control. All of it is
/// the holder's own state, never an opponent read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HolderState {
    pub dribble_status: DribbleStatus,
    pub steps_since_gather: u8,
    pub pivot_lifted_for_shot_or_pass: bool,
    pub both_feet_locked: bool,
    pub feet_set_ticks: u16,
    pub airborne: bool,
    pub paint_timer_ds: u8,
}

/// A teammate the holder can see: on-court position and how far the nearest
/// defender is standing off them. Proximity is observable; the defender's plan is
/// not part of this struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleOutlet {
    pub slot: u8,
    pub roster: u8,
    pub position_m: [f64; 2],
    pub distance_m: f64,
    pub nearest_defender_m: Option<f64>,
}

/// Observation for the on-ball action decision (`ISS-039`). It carries the facts a
/// policy needs to explain a late-game choice: quarter, score, both clocks, the
/// authoritative attack direction, the holder's own footwork and control state,
/// the visible outlets, and what the engine has already committed to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OnBallObservation {
    pub player: PlayerDecision,
    pub quarter: u8,
    pub score: [u16; 2],
    /// Sign of x toward the attacked rim, from the rule authority.
    pub attack_direction: f64,
    pub holder: HolderState,
    pub outlets: [Option<VisibleOutlet>; 5],
    /// The action the holder is currently executing, if any.
    pub action_state: PlayerActionState,
    pub action_timer_ds: u8,
    pub has_active_play: bool,
    pub play_phase_idx: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayChoice {
    pub play: PlayId,
    pub mirrored: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Substitution {
    /// Global roster indices (home 0–14, away 15–29).
    pub out: u8,
    pub incoming: u8,
    pub priority_tier: u8,
}

pub type RotationPlan = [Option<Substitution>; crate::rotation::MAX_PLANNED_SUBSTITUTIONS];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RotationPlayer {
    pub roster: u8,
    pub stamina: f64,
    pub personal_fouls: u8,
    pub mandatory_out: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RotationObservation {
    pub team: TeamDecision,
    pub upcoming_offense: Option<TeamSide>,
    pub on_court: [Option<RotationPlayer>; 5],
    pub bench: [Option<RotationPlayer>; 15],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplacementObservation {
    pub rotation: RotationObservation,
    pub out: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoulActors {
    pub defender: u8,
    pub opponent: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntentionalFoulObservation {
    pub team: TeamDecision,
    pub opponent_in_bonus_after_next_foul: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetPieceSelectionReason {
    OpeningTip,
    OvertimeTip,
    WhistleRestartTip,
    PostFreeThrowTip,
    TechnicalFreeThrow,
    DefensiveThreeSeconds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetPieceSelectionObservation {
    pub team: TeamDecision,
    pub reason: SetPieceSelectionReason,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutChoice {
    Continue,
    /// Call a timeout without submitting a separate court-advance command.
    Call,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutObservation {
    pub team: TeamDecision,
    pub remaining_timeouts: u8,
    pub opponent_scoring_run: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChallengeChoice {
    NoRequest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChallengeObservation {
    pub team: TeamDecision,
    pub window: ChallengeWindowSnapshotV1,
    pub remaining_challenges: u8,
    pub remaining_timeouts: u8,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotCue {
    MotionObserved,
    Released,
    InFlight,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CadenceObservation {
    pub player: PlayerDecision,
    pub feet_set_ticks: u16,
    pub recovering_from_fake: bool,
    /// Whether the holder is in win-probability late-game play. The window
    /// semantics are the same in both modes; only the legacy default frequency
    /// differs, so the policy can see which mode it is deciding in.
    pub endgame_wp: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SwitchReadObservation {
    pub player: PlayerDecision,
    pub ticks_left: u8,
    pub small_vs_big: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PassStyleObservation {
    pub player: PlayerDecision,
    pub target_slot: u8,
    pub receiver_distance_m: f64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    StayDown,
    Jump,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapDirection {
    NegativeY,
    PositiveY,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementChoice {
    pub target_m: [f64; 2],
    pub tempo: f64,
    pub action: Option<PlayerActionState>,
    pub cut: Option<(u8, u8, i8)>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassCutChoice {
    Stay,
    Cut,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionLaneObservation {
    pub team: TeamDecision,
    pub handler_slot: u8,
    pub positions_m: [Option<[f64; 2]>; 5],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenAssignments {
    pub on_ball: Option<(u8, u8)>,
    pub off_ball: [Option<(u8, u8)>; 3],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenAssignmentObservation {
    pub team: TeamDecision,
    /// Lineup slots, not roster indices. These pairs meet the existing on-ball gate.
    pub eligible_on_ball: [Option<(u8, u8)>; 5],
    /// Off-ball pairs allowed by the current play and beneficiary checks.
    pub eligible_off_ball: [Option<(u8, u8)>; 5],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefenseAssignments {
    pub double_team: Option<u8>,
    pub sag_target: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchCue {
    ScreenContact,
    PreSwitch,
    Scram,
    Peel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchObservation {
    pub team: TeamDecision,
    pub cue: SwitchCue,
    pub defender_slots: [u8; 2],
    pub matchups: [u8; 5],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefenseCoordinationObservation {
    pub team: TeamDecision,
    pub handler_slot: u8,
    pub matchups: [u8; 5],
    pub double_eligible: [bool; 5],
    pub sag_eligible: [bool; 5],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrashObservation {
    pub team: TeamDecision,
    pub max_crashers: u8,
    pub shot_in_flight: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReboundObservation {
    pub player: PlayerDecision,
    pub ball_position_m: [f64; 3],
    pub shot_in_flight: bool,
    pub assigned_to_crash: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetPieceRoles {
    /// Team lineup slots, not global roster indices.
    pub initiator: u8,
    pub receiver: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboundRolesObservation {
    pub team: TeamDecision,
    pub spot: crate::InboundSpot,
    pub suggested: SetPieceRoles,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignmentCue {
    JumpBall,
    FreeThrow,
    Inbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlignmentObservation {
    pub team: TeamDecision,
    pub cue: AlignmentCue,
    pub fixed_slots: [bool; 5],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TipRecoveryObservation {
    pub team: TeamDecision,
    pub ball_forecast_m: [f64; 2],
}

mod sealed {
    pub trait Sealed {}
}

pub trait DecisionPoint: sealed::Sealed + 'static {
    const ID: DecisionPointId;
    type Observation;
    type Output;
}

macro_rules! points {
    ($( $name:ident : $slot:ident, $obs:ty => $out:ty; )+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum DecisionPointId { $($name),+ }
        impl DecisionPointId {
            pub const ALL: &'static [Self] = &[$(Self::$name),+];
            pub const fn name(self) -> &'static str {
                match self { $(Self::$name => stringify!($name)),+ }
            }
            pub fn from_name(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|point| point.name() == name)
            }
            pub const fn slot(self) -> DecisionSlot {
                match self { $(Self::$name => DecisionSlot::$slot),+ }
            }
        }
        $(
            pub struct $name;
            impl sealed::Sealed for $name {}
            impl DecisionPoint for $name {
                const ID: DecisionPointId = DecisionPointId::$name;
                type Observation = $obs;
                type Output = $out;
            }
        )+
    };
}

points! {
    InitialPlay: OffenseStrategy, TeamDecision => PlayId;
    StartPlay: OffenseStrategy, TeamDecision => PlayChoice;
    TransitionWindow: OffenseStrategy, TransitionWindowObservation => u8;
    EndTransition: OffenseStrategy, TransitionObservation => bool;
    AssignRoles: OffenseStrategy, TeamDecision => [u8; 5];
    AdvancePlay: OffenseStrategy, TeamDecision => u8;
    PlayHandoff: OffenseStrategy, TeamDecision => PlayHandoffMode;
    AssignScreens: OffenseStrategy, ScreenAssignmentObservation => ScreenAssignments;
    AssignMatchups: DefenseStrategy, MatchupObservation => [u8; 5];
    AdaptCoverage: DefenseStrategy, CoverageObservation => PnrCoverageKind;
    FullCourtPress: DefenseStrategy, TeamDecision => bool;
    CoordinateDefense: DefenseStrategy, DefenseCoordinationObservation => DefenseAssignments;
    PnrCoverage: DefenseStrategy, TeamDecision => PnrCoverageKind;
    SwitchAssignment: DefenseStrategy, SwitchObservation => bool;
    LowMan: DefenseStrategy, TeamDecision => Option<u8>;
    DominoRotation: DefenseStrategy, TeamDecision => [u8; 5];
    XOut: DefenseStrategy, TeamDecision => u8;
    ZoneRoles: DefenseStrategy, TeamDecision => [u8; 5];
    PlanRotation: Rotation, RotationObservation => RotationPlan;
    ReplaceDisqualified: Rotation, ReplacementObservation => Substitution;
    CallTimeout: TimeoutAdvance, TimeoutObservation => TimeoutChoice;
    ChallengeWindow: Challenge, ChallengeObservation => ChallengeChoice;
    IntentionalFoulMode: SpecialSituation, IntentionalFoulObservation => bool;
    SelectFoulActors: SpecialSituation, TeamDecision => FoulActors;
    FreeThrowShooter: SpecialSituation, SetPieceSelectionObservation => u8;
    Jumper: SpecialSituation, SetPieceSelectionObservation => u8;
    OnBallCadence: OnBallAction, CadenceObservation => bool;
    OnBallAction: OnBallAction, OnBallObservation => CandidateAction;
    PassStyle: OnBallAction, PassStyleObservation => PassKind;
    OnBallRead: OnBallAction, SwitchReadObservation => bool;
    OnBallMovement: OnBallAction, PlayerDecision => MovementChoice;
    TransitionLaneAssignment: OffBallMovement, TransitionLaneObservation => [u8; 5];
    OffBallTarget: OffBallMovement, PlayerDecision => MovementChoice;
    PassAndCut: OffBallMovement, PlayerDecision => PassCutChoice;
    DefenseTarget: DefensePositioning, PlayerDecision => MovementChoice;
    Contest: DefenseAction, (PlayerDecision, ShotCue) => Reaction;
    CrashAssignments: ReboundAndLoose, CrashObservation => [bool; 5];
    ReboundTarget: ReboundAndLoose, ReboundObservation => MovementChoice;
    ReboundJump: ReboundAndLoose, PlayerDecision => Reaction;
    InboundRoles: SetPiece, InboundRolesObservation => SetPieceRoles;
    SetPieceAlignment: SetPiece, AlignmentObservation => [u8; 5];
    InboundRelease: SetPiece, PlayerDecision => bool;
    JumpTiming: SetPiece, PlayerDecision => Reaction;
    JumpTap: SetPiece, PlayerDecision => TapDirection;
    TipRecovery: SetPiece, TipRecoveryObservation => u8;
    StrictOffBall: OffBallMovement, crate::offball::StrictOffBallObservation => crate::intent::OffBallMoveIntent;
    StrictShotMotion: DefenseAction, crate::perception::request::ShotMotionObservation => crate::perception::request::ContestIntent;
}

/// Architectural layer classification for internal deterministic execution hooks.
/// Only L4/L3/L2-referee semantic decisions route through `crate::execution_hooks::DecisionProvider`;
/// L1/L2 geometry and mechanical hooks stay strictly inside deterministic execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExecutionLayer {
    L4Coach,
    L3Cognition,
    L2Rules,
    L1Physics,
}

impl DecisionPointId {
    pub const fn layer(self) -> ExecutionLayer {
        match self {
            Self::InitialPlay
            | Self::StartPlay
            | Self::TransitionWindow
            | Self::EndTransition
            | Self::AdvancePlay
            | Self::PlayHandoff
            | Self::AdaptCoverage
            | Self::FullCourtPress
            | Self::PnrCoverage
            | Self::PlanRotation
            | Self::ReplaceDisqualified
            | Self::CallTimeout
            | Self::ChallengeWindow
            | Self::IntentionalFoulMode
            | Self::SelectFoulActors
            | Self::FreeThrowShooter
            | Self::Jumper => ExecutionLayer::L4Coach,

            Self::OnBallCadence
            | Self::OnBallAction
            | Self::OnBallRead
            | Self::OffBallTarget
            | Self::PassAndCut
            | Self::DefenseTarget
            | Self::Contest
            | Self::StrictOffBall
            | Self::StrictShotMotion => ExecutionLayer::L3Cognition,

            Self::InboundRoles
            | Self::SetPieceAlignment
            | Self::InboundRelease
            | Self::JumpTiming
            | Self::JumpTap
            | Self::TipRecovery => ExecutionLayer::L2Rules,

            Self::AssignRoles
            | Self::AssignScreens
            | Self::AssignMatchups
            | Self::CoordinateDefense
            | Self::SwitchAssignment
            | Self::LowMan
            | Self::DominoRotation
            | Self::XOut
            | Self::ZoneRoles
            | Self::PassStyle
            | Self::OnBallMovement
            | Self::TransitionLaneAssignment
            | Self::CrashAssignments
            | Self::ReboundTarget
            | Self::ReboundJump => ExecutionLayer::L1Physics,
        }
    }
}

impl DecisionPointId {
    /// Team-level callbacks do not accept individual or lineup-slot bindings.
    pub const fn is_personal(self) -> bool {
        matches!(
            self,
            Self::OnBallCadence
                | Self::OnBallAction
                | Self::PassStyle
                | Self::OnBallRead
                | Self::OnBallMovement
                | Self::OffBallTarget
                | Self::PassAndCut
                | Self::DefenseTarget
                | Self::Contest
                | Self::ReboundTarget
                | Self::ReboundJump
                | Self::InboundRelease
                | Self::JumpTiming
                | Self::JumpTap
                | Self::StrictOffBall
                | Self::StrictShotMotion
        )
    }
}

pub struct DecisionRequest<'a, P: DecisionPoint> {
    pub observation: &'a P::Observation,
    pub candidates: &'a [P::Output],
}

/// Policy-only randomness. The engine binds actor and counter; implementations
/// cannot select a purpose, change the seed or sample physics/referee outcomes.
pub struct DecisionRng<'a> {
    source: Option<&'a mut dyn FnMut() -> Result<f64, RngBudgetExceeded>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionRandomError {
    Unavailable,
    Budget(RngBudgetExceeded),
}

impl<'a> DecisionRng<'a> {
    pub const fn unavailable() -> Self {
        Self { source: None }
    }

    pub fn engine_source(source: &'a mut dyn FnMut() -> Result<f64, RngBudgetExceeded>) -> Self {
        Self {
            source: Some(source),
        }
    }

    pub fn sample(&mut self) -> Result<f64, DecisionRandomError> {
        self.source
            .as_mut()
            .ok_or(DecisionRandomError::Unavailable)?()
        .map_err(DecisionRandomError::Budget)
    }
}

/// The compatibility selector consumes the legacy scores in their original
/// order. Registered policies do not receive these omniscient scores.
#[allow(dead_code)]
pub(crate) fn select_scored_on_ball(
    scored: &[(CandidateAction, f64)],
    use_argmax: bool,
    endgame_wp: bool,
    temperature: f64,
    prune_delta: f64,
    rng: &mut DecisionRng<'_>,
) -> PolicyOutcome<CandidateAction> {
    let Some(&first) = scored.first() else {
        return Ok(None);
    };
    if use_argmax {
        let mut best = first;
        for &item in scored.iter().skip(1) {
            if item.1 > best.1
                || (item.1.to_bits() == best.1.to_bits() && item.0.order_key() < best.0.order_key())
            {
                best = item;
            }
        }
        return Ok(Some(best.0));
    }
    let temp = temperature.max(0.02);
    let max_v = scored.iter().map(|x| x.1).fold(f64::NEG_INFINITY, f64::max);
    let mut raw_weights = [0.0; 16];
    let mut pass_weight_sum = 0.0;
    let mut pass_weight_max = 0.0_f64;
    for (index, &(act, value)) in scored.iter().enumerate() {
        let weight = if endgame_wp && value < max_v - prune_delta {
            0.0
        } else {
            libm::exp(((value - max_v) / temp).clamp(-20.0, 0.0))
        };
        raw_weights[index] = weight;
        if matches!(act, CandidateAction::Pass { .. }) && weight > 0.0 {
            pass_weight_sum += weight;
            pass_weight_max = pass_weight_max.max(weight);
        }
    }
    let mut weights = [(CandidateAction::Hold, 0.0); 16];
    let mut sum_w = 0.0;
    for (index, &(act, _)) in scored.iter().enumerate() {
        let raw = raw_weights[index];
        // In WP mode, receiver slots are alternative ways to pass, not independent
        // copies of the Pass action's probability mass. Normalize their aggregate
        // against the best single receiver while preserving relative target weights.
        let weight = if endgame_wp && matches!(act, CandidateAction::Pass { .. }) {
            raw * (pass_weight_max / pass_weight_sum.max(f64::MIN_POSITIVE))
        } else {
            raw
        };
        weights[index] = (act, weight);
        sum_w += weight;
    }
    let u = rng.sample()?;
    let mut pick = weights[0].0;
    if sum_w > 0.0 {
        let target = u * sum_w;
        let mut acc = 0.0;
        for &(act, weight) in &weights[..scored.len()] {
            acc += weight;
            if target <= acc {
                pick = act;
                break;
            }
        }
    }
    Ok(Some(pick))
}

/// Called by the engine adapter, not an API for reading RNG state from a policy.
#[allow(dead_code)]
pub(crate) fn sample_legacy_on_ball(
    key: [u32; 2],
    possession_id: u32,
    tick: u16,
    counters: &mut [[u16; 9]; 33],
    actor: u8,
) -> Result<f64, RngBudgetExceeded> {
    sample_u53_checked(
        key,
        possession_id,
        tick,
        counters,
        actor,
        RngPurpose::DecisionSoftmax,
    )
}

pub type PolicyOutcome<T> = Result<Option<T>, DecisionRandomError>;
type Callback<P> = dyn for<'a, 'r> Fn(
        DecisionRequest<'a, P>,
        &mut DecisionRng<'r>,
    ) -> PolicyOutcome<<P as DecisionPoint>::Output>
    + Send
    + Sync;
struct Registered<P: DecisionPoint>(Box<Callback<P>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PolicyReferenceError {
    #[error("policy IDs must use ASCII lowercase letters, digits, '_' or '-'")]
    InvalidId,
    #[error("heuristic_v1 is reserved for the compatibility policy")]
    ReservedId,
    #[error("policy is already registered for this call point")]
    Duplicate,
    #[error("unknown policy ID")]
    Unknown,
    #[error("policy is not registered for this call point")]
    IncompatiblePoint,
    #[error(
        "individual binding needs a personal point and an in-range roster rank or lineup slot"
    )]
    InvalidScope,
}

#[derive(Default)]
pub struct PolicyRegistry {
    by_name: BTreeMap<String, BTreeMap<DecisionPointId, Box<dyn Any + Send + Sync>>>,
    params_hashes: BTreeMap<(String, DecisionPointId), [u8; 32]>,
    lifecycle: BTreeMap<String, Box<dyn Fn(PolicyLifecycleNotice) + Send + Sync>>,
}

impl PolicyRegistry {
    pub fn register<P, F>(&mut self, id: &str, policy: F) -> Result<(), PolicyReferenceError>
    where
        P: DecisionPoint,
        F: for<'a, 'r> Fn(DecisionRequest<'a, P>, &mut DecisionRng<'r>) -> PolicyOutcome<P::Output>
            + Send
            + Sync
            + 'static,
    {
        self.register_with_params::<P, F>(id, &[], policy)
    }

    /// Parameters are canonical bytes supplied by the implementation's compiler.
    pub fn register_with_params<P, F>(
        &mut self,
        id: &str,
        params: &[u8],
        policy: F,
    ) -> Result<(), PolicyReferenceError>
    where
        P: DecisionPoint,
        F: for<'a, 'r> Fn(DecisionRequest<'a, P>, &mut DecisionRng<'r>) -> PolicyOutcome<P::Output>
            + Send
            + Sync
            + 'static,
    {
        check_id(id)?;
        if id == BUILTIN_POLICY_ID {
            return Err(PolicyReferenceError::ReservedId);
        }
        let points = self.by_name.entry(id.into()).or_default();
        if points.contains_key(&P::ID) {
            return Err(PolicyReferenceError::Duplicate);
        }
        points.insert(P::ID, Box::new(Registered::<P>(Box::new(policy))));
        self.params_hashes
            .insert((id.into(), P::ID), crate::sha256_bytes(params));
        Ok(())
    }

    /// Notification only. Callbacks must not change future choices (stateless policy contract).
    pub fn register_lifecycle(
        &mut self,
        id: &str,
        notify: impl Fn(PolicyLifecycleNotice) + Send + Sync + 'static,
    ) -> Result<(), PolicyReferenceError> {
        self.validate_reference(id)?;
        if id == BUILTIN_POLICY_ID {
            return Err(PolicyReferenceError::ReservedId);
        }
        if self.lifecycle.contains_key(id) {
            return Err(PolicyReferenceError::Duplicate);
        }
        self.lifecycle.insert(id.into(), Box::new(notify));
        Ok(())
    }

    pub fn validate_reference(&self, id: &str) -> Result<(), PolicyReferenceError> {
        check_id(id)?;
        if id == BUILTIN_POLICY_ID || self.by_name.contains_key(id) {
            Ok(())
        } else {
            Err(PolicyReferenceError::Unknown)
        }
    }

    fn validate_point(&self, id: &str, point: DecisionPointId) -> Result<(), PolicyReferenceError> {
        self.validate_reference(id)?;
        if id == BUILTIN_POLICY_ID {
            return Ok(());
        }
        let points = &self.by_name[id];
        if points.contains_key(&point) {
            Ok(())
        } else {
            Err(PolicyReferenceError::IncompatiblePoint)
        }
    }

    /// Resolve an exact point. No silent fallthrough on a bad ID or wrong type.
    pub fn resolve<P: DecisionPoint>(
        &self,
        id: &str,
    ) -> Result<ResolvedPolicy<'_, P>, PolicyReferenceError> {
        check_id(id)?;
        let kind = if id == BUILTIN_POLICY_ID {
            Binding::Builtin(PhantomData)
        } else {
            let points = self.by_name.get(id).ok_or(PolicyReferenceError::Unknown)?;
            let policy = points
                .get(&P::ID)
                .and_then(|p| p.downcast_ref::<Registered<P>>())
                .ok_or(PolicyReferenceError::IncompatiblePoint)?;
            Binding::Registered(&*policy.0)
        };
        Ok(ResolvedPolicy { kind })
    }
}

/// Match-local bindings. Neither this registry nor the references are part of
/// the legacy match spec, `GameState`, or checkpoint format.
#[derive(Default)]
pub struct MatchPolicies {
    registry: PolicyRegistry,
    points: BTreeMap<(TeamSide, DecisionPointId), String>,
    individuals: BTreeMap<(TeamSide, DecisionPointId, PersonalScope), String>,
    // Slice-local fallback overrides. They never enter the binding snapshot.
    slice_overrides: BTreeMap<(TeamSide, DecisionPointId), String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PersonalScope {
    RosterRank(u8),
    LineupSlot(u8),
}

/// Native lifecycle notifications do not mutate engine state. Bound policy
/// implementations must remain deterministic and stateless in this version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyLifecycleNotice {
    Activated {
        tick: u32,
        side: TeamSide,
        point: DecisionPointId,
    },
    ControlBoundary {
        tick: u32,
        possession_id: u32,
        side: TeamSide,
    },
    Restored {
        tick: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchPolicyBinding {
    pub side: TeamSide,
    pub point: DecisionPointId,
    pub policy_id: String,
    /// Earliest eligible PreTick. Live play defers, rather than drops, the request.
    pub not_before_tick: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyBindingApplied {
    pub sequence: u64,
    pub tick: u32,
    pub side: TeamSide,
    pub point: DecisionPointId,
    pub policy_id: String,
    pub params_hash: [u8; 32],
}

/// A configured binding and the fingerprint expected from the caller's registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyBindingSnapshot {
    pub side: TeamSide,
    pub point: DecisionPointId,
    pub scope: Option<PersonalScope>,
    pub policy_id: String,
    pub params_hash: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PolicySwitchError {
    #[error(transparent)]
    Reference(#[from] PolicyReferenceError),
    #[error("policy switch requires a current or future tick in an unfinished match")]
    InvalidTick,
    #[error("policy switch queue is full")]
    QueueFull,
    #[error("this point is only used at match initialization")]
    InitializationOnly,
    #[error("invalid policy-control snapshot at this engine cursor or tick")]
    InvalidSnapshot,
    #[error("policy implementation parameters do not match the snapshot")]
    ParamsMismatch,
}

impl MatchPolicies {
    pub(crate) fn validate_binding(
        &self,
        point: DecisionPointId,
        id: &str,
    ) -> Result<(), PolicyReferenceError> {
        self.registry.validate_point(id, point)
    }

    pub(crate) fn params_hash(&self, id: &str, point: DecisionPointId) -> [u8; 32] {
        self.registry
            .params_hashes
            .get(&(id.to_owned(), point))
            .copied()
            .unwrap_or_else(|| crate::sha256_bytes(&[]))
    }

    pub(crate) fn notify(&self, id: &str, notice: PolicyLifecycleNotice) {
        if let Some(callback) = self.registry.lifecycle.get(id) {
            callback(notice);
        }
    }

    pub(crate) fn notify_bound(&self, notice: PolicyLifecycleNotice) {
        for (id, callback) in &self.registry.lifecycle {
            if self
                .points
                .values()
                .chain(self.individuals.values())
                .any(|bound| bound == id)
            {
                callback(notice);
            }
        }
    }

    pub(crate) fn snapshot_bindings(&self) -> Vec<PolicyBindingSnapshot> {
        let binding = |side, point, scope, id: &String| PolicyBindingSnapshot {
            side,
            point,
            scope,
            policy_id: id.clone(),
            params_hash: self.params_hash(id, point),
        };
        self.points
            .iter()
            .map(|(&(side, point), id)| binding(side, point, None, id))
            .chain(
                self.individuals
                    .iter()
                    .map(|(&(side, point, scope), id)| binding(side, point, Some(scope), id)),
            )
            .collect()
    }

    pub(crate) fn restore_bindings(
        &mut self,
        snapshot: &[PolicyBindingSnapshot],
    ) -> Result<(), PolicySwitchError> {
        let mut points = BTreeMap::new();
        let mut individuals = BTreeMap::new();
        for binding in snapshot {
            self.validate_binding(binding.point, &binding.policy_id)?;
            if self.params_hash(&binding.policy_id, binding.point) != binding.params_hash {
                return Err(PolicySwitchError::ParamsMismatch);
            }
            if let Some(scope) = binding.scope {
                if !binding.point.is_personal()
                    || match scope {
                        PersonalScope::RosterRank(rank) => rank >= 15,
                        PersonalScope::LineupSlot(slot) => slot >= 5,
                    }
                {
                    return Err(PolicyReferenceError::InvalidScope.into());
                }
                if individuals
                    .insert(
                        (binding.side, binding.point, scope),
                        binding.policy_id.clone(),
                    )
                    .is_some()
                {
                    return Err(PolicySwitchError::InvalidSnapshot);
                }
            } else if points
                .insert((binding.side, binding.point), binding.policy_id.clone())
                .is_some()
            {
                return Err(PolicySwitchError::InvalidSnapshot);
            }
        }
        self.points = points;
        self.individuals = individuals;
        Ok(())
    }

    pub fn new(registry: PolicyRegistry) -> Self {
        Self {
            registry,
            points: BTreeMap::new(),
            individuals: BTreeMap::new(),
            slice_overrides: BTreeMap::new(),
        }
    }

    pub(crate) fn set_slice_overrides(
        &mut self,
        overrides: BTreeMap<(TeamSide, DecisionPointId), String>,
    ) {
        self.slice_overrides = overrides;
    }

    pub fn bind(
        &mut self,
        side: TeamSide,
        point: DecisionPointId,
        id: &str,
    ) -> Result<(), PolicyReferenceError> {
        self.registry.validate_point(id, point)?;
        if id == BUILTIN_POLICY_ID {
            self.points.remove(&(side, point));
        } else {
            self.points.insert((side, point), id.into());
        }
        Ok(())
    }

    pub fn bind_personal(
        &mut self,
        side: TeamSide,
        point: DecisionPointId,
        scope: PersonalScope,
        id: &str,
    ) -> Result<(), PolicyReferenceError> {
        if !point.is_personal()
            || match scope {
                PersonalScope::RosterRank(rank) => rank >= 15,
                PersonalScope::LineupSlot(slot) => slot >= 5,
            }
        {
            return Err(PolicyReferenceError::InvalidScope);
        }
        self.registry.validate_point(id, point)?;
        self.individuals.insert((side, point, scope), id.into());
        Ok(())
    }

    /// Resolve a concrete point: player identity wins over lineup position.
    pub fn binding_id(
        &self,
        side: TeamSide,
        point: DecisionPointId,
        actor: Option<(u8, Option<u8>)>,
    ) -> &str {
        if point.is_personal() {
            if let Some((rank, slot)) = actor {
                if let Some(id) =
                    self.individuals
                        .get(&(side, point, PersonalScope::RosterRank(rank)))
                {
                    return id;
                }
                if let Some(id) = slot.and_then(|s| {
                    self.individuals
                        .get(&(side, point, PersonalScope::LineupSlot(s)))
                }) {
                    return id;
                }
            }
        }
        self.points
            .get(&(side, point))
            .map_or(BUILTIN_POLICY_ID, String::as_str)
    }

    pub(crate) fn at<P: DecisionPoint>(&self, side: TeamSide) -> ResolvedPolicy<'_, P> {
        self.registry
            .resolve(self.slice_binding_id(side, P::ID, None))
            .expect("binding was checked on insertion")
    }

    pub(crate) fn at_player<P: DecisionPoint>(
        &self,
        player: PlayerDecision,
        slot: Option<u8>,
    ) -> ResolvedPolicy<'_, P> {
        self.registry
            .resolve(self.slice_binding_id(player.side, P::ID, Some((player.roster % 15, slot))))
            .expect("binding was checked on insertion")
    }

#[allow(dead_code)]
    pub(crate) fn at_actor<P: DecisionPoint>(
        &self,
        side: TeamSide,
        roster: u8,
        slot: Option<u8>,
    ) -> ResolvedPolicy<'_, P> {
        self.registry
            .resolve(self.slice_binding_id(side, P::ID, Some((roster % 15, slot))))
            .expect("binding was checked on insertion")
    }

    fn slice_binding_id(
        &self,
        side: TeamSide,
        point: DecisionPointId,
        actor: Option<(u8, Option<u8>)>,
    ) -> &str {
        if let Some((rank, slot)) = actor {
            if self
                .individuals
                .contains_key(&(side, point, PersonalScope::RosterRank(rank)))
                || slot.is_some_and(|s| {
                    self.individuals
                        .contains_key(&(side, point, PersonalScope::LineupSlot(s)))
                })
            {
                return self.binding_id(side, point, actor);
            }
        }
        self.slice_overrides
            .get(&(side, point))
            .map(String::as_str)
            .unwrap_or_else(|| self.binding_id(side, point, actor))
    }
}

pub(crate) fn valid_role_assignment(
    roles: &[u8; 5],
    lineup: &[Option<u8>; 5],
    priority: &[u8; 5],
) -> bool {
    let active = lineup.iter().flatten().count();
    let mut seen = [false; 5];
    for (role, &slot) in roles.iter().enumerate() {
        if !priority[..active].contains(&(role as u8)) {
            if slot != ROSTER_IDX_NONE {
                return false;
            }
        } else {
            let slot = usize::from(slot);
            if slot >= lineup.len() || lineup[slot].is_none() || seen[slot] {
                return false;
            }
            seen[slot] = true;
        }
    }
    seen.into_iter().filter(|&assigned| assigned).count() == active
}

fn check_id(id: &str) -> Result<(), PolicyReferenceError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        Err(PolicyReferenceError::InvalidId)
    } else {
        Ok(())
    }
}

enum Binding<'a, P: DecisionPoint> {
    Builtin(PhantomData<P>),
    Registered(&'a Callback<P>),
}
pub struct ResolvedPolicy<'a, P: DecisionPoint> {
    kind: Binding<'a, P>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionError {
    Random(DecisionRandomError),
    RejectedByEngine,
}

/// Non-canonical, first rejected proposal for inspecting native policy runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyRejection {
    pub tick: u32,
    pub side: TeamSide,
    pub point: DecisionPointId,
    pub error: DecisionError,
}

pub(crate) fn decide_without_rng<P: DecisionPoint, T>(
    policy: ResolvedPolicy<'_, P>,
    observation: &P::Observation,
    candidates: &[P::Output],
    builtin_input: &T,
    builtin: impl FnOnce(&T) -> Option<P::Output>,
    validate: impl FnOnce(&P::Output) -> bool,
) -> Result<Option<P::Output>, DecisionError> {
    policy.decide(
        DecisionRequest {
            observation,
            candidates,
        },
        &mut DecisionRng::unavailable(),
        builtin_input,
        |input, _| Ok(builtin(input)),
        validate,
    )
}

impl<P: DecisionPoint> ResolvedPolicy<'_, P> {
    pub fn is_registered(&self) -> bool {
        matches!(self.kind, Binding::Registered(_))
    }

    /// The engine owns both the builtin default provider and final legality validation.
    /// An invalid proposal never commits illegal state.
    pub(crate) fn decide<T>(
        &self,
        request: DecisionRequest<'_, P>,
        rng: &mut DecisionRng<'_>,
        builtin_input: &T,
        builtin: impl FnOnce(&T, &mut DecisionRng<'_>) -> PolicyOutcome<P::Output>,
        validate: impl FnOnce(&P::Output) -> bool,
    ) -> Result<Option<P::Output>, DecisionError> {
        let selected = match self.kind {
            Binding::Builtin(_) => builtin(builtin_input, rng),
            Binding::Registered(policy) => policy(request, rng),
        }
        .map_err(DecisionError::Random)?;
        if selected.as_ref().is_some_and(|value| !validate(value)) {
            return Err(DecisionError::RejectedByEngine);
        }
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_ball() -> OnBallObservation {
        OnBallObservation {
            player: player(),
            quarter: 4,
            score: [90, 88],
            attack_direction: -1.0,
            holder: HolderState {
                dribble_status: DribbleStatus::LiveTripleThreat,
                steps_since_gather: 0,
                pivot_lifted_for_shot_or_pass: false,
                both_feet_locked: false,
                feet_set_ticks: 6,
                airborne: false,
                paint_timer_ds: 0,
            },
            outlets: [None; 5],
            action_state: PlayerActionState::Dribble,
            action_timer_ds: 0,
            has_active_play: true,
            play_phase_idx: 0,
        }
    }

    fn player() -> PlayerDecision {
        PlayerDecision {
            side: TeamSide::Home,
            roster: 2,
            game_clock_ds: 700,
            shot_clock_ds: Some(130),
            position_m: [2.0, 1.0],
            facing_rad: 0.0,
        }
    }

    #[test]
    fn wp_pass_candidates_share_probability_mass_without_losing_receiver_ranking() {
        let mut draw_many = || Ok(0.45);
        let mut draw_one = || Ok(0.45);
        let mut rng_many = DecisionRng::engine_source(&mut draw_many);
        let mut rng_one = DecisionRng::engine_source(&mut draw_one);
        let single = [
            (CandidateAction::Hold, 0.80),
            (
                CandidateAction::Pass {
                    target_slot: 1,
                    receiver_cid: 1,
                },
                0.90,
            ),
        ];
        let four_targets = [
            (CandidateAction::Hold, 0.80),
            (
                CandidateAction::Pass {
                    target_slot: 1,
                    receiver_cid: 1,
                },
                0.90,
            ),
            (
                CandidateAction::Pass {
                    target_slot: 2,
                    receiver_cid: 2,
                },
                0.90,
            ),
            (
                CandidateAction::Pass {
                    target_slot: 3,
                    receiver_cid: 3,
                },
                0.90,
            ),
            (
                CandidateAction::Pass {
                    target_slot: 4,
                    receiver_cid: 4,
                },
                0.90,
            ),
        ];
        let one = select_scored_on_ball(&single, false, true, 0.14, 0.05, &mut rng_one)
            .unwrap()
            .unwrap();
        let many = select_scored_on_ball(&four_targets, false, true, 0.14, 0.05, &mut rng_many)
            .unwrap()
            .unwrap();
        assert!(matches!(one, CandidateAction::Pass { .. }));
        assert!(matches!(many, CandidateAction::Pass { .. }));

        let preferred = [
            (CandidateAction::Hold, 0.80),
            (
                CandidateAction::Pass {
                    target_slot: 1,
                    receiver_cid: 1,
                },
                0.95,
            ),
            (
                CandidateAction::Pass {
                    target_slot: 2,
                    receiver_cid: 2,
                },
                0.92,
            ),
        ];
        let mut draw_preferred = || Ok(0.99);
        let mut rng_preferred = DecisionRng::engine_source(&mut draw_preferred);
        let selected =
            select_scored_on_ball(&preferred, false, true, 0.14, 0.05, &mut rng_preferred)
                .unwrap()
                .unwrap();
        assert!(matches!(selected, CandidateAction::Pass { .. }));
        assert_ne!(
            selected, preferred[1].0,
            "the lower-value open pass must not win the high quantile"
        );
    }

    #[test]
    fn slots_round_trip_and_team_points_keep_a_team_observation() {
        for slot in DecisionSlot::ALL {
            assert_eq!(DecisionSlot::from_name(slot.as_str()), Some(slot));
            assert!(DecisionPointId::ALL
                .iter()
                .any(|point| point.slot() == slot));
        }
        fn individual<P: DecisionPoint<Observation = PlayerDecision>>() {}
        fn screen<P: DecisionPoint<Observation = ScreenAssignmentObservation>>() {}
        screen::<AssignScreens>();
        fn defense<P: DecisionPoint<Observation = DefenseCoordinationObservation>>() {}
        defense::<CoordinateDefense>();
        fn transition<P: DecisionPoint<Observation = TransitionLaneObservation>>() {}
        transition::<TransitionLaneAssignment>();
        fn crash<P: DecisionPoint<Observation = CrashObservation>>() {}
        crash::<CrashAssignments>();
        fn alignment<P: DecisionPoint<Observation = AlignmentObservation>>() {}
        alignment::<SetPieceAlignment>();
        individual::<OffBallTarget>();
        individual::<DefenseTarget>();
        fn on_ball_action<P: DecisionPoint<Observation = OnBallObservation>>() {}
        on_ball_action::<OnBallAction>();
    }

    #[test]
    fn registry_resolves_exact_points_and_rejects_invalid_references() {
        let mut registry = PolicyRegistry::default();
        assert!(matches!(
            registry.resolve::<OnBallAction>("missing"),
            Err(PolicyReferenceError::Unknown)
        ));
        assert!(matches!(
            registry.resolve::<OnBallAction>("bad id"),
            Err(PolicyReferenceError::InvalidId)
        ));
        assert!(matches!(
            registry.register::<OnBallAction, _>(BUILTIN_POLICY_ID, |_, _| Ok(None)),
            Err(PolicyReferenceError::ReservedId)
        ));
        registry
            .register::<OnBallAction, _>("scripted", |request, _| {
                Ok(request.candidates.first().copied())
            })
            .unwrap();
        assert!(matches!(
            registry.register::<OnBallAction, _>("scripted", |_, _| Ok(None)),
            Err(PolicyReferenceError::Duplicate)
        ));
        assert!(matches!(
            registry.resolve::<PassStyle>("scripted"),
            Err(PolicyReferenceError::IncompatiblePoint)
        ));
        assert!(registry
            .resolve::<OnBallAction>("scripted")
            .unwrap()
            .is_registered());
        assert!(!registry
            .resolve::<PassStyle>(BUILTIN_POLICY_ID)
            .unwrap()
            .is_registered());
    }

    #[test]
    fn only_legacy_gets_compat_view_and_engine_rejects_invalid_output() {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<OnBallAction, _>("invalid_shoot", |_, _| Ok(Some(CandidateAction::Shoot)))
            .unwrap();
        let observation = on_ball();
        let candidates = [CandidateAction::Hold];
        let mut rng = DecisionRng::unavailable();
        let request = || DecisionRequest {
            observation: &observation,
            candidates: &candidates,
        };
        let validate = |value: &CandidateAction| candidates.contains(value);
        assert_eq!(
            registry
                .resolve::<OnBallAction>("invalid_shoot")
                .unwrap()
                .decide(
                    request(),
                    &mut rng,
                    &17,
                    |_, _| panic!("registered policy must not get compatibility input"),
                    validate,
                ),
            Err(DecisionError::RejectedByEngine),
        );
        assert_eq!(
            registry
                .resolve::<OnBallAction>(BUILTIN_POLICY_ID)
                .unwrap()
                .decide(
                    request(),
                    &mut rng,
                    &17,
                    |legacy, _| {
                        assert_eq!(*legacy, 17);
                        Ok(Some(CandidateAction::Hold))
                    },
                    validate,
                ),
            Ok(Some(CandidateAction::Hold)),
        );
    }

    #[test]
    fn decision_rng_preserves_legacy_counter_budget_and_sample() {
        let mut actual_counters = [[0; 9]; 33];
        let mut expected_counters = actual_counters;
        let expected = sample_u53_checked(
            [8, 13],
            21,
            34,
            &mut expected_counters,
            2,
            RngPurpose::DecisionSoftmax,
        )
        .unwrap();
        let mut source = || sample_legacy_on_ball([8, 13], 21, 34, &mut actual_counters, 2);
        let mut rng = DecisionRng::engine_source(&mut source);
        assert_eq!(rng.sample().unwrap().to_bits(), expected.to_bits());
        assert!(matches!(rng.sample(), Err(DecisionRandomError::Budget(_))));
        assert_eq!(actual_counters, expected_counters);
        assert_eq!(
            DecisionRng::unavailable().sample(),
            Err(DecisionRandomError::Unavailable)
        );
    }
}
