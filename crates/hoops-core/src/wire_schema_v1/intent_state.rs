//! Canonical wire codec for `EngineIntentState` (`PSM`).
//!
//! One encoding shared by every checkpoint format: the optional `INT1` tail of
//! `EngineCheckpointSnapshotV2` (WAL/what-if snapshots and the `core` of a
//! slice checkpoint). Historical snapshots carry no tag and restore defaults,
//! exactly as they did before intent state had a home.
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::execution_hooks::SetPieceRoles;
use crate::intent::{ActiveMoveIntent, MoveCommitment, OffBallRoute};
use crate::intent_state::{
    DecisionOwner, HoldCommitment, PlayStatus, PreCatchScan, SelfCoachFrameSidecar,
    StrictActorState, StrictPolicyState, SwitchIsoState,
};
use crate::model::FollowPlayTarget;
use crate::perception::{
    roster_side, AssignedRole, BallCue, BodyCue, CoachInstruction, PlayerCue, PlayerMemory, Seen,
};
use crate::screen_intent::{ActiveScreen, ScreenProgress, ScreenStage};
use crate::CommandSide;

/// Legacy pre-Phase-1 tag of the intent block appended to a checkpoint snapshot.
pub const INTENT_STATE_V1_TAG: &[u8; 4] = b"INT1";
/// Current tag of the intent block appended to a checkpoint snapshot (adds Phase 1 lifecycle/scan fields).
pub const INTENT_STATE_TAG: &[u8; 4] = b"INT2";

pub use crate::intent_state::EngineIntentState;

impl EngineIntentState {
    /// Encode only the frozen `INT1` / `HSC3 v5` fields (pre-Phase-1 layout).
    pub fn write_v1_canonical_le(&self, out: &mut Vec<u8>) {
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
        write_strict_policy_opt(&self.strict_policy, out);
    }

    /// Decode a frozen `INT1` / `HSC3 v5` intent block, populating Phase 1 fields with defaults.
    pub fn read_v1_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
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
        let strict_policy = read_strict_policy_opt(reader)?;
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
            play_status: [PlayStatus::Forming; 2],
            pre_catch_scan: [None; 2],
            hold_accepted_min_def_cm: [0; 2],
            hold_accepted_open_outlet: [false; 2],
        })
    }
}

impl CanonicalLeBytes for EngineIntentState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.write_v1_canonical_le(out);
        [self.play_status[0].to_u8(), self.play_status[1].to_u8()].write_canonical_le(out);
        for scan in self.pre_catch_scan {
            scan.map(|s| {
                (
                    s.possession_id,
                    s.receiver_roster,
                    s.scan_tick,
                    s.nearest_def_cm,
                    s.closing_speed_cm_s,
                    s.open_read,
                )
            })
            .write_canonical_le(out);
        }
        self.hold_accepted_min_def_cm.write_canonical_le(out);
        self.hold_accepted_open_outlet.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let mut base = Self::read_v1_canonical_le(reader)?;
        let raw_play_status = <[u8; 2]>::read_canonical_le(reader)?;
        base.play_status = [
            PlayStatus::from_u8(raw_play_status[0]).ok_or(DecodeError::InvalidEnumValue {
                field: "EngineIntentState.play_status[0]",
                value: u32::from(raw_play_status[0]),
            })?,
            PlayStatus::from_u8(raw_play_status[1]).ok_or(DecodeError::InvalidEnumValue {
                field: "EngineIntentState.play_status[1]",
                value: u32::from(raw_play_status[1]),
            })?,
        ];
        for slot in &mut base.pre_catch_scan {
            *slot = Option::<(u32, u8, u32, u16, i16, bool)>::read_canonical_le(reader)?.map(
                |(
                    possession_id,
                    receiver_roster,
                    scan_tick,
                    nearest_def_cm,
                    closing_speed_cm_s,
                    open_read,
                )| PreCatchScan {
                    possession_id,
                    receiver_roster,
                    scan_tick,
                    nearest_def_cm,
                    closing_speed_cm_s,
                    open_read,
                },
            );
        }
        base.hold_accepted_min_def_cm = <[u16; 2]>::read_canonical_le(reader)?;
        base.hold_accepted_open_outlet = <[bool; 2]>::read_canonical_le(reader)?;
        Ok(base)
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

