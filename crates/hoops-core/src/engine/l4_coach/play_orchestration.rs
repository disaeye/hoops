//! L4 战术图推进、角色绑定缓存、持球承诺（HoldCommitment）、快攻通道与实时战术协调。

use crate::engine::{HoldCommitmentStatus, SimulationEngine};
use crate::execution_hooks;
use crate::intent_state::{HoldCommitment, IntentInterruptReason, PlayStatus};
use crate::model::FollowPlayTarget;
#[cfg(test)]
use crate::tactics::assign_playbook_roles;
use crate::{commands::PlayId, config_ir::*, enums::*, state::*};

/// Single-slot memo for the legacy `AssignRoles` binding. Public engine config
/// can be mutated in place between ticks, so identity/pointer keys are unsound.
/// The exact score matrix is the complete numerical input to the permutation
/// search; compare its bit patterns, priority order and slots with no hash
/// collisions, allocations, or assumptions about config immutability.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct RoleBindingMemo {
    key: Option<RoleMemoKey>,
    value: [u8; 5],
}

#[derive(Debug, PartialEq, Eq)]
struct RoleMemoKey {
    count: usize,
    priority: [u8; 5],
    slots: [u8; 5],
    scores: [[u64; 5]; 5],
}

impl RoleBindingMemo {
    pub(in crate::engine) fn get_or_compute(
        &mut self,
        playbook: &CompiledPlaybook,
        players: &[(u8, &CompiledPlayerSnapshot)],
    ) -> [u8; 5] {
        let count = players.len().min(5);
        let mut slots = [ROSTER_IDX_NONE; 5];
        for (slot, &(team_slot, _)) in slots.iter_mut().zip(players).take(count) {
            *slot = team_slot;
        }
        let scores = crate::tactics::playbook_role_scores(playbook, players);
        let full = RoleMemoKey {
            count,
            priority: playbook.role_priority,
            slots,
            scores: scores.map(|row| row.map(f64::to_bits)),
        };
        if self.key.as_ref() == Some(&full) {
            return self.value;
        }
        let value = crate::tactics::assign_playbook_roles_from_scores(playbook, players, &scores);
        self.key = Some(full);
        self.value = value;
        value
    }
}

impl SimulationEngine {
    /// The commitment stores the last accepted action's holder identity and tick
    /// directly in private engine continuation state. It ends when the evaluation
    /// interval elapses or when something the commitment cannot survive happens:
    /// the ball leaves this holder, the dribble is gathered, a real double-team
    /// arrives, or an outlet becomes genuinely open.
    /// Legitimate late-game clock management: leading in Q4/OT with <= 2:00 left and comfortable shot clock.
    pub(in crate::engine) fn is_late_game_clock_burn(
        &self,
        off_idx: usize,
        shot_clock_ds: u16,
    ) -> bool {
        let def_idx = 1 - off_idx;
        let score_diff = (self.state.team_states[off_idx].score_on_court as i32)
            - (self.state.team_states[def_idx].score_on_court as i32);
        self.state.quarter >= 4
            && score_diff > 0
            && self.state.game_clock_ds <= 1200
            && shot_clock_ds > 65
    }

