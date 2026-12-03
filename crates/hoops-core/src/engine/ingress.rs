//! Accepted inputs for inter-tick replay. Actual receipt time is independent of
//! the requested command phase and of the eventual execution time.

use super::SimulationEngine;
use crate::decision::{PolicySwitchError, SwitchPolicyBinding};
use crate::slice::ReplayPosition;
use crate::{
    AnchoredCommand, CommandPhase, CommandRejectReason, EngineCursor, IngressCommand,
    PreparedOutcome, SimSink,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliceInput {
    Command(AnchoredCommand),
    PolicySwitch {
        sequence: u64,
        request: SwitchPolicyBinding,
        params_hash: [u8; 32],
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedSliceInput {
    pub accepted_at_tick: u32,
    pub accepted_phase: CommandPhase,
    pub input: SliceInput,
}

impl AcceptedSliceInput {
    fn at(&self) -> (u32, CommandPhase) {
        (self.accepted_at_tick, self.accepted_phase)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SliceIngressError {
    #[error("the engine is not accepting input at a replay ingress point")]
    InvalidCursor,
    #[error("input is ordered incorrectly, outside the slice, or duplicated")]
    InvalidOrder,
    #[error("expected ingress sequence {expected}, got {got}")]
    Sequence { expected: u64, got: u64 },
    #[error("record does not match the command anchor produced by admission")]
    AnchorMismatch,
    #[error("command admission rejected: {0:?}")]
    CommandRejected(CommandRejectReason),
    #[error(transparent)]
    Policy(#[from] PolicySwitchError),
    #[error("recorded policy parameter fingerprint does not match the registry")]
    PolicyFingerprint,
    #[error("{0} slice inputs were not consumed")]
    Unconsumed(usize),
}

impl SimulationEngine {
    fn slice_ingress_point(&self) -> Result<(u32, CommandPhase), SliceIngressError> {
        let phase = match self.state.cursor {
            EngineCursor::ReadyForPreTick => CommandPhase::PreTick,
            EngineCursor::PausedInPostWhistle { .. } => CommandPhase::PostWhistle,
            _ => return Err(SliceIngressError::InvalidCursor),
        };
        Ok((self.state.sim_tick, phase))
    }

    /// Record a newly accepted command or replace an archived one with a freshly
    /// admitted request. An idempotent retry produces no second record.
    pub fn accept_slice_command(
        &mut self,
        cmd: IngressCommand,
        sink: &mut impl SimSink,
    ) -> Result<(AnchoredCommand, Option<AcceptedSliceInput>), SliceIngressError> {
        match self
            .prepare_command(cmd)
            .map_err(SliceIngressError::CommandRejected)?
        {
            PreparedOutcome::AlreadyAccepted {
                existing_anchored, ..
            } => Ok((existing_anchored, None)),
            PreparedOutcome::NewCommand(prepared) => {
                let (accepted_at_tick, accepted_phase) = self.slice_ingress_point()?;
                let anchored = self.commit_prepared_command(prepared, sink);
                Ok((
                    anchored,
                    Some(AcceptedSliceInput {
                        accepted_at_tick,
                        accepted_phase,
                        input: SliceInput::Command(anchored),
                    }),
                ))
            }
        }
    }

    pub fn accept_slice_policy_switch(
        &mut self,
        request: SwitchPolicyBinding,
    ) -> Result<AcceptedSliceInput, SliceIngressError> {
        let (accepted_at_tick, accepted_phase) = self.slice_ingress_point()?;
        let params_hash = self.policies.params_hash(&request.policy_id, request.point);
        let sequence = self.enqueue_policy_switch(request.clone())?;
        Ok(AcceptedSliceInput {
            accepted_at_tick,
            accepted_phase,
            input: SliceInput::PolicySwitch {
                sequence,
                request,
                params_hash,
            },
        })
    }

    pub fn next_slice_policy_sequence(&self) -> u64 {
        self.next_policy_switch_sequence
    }

    /// Re-admit at the exact archived cursor, verifying the complete anchor before
    /// committing anything. This path does not weaken legacy admission or alter V1.
    pub fn replay_slice_input(
        &mut self,
        record: &AcceptedSliceInput,
        sink: &mut impl SimSink,
    ) -> Result<(), SliceIngressError> {
        if self.slice_ingress_point()? != record.at() {
            return Err(SliceIngressError::InvalidOrder);
        }
        match &record.input {
            SliceInput::Command(anchored) => {
                expect_sequence(self.state.next_ingress_seq, anchored.ingress_seq)?;
                let ingress = IngressCommand {
                    client_request_id: anchored.client_request_id,
                    apply_at_tick: anchored.requested_apply_at_tick,
                    phase: anchored.enqueued_phase,
                    side: anchored.side,
                    payload: anchored.payload,
                };
                let prepared = self
                    .prepare_command(ingress)
                    .map_err(SliceIngressError::CommandRejected)?;
                let PreparedOutcome::NewCommand(prepared) = prepared else {
                    return Err(SliceIngressError::AnchorMismatch);
                };
                if prepared.candidate_anchored != *anchored {
                    return Err(SliceIngressError::AnchorMismatch);
                }
                self.commit_prepared_command(prepared, sink);
            }
            SliceInput::PolicySwitch {
                sequence,
                request,
                params_hash,
            } => {
                expect_sequence(self.next_policy_switch_sequence, *sequence)?;
                if self.policies.params_hash(&request.policy_id, request.point) != *params_hash {
                    return Err(SliceIngressError::PolicyFingerprint);
                }
                self.enqueue_policy_switch(request.clone())?;
            }
        }
        Ok(())
    }
}

fn expect_sequence(expected: u64, got: u64) -> Result<(), SliceIngressError> {
    if expected != got {
        return Err(SliceIngressError::Sequence { expected, got });
    }
    Ok(())
}

/// A slice-local reader of the accepted stream. Preserve input order within a
/// cursor, including interleaving of the separate command and policy sequences.
pub struct SliceIngress<'a> {
    remaining: &'a [AcceptedSliceInput],
}

impl<'a> SliceIngress<'a> {
    pub fn new(
        records: &'a [AcceptedSliceInput],
        start: ReplayPosition,
        next_ingress_seq: u64,
        next_policy_seq: u64,
    ) -> Result<Self, SliceIngressError> {
        let ReplayPosition::ReadyForPreTick {
            next_tick_to_execute,
        } = start
        else {
            return Err(SliceIngressError::InvalidCursor);
        };
        let (mut cmd, mut policy) = (next_ingress_seq, next_policy_seq);
        let mut last = (next_tick_to_execute, CommandPhase::PreTick);
        for record in records {
            let at = record.at();
            if at < last {
                return Err(SliceIngressError::InvalidOrder);
            }
            last = at;
            let (expected, got) = match &record.input {
                SliceInput::Command(c) if c.enqueued_at_tick == at.0 => (&mut cmd, c.ingress_seq),
                SliceInput::Command(_) => return Err(SliceIngressError::AnchorMismatch),
                SliceInput::PolicySwitch { sequence, .. } => (&mut policy, *sequence),
            };
            expect_sequence(*expected, got)?;
            *expected = expected
                .checked_add(1)
                .ok_or(SliceIngressError::InvalidOrder)?;
        }
        Ok(Self { remaining: records })
    }

    /// Select the prefix accepted in `[start, end)`; an end-of-match anchor
    /// includes its final tick. Earlier or already accepted inputs are skipped
    /// by time **and** by their respective checkpoint watermarks.
    pub fn select(
        records: &'a [AcceptedSliceInput],
        start: ReplayPosition,
        end: ReplayPosition,
        next_ingress_seq: u64,
        next_policy_seq: u64,
    ) -> Result<&'a [AcceptedSliceInput], SliceIngressError> {
        let ReplayPosition::ReadyForPreTick {
            next_tick_to_execute: first,
        } = start
        else {
            return Err(SliceIngressError::InvalidCursor);
        };
        let after_end = |tick| match end {
            ReplayPosition::ReadyForPreTick {
                next_tick_to_execute,
            } => tick >= next_tick_to_execute,
            ReplayPosition::GameFinished { final_tick } => tick > final_tick,
        };
        let end_tick = match end {
            ReplayPosition::ReadyForPreTick {
                next_tick_to_execute,
            } => next_tick_to_execute,
            ReplayPosition::GameFinished { final_tick } => final_tick,
        };
        if end_tick < first || records.windows(2).any(|w| w[0].at() > w[1].at()) {
            return Err(SliceIngressError::InvalidOrder);
        }
        let already = |input: &SliceInput| match input {
            SliceInput::Command(c) => c.ingress_seq < next_ingress_seq,
            SliceInput::PolicySwitch { sequence, .. } => *sequence < next_policy_seq,
        };
        let first_index = records
            .iter()
            .position(|r| r.accepted_at_tick >= first && !already(&r.input))
            .unwrap_or(records.len());
        if records[..first_index].iter().any(|r| !already(&r.input)) {
            return Err(SliceIngressError::InvalidOrder);
        }
        let selected = &records[first_index..];
        let count = selected.partition_point(|r| !after_end(r.accepted_at_tick));
        let selected = &selected[..count];
        Self::new(selected, start, next_ingress_seq, next_policy_seq)?;
        Ok(selected)
    }

    pub fn apply_at_cursor(
        &mut self,
        engine: &mut SimulationEngine,
        sink: &mut impl SimSink,
    ) -> Result<usize, SliceIngressError> {
        let point = engine.slice_ingress_point()?;
        let mut applied = 0;
        while let Some((next, rest)) = self.remaining.split_first() {
            if next.at() < point {
                return Err(SliceIngressError::InvalidOrder);
            }
            if next.at() != point {
                break;
            }
            engine.replay_slice_input(next, sink)?;
            self.remaining = rest;
            applied += 1;
        }
        Ok(applied)
    }

    pub(super) fn remaining(&self) -> &'a [AcceptedSliceInput] {
        self.remaining
    }

    pub fn finish(self) -> Result<(), SliceIngressError> {
        if self.remaining.is_empty() {
            Ok(())
        } else {
            Err(SliceIngressError::Unconsumed(self.remaining.len()))
        }
    }
}