const SPS1_TAG: &[u8; 4] = b"SPS1";

fn write_finite<const N: usize>(values: [f64; N], out: &mut Vec<u8>) {
    values.map(f64::to_bits).write_canonical_le(out);
}

fn read_finite<const N: usize>(r: &mut CanonicalReader<'_>) -> Result<[f64; N], DecodeError> {
    let values = <[u64; N]>::read_canonical_le(r)?.map(f64::from_bits);
    if !values.into_iter().all(f64::is_finite) {
        return Err(DecodeError::NonFiniteValue);
    }
    Ok(values)
}

impl CanonicalLeBytes for PlayerMemory {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        let (observer, players, ball) = self.parts();
        observer.write_canonical_le(out);
        for player in players {
            player.is_some().write_canonical_le(out);
            if let Some(Seen { tick, value }) = player {
                tick.write_canonical_le(out);
                write_finite(value.position_m, out);
                write_finite(value.velocity_m_s, out);
                out.push(match value.body {
                    BodyCue::Ordinary => 0,
                    BodyCue::ShotMotion => 1,
                    BodyCue::PlantedScreen => 2,
                });
            }
        }
        ball.is_some().write_canonical_le(out);
        if let Some(Seen { tick, value }) = ball {
            tick.write_canonical_le(out);
            write_finite(value.position_m, out);
            write_finite(value.velocity_m_s, out);
            value.holder.write_canonical_le(out);
            value.airborne.write_canonical_le(out);
        }
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let observer = Option::<u8>::read_canonical_le(r)?;
        let mut players = [None; 30];
        for (roster, p) in players.iter_mut().enumerate() {
            if bool::read_canonical_le(r)? {
                let tick = u32::read_canonical_le(r)?;
                let position_m = read_finite(r)?;
                let velocity_m_s = read_finite(r)?;
                let body = match r.read_u8()? {
                    0 => BodyCue::Ordinary,
                    1 => BodyCue::ShotMotion,
                    2 => BodyCue::PlantedScreen,
                    value => {
                        return Err(DecodeError::InvalidEnumValue {
                            field: "body cue",
                            value: value.into(),
                        })
                    }
                };
                let roster = roster as u8;
                let side = roster_side(roster).expect("fixed roster array");
                *p = Some(Seen {
                    tick,
                    value: PlayerCue {
                        roster,
                        side,
                        position_m,
                        velocity_m_s,
                        body,
                    },
                });
            }
        }
        let ball = if bool::read_canonical_le(r)? {
            Some(Seen {
                tick: u32::read_canonical_le(r)?,
                value: BallCue {
                    position_m: read_finite(r)?,
                    velocity_m_s: read_finite(r)?,
                    holder: Option::<u8>::read_canonical_le(r)?,
                    airborne: bool::read_canonical_le(r)?,
                },
            })
        } else {
            None
        };
        Ok(Self::from_parts(observer, players, ball))
    }
}