    /// True when the active play is forming/executing an on-ball screen for `owner_r` and the screener is approaching.
    pub(in crate::engine) fn is_ball_screen_forming(&self, off_idx: usize, owner_r: u8) -> bool {
        if self.intent.play_status[off_idx].is_terminal()
            || !self.state.ball_in_frontcourt
            || self.state.transition_window_ds[off_idx] > 0
            || self.state.screen_ready_ticks[off_idx] > 0
            || self.state.play_screen_contact_ds[off_idx] > 0
        {
            return false;
        }
        let Some(owner_slot) = self.state.ball.owner_slot else {
            return false;
        };
        if usize::from(owner_slot) / 5 != off_idx {
            return false;
        }
        let owner_pos = usize::from(owner_slot) % 5;
        let handler_role = self.state.slot_bindings[off_idx].role_for_slot_or_default(owner_pos);
        let Some(phase) = self.active_play_phase(off_idx) else {
            return false;
        };
        let hp = &self.state.players[usize::from(owner_r)];
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        phase.actions.iter().enumerate().any(|(role, act)| {
            if act.0 != 2 {
                return false;
            }
            let tgt_role = usize::from(act.3).min(4);
            if tgt_role != handler_role {
                return false;
            }
            let Some(s_slot) = self.bound_role_slot(off_idx, role) else {
                return false;
            };
            let s_r = self.state.team_states[off_idx].active_lineup_slots[usize::from(s_slot)];
            if s_r == ROSTER_IDX_NONE || s_r == owner_r {
                return false;
            }
            let sp = &self.state.players[usize::from(s_r)];
            sp.x_m * attack_dir > 0.5 && libm::hypot(sp.x_m - hp.x_m, sp.y_m - hp.y_m) < 7.0
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn hold_commitment_interrupt_reason(
        &self,
        off_idx: usize,
        owner_r: u8,
        owner_slot: u8,
        dist_rim: f64,
        min_def_d: f64,
        in_backcourt_phase: bool,
        shot_clock_ds: u16,
    ) -> (HoldCommitmentStatus, Option<IntentInterruptReason>) {
        if !self.persistent_hold_semantics {
            return (HoldCommitmentStatus::None, None);
        }
        let Some(commitment) = self.intent.hold_commitments[off_idx] else {
            return (HoldCommitmentStatus::None, None);
        };
        if commitment.possession_id != self.state.possession_id
            || commitment.owner_slot != owner_slot
            || commitment.holder_roster != owner_r
        {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::HolderChanged),
            );
        }
        let clock_burn = self.is_late_game_clock_burn(off_idx, shot_clock_ds);
        let screen_forming = matches!(
            self.intent.play_status[off_idx],
            PlayStatus::Forming | PlayStatus::Executing
        ) && self.is_ball_screen_forming(off_idx, owner_r);
        let effective_interval = if clock_burn {
            u32::from(self.tunables.decision.hold_reeval_interval_ds).saturating_mul(2)
        } else {
            u32::from(self.tunables.decision.hold_reeval_interval_ds)
        };
        if self.state.sim_tick.saturating_sub(commitment.accepted_tick) >= effective_interval {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::HoldIntervalElapsed),
            );
        }
        // Objective opportunities, live ball screens, and clocks invalidate the commitment immediately.
        if shot_clock_ds <= 45 || self.state.ball.live_ball_03s_restricted {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::ShotClockUrgency),
            );
        }
        if self.state.game_clock_ds <= 35 {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::GameClockUrgency),
            );
        }
        if self.state.screen_ready_ticks[off_idx] == 1
            || self.state.play_screen_contact_ds[off_idx] == 1
        {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::ScreenReadyOrContact),
            );
        }
        if dist_rim <= 2.45 {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::OpenWindow),
            );
        }
        if self.state.ball.owner_slot != Some(owner_slot)
            || !matches!(
                self.state.ball.ball_state,
                BallState::Held | BallState::Dribble
            )
        {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::HolderChanged),
            );
        }
        let holder = &self.state.players[usize::from(owner_r)];
        if !matches!(
            holder.footwork.dribble_status,
            DribbleStatus::LiveTripleThreat | DribbleStatus::Dribbling
        ) || holder.action_state == PlayerActionState::PumpFake
            || holder.paint_timer_ds >= 16
        {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::DribbleGatheredOrPaint),
            );
        }
        // A real double-team ends the hold: the holder must read it again.
        let trapped = self
            .state
            .players
            .iter()
            .enumerate()
            .filter(|(idx, p)| {
                idx / 15 != off_idx
                    && p.on_court_slot.is_some()
                    && libm::hypot(p.x_m - holder.x_m, p.y_m - holder.y_m)
                        <= Self::HOLD_TRAP_RADIUS_M
            })
            .take(2)
            .count()
            >= 2;
        if trapped {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::DoubleTeamTrap),
            );
        }
        // Play lifecycle terminal transition releases stale hold unless legitimately burning late-game clock.
        if !clock_burn {
            match self.intent.play_status[off_idx] {
                PlayStatus::Completed => {
                    return (
                        HoldCommitmentStatus::Reevaluate,
                        Some(IntentInterruptReason::PlayCompleted),
                    );
                }
                PlayStatus::Broken => {
                    return (
                        HoldCommitmentStatus::Reevaluate,
                        Some(IntentInterruptReason::PlayBroken),
                    );
                }
                PlayStatus::Expired => {
                    return (
                        HoldCommitmentStatus::Reevaluate,
                        Some(IntentInterruptReason::PlayExpired),
                    );
                }
                _ => {}
            }
        }
        // Wide-open perimeter/paint window opening for a previously guarded handler interrupts hold
        // (unless burning clock or waiting for a forming screen).
        if !clock_burn
            && !screen_forming
            && !in_backcourt_phase
            && min_def_d >= 2.65
            && dist_rim <= 8.2
            && self.intent.hold_accepted_min_def_cm[off_idx] < 230
        {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::OpenWindow),
            );
        }
        // A newly opened outlet (not already open when Hold was accepted) interrupts Hold
        // (unless burning clock or waiting for a forming screen).
        if !clock_burn
            && !screen_forming
            && !self.intent.hold_accepted_open_outlet[off_idx]
            && self.has_open_hold_outlet(off_idx, owner_r)
        {
            return (
                HoldCommitmentStatus::Reevaluate,
                Some(IntentInterruptReason::OpenWindow),
            );
        }
        (HoldCommitmentStatus::Active, None)
    }

    #[cfg(test)]
    pub(in crate::engine) fn hold_commitment_status(
        &self,
        off_idx: usize,
        owner_r: u8,
        owner_slot: u8,
        dist_rim: f64,
        shot_clock_ds: u16,
    ) -> HoldCommitmentStatus {
        let holder = &self.state.players[usize::from(owner_r)];
        let def_idx = 1 - off_idx;
        let min_def_d = self.state.team_states[def_idx]
            .active_lineup_slots
            .iter()
            .copied()
            .filter(|&dr| dr != ROSTER_IDX_NONE)
            .map(|dr| {
                let dp = &self.state.players[usize::from(dr)];
                libm::hypot(dp.x_m - holder.x_m, dp.y_m - holder.y_m)
            })
            .fold(9.0_f64, f64::min);
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let in_backcourt_phase = !self.state.ball_in_frontcourt || (holder.x_m * attack_dir) < 0.9;
        self.hold_commitment_interrupt_reason(
            off_idx,
            owner_r,
            owner_slot,
            dist_rim,
            min_def_d,
            in_backcourt_phase,
            shot_clock_ds,
        )
        .0
    }

    pub(in crate::engine) fn reset_play_lifecycle(&mut self, off_idx: usize) {
        self.intent.play_status[off_idx] = PlayStatus::Forming;
        self.intent.pre_catch_scan[off_idx] = None;
    }

    pub(in crate::engine) fn mark_play_broken(&mut self, off_idx: usize) {
        self.intent.play_status[off_idx] = PlayStatus::Broken;
        self.intent.follow_play_carry[off_idx] = None;
        self.intent.pre_catch_scan[off_idx] = None;
    }

    /// Drive general `PlayStatus` lifecycle from objective basketball state.
    pub(in crate::engine) fn update_play_status(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
    ) {
        if self.state.game_phase != GamePhase::LiveBall {
            return;
        }
        if self.state.ball.ball_state == BallState::Loose {
            if matches!(
                self.intent.play_status[off_idx],
                PlayStatus::Executing | PlayStatus::AdvantageCreated
            ) {
                self.mark_play_broken(off_idx);
            }
            return;
        }
        if self.intent.play_status[off_idx].is_terminal() {
            self.intent.follow_play_carry[off_idx] = None;
            return;
        }
        if !self.state.ball_in_frontcourt || self.state.transition_window_ds[off_idx] > 0 {
            self.intent.play_status[off_idx] = PlayStatus::Forming;
            return;
        }
        let has_play_def = self.active_play_graph(off_idx).is_some()
            || self
                .playbooks
                .iter()
                .any(|p| p.play_id == self.state.active_play_id[off_idx]);
        if !has_play_def {
            self.mark_play_broken(off_idx);
            return;
        }
        // Check objective basketball advantage creation: screen contact, switch mismatch, deep paint penetration, or defensive collapse.
        let mut advantage = self.state.play_screen_contact_ds[off_idx] >= 1
            || self.screen_used_this_tick
            || self.intent.switch_iso[off_idx].ticks_left > 0;
        let handler_roster = self
            .state
            .ball
            .owner_slot
            .filter(|slot| usize::from(*slot) / 5 == off_idx)
            .map(|slot| self.state.team_states[off_idx].active_lineup_slots[usize::from(slot) % 5])
            .filter(|&r| r != ROSTER_IDX_NONE);
        if !advantage {
            if let Some(hr) = handler_roster {
                let hp = &self.state.players[usize::from(hr)];
                let dist_rim = self.geom.dist_to_rim(hp.x_m, hp.y_m, attack_dir);
                if dist_rim <= 3.2 {
                    advantage = true;
                } else {
                    let mut d1 = 9.0_f64;
                    let mut d2 = 9.0_f64;
                    for &dr in &self.state.team_states[def_idx].active_lineup_slots {
                        if dr != ROSTER_IDX_NONE {
                            let dp = &self.state.players[usize::from(dr)];
                            let d = libm::hypot(dp.x_m - hp.x_m, dp.y_m - hp.y_m);
                            if d < d1 {
                                d2 = d1;
                                d1 = d;
                            } else if d < d2 {
                                d2 = d;
                            }
                        }
                    }
                    if d2 <= 1.85 {
                        advantage = true;
                    }
                }
            }
        }
        if advantage {
            self.intent.play_status[off_idx] = PlayStatus::AdvantageCreated;
            return;
        }
        let initial_phase_idx = self
            .active_play_graph(off_idx)
            .map_or(0, |g| g.initial_node);
        let in_initial_phase = self.state.play_phase_idx[off_idx] == initial_phase_idx;
        let screen_forming =
            handler_roster.is_some_and(|hr| self.is_ball_screen_forming(off_idx, hr));
        if in_initial_phase && (self.state.play_phase_elapsed_ds[off_idx] < 6 || screen_forming) {
            self.intent.play_status[off_idx] = PlayStatus::Forming;
        } else if self.intent.play_status[off_idx] == PlayStatus::Forming {
            self.intent.play_status[off_idx] = PlayStatus::Executing;
        }
    }

    pub(in crate::engine) fn record_hold_commitment(
        &mut self,
        off_idx: usize,
        owner_slot: u8,
        holder_roster: u8,
    ) {
        if !self.persistent_hold_semantics {
            return;
        }
        let holder = &self.state.players[usize::from(holder_roster)];
        let def_idx = 1 - off_idx;
        let min_def_d = self.state.team_states[def_idx]
            .active_lineup_slots
            .iter()
            .copied()
            .filter(|&dr| dr != ROSTER_IDX_NONE)
            .map(|dr| {
                let dp = &self.state.players[usize::from(dr)];
                libm::hypot(dp.x_m - holder.x_m, dp.y_m - holder.y_m)
            })
            .fold(9.0_f64, f64::min);
        self.intent.hold_accepted_min_def_cm[off_idx] =
            (min_def_d * 100.0).round().clamp(0.0, f64::from(u16::MAX)) as u16;
        self.intent.hold_accepted_open_outlet[off_idx] =
            self.has_open_hold_outlet(off_idx, holder_roster);
        self.intent.hold_commitments[off_idx] = Some(HoldCommitment {
            possession_id: self.state.possession_id,
            owner_slot,
            holder_roster,
            accepted_tick: self.state.sim_tick,
        });
    }

    fn has_open_hold_outlet(&self, off_idx: usize, owner_r: u8) -> bool {
        let holder = &self.state.players[usize::from(owner_r)];
        self.state
            .players
            .iter()
            .enumerate()
            .any(|(idx, teammate)| {
                idx / 15 == off_idx
                    && teammate.on_court_slot.is_some()
                    && idx != usize::from(owner_r)
                    && libm::hypot(teammate.x_m - holder.x_m, teammate.y_m - holder.y_m)
                        <= Self::HOLD_OUTLET_RANGE_M
                    && !self
                        .state
                        .players
                        .iter()
                        .enumerate()
                        .any(|(didx, defender)| {
                            didx / 15 != off_idx
                                && defender.on_court_slot.is_some()
                                && libm::hypot(
                                    defender.x_m - teammate.x_m,
                                    defender.y_m - teammate.y_m,
                                ) < Self::HOLD_OUTLET_COVER_M
                        })
            })
    }

    pub(in crate::engine) fn clear_hold_commitment(&mut self, off_idx: usize) {
        self.intent.hold_commitments[off_idx] = None;
        self.intent.hold_accepted_min_def_cm[off_idx] = 0;
        self.intent.hold_accepted_open_outlet[off_idx] = false;
    }

    pub(in crate::engine) fn clear_follow_play_carry(&mut self, off_idx: usize) {
        self.intent.follow_play_carry[off_idx] = None;
    }

    pub(in crate::engine) fn set_follow_play_carry(
        &mut self,
        off_idx: usize,
        target: FollowPlayTarget,
    ) {
        self.intent.follow_play_carry[off_idx] = Some((target, self.state.sim_tick));
    }

    pub(in crate::engine) fn follow_play_carry_is_active(
        &self,
        side: usize,
        target: FollowPlayTarget,
    ) -> bool {
        let owner_slot = self.state.ball.owner_slot.filter(|slot| {
            usize::from(*slot) / 5 == side
                && usize::from(*slot) % 5 == usize::from(target.handler_role)
        });
        let owner = owner_slot
            .and_then(|slot| {
                self.state.team_states[side]
                    .active_lineup_slots
                    .get(usize::from(slot) % 5)
            })
            .copied()
            .filter(|&roster| roster != ROSTER_IDX_NONE);
        let handler_can_continue = owner.is_some_and(|roster| {
            self.holder_can_choose_follow_play(side, usize::from(target.handler_role), roster)
        });
        let same_task =
            if let Some(graph) = self.active_play_graph(side) {
                graph
                    .nodes
                    .iter()
                    .find(|node| node.node_id == target.phase_idx)
                    .is_some_and(|node| {
                        node.actions
                            .get(usize::from(target.handler_role))
                            .is_some_and(|action| {
                                action.action_kind as u8 == target.handler_action_kind
                            })
                            && node.actions.get(usize::from(target.task_role)).is_some_and(
                                |action| action.action_kind as u8 == target.task_action_kind,
                            )
                    })
            } else {
                self.current_legacy_play(side)
                    .and_then(|play| play.phases.get(usize::from(target.phase_idx)))
                    .is_some_and(|phase| {
                        phase
                            .actions
                            .get(usize::from(target.handler_role))
                            .is_some_and(|action| action.0 == target.handler_action_kind)
                            && phase
                                .actions
                                .get(usize::from(target.task_role))
                                .is_some_and(|action| action.0 == target.task_action_kind)
                    })
            };
        same_task
            && handler_can_continue
            && target.play_id == self.state.active_play_id[side]
            && target.phase_idx == self.state.play_phase_idx[side]
            && self.state.game_phase == GamePhase::LiveBall
            && self.state.ball_in_frontcourt
            && self.state.transition_window_ds[side] == 0
    }

    /// The dynamic fast-break lane target of every lineup position. This is
    /// the public read of the five-lane transition assignment.
    pub fn transition_lane_targets(&self, off_idx: usize) -> [(f64, f64); 5] {
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let handler = self.state.ball.owner_slot.or(self
            .state
            .ball
            .pass_ctx
            .map(|pass| pass.passer_slot.raw()));
        let handler_pos_idx = handler
            .filter(|slot| usize::from(*slot) / 5 == off_idx)
            .map_or(0, |slot| usize::from(slot) % 5);
        let handler_y = self
            .state
            .players
            .get(usize::from(
                self.state.team_states[off_idx].active_lineup_slots[handler_pos_idx],
            ))
            .map_or(0.0, |p| p.y_m);
        let mut lanes = [(0.0, 0.0); 5];
        for (pos, lane_target) in lanes.iter_mut().enumerate() {
            *lane_target = self.transition_lane_target(
                off_idx,
                pos,
                handler_pos_idx,
                handler_y,
                attack_dir,
                rim_xy,
            );
        }
        lanes
    }

    pub(in crate::engine) fn active_play_graph(
        &self,
        off_idx: usize,
    ) -> Option<&CompiledPlaybookGraphV2> {
        let play_id = self.state.active_play_id[off_idx];
        self.playbook_graphs
            .iter()
            .find(|graph| graph.play_id == play_id)
    }

    pub(in crate::engine) fn active_play_graph_node(
        &self,
        off_idx: usize,
    ) -> Option<&CompiledPlayNodeV2> {
        if self.intent.play_status[off_idx].is_terminal() {
            return None;
        }
        let node_id = self.state.play_phase_idx[off_idx];
        self.active_play_graph(off_idx)?
            .nodes
            .iter()
            .find(|node| node.node_id == node_id)
    }

    pub(in crate::engine) fn active_play_graph_action(
        &self,
        off_idx: usize,
        player_pos: usize,
    ) -> Option<CompiledActionV2> {
        let role_idx = self.state.slot_bindings[off_idx].role_for_slot_or_default(player_pos);
        self.active_play_graph_node(off_idx)
            .map(|node| node.actions[role_idx])
    }

    pub(in crate::engine) fn active_play_phase(&self, off_idx: usize) -> Option<CompiledPlayPhase> {
        if self.intent.play_status[off_idx].is_terminal() {
            return None;
        }
        if let Some(node) = self.active_play_graph_node(off_idx) {
            return Some(CompiledPlayPhase {
                base_epv: 1.0,
                max_duration_ds: node.max_duration_ds,
                exit_trigger_kind: PhaseExitTriggerKind::TimerFallbackOnly,
                exit_target_role: 0,
                exit_fallback_ds: node.max_duration_ds,
                actions: node.actions.map(CompiledActionV2::as_legacy_action),
            });
        }
        let play_id = self.state.active_play_id[off_idx];
        let play = self.playbooks.iter().find(|play| play.play_id == play_id)?;
        let phase_index = usize::from(self.state.play_phase_idx[off_idx])
            .min(play.phases.len().saturating_sub(1));
        play.phases.get(phase_index).copied()
    }

    /// Locate the live on-ball screen of a graph node. The ball handler's
    /// playbook role is the role bound to the handler's lineup position, so a
    /// screen whose `target_role` is that role is the ball screen; the role
    /// performing the screen supplies the screener position.
    pub(in crate::engine) fn graph_screen_positions(
        &self,
        off_idx: usize,
        node: &CompiledPlayNodeV2,
    ) -> Option<((f64, f64), (f64, f64))> {
        let owner_slot = self.state.ball.owner_slot?;
        if usize::from(owner_slot) / 5 != off_idx {
            return None;
        }
        let handler_pos = usize::from(owner_slot) % 5;
        let handler_r = self.state.team_states[off_idx].active_lineup_slots[handler_pos];
        if handler_r == ROSTER_IDX_NONE {
            return None;
        }
        let handler_role = self.state.slot_bindings[off_idx].role_for_slot(handler_pos)?;
        let handler = &self.state.players[usize::from(handler_r)];
        for (role, action) in node.actions.iter().enumerate() {
            if !matches!(
                action.action_kind,
                PlayActionKindV2::SetScreen
                    | PlayActionKindV2::GhostScreen
                    | PlayActionKindV2::GortatSeal
            ) {
                continue;
            }
            if usize::from(action.target_role).min(4) != handler_role {
                continue;
            }
            // An unassigned role has no screener on court: this screen edge cannot
            // be evaluated, so skip it instead of indexing past the lineup.
            let Some(screen_pos) = self.state.slot_bindings[off_idx].slot_for_role(role) else {
                continue;
            };
            let screen_r = self.state.team_states[off_idx].active_lineup_slots[screen_pos];
            if screen_r == ROSTER_IDX_NONE {
                continue;
            }
            let screen = &self.state.players[usize::from(screen_r)];
            return Some(((handler.x_m, handler.y_m), (screen.x_m, screen.y_m)));
        }
        None
    }

    /// The lineup slot bound to a playbook role, or `None` when that role is
    /// unassigned (`0xFF`). Short-handed lineups legitimately leave roles open,
    /// so every consumer must skip them rather than index past the lineup or
    /// fold them onto another slot.
    pub(in crate::engine) fn bound_role_slot(&self, off_idx: usize, role: usize) -> Option<u8> {
        self.state.slot_bindings[off_idx]
            .slot_for_role(role)
            .map(|slot| slot as u8)
    }

    pub(in crate::engine) fn graph_condition_matches(
        &self,
        off_idx: usize,
        def_idx: usize,
        node: &CompiledPlayNodeV2,
        condition: PlayEdgeConditionV2,
        elapsed_ds: u16,
    ) -> bool {
        match condition {
            PlayEdgeConditionV2::Always => true,
            PlayEdgeConditionV2::AfterDs { ds } => elapsed_ds >= ds,
            PlayEdgeConditionV2::ScreenReady => self.state.screen_ready_ticks[off_idx] >= 2,
            PlayEdgeConditionV2::PassCompletedToRole { role } => {
                // An unassigned role has no receiver, so the edge cannot be met.
                let Some(target_slot) = self.bound_role_slot(off_idx, usize::from(role)) else {
                    return false;
                };
                let target_pos = usize::from(target_slot);
                let owner_matches = self.state.ball.owner_slot.is_some_and(|slot| {
                    usize::from(slot) / 5 == off_idx && usize::from(slot) % 5 == target_pos
                });
                owner_matches
                    && self.state.ball.last_pass_completed_tick != 0
                    && self
                        .state
                        .sim_tick
                        .saturating_sub(self.state.ball.last_pass_completed_tick)
                        <= 1
            }
            PlayEdgeConditionV2::ObservedCoverage { coverage } => {
                let Some((handler, screen)) = self.graph_screen_positions(off_idx, node) else {
                    return false;
                };
                let defenders = core::array::from_fn(|position| {
                    let roster = self.state.team_states[def_idx].active_lineup_slots[position];
                    (roster != ROSTER_IDX_NONE).then(|| {
                        let player = &self.state.players[usize::from(roster)];
                        (player.x_m, player.y_m)
                    })
                });
                crate::tactics::observe_pnr_coverage(
                    handler,
                    screen,
                    &defenders,
                    crate::rules::attack_direction(self.state.quarter, off_idx),
                ) == Some(coverage)
            }
            PlayEdgeConditionV2::TargetAdvantage {
                role,
                min_separation_m,
            } => {
                // An unassigned role has no target player, so the edge cannot be met.
                let Some(target_slot) = self.bound_role_slot(off_idx, usize::from(role)) else {
                    return false;
                };
                let target_pos = usize::from(target_slot);
                let roster = self.state.team_states[off_idx].active_lineup_slots[target_pos];
                if roster == ROSTER_IDX_NONE {
                    return false;
                }
                let target = &self.state.players[usize::from(roster)];
                self.state.team_states[def_idx]
                    .active_lineup_slots
                    .iter()
                    .copied()
                    .filter(|&defender| defender != ROSTER_IDX_NONE)
                    .map(|defender| {
                        let player = &self.state.players[usize::from(defender)];
                        libm::hypot(player.x_m - target.x_m, player.y_m - target.y_m)
                    })
                    .fold(f64::INFINITY, f64::min)
                    >= min_separation_m
            }
            PlayEdgeConditionV2::DefenderOverplaysScreen {
                side_tag,
                min_cosine,
            } => {
                let Some((handler, screen)) = self.graph_screen_positions(off_idx, node) else {
                    return false;
                };
                if side_tag != 0
                    && ((side_tag == 1 && screen.1 < handler.1)
                        || (side_tag == 2 && screen.1 >= handler.1))
                {
                    return false;
                }
                let screen_vec = (screen.0 - handler.0, screen.1 - handler.1);
                let screen_len = libm::hypot(screen_vec.0, screen_vec.1);
                if screen_len <= 1.0e-6 {
                    return false;
                }
                let nearest = self.state.team_states[def_idx]
                    .active_lineup_slots
                    .iter()
                    .copied()
                    .filter(|&defender| defender != ROSTER_IDX_NONE)
                    .map(|defender| {
                        let player = &self.state.players[usize::from(defender)];
                        (
                            libm::hypot(player.x_m - handler.0, player.y_m - handler.1),
                            player.x_m,
                            player.y_m,
                        )
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                let Some((distance, defender_x, defender_y)) = nearest else {
                    return false;
                };
                if distance <= 1.0e-6 {
                    return false;
                }
                let projection = ((defender_x - handler.0) * screen_vec.0
                    + (defender_y - handler.1) * screen_vec.1)
                    / (distance * screen_len);
                projection >= min_cosine
            }
        }
    }

    pub(in crate::engine) fn advance_playbook_graph(
        &mut self,
        off_idx: usize,
        def_idx: usize,
    ) -> Option<(u8, bool)> {
        let node_id = self.state.play_phase_idx[off_idx];
        let elapsed = self.state.play_phase_elapsed_ds[off_idx];
        let observation = self.team_policy_observation(off_idx);
        let graph = self.active_play_graph(off_idx)?;
        let node = graph.nodes.iter().find(|node| node.node_id == node_id)?;
        let mut next = None;
        let mut candidates = Vec::new();
        for edge in graph.edges.iter().filter(|edge| edge.from_node == node_id) {
            if self.graph_condition_matches(off_idx, def_idx, node, edge.condition, elapsed) {
                if next.is_none_or(|(priority, _)| edge.priority < priority) {
                    next = Some((edge.priority, edge.to_node));
                }
                if !candidates.contains(&edge.to_node) {
                    candidates.push(edge.to_node);
                }
            }
        }
        let fallback = (elapsed >= node.max_duration_ds)
            .then_some(node.fallback_node)
            .flatten();
        if next.is_none() {
            candidates.extend(fallback);
        }
        let default_target = next.map(|(_, target)| target).or(fallback);
        if default_target.is_none() && elapsed >= node.max_duration_ds {
            let new_status = if self.intent.play_status[off_idx] == PlayStatus::AdvantageCreated {
                PlayStatus::Completed
            } else {
                PlayStatus::Expired
            };
            self.intent.play_status[off_idx] = new_status;
            self.intent.follow_play_carry[off_idx] = None;
            return None;
        }
        let has_custom_play_call = self
            .decision_router
            .has_custom_provider(observation.side, crate::decision::DecisionKind::PlayCall);
        if candidates.len() > 1
            && self
                .decision_router
                .should_invoke(observation.side, crate::decision::DecisionKind::PlayCall)
        {
            let legal: Vec<crate::decision::LegalAction> = candidates
                .iter()
                .enumerate()
                .map(|(i, target)| {
                    let tid = format!("node_{}", target);
                    let score = if Some(*target) == default_target {
                        1.0
                    } else {
                        0.5 - (i as f64) * 0.01
                    };
                    crate::decision::LegalAction {
                        id: tid.clone(),
                        label: tid,
                        description: format!("Advance playbook graph to node {}", target),
                        code_score: Some(score),
                    }
                })
                .collect();
            let mut rng = || 0.5;
            if let Some(chosen_id) = self.invoke_decision(
                off_idx,
                crate::decision::DecisionKind::PlayCall,
                None,
                "Choose the next playbook branch node.",
                legal,
                std::collections::BTreeMap::new(),
                &mut rng,
            ) {
                if has_custom_play_call {
                    if let Some(&target) = candidates
                        .iter()
                        .find(|t| format!("node_{}", t) == chosen_id)
                    {
                        return Some((target, false));
                    }
                }
            }
        }
        let policy = self
            .policies
            .at::<execution_hooks::AdvancePlay>(observation.side);
        let proposed = execution_hooks::decide_without_rng(
            policy,
            &observation,
            &candidates,
            &default_target,
            |target| *target,
            |target| candidates.contains(target),
        );
        self.accept_policy::<execution_hooks::AdvancePlay>(off_idx, proposed)
            .map(|target| (target, false))
    }

    pub(in crate::engine) fn set_graph_initial_node(&mut self, off_idx: usize, play_id: PlayId) {
        if let Some(graph) = self
            .playbook_graphs
            .iter()
            .find(|graph| graph.play_id == play_id)
        {
            self.state.play_phase_idx[off_idx] = graph.initial_node;
            self.state.play_phase_elapsed_ds[off_idx] = 0;
        }
    }

    pub(in crate::engine) fn advance_legacy_playbook_phase(
        &mut self,
        off_idx: usize,
        def_idx: usize,
    ) -> Option<(u8, bool)> {
        let playbook = self
            .playbooks
            .iter()
            .find(|playbook| playbook.play_id == self.state.active_play_id[off_idx])?;
        let phase_index = usize::from(self.state.play_phase_idx[off_idx])
            .min(playbook.phases.len().saturating_sub(1));
        let phase = playbook.phases.get(phase_index).copied()?;
        let phase_count = playbook.phases.len();
        let allow_mirror = playbook.allow_mirror;
        let elapsed = self.state.play_phase_elapsed_ds[off_idx];
        let fallback = phase.exit_fallback_ds.max(8).min(phase.max_duration_ds);
        let target_role = usize::from(phase.exit_target_role).min(4);
        // A short-handed lineup can leave this phase's target role unassigned.
        // The exit conditions that need a target player then cannot be met, and
        // the phase falls through to its timer instead of indexing past the lineup.
        let target_pos = self.bound_role_slot(off_idx, target_role).map(usize::from);
        let owner_pos = self.state.ball.owner_slot.map(|slot| usize::from(slot) % 5);
        let ball_entered_target =
            elapsed >= 3 && target_pos.is_some_and(|pos| owner_pos == Some(pos));
        let screen_done = elapsed >= 5 && self.state.play_screen_contact_ds[off_idx] >= 1;
        let advantage_created = elapsed >= 8
            && target_pos
                .map(|pos| self.state.team_states[off_idx].active_lineup_slots[pos])
                .filter(|&roster| roster != ROSTER_IDX_NONE)
                .is_some_and(|target_roster| {
                    let target = &self.state.players[usize::from(target_roster)];
                    self.state.team_states[def_idx]
                        .active_lineup_slots
                        .iter()
                        .copied()
                        .filter(|&roster| roster != ROSTER_IDX_NONE)
                        .map(|roster| {
                            let defender = &self.state.players[usize::from(roster)];
                            libm::hypot(defender.x_m - target.x_m, defender.y_m - target.y_m)
                        })
                        .fold(f64::INFINITY, f64::min)
                        >= 2.25
                });
        let screen_active_now = self.state.screen_ready_ticks[off_idx] > 0;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let screen_approaching = phase.exit_trigger_kind == PhaseExitTriggerKind::OnScreenContact
            && owner_pos.is_some_and(|h_pos| {
                let h_r = self.state.team_states[off_idx].active_lineup_slots[h_pos];
                if h_r == ROSTER_IDX_NONE {
                    return false;
                }
                let hp = &self.state.players[usize::from(h_r)];
                phase.actions.iter().enumerate().any(|(role, act)| {
                    if act.0 != 2 {
                        return false;
                    }
                    let tgt_role = usize::from(act.3).min(4);
                    if self
                        .bound_role_slot(off_idx, tgt_role)
                        .is_none_or(|t_slot| usize::from(t_slot) != h_pos)
                    {
                        return false;
                    }
                    let Some(s_slot) = self.bound_role_slot(off_idx, role) else {
                        return false;
                    };
                    let s_r =
                        self.state.team_states[off_idx].active_lineup_slots[usize::from(s_slot)];
                    if s_r == ROSTER_IDX_NONE || s_r == h_r {
                        return false;
                    }
                    let sp = &self.state.players[usize::from(s_r)];
                    sp.x_m * attack_dir > 0.5 && libm::hypot(sp.x_m - hp.x_m, sp.y_m - hp.y_m) < 7.0
                })
            });
        let effective_max_ds = if phase.exit_trigger_kind == PhaseExitTriggerKind::OnScreenContact
            && (screen_active_now || screen_approaching)
        {
            phase.max_duration_ds.max(46)
        } else {
            phase.max_duration_ds
        };
        let should_advance = elapsed >= effective_max_ds
            || match phase.exit_trigger_kind {
                PhaseExitTriggerKind::OnScreenContact => {
                    screen_done
                        || (!screen_active_now && !screen_approaching && elapsed >= fallback)
                }
                PhaseExitTriggerKind::OnPassCompleted => ball_entered_target || elapsed >= fallback,
                PhaseExitTriggerKind::OnPlayerReachedAnchor => {
                    advantage_created || elapsed >= fallback
                }
                PhaseExitTriggerKind::TimerFallbackOnly => elapsed >= fallback,
            };
        if !should_advance {
            return None;
        }
        let is_final_phase = phase_index + 1 >= phase_count;
        if is_final_phase {
            let objective_completed = match phase.exit_trigger_kind {
                PhaseExitTriggerKind::OnScreenContact => screen_done,
                PhaseExitTriggerKind::OnPassCompleted => ball_entered_target,
                PhaseExitTriggerKind::OnPlayerReachedAnchor => advantage_created,
                PhaseExitTriggerKind::TimerFallbackOnly => false,
            };
            self.intent.play_status[off_idx] = if objective_completed
                || self.intent.play_status[off_idx] == PlayStatus::AdvantageCreated
            {
                PlayStatus::Completed
            } else {
                PlayStatus::Expired
            };
            self.intent.follow_play_carry[off_idx] = None;
            return None;
        }
        let looping = false;
        let next = (phase_index + 1) as u8;
        let observation = self.team_policy_observation(off_idx);
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::AdvancePlay>(observation.side),
            &observation,
            &[next],
            &next,
            |next| Some(*next),
            |target| *target == next,
        );
        let target = self
            .accept_policy::<execution_hooks::AdvancePlay>(off_idx, proposed)
            .or_else(|| (elapsed >= phase.max_duration_ds).then_some(next));
        target.map(|target| (target, looping && allow_mirror))
    }

    pub(in crate::engine) fn commit_pending_play_phase(&mut self, off_idx: usize) {
        let Some((to_phase, mirror, from_phase)) = self.pending_play_phase[off_idx].take() else {
            return;
        };
        // Commit the selected node only after this tick's old-phase contact and
        // movement facts have been observed. The handoff policy then reads the
        // newly committed node, while the old contact cannot be observed again.
        self.state.play_phase_idx[off_idx] = to_phase;
        if mirror {
            self.state.play_mirrored[off_idx] = !self.state.play_mirrored[off_idx];
        }
        if from_phase != to_phase {
            self.record_play_handoff(off_idx, from_phase, to_phase);
        }
        self.reset_play_phase_runtime(off_idx);
    }

    pub(in crate::engine) fn reset_play_phase_runtime(&mut self, off_idx: usize) {
        self.state.play_phase_elapsed_ds[off_idx] = 0;
        self.state.play_screen_contact_ds[off_idx] = 0;
        self.state.screen_ready_ticks[off_idx] = 0;
        self.state.pnr_read_branch[off_idx] = 0;
    }

    pub(in crate::engine) fn step_live_tactical_coordinator(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        attack_dir: f64,
    ) {
        self.tick_transition_window(off_idx);
        if self.state.xout_timer_ds[def_idx] > 0 {
            let ball_exited_xout = matches!(
                self.state.ball.ball_state,
                BallState::ShotFlight | BallState::Loose | BallState::Dead
            );
            let pass_left_perimeter = self.state.ball.ball_state == BallState::PassFlight
                && self.state.ball.pass_ctx.is_some_and(|pass| {
                    let tgt_rim_d = self.geom.dist_to_rim(
                        pass.target_pos_m[0],
                        pass.target_pos_m[1],
                        attack_dir,
                    );
                    tgt_rim_d <= 5.6 || pass.target_pos_m[1].abs() <= 3.0
                });
            let rotator_arrived = matches!(self.state.ball.ball_state, BallState::Held | BallState::Dribble)
                && self.state.xout_rotator_slot[def_idx]
                    .filter(|slot| slot.team_index() == def_idx)
                    .and_then(|slot| {
                        let r = self.state.team_states[def_idx].active_lineup_slots
                            [slot.lineup_pos()];
                        (r != ROSTER_IDX_NONE).then(|| &self.state.players[usize::from(r)])
                    })
                    .is_some_and(|rp| {
                        libm::hypot(
                            rp.x_m - self.state.ball.position_m[0],
                            rp.y_m - self.state.ball.position_m[1],
                        ) <= 1.15
                    });
            if ball_exited_xout || pass_left_perimeter || rotator_arrived {
                self.state.xout_timer_ds[def_idx] = 0;
                self.state.xout_rotator_slot[def_idx] = None;
            } else {
                self.state.xout_timer_ds[def_idx] -= 1;
                if self.state.xout_timer_ds[def_idx] == 0 {
                    self.state.xout_rotator_slot[def_idx] = None;
                }
            }
        }
        for p_pos in 0..5 {
            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if r != ROSTER_IDX_NONE {
                let p = &mut self.state.players[r as usize];
                if p.offball_cut_timer_ds > 0 {
                    p.offball_cut_timer_ds -= 1;
                    if p.offball_cut_timer_ds == 0 {
                        p.offball_cut_kind = 0;
                    }
                }
            }
        }

        let fallback_snapshot = &self.teams[off_idx].players[0];
        let mut active_off_snaps = [(ROSTER_IDX_NONE, fallback_snapshot); 5];
        let mut active_off_snap_count = 0usize;
        for p_pos in 0..5 {
            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if r != ROSTER_IDX_NONE {
                let rank = (r as usize).saturating_sub(off_idx * 15);
                if let Some(pl) = self.teams[off_idx].players.get(rank) {
                    active_off_snaps[active_off_snap_count] = (p_pos as u8, pl);
                    active_off_snap_count += 1;
                }
            }
        }
        let active_playbook_idx = self
            .playbooks
            .iter()
            .position(|play| play.play_id == self.state.active_play_id[off_idx]);
        if let Some(playbook_idx) = active_playbook_idx {
            let playbook = &self.playbooks[playbook_idx];
            let active = &active_off_snaps[..active_off_snap_count];
            let observation = self.team_policy_observation(off_idx);
            let policy = self
                .policies
                .at::<execution_hooks::AssignRoles>(observation.side);
            let memo = &mut self.role_binding_memo;
            let proposed = execution_hooks::decide_without_rng(
                policy,
                &observation,
                &[],
                &(playbook, active),
                |&(play, players)| Some(memo.get_or_compute(play, players)),
                |roles| {
                    execution_hooks::valid_role_assignment(
                        roles,
                        &observation.lineup,
                        &playbook.role_priority,
                    )
                },
            );
            if let Some(roles) =
                self.accept_policy::<execution_hooks::AssignRoles>(off_idx, proposed)
            {
                self.state.slot_bindings[off_idx] = RoleBindings::from_raw_slots(roles);
            }
        }
        if active_playbook_idx.is_some()
            && self.state.ball_in_frontcourt
            && self.state.transition_window_ds[off_idx] > 0
            && (self.state.ball.position_m[0] * attack_dir) > 4.0
        {
            let front_count = (0..5)
                .filter(|&p_pos| {
                    let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
                    r != ROSTER_IDX_NONE && (self.state.players[r as usize].x_m * attack_dir) > 1.5
                })
                .count();
            if self.state.ball.owner_slot.is_some() {
                let observation = execution_hooks::TransitionObservation {
                    team: self.team_policy_observation(off_idx),
                    remaining_ds: self.state.transition_window_ds[off_idx],
                    frontcourt_players: front_count as u8,
                    defenders_ahead_of_ball: self.state.team_states[def_idx]
                        .active_lineup_slots
                        .iter()
                        .filter(|&&roster| {
                            roster != ROSTER_IDX_NONE
                                && self.state.players[usize::from(roster)].x_m * attack_dir
                                    > self.state.ball.position_m[0] * attack_dir + 0.25
                        })
                        .count() as u8,
                    nearest_defender_m: self.state.team_states[def_idx]
                        .active_lineup_slots
                        .iter()
                        .filter(|&&roster| roster != ROSTER_IDX_NONE)
                        .map(|&roster| {
                            let handler = usize::from(
                                self.state.ball.owner_slot.unwrap_or((off_idx * 5) as u8),
                            );
                            let hp = &self.state.players[usize::from(
                                self.state.team_states[off_idx].active_lineup_slots[handler % 5],
                            )];
                            let dp = &self.state.players[usize::from(roster)];
                            libm::hypot(hp.x_m - dp.x_m, hp.y_m - dp.y_m)
                        })
                        .fold(f64::INFINITY, f64::min),
                };
                let proposed = execution_hooks::decide_without_rng(
                    self.policies
                        .at::<execution_hooks::EndTransition>(observation.team.side),
                    &observation,
                    &[false, true],
                    &front_count,
                    |&count| Some(count >= 4),
                    |_| true,
                );
                let mut decision = if execution_hooks::should_end_transition(&observation) {
                    Some(true)
                } else {
                    self.accept_policy::<execution_hooks::EndTransition>(off_idx, proposed)
                };
                let has_custom_play_call = self.decision_router.has_custom_provider(
                    observation.team.side,
                    crate::decision::DecisionKind::PlayCall,
                );
                if !execution_hooks::should_end_transition(&observation)
                    && self.state.possession_tick.is_multiple_of(10)
                    && self.decision_router.should_invoke(
                        observation.team.side,
                        crate::decision::DecisionKind::PlayCall,
                    )
                {
                    let mut tctx = std::collections::BTreeMap::new();
                    tctx.insert("situation".to_string(), "transition_pace".to_string());
                    tctx.insert("frontcourt_defenders".to_string(), front_count.to_string());
                    tctx.insert(
                        "transition_window_ds".to_string(),
                        self.state.transition_window_ds[off_idx].to_string(),
                    );
                    let default_end = decision == Some(true);
                    let legal = vec![
                        crate::decision::LegalAction {
                            id: "push_transition".to_string(),
                            label: "Push Transition".to_string(),
                            description: "Keep pushing fast-break pace before defense sets"
                                .to_string(),
                            code_score: Some(if default_end { 0.35 } else { 0.85 }),
                        },
                        crate::decision::LegalAction {
                            id: "set_halfcourt_offense".to_string(),
                            label: "Set Halfcourt Offense".to_string(),
                            description: "Pull out of transition and organize a halfcourt set"
                                .to_string(),
                            code_score: Some(if default_end { 0.85 } else { 0.35 }),
                        },
                    ];
                    let mut rng = || 0.5;
                    if let Some(chosen_id) = self.invoke_decision(
                                off_idx,
                                crate::decision::DecisionKind::PlayCall,
                                None,
                                "Decide whether to keep pushing transition or pull out into halfcourt offense.",
                                legal,
                                tctx,
                                &mut rng,
                            ) {
                                if has_custom_play_call {
                                    decision = Some(chosen_id == "set_halfcourt_offense");
                                }
                            }
                }
                if decision == Some(true) {
                    self.state.transition_window_ds[off_idx] = 0;
                    self.release_transition_plan(off_idx);
                }
            }
        }
        self.update_play_status(off_idx, def_idx, attack_dir);
        if active_playbook_idx.is_some()
            && self.state.ball_in_frontcourt
            && !self.intent.play_status[off_idx].is_terminal()
            && self.state.transition_window_ds[off_idx] == 0
            && self.state.ball.owner_slot.is_some_and(|slot| {
                let pos = usize::from(slot);
                pos / 5 == off_idx
                    && self
                        .state
                        .players
                        .get(usize::from(
                            self.state.team_states[off_idx].active_lineup_slots[pos % 5],
                        ))
                        .is_some_and(|p| p.x_m * attack_dir >= 2.2)
            })
        {
            self.state.play_phase_elapsed_ds[off_idx] =
                self.state.play_phase_elapsed_ds[off_idx].saturating_add(1);
            let before = self.state.play_phase_idx[off_idx];
            let pending_phase = if self.active_play_graph(off_idx).is_some() {
                self.advance_playbook_graph(off_idx, def_idx)
            } else {
                self.advance_legacy_playbook_phase(off_idx, def_idx)
            };
            // Keep the old phase live through this tick's kinematics, CCD,
            // screen observation and strict-policy consumption. The new
            // node is committed only after those facts have been observed.
            if let Some((after, mirror)) = pending_phase {
                self.pending_play_phase[off_idx] = Some((after, mirror, before));
            }
        }
    }

    pub(in crate::engine) fn tick_transition_window(&mut self, off_idx: usize) {
        let timer = &mut self.state.transition_window_ds[off_idx];
        *timer = timer.saturating_sub(1);
        if *timer == 0 {
            self.release_transition_plan(off_idx);
        }
    }

    pub(in crate::engine) fn release_transition_plan(&mut self, off_idx: usize) {
        let Some(plan) = self
            .state
            .transition_lanes
            .filter(|plan| usize::from(plan.side) == off_idx)
        else {
            return;
        };
        self.state.transition_lanes = None;
        if let Some(strict) = self.intent.strict_policy.as_mut() {
            for (slot, &roster) in plan.lineup.iter().enumerate() {
                if roster == ROSTER_IDX_NONE || plan.lanes[slot] == 5 {
                    continue;
                }
                if let Some(actor) = strict.actors[usize::from(roster)].as_mut() {
                    if matches!(
                        actor.movement.active().map(|active| active.route),
                        Some(crate::intent::OffBallRoute::CustomSpot { .. })
                    ) {
                        actor.movement = crate::intent::MoveCommitment::default();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod role_binding_memo_tests {
    use super::*;

    #[test]
    fn memo_tracks_in_place_player_and_playbook_mutations() {
        let mut play = crate::test_common::make_init_spec(42).playbooks[0].clone();
        play.role_priority = [0, 1, 2, 3, 4];
        play.slot_weights = core::array::from_fn(|_| Vec::new());
        play.slot_weights[0].push((0, 1.0));
        let mut players = [
            crate::test_common::make_player("short", 0, false, 80, 80),
            crate::test_common::make_player("tall", 1, true, 80, 80),
        ];
        players[0].physical.height_cm = 185.0;
        players[1].physical.height_cm = 215.0;
        let mut memo = RoleBindingMemo::default();
        let refs = [(0, &players[0]), (1, &players[1])];
        let first = memo.get_or_compute(&play, &refs);
        assert_eq!(first, assign_playbook_roles(&play, &refs));
        players[0].physical.height_cm = 218.0;
        players[1].physical.height_cm = 180.0;
        let refs = [(0, &players[0]), (1, &players[1])];
        let expected = assign_playbook_roles(&play, &refs);
        assert_ne!(first, expected, "test must change the best binding");
        assert_eq!(
            memo.get_or_compute(&play, &refs),
            expected,
            "player mutated in place"
        );
        play.slot_weights[0][0].1 = -1.0;
        let expected = assign_playbook_roles(&play, &refs);
        assert_ne!(
            memo.value, expected,
            "weight change must change the test result"
        );
        assert_eq!(
            memo.get_or_compute(&play, &refs),
            expected,
            "weights mutated in place"
        );
        play.role_priority = [2, 1, 0, 3, 4];
        let expected = assign_playbook_roles(&play, &refs);
        assert_ne!(
            memo.value, expected,
            "priority change must change the test result"
        );
        assert_eq!(
            memo.get_or_compute(&play, &refs),
            expected,
            "priority mutated in place"
        );
        let reversed = [(1, &players[1]), (0, &players[0])];
        assert_eq!(
            memo.get_or_compute(&play, &reversed),
            assign_playbook_roles(&play, &reversed)
        );
        assert_eq!(memo.get_or_compute(&play, &[]), [ROSTER_IDX_NONE; 5]);
    }
}
