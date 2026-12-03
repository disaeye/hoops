//! Pure native slice driver. The caller supplies the accepted input stream.

use std::collections::BTreeMap;

use crate::decision::{DecisionPointId, MatchPolicies, PolicyReferenceError, TeamSide};
use crate::journal::{JournalError, PossessionJournal, PossessionJournalEntry};
use crate::slice::{
    ReplayBoundary, ReplayBoundaryError, ReplayPosition, ReplaySegment, SliceStopReason,
};
use crate::{
    AcceptedSliceInput, EngineInitError, GamePhase, MatchInitSpecV2, SimulationEngine,
    SliceCheckpointError, SliceCheckpointV3, SliceIngress, SliceIngressError, StepStatus,
    VecSimSink,
};

/// The exact output boundary can be supplied to the next invocation. The
/// journal carry is separate from the checkpoint and never affects the engine.
#[derive(Debug, Clone)]
pub struct SliceBoundary {
    pub checkpoint: SliceCheckpointV3,
    pub journal: PossessionJournal,
}

/// Overrides only the team fallback at this point for this invocation.
/// Player/lineup bindings still win. The underlying bindings and scheduled
/// switches remain in force for subsequent slices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlicePolicyOverride {
    pub side: TeamSide,
    pub point: DecisionPointId,
    pub policy_id: String,
}

pub struct SliceRunInput<'a> {
    pub init_spec: &'a MatchInitSpecV2,
    pub boundary: &'a SliceBoundary,
    pub policies: MatchPolicies,
    /// Slice-local records, optionally followed by later records for chaining.
    /// The output reports how many were actually consumed.
    pub inputs: &'a [AcceptedSliceInput],
    pub overrides: &'a [SlicePolicyOverride],
}

#[derive(Debug)]
pub struct SliceRunOutput {
    pub start_tick: u32,
    pub last_completed_tick: u32,
    pub stop_reason: SliceStopReason,
    pub consumed_inputs: usize,
    pub outputs: VecSimSink,
    pub journal_entries: Vec<PossessionJournalEntry>,
    pub next_boundary: SliceBoundary,
}

