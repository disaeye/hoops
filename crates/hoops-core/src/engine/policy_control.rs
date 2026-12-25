//! Deterministic sideband control. The frozen player/system command queue is not modified.
use crate::engine::{SimulationEngine, MAX_SIM_TICKS};
use crate::execution_hooks::{
    DecisionPointId, PolicyBindingApplied, PolicyBindingSnapshot, PolicyLifecycleNotice,
    PolicySwitchError, SwitchPolicyBinding, TeamSide,
};
use crate::{
    BallState, CommandSide, EngineCursor, GamePhase, GameRecordEventPayload, IntendedOutcomeClass,
};

const MAX_PENDING_SWITCHES: usize = 64;

/// Sideband policy state only. Pair this with a matching engine checkpoint;
/// this value alone is not a complete replay boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyControlSnapshot {
    pub tick: u32,
    pub bindings: Vec<PolicyBindingSnapshot>,
    pub next_sequence: u64,
    pub pending: Vec<PendingPolicySwitchSnapshot>,
    /// Last side notified in this period, if it has established control yet.
    pub established_control: Option<CommandSide>,
    pub control_boundary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPolicySwitchSnapshot {
    pub sequence: u64,
    pub request: SwitchPolicyBinding,
    pub params_hash: [u8; 32],
}

impl SimulationEngine {
    pub fn snapshot_policy_control(&self) -> PolicyControlSnapshot {
        PolicyControlSnapshot {
            tick: self.state.sim_tick,
            bindings: self.policies.snapshot_bindings(),
            next_sequence: self.next_policy_switch_sequence,
            pending: self
                .pending_policy_switches
                .iter()
                .map(|(sequence, request)| PendingPolicySwitchSnapshot {
                    sequence: *sequence,
                    request: request.clone(),
                    params_hash: self.policies.params_hash(&request.policy_id, request.point),
                })
                .collect(),
            established_control: self.policy_last_control_side,
            control_boundary: self.policy_control_boundary,
        }
    }

    /// Restore only the sideband policy state. Does not run activation hooks or
    /// re-apply switches. All references and fingerprints are checked first.
    pub fn restore_policy_control(
        &mut self,
        snapshot: &PolicyControlSnapshot,
    ) -> Result<(), PolicySwitchError> {
        if self.state.sim_tick != snapshot.tick
            || !matches!(
                self.state.cursor,
                EngineCursor::ReadyForPreTick | EngineCursor::GameFinished
            )
            || snapshot.pending.len() > MAX_PENDING_SWITCHES
            || snapshot.next_sequence == 0
            || snapshot.established_control == Some(CommandSide::System)
            || (snapshot.control_boundary && snapshot.established_control.is_none())
        {
            return Err(PolicySwitchError::InvalidSnapshot);
        }
        let mut previous = 0;
        for pending in &snapshot.pending {
            let request = &pending.request;
            if pending.sequence <= previous
                || pending.sequence >= snapshot.next_sequence
                || request.not_before_tick >= MAX_SIM_TICKS
                || request.point == DecisionPointId::InitialPlay
            {
                return Err(PolicySwitchError::InvalidSnapshot);
            }
            self.policies
                .validate_binding(request.point, &request.policy_id)?;
            if self.policies.params_hash(&request.policy_id, request.point) != pending.params_hash {
                return Err(PolicySwitchError::ParamsMismatch);
            }
            previous = pending.sequence;
        }
        self.policies.restore_bindings(&snapshot.bindings)?;
        self.pending_policy_switches = snapshot
            .pending
            .iter()
            .map(|pending| (pending.sequence, pending.request.clone()))
            .collect();
        self.policy_control_boundary = snapshot.control_boundary;
        self.policy_last_control_side = snapshot.established_control;
        self.next_policy_switch_sequence = snapshot.next_sequence;
        self.policy_binding_audit.clear();
        self.policies.notify_bound(PolicyLifecycleNotice::Restored {
            tick: snapshot.tick,
        });
        Ok(())
    }

    /// Queue a team/point binding change for the first safe PreTick at or after
    /// `not_before_tick`. Personal bindings keep their normal precedence.
    pub fn enqueue_policy_switch(
        &mut self,
        request: SwitchPolicyBinding,
    ) -> Result<u64, PolicySwitchError> {
        if self.state.game_phase == GamePhase::GameOver
            || matches!(
                self.state.cursor,
                EngineCursor::GameFinished | EngineCursor::PendingForfeitFinalize { .. }
            )
            || request.not_before_tick < self.state.sim_tick
            || request.not_before_tick >= MAX_SIM_TICKS
        {
            return Err(PolicySwitchError::InvalidTick);
        }
        if request.point == DecisionPointId::InitialPlay {
            return Err(PolicySwitchError::InitializationOnly);
        }
        if self.pending_policy_switches.len() >= MAX_PENDING_SWITCHES
            || self.next_policy_switch_sequence == u64::MAX
        {
            return Err(PolicySwitchError::QueueFull);
        }
        self.policies
            .validate_binding(request.point, &request.policy_id)?;
        let sequence = self.next_policy_switch_sequence;
        self.next_policy_switch_sequence += 1;
        self.pending_policy_switches.push((sequence, request));
        Ok(sequence)
    }

