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
use crate::decision::SetPieceRoles;
use crate::engine::offense::SwitchIsoState;
use crate::engine::strict_policy::StrictPolicyState;
use crate::engine::HoldCommitment;
use crate::model::FollowPlayTarget;
use crate::CommandSide;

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
#[derive(Debug, Clone, Default)]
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

impl PartialEq for EngineIntentState {
    fn eq(&self, other: &Self) -> bool {
        let strict_eq = match (&self.strict_policy, &other.strict_policy) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                let (mut ab, mut bb) = (Vec::new(), Vec::new());
                crate::engine::checkpoint_strict::write(a, &mut ab);
                crate::engine::checkpoint_strict::write(b, &mut bb);
                ab == bb
            }
            _ => false,
        };
        self.switch_iso == other.switch_iso
            && self.loose_pass_target == other.loose_pass_target
            && self.self_coach == other.self_coach
            && self.decision_owner == other.decision_owner
            && self.hold_commitments == other.hold_commitments
            && self.follow_play_carry == other.follow_play_carry
            && self.observed_coverage == other.observed_coverage
            && self.inbound_roles == other.inbound_roles
            && strict_eq
    }
}