#[derive(Debug, thiserror::Error)]
pub enum SliceRunError {
    #[error("initialization failed: {0:?}")]
    Init(EngineInitError),
    #[error(transparent)]
    Checkpoint(#[from] SliceCheckpointError),
    #[error("invalid replay boundary: {0:?}")]
    Boundary(ReplayBoundaryError),
    #[error(transparent)]
    Ingress(#[from] SliceIngressError),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error("slice journal does not match its checkpoint tick")]
    JournalAnchor,
    #[error("requested runner does not match the replay segment")]
    WrongSegment,
    #[error(
        "recorded PostWhistle inputs did not close the window at tick {tick}, ruling {ruling_id}"
    )]
    UnresolvedWhistle { tick: u32, ruling_id: u64 },
    #[error("invalid slice override: {0}")]
    InvalidOverride(&'static str),
    #[error("slice override references an incompatible policy: {0:?}")]
    OverrideReference(PolicyReferenceError),
}

/// Initialization frames/events belong to tick zero and are returned separately.
pub fn start_slice_match(
    spec: &MatchInitSpecV2,
    policies: MatchPolicies,
) -> Result<(SliceBoundary, VecSimSink), SliceRunError> {
    let mut outputs = VecSimSink::default();
    let engine = SimulationEngine::new_with_policies(spec, &mut outputs, policies)
        .map_err(SliceRunError::Init)?;
    let anchor = ReplayBoundary::opening(&engine.state).map_err(SliceRunError::Boundary)?;
    let mut journal = PossessionJournal::default();
    journal.observe_tick(0, &engine.state, &outputs.events)?;
    let checkpoint = engine.capture_slice_checkpoint(anchor)?;
    Ok((
        SliceBoundary {
            checkpoint,
            journal,
        },
        outputs,
    ))
}

pub fn run_slice(input: SliceRunInput<'_>) -> Result<SliceRunOutput, SliceRunError> {
    run(input, false)
}

pub fn run_period_transition(input: SliceRunInput<'_>) -> Result<SliceRunOutput, SliceRunError> {
    run(input, true)
}

fn run(input: SliceRunInput<'_>, transition: bool) -> Result<SliceRunOutput, SliceRunError> {
    let c = &input.boundary.checkpoint;
    let mut anchor = c.boundary();
    let ReplayPosition::ReadyForPreTick {
        next_tick_to_execute: start_tick,
    } = anchor.position()
    else {
        return Err(SliceRunError::WrongSegment);
    };
    if (anchor.segment() == ReplaySegment::PeriodTransition) != transition {
        return Err(SliceRunError::WrongSegment);
    }
    let mut journal = input.boundary.journal.clone();
    if journal.last_completed_tick() != start_tick.checked_sub(1) {
        return Err(SliceRunError::JournalAnchor);
    }
    let mut engine = SimulationEngine::from_slice_checkpoint(input.init_spec, c, input.policies)?;
    install_overrides(&mut engine, input.overrides)?;
    let mut commands = SliceIngress::new(
        input.inputs,
        anchor.position(),
        c.next_ingress_seq(),
        c.next_policy_sequence(),
    )?;
    let mut outputs = VecSimSink::default();
    let mut journal_entries = Vec::new();
    loop {
        let tick = engine.state.sim_tick;
        let event_start = outputs.events.len();
        commands.apply_at_cursor(&mut engine, &mut outputs)?;
        let mut status = engine.step(&mut outputs);
        while let StepStatus::AwaitingPostWhistle { ruling_id, .. } = status {
            if commands.apply_at_cursor(&mut engine, &mut outputs)? == 0 {
                return Err(SliceRunError::UnresolvedWhistle { tick, ruling_id });
            }
            status = engine.step(&mut outputs);
        }
        let (next, stop) = anchor
            .observe_step(status, &engine.state)
            .map_err(SliceRunError::Boundary)?
            .ok_or(SliceRunError::WrongSegment)?;
        journal_entries.extend(journal.observe_tick(
            tick,
            &engine.state,
            &outputs.events[event_start..],
        )?);
        anchor = next;
        if let Some(stop_reason) = stop {
            let remaining = commands.remaining();
            if matches!(next.position(), ReplayPosition::GameFinished { .. }) {
                commands.finish()?;
            } else if remaining
                .first()
                .is_some_and(|r| r.accepted_at_tick <= tick)
            {
                return Err(SliceIngressError::InvalidOrder.into());
            }
            let consumed_inputs = input.inputs.len() - remaining.len();
            let checkpoint = engine.capture_slice_checkpoint(anchor)?;
            return Ok(SliceRunOutput {
                start_tick,
                last_completed_tick: tick,
                stop_reason,
                consumed_inputs,
                outputs,
                journal_entries,
                next_boundary: SliceBoundary {
                    checkpoint,
                    journal,
                },
            });
        }
    }
}

fn install_overrides(
    engine: &mut SimulationEngine,
    requests: &[SlicePolicyOverride],
) -> Result<(), SliceRunError> {
    let mut overrides = BTreeMap::new();
    for request in requests {
        if request.point == DecisionPointId::InitialPlay {
            return Err(SliceRunError::InvalidOverride(
                "initialization is already complete",
            ));
        }
        if request.point == DecisionPointId::InboundRoles
            && engine.inbound_policy_roles.is_none()
            && engine.state.game_phase == GamePhase::InboundSetup
            && (engine.state.inbound_sub_stage != 0
                || engine
                    .state
                    .inbound_context
                    .as_ref()
                    .is_some_and(|inb| inb.inbound_ball_at_disposal))
            && engine
                .state
                .inbound_context
                .as_ref()
                .and_then(|inb| inb.side.team_index())
                == Some(usize::from(request.side == TeamSide::Away))
        {
            return Err(SliceRunError::InvalidOverride(
                "legacy inbound roles already in use",
            ));
        }
        engine
            .policies
            .validate_binding(request.point, &request.policy_id)
            .map_err(SliceRunError::OverrideReference)?;
        if overrides
            .insert((request.side, request.point), request.policy_id.clone())
            .is_some()
        {
            return Err(SliceRunError::InvalidOverride(
                "duplicate team and decision point",
            ));
        }
    }
    engine.policies.set_slice_overrides(overrides);
    Ok(())
}