    pub fn policy_binding_audit(&self) -> &[PolicyBindingApplied] {
        &self.policy_binding_audit
    }

    pub(in crate::engine) fn apply_ready_policy_switches(&mut self) {
        let control_boundary = core::mem::take(&mut self.policy_control_boundary);
        if self.pending_policy_switches.is_empty() {
            return;
        }
        let deadball = match self.state.game_phase {
            GamePhase::Timeout | GamePhase::PeriodBreak => true,
            GamePhase::InboundSetup => {
                self.state.inbound_sub_stage == 0
                    && self
                        .state
                        .inbound_context
                        .as_ref()
                        .is_some_and(|ctx| !ctx.inbound_ball_at_disposal)
            }
            GamePhase::JumpBall => self
                .state
                .jump_ball_context
                .is_some_and(|ctx| !ctx.ball_tossed),
            _ => false,
        };
        let control_boundary = control_boundary
            && self.state.game_phase == GamePhase::LiveBall
            && matches!(
                self.state.ball.ball_state,
                BallState::Held | BallState::Dribble
            );
        if !deadball && !control_boundary {
            return;
        }
        let tick = self.state.sim_tick;
        let mut index = 0;
        while index < self.pending_policy_switches.len() {
            if self.pending_policy_switches[index].1.not_before_tick > tick {
                index += 1;
                continue;
            }
            let (sequence, request) = self.pending_policy_switches.remove(index);
            let changed =
                self.policies.binding_id(request.side, request.point, None) != request.policy_id;
            self.policies
                .bind(request.side, request.point, &request.policy_id)
                .expect("queued references have already been validated against the registry");
            if changed {
                self.policies.notify(
                    &request.policy_id,
                    PolicyLifecycleNotice::Activated {
                        tick,
                        side: request.side,
                        point: request.point,
                    },
                );
            }
            const MAX_POLICY_BINDING_AUDIT: usize = 512;
            if self.policy_binding_audit.len() >= MAX_POLICY_BINDING_AUDIT {
                let excess = self.policy_binding_audit.len() + 1 - MAX_POLICY_BINDING_AUDIT;
                self.policy_binding_audit.drain(..excess);
            }
            self.policy_binding_audit.push(PolicyBindingApplied {
                sequence,
                tick,
                side: request.side,
                point: request.point,
                params_hash: self.policies.params_hash(&request.policy_id, request.point),
                policy_id: request.policy_id,
            });
        }
    }

    fn committed_interception_side(&self, interceptor: u8) -> Option<CommandSide> {
        let side = self.state.possession_side?;
        let team = side.team_index()?;
        let slot = usize::from(self.state.ball.owner_slot?);
        (self.state.game_phase == GamePhase::LiveBall
            && self.state.ball.ball_state == BallState::Held
            && self.state.ball.last_team_control_side == Some(side)
            && slot / 5 == team
            && self.state.team_states[team].active_lineup_slots[slot % 5] == interceptor)
            .then_some(side)
    }

    pub(in crate::engine) fn finish_policy_control_boundary(&mut self, tick: u32) {
        for event in self.current_tick_events.as_slice() {
            let (possession_id, side) = match event.payload {
                GameRecordEventPayload::PeriodStarted { .. } => {
                    // The restart award does not establish control. Forget the old
                    // period's side so the first actual control is reported even
                    // when the same team gets the ball back.
                    self.policy_last_control_side = None;
                    self.policy_control_boundary = false;
                    continue;
                }
                GameRecordEventPayload::PossessionEstablished {
                    possession_id,
                    side,
                    ..
                } => (possession_id, side),
                GameRecordEventPayload::ShotResolved {
                    outcome_class,
                    blocker_roster_idx,
                    ..
                } if outcome_class == IntendedOutcomeClass::InterceptedLive as u8 => {
                    // This result has no PossessionEstablished wire event. Trust the
                    // committed live owner, not the shot outcome or restart side alone.
                    let Some(side) = self.committed_interception_side(blocker_roster_idx) else {
                        continue;
                    };
                    (self.state.possession_id, side as u8)
                }
                _ => continue,
            };
            let (command_side, side) = match side {
                0 => (CommandSide::Home, TeamSide::Home),
                1 => (CommandSide::Away, TeamSide::Away),
                _ => continue,
            };
            if self.policy_last_control_side == Some(command_side) {
                continue;
            }
            self.policy_last_control_side = Some(command_side);
            self.policy_control_boundary = true;
            self.policies
                .notify_bound(PolicyLifecycleNotice::ControlBoundary {
                    tick,
                    possession_id,
                    side,
                });
        }
    }
}