impl CanonicalLeBytes for OffBallRoute {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        let (tag, anchor) = match *self {
            Self::Hold => (0, None),
            Self::Space { anchor_m } => (1, Some(anchor_m)),
            Self::Cut { anchor_m } => (2, Some(anchor_m)),
            Self::ApproachScreen { anchor_m } => (3, Some(anchor_m)),
            Self::RollToRim => (4, None),
            Self::ShortRoll => (5, None),
            Self::PopOut => (6, None),
            Self::Slip => (7, None),
            Self::GortatRoute => (8, None),
            Self::CustomSpot { anchor_m } => (9, Some(anchor_m)),
        };
        out.push(tag);
        if let Some(anchor) = anchor {
            write_finite(anchor, out);
        }
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(match r.read_u8()? {
            0 => Self::Hold,
            1 => Self::Space {
                anchor_m: read_finite(r)?,
            },
            2 => Self::Cut {
                anchor_m: read_finite(r)?,
            },
            3 => Self::ApproachScreen {
                anchor_m: read_finite(r)?,
            },
            4 => Self::RollToRim,
            5 => Self::ShortRoll,
            6 => Self::PopOut,
            7 => Self::Slip,
            8 => Self::GortatRoute,
            9 => Self::CustomSpot {
                anchor_m: read_finite(r)?,
            },
            value => {
                return Err(DecodeError::InvalidEnumValue {
                    field: "off-ball route",
                    value: value.into(),
                })
            }
        })
    }
}

impl CanonicalLeBytes for MoveCommitment {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.active()
            .map(|a| {
                (
                    a.route,
                    a.accepted_at_tick,
                    a.until_tick,
                    a.instruction_sent_tick(),
                )
            })
            .write_canonical_le(out);
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let active = Option::<(OffBallRoute, u32, u32, Option<u32>)>::read_canonical_le(r)?.map(
            |(route, accepted_at_tick, until_tick, instruction_sent_tick)| {
                ActiveMoveIntent::from_parts(
                    route,
                    accepted_at_tick,
                    until_tick,
                    instruction_sent_tick,
                )
            },
        );
        Ok(Self::from_active(active))
    }
}

impl CanonicalLeBytes for ScreenProgress {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        let active = self.active();
        active.is_some().write_canonical_le(out);
        if let Some(screen) = active {
            screen.roster.write_canonical_le(out);
            screen.sent_tick.write_canonical_le(out);
            write_finite(screen.anchor_m, out);
            screen.beneficiary.write_canonical_le(out);
            out.push(match screen.stage {
                ScreenStage::Approaching => 0,
                ScreenStage::Planted => 1,
                ScreenStage::Engaged => 2,
                ScreenStage::Released => 3,
            });
            screen.last_tick.write_canonical_le(out);
            screen
                .last_visible_distance
                .map(f64::to_bits)
                .write_canonical_le(out);
            screen.release_route.write_canonical_le(out);
        }
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        if !bool::read_canonical_le(r)? {
            return Ok(Self::default());
        }
        let roster = u8::read_canonical_le(r)?;
        let sent_tick = u32::read_canonical_le(r)?;
        let anchor_m = read_finite(r)?;
        let beneficiary = u8::read_canonical_le(r)?;
        let stage = match r.read_u8()? {
            0 => ScreenStage::Approaching,
            1 => ScreenStage::Planted,
            2 => ScreenStage::Engaged,
            3 => ScreenStage::Released,
            value => {
                return Err(DecodeError::InvalidEnumValue {
                    field: "screen stage",
                    value: value.into(),
                })
            }
        };
        let last_tick = Option::<u32>::read_canonical_le(r)?;
        let last_visible_distance = Option::<u64>::read_canonical_le(r)?.map(f64::from_bits);
        let release_route = Option::<OffBallRoute>::read_canonical_le(r)?;
        Ok(Self::from_active(Some(ActiveScreen {
            roster,
            sent_tick,
            anchor_m,
            beneficiary,
            stage,
            last_tick,
            last_visible_distance,
            release_route,
        })))
    }
}

fn invalid_strict_policy() -> DecodeError {
    DecodeError::InvalidFieldValue {
        field: "strict policy continuity",
    }
}

