//! Canonical wire codec for `EngineIntentState` (`PSM`).
//!
//! One encoding shared by every checkpoint format: the optional `INT1` tail of
//! `EngineCheckpointSnapshotV2` (WAL/what-if snapshots and the `core` of a
//! slice checkpoint). Historical snapshots carry no tag and restore defaults,
//! exactly as they did before intent state had a home.
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::decision::SetPieceRoles;
use crate::engine::checkpoint_strict;
use crate::engine::offense::SwitchIsoState;
use crate::engine::HoldCommitment;
use crate::intent_state::{DecisionOwner, SelfCoachFrameSidecar};
use crate::model::FollowPlayTarget;
use crate::CommandSide;

/// Tag of the intent block appended to a checkpoint snapshot.
pub const INTENT_STATE_TAG: &[u8; 4] = b"INT1";

pub use crate::intent_state::EngineIntentState;

impl CanonicalLeBytes for EngineIntentState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        for iso in self.switch_iso {
            (
                iso.possession,
                iso.handler,
                iso.prev_guard,
                iso.guard,
                iso.ticks_left,
                iso.flagged,
                iso.small_vs_big,
            )
                .write_canonical_le(out);
        }
        self.loose_pass_target.write_canonical_le(out);
        for own in self.self_coach {
            own.write_le(out);
        }
        self.decision_owner.write_canonical_le(out);
        write_hold_commitments(&self.hold_commitments, out);
        write_follow_play_carry(&self.follow_play_carry, out);
        self.observed_coverage.write_canonical_le(out);
        self.inbound_roles
            .map(|(side, lineup, roles)| (side, lineup, roles.initiator, roles.receiver))
            .write_canonical_le(out);
        checkpoint_strict::write_opt(&self.strict_policy, out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let mut switch_iso = [SwitchIsoState::default(); 2];
        for iso in &mut switch_iso {
            let (possession, handler, prev_guard, guard, ticks_left, flagged, small_vs_big) =
                <(u32, Option<u8>, Option<u8>, Option<u8>, u8, bool, bool)>::read_canonical_le(
                    reader,
                )?;
            *iso = SwitchIsoState {
                possession,
                handler,
                prev_guard,
                guard,
                ticks_left,
                flagged,
                small_vs_big,
            };
        }
        let loose_pass_target = Option::<u8>::read_canonical_le(reader)?;
        let self_coach = [
            SelfCoachFrameSidecar::read_le(reader)?,
            SelfCoachFrameSidecar::read_le(reader)?,
        ];
        let decision_owner = <[DecisionOwner; 2]>::read_canonical_le(reader)?;
        let hold_commitments = read_hold_commitments(reader)?;
        let follow_play_carry = read_follow_play_carry(reader)?;
        let observed_coverage = <[u8; 2]>::read_canonical_le(reader)?;
        let inbound_roles = Option::<(CommandSide, [u8; 5], u8, u8)>::read_canonical_le(reader)?
            .map(|(side, lineup, initiator, receiver)| {
                (
                    side,
                    lineup,
                    SetPieceRoles {
                        initiator,
                        receiver,
                    },
                )
            });
        let strict_policy = checkpoint_strict::read_opt(reader)?;
        Ok(Self {
            switch_iso,
            loose_pass_target,
            self_coach,
            decision_owner,
            hold_commitments,
            follow_play_carry,
            observed_coverage,
            inbound_roles,
            strict_policy,
        })
    }
}

pub(crate) fn write_hold_commitments(holds: &[Option<HoldCommitment>; 2], out: &mut Vec<u8>) {
    for hold in holds {
        hold.map(|h| {
            (
                h.possession_id,
                h.owner_slot,
                h.holder_roster,
                h.accepted_tick,
            )
        })
        .write_canonical_le(out);
    }
}

pub(crate) fn read_hold_commitments(
    r: &mut CanonicalReader<'_>,
) -> Result<[Option<HoldCommitment>; 2], DecodeError> {
    let mut holds = [None; 2];
    for hold in &mut holds {
        *hold = Option::<(u32, u8, u8, u32)>::read_canonical_le(r)?.map(
            |(possession_id, owner_slot, holder_roster, accepted_tick)| HoldCommitment {
                possession_id,
                owner_slot,
                holder_roster,
                accepted_tick,
            },
        );
    }
    Ok(holds)
}

pub(crate) fn write_follow_play_carry(
    targets: &[Option<(FollowPlayTarget, u32)>; 2],
    out: &mut Vec<u8>,
) {
    for target in targets {
        target
            .map(|(t, accepted_tick)| {
                (
                    t.play_id,
                    t.phase_idx,
                    t.handler_role,
                    t.handler_action_kind,
                    t.task_role,
                    t.task_action_kind,
                    accepted_tick,
                )
            })
            .write_canonical_le(out);
    }
}

pub(crate) fn read_follow_play_carry(
    r: &mut CanonicalReader<'_>,
) -> Result<[Option<(FollowPlayTarget, u32)>; 2], DecodeError> {
    let mut targets = [None; 2];
    for target in &mut targets {
        *target =
            Option::<(crate::commands::PlayId, u8, u8, u8, u8, u8, u32)>::read_canonical_le(r)?
                .map(
                    |(
                        play_id,
                        phase_idx,
                        handler_role,
                        handler_action_kind,
                        task_role,
                        task_action_kind,
                        accepted_tick,
                    )| {
                        (
                            FollowPlayTarget {
                                play_id,
                                phase_idx,
                                handler_role,
                                handler_action_kind,
                                task_role,
                                task_action_kind,
                            },
                            accepted_tick,
                        )
                    },
                );
    }
    Ok(targets)
}
