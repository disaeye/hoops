//! Engine intent state (`PIM`): the accepted decision/execution commitments
//! that live outside the hashed `GameState` but must survive every checkpoint
//! boundary (`DEC-075`).
//!
//! One type, one codec (`wire_schema_v1::intent_state`). It rides inside
//! `EngineCheckpointSnapshotV2` as the optional `INT1` tail, so WAL/what-if
//! snapshots and slice checkpoints carry the same block and restore the same
//! commitments. Whether it also enters the per-tick `StateHash` is a separate
//! wire-revision decision: hashing it would change the identity of every
//! frozen replay, so it is deliberately not hashed here.
use crate::execution_hooks::SetPieceRoles;
use crate::intent::MoveCommitment;
use crate::model::FollowPlayTarget;
use crate::perception::{AssignedRole, CoachInstruction, PlayerMemory};
use crate::screen_intent::ScreenProgress;
use crate::CommandSide;
use serde::{Deserialize, Serialize};

/// General offensive play lifecycle status driven by objective basketball state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayStatus {
    #[default]
    Forming,
    Executing,
    AdvantageCreated,
    Completed,
    Broken,
    Expired,
}

impl PlayStatus {
    #[inline]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Broken | Self::Expired)
    }

    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Forming => "forming",
            Self::Executing => "executing",
            Self::AdvantageCreated => "advantage_created",
            Self::Completed => "completed",
            Self::Broken => "broken",
            Self::Expired => "expired",
        }
    }

    #[inline]
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Forming => 0,
            Self::Executing => 1,
            Self::AdvantageCreated => 2,
            Self::Completed => 3,
            Self::Broken => 4,
            Self::Expired => 5,
        }
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Forming),
            1 => Some(Self::Executing),
            2 => Some(Self::AdvantageCreated),
            3 => Some(Self::Completed),
            4 => Some(Self::Broken),
            5 => Some(Self::Expired),
            _ => None,
        }
    }
}

/// Pre-catch perception snapshot gathered by the targeted receiver while a pass is in flight.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PreCatchScan {
    pub possession_id: u32,
    pub receiver_roster: u8,
    pub scan_tick: u32,
    /// Quantized nearest defender distance in centimeters (`u16::MAX` = none).
    pub nearest_def_cm: u16,
    /// Quantized radial closing speed of nearest defender toward receiver in cm/s (positive = closing in).
    pub closing_speed_cm_s: i16,
    /// True when pre-catch perception shows an open catch-and-shoot or immediate attack lane.
    pub open_read: bool,
}

/// Objective basketball trigger that interrupts a persistent hold/play commitment or opens an immediate decision window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentInterruptReason {
    PlayCompleted,
    PlayBroken,
    PlayExpired,
    OpenWindow,
    DoubleTeamTrap,
    ShotClockUrgency,
    GameClockUrgency,
    ScreenReadyOrContact,
    PreCatchOpenRead,
    HoldIntervalElapsed,
    DribbleGatheredOrPaint,
    HolderChanged,
}

impl IntentInterruptReason {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlayCompleted => "play_completed",
            Self::PlayBroken => "play_broken",
            Self::PlayExpired => "play_expired",
            Self::OpenWindow => "open_window",
            Self::DoubleTeamTrap => "double_team_trap",
            Self::ShotClockUrgency => "shot_clock_urgency",
            Self::GameClockUrgency => "game_clock_urgency",
            Self::ScreenReadyOrContact => "screen_ready_or_contact",
            Self::PreCatchOpenRead => "pre_catch_open_read",
            Self::HoldIntervalElapsed => "hold_interval_elapsed",
            Self::DribbleGatheredOrPaint => "dribble_gathered_or_paint",
            Self::HolderChanged => "holder_changed",
        }
    }
}