pub(crate) fn write_strict_policy(state: &StrictPolicyState, out: &mut Vec<u8>) {
    out.extend_from_slice(SPS1_TAG);
    let mask = state
        .actors
        .iter()
        .enumerate()
        .fold(0u32, |mask, (i, a)| mask | (u32::from(a.is_some()) << i));
    mask.write_canonical_le(out);
    for actor in state.actors.iter().flatten() {
        actor.memory.write_canonical_le(out);
        actor.movement.write_canonical_le(out);
        actor.screen.write_canonical_le(out);
        actor.contact_tick.write_canonical_le(out);
        actor.assignment.is_some().write_canonical_le(out);
        if let Some(a) = actor.assignment {
            (a.recipient, a.sent_tick, a.expires_at_tick).write_canonical_le(out);
            let (tag, anchor_m, beneficiary) = match a.role {
                AssignedRole::Space { anchor_m } => (0, anchor_m, None),
                AssignedRole::Screen {
                    anchor_m,
                    beneficiary,
                } => (1, anchor_m, Some(beneficiary)),
                AssignedRole::Cut { anchor_m } => (2, anchor_m, None),
            };
            out.push(tag);
            write_finite(anchor_m, out);
            if let Some(beneficiary) = beneficiary {
                out.push(beneficiary);
            }
        }
    }
}

/// Write an optional strict state with an explicit presence flag, so the
/// record is self-delimiting anywhere inside a larger payload (the intent
/// block is not always the last thing in a slice body).
pub(crate) fn write_strict_policy_opt(state: &Option<Box<StrictPolicyState>>, out: &mut Vec<u8>) {
    state.is_some().write_canonical_le(out);
    if let Some(state) = state {
        write_strict_policy(state, out);
    }
}

pub(crate) fn read_strict_policy_opt(
    r: &mut CanonicalReader<'_>,
) -> Result<Option<Box<StrictPolicyState>>, DecodeError> {
    if bool::read_canonical_le(r)? {
        read_strict_body(r).map(Some)
    } else {
        Ok(None)
    }
}

/// Legacy tail position (slice bodies up to v4): absence is "nothing follows".
pub(crate) fn read_strict_policy(
    r: &mut CanonicalReader<'_>,
) -> Result<Option<Box<StrictPolicyState>>, DecodeError> {
    if r.remaining() == 0 {
        return Ok(None);
    }
    read_strict_body(r).map(Some)
}

fn read_strict_body(r: &mut CanonicalReader<'_>) -> Result<Box<StrictPolicyState>, DecodeError> {
    if r.read_bytes(4)? != SPS1_TAG {
        return Err(invalid_strict_policy());
    }
    let mask = u32::read_canonical_le(r)?;
    if mask == 0 || mask >> 30 != 0 {
        return Err(invalid_strict_policy());
    }
    let mut state = Box::<StrictPolicyState>::default();
    for (i, actor) in state.actors.iter_mut().enumerate() {
        if mask & (1 << i) == 0 {
            continue;
        }
        let memory = PlayerMemory::read_canonical_le(r)?;
        let movement = MoveCommitment::read_canonical_le(r)?;
        let screen = ScreenProgress::read_canonical_le(r)?;
        let contact_tick = Option::<u32>::read_canonical_le(r)?;
        let assignment = if bool::read_canonical_le(r)? {
            let (recipient, sent_tick, expires_at_tick) = <(u8, u32, u32)>::read_canonical_le(r)?;
            let tag = r.read_u8()?;
            let anchor_m = read_finite(r)?;
            let role = match tag {
                0 => AssignedRole::Space { anchor_m },
                1 => AssignedRole::Screen {
                    anchor_m,
                    beneficiary: r.read_u8()?,
                },
                2 => AssignedRole::Cut { anchor_m },
                _ => return Err(invalid_strict_policy()),
            };
            Some(CoachInstruction {
                recipient,
                sent_tick,
                expires_at_tick,
                role,
            })
        } else {
            None
        };
        *actor = Some(Box::new(StrictActorState {
            memory,
            movement,
            screen,
            assignment,
            contact_tick,
        }));
    }
    Ok(state)
}
