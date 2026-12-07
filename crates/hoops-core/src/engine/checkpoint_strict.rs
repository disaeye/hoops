//! Optional SPS1 checkpoint tail; absence retains the original HSC3 bytes.

use super::strict_policy::{StrictActorState, StrictPolicyState};
use crate::intent::MoveCommitment;
use crate::perception::{read_finite, write_finite, AssignedRole, CoachInstruction, PlayerMemory};
use crate::screen_intent::ScreenProgress;
use crate::{CanonicalLeBytes, CanonicalReader, DecodeError};

const TAG: &[u8; 4] = b"SPS1";

fn invalid() -> DecodeError {
    DecodeError::InvalidFieldValue {
        field: "strict policy continuity",
    }
}

pub(crate) fn write(state: &StrictPolicyState, out: &mut Vec<u8>) {
    out.extend_from_slice(TAG);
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
pub(crate) fn write_opt(state: &Option<Box<StrictPolicyState>>, out: &mut Vec<u8>) {
    state.is_some().write_canonical_le(out);
    if let Some(state) = state {
        write(state, out);
    }
}

pub(crate) fn read_opt(
    r: &mut CanonicalReader<'_>,
) -> Result<Option<Box<StrictPolicyState>>, DecodeError> {
    if bool::read_canonical_le(r)? {
        read_body(r).map(Some)
    } else {
        Ok(None)
    }
}

/// Legacy tail position (slice bodies up to v4): absence is "nothing follows".
pub(crate) fn read(
    r: &mut CanonicalReader<'_>,
) -> Result<Option<Box<StrictPolicyState>>, DecodeError> {
    if r.remaining() == 0 {
        return Ok(None);
    }
    read_body(r).map(Some)
}

fn read_body(r: &mut CanonicalReader<'_>) -> Result<Box<StrictPolicyState>, DecodeError> {
    if r.read_bytes(4)? != TAG {
        return Err(invalid());
    }
    let mask = u32::read_canonical_le(r)?;
    if mask == 0 || mask >> 30 != 0 {
        return Err(invalid());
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
                _ => return Err(invalid()),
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

pub(super) fn valid_at(state: &StrictPolicyState, completed_tick: u32) -> bool {
    state.actors.iter().any(Option::is_some)
        && state.actors.iter().enumerate().all(|(roster, a)| {
            a.as_ref().is_none_or(|actor| {
                let roster = roster as u8;
                actor.memory.valid_at(roster, completed_tick)
                    && actor.movement.valid_at(completed_tick)
                    && actor.screen.valid_at(roster, completed_tick)
                    && actor.contact_tick.is_none_or(|t| t <= completed_tick)
                    && actor.assignment.is_none_or(|a| {
                        let anchor = match a.role {
                            AssignedRole::Space { anchor_m } | AssignedRole::Cut { anchor_m } => {
                                anchor_m
                            }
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