/// On-ball switch read from public court observation; carried in checkpoints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwitchIsoState {
    pub possession: u32,
    pub handler: Option<u8>,
    /// Defender nearest to the handler on the previous handler tick.
    pub prev_guard: Option<u8>,
    /// The mismatched guard that opened the current window.
    pub guard: Option<u8>,
    pub ticks_left: u8,
    /// Whether this window wrote the current `pnr_read_branch == 5` marker.
    pub flagged: bool,
    /// Whether the handler is shorter than the switched-on guard.
    pub small_vs_big: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldCommitment {
    pub possession_id: u32,
    pub owner_slot: u8,
    pub holder_roster: u8,
    pub accepted_tick: u32,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct StrictActorState {
    pub(crate) memory: PlayerMemory,
    pub(crate) movement: MoveCommitment,
    pub(crate) screen: ScreenProgress,
    pub(crate) assignment: Option<CoachInstruction>,
    pub(crate) contact_tick: Option<u32>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct StrictPolicyState {
    pub(crate) actors: [Option<Box<StrictActorState>>; 30],
}

impl StrictPolicyState {
    pub(crate) fn valid_at(&self, completed_tick: u32) -> bool {
        self.actors.iter().any(Option::is_some)
            && self.actors.iter().enumerate().all(|(roster, a)| {
                a.as_ref().is_none_or(|actor| {
                    let roster = roster as u8;
                    actor.memory.valid_at(roster, completed_tick)
                        && actor.movement.valid_at(completed_tick)
                        && actor.screen.valid_at(roster, completed_tick)
                        && actor.contact_tick.is_none_or(|t| t <= completed_tick)
                        && actor.assignment.is_none_or(|a| {
                            let anchor = match a.role {
                                AssignedRole::Space { anchor_m }
                                | AssignedRole::Cut { anchor_m } => anchor_m,
                                AssignedRole::Screen {
                                    anchor_m,
                                    beneficiary,
                                } => {
                                    if beneficiary == roster || beneficiary / 15 != roster / 15 {
                                        return false;
                                    }
                                    anchor_m
                                }
                            };
                            a.recipient == roster
                                && a.sent_tick <= completed_tick
                                && a.expires_at_tick > a.sent_tick
                                && anchor.into_iter().all(f64::is_finite)
                        })
                })
            })
    }
}

/// Sentinel for "none" in the self-coach sidecar's slot / coverage fields.
pub const SELF_COACH_NONE: u8 = 0xFF;

/// Own-side coach sidecar (P2.2, ARCH §10.5): a fixed 45-byte little-endian
/// record, emitted every tick for each side and delivered only to that side's
/// authenticated coach. It carries the current own handler's last valid
/// decision (action, EPV, top-2 pass candidates with intercept risk) plus
/// own-team state; it never reads the opponent's private plan.
///
/// The engine keeps the latest record per side as intent state (it feeds the
/// next self-coach decision); the wire encoding lives in
/// `wire_schema_v1::sidecar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfCoachFrameSidecar {
    pub tick: u32,
    /// Owning side (0 home, 1 away); a subscriber only receives its own side.
    pub side: u8,
    /// Own ball handler's team-local slot, or -1.
    pub handler_slot: i8,
    /// `CandidateAction::order_key().0` for the current continuous holder (0 Hold .. 6 PumpFake), 0xFF none.
    pub decision_action: u8,
    pub handler_epv_centi: i16,
    /// Global court slot: home 0–4, away 5–9, 0xFF none.
    pub pass1_slot: u8,
    pub pass1_value_centi: i16,
    pub pass1_intercept_permille: u16,
    /// Same global slot convention as `pass1_slot`.
    pub pass2_slot: u8,
    pub pass2_value_centi: i16,
    pub pass2_intercept_permille: u16,
    /// Own defensive matchups: defender slot -> guarded offensive slot, 0xFF none.
    pub matchups: [u8; 5],
    pub screen_ready_ticks: u8,
    pub switch_iso_ticks_left: u8,
    /// `PnrCoverageKind` observed by the own offense against the opponent (public observation).
    pub observed_coverage: u8,
    pub play_phase_idx: u8,
    pub possession_id: u32,
    pub decision_tick: u32,
    pub reserved: [u8; 9],
}

impl Default for SelfCoachFrameSidecar {
    fn default() -> Self {
        Self {
            tick: 0,
            side: 0,
            handler_slot: -1,
            decision_action: SELF_COACH_NONE,
            handler_epv_centi: 0,
            pass1_slot: SELF_COACH_NONE,
            pass1_value_centi: 0,
            pass1_intercept_permille: 0,
            pass2_slot: SELF_COACH_NONE,
            pass2_value_centi: 0,
            pass2_intercept_permille: 0,
            matchups: [SELF_COACH_NONE; 5],
            screen_ready_ticks: 0,
            switch_iso_ticks_left: 0,
            observed_coverage: SELF_COACH_NONE,
            play_phase_idx: 0,
            possession_id: 0,
            decision_tick: 0,
            reserved: [0; 9],
        }
    }
}

/// Which side's policy owns the current self-coach decision: `(sequence, tick, slot)`.
pub type DecisionOwner = Option<(u32, u8, u8)>;

/// Every engine-side commitment a restored engine needs in order to keep
/// deciding and executing exactly as the original did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngineIntentState {
    /// Isolation switches live on each side (`engine::offense::SwitchIsoState`).
    pub switch_iso: [SwitchIsoState; 2],
    /// Roster index of the intended receiver of a loose pass.
    pub loose_pass_target: Option<u8>,
    /// Latest own-side coach sidecar per side; feeds the next self-coach decision.
    pub self_coach: [SelfCoachFrameSidecar; 2],
    /// Owner of the current self-coach decision per side.
    pub decision_owner: [DecisionOwner; 2],
    /// Accepted `Hold` commitments per side (late-game clock management).
    pub hold_commitments: [Option<HoldCommitment>; 2],
    /// Accepted `FollowPlay` continuation per side: `(target, accepted_tick)`.
    pub follow_play_carry: [Option<(FollowPlayTarget, u32)>; 2],
    /// Pick-and-roll coverage each side's offense has observed (`self_coach_pnr_cov`).
    pub observed_coverage: [u8; 2],
    /// Roles already used for the current throw-in, independent of later policy
    /// bindings: `(side, lineup, roles)`.
    pub inbound_roles: Option<(CommandSide, [u8; 5], SetPieceRoles)>,
    /// Strict-policy actor commitments (movement/route ownership per player).
    pub strict_policy: Option<Box<StrictPolicyState>>,
    /// General offensive play lifecycle status per side (`PlayStatus`).
    pub play_status: [PlayStatus; 2],
    /// Pre-catch scan snapshot per side captured while a pass is in flight.
    pub pre_catch_scan: [Option<PreCatchScan>; 2],
    /// Quantized nearest defender distance (cm) when the active `HoldCommitment` was accepted.
    pub hold_accepted_min_def_cm: [u16; 2],
    /// Whether an open pass outlet already existed when the active `HoldCommitment` was accepted.
    pub hold_accepted_open_outlet: [bool; 2],
}

impl EngineIntentState {
    /// The commitments a freshly constructed engine starts with (and what a
    /// historical snapshot without an `INT1` tail restores): own-side sidecars
    /// for tick 0 and "no coverage observed" on either side.
    pub fn initial() -> Self {
        Self {
            self_coach: [
                SelfCoachFrameSidecar {
                    tick: 0,
                    side: 0,
                    ..SelfCoachFrameSidecar::default()
                },
                SelfCoachFrameSidecar {
                    tick: 0,
                    side: 1,
                    ..SelfCoachFrameSidecar::default()
                },
            ],
            observed_coverage: [SELF_COACH_NONE; 2],
            ..Self::default()
        }
    }
}
