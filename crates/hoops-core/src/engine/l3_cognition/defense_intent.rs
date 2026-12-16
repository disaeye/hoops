//! Phase 3: 5-player asynchronous defensive L3 intent state machine.
//!
//! Each on-court defender maintains an independent [`PlayerDecisionClock`] with
//! fixed physiological bounds `[t_min_ticks, t_max_ticks]`. On major court events
//! (pass, drive, screen contact, shot release, rebound), `wake_defense_actors_on_event`
//! schedules bounded event-driven wake-ups. On each tick, `step_defense_decisions`
//! evaluates only due defenders in canonical slot order (`0..5`), prunes legal
//! [`DefensiveIntent`] candidates by tactical situation, dispatches via
//! [`DecisionRouter`] (`decide_batch`) with graceful fallback to
//! [`CodeDecisionProvider`], and bridges the committed L3 intent into L1 targets.

#![allow(dead_code)]

use std::collections::BTreeMap;

use crate::config_ir::AttrIdx;
use crate::decision::{
    CodeDecisionProvider, CourtObservation, DecisionInput, DecisionKind, DecisionOutput,
    DecisionProvider, DecisionProviderError, DecisionRecord, DecisionRoleContext, DecisionSource,
    DefensiveIntent, LegalAction, PlayerIntent,
};
use crate::enums::{BallState, GamePhase, PlayerActionState, ROSTER_IDX_NONE};
use crate::rng::Philox4x32_10;

use crate::engine::SimulationEngine;

const SALT_WAKE_JITTER: u32 = 0xD3F0_0001;
const SALT_STEP_JITTER: u32 = 0xD3F0_0002;
const SALT_PROVIDER_RNG: u32 = 0xD3F0_0003;
const SALT_FALLBACK_RNG: u32 = 0xD3F0_0004;

/// High-level tactical situation used to prune legal [`DefensiveIntent`] candidates
/// for an individual defender before dispatching to a [`DecisionProvider`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefenseTacticalSituation {
    /// Shot is in flight or a live rebound / loose-ball glass battle is active.
    ShotOrReboundWindow,
    /// Defender is engaged with an active screen while guarding the ball-handler.
    OnBallScreenEngaged { partner_slot: u8 },
    /// Defender is the primary on-ball defender without an active screen.
    OnBall { shooter_threatening: bool },
    /// Defender is guarding an off-ball attacker (weak-side or strong-side).
    OffBall {
        weak_side: bool,
        closeout_target_slot: Option<u8>,
        help_target_slot: Option<u8>,
    },
}

impl DefenseTacticalSituation {
    fn tag_str(self) -> &'static str {
        match self {
            Self::ShotOrReboundWindow => "shot_or_rebound_window",
            Self::OnBallScreenEngaged { .. } => "on_ball_screen_engaged",
            Self::OnBall { .. } => "on_ball",
            Self::OffBall {
                weak_side: true, ..
            } => "off_ball_weak_side",
            Self::OffBall {
                weak_side: false, ..
            } => "off_ball_strong_side",
        }
    }
}

struct PendingDefenseActor {
    slot: usize,
    roster_idx: u8,
    cadence_ticks: u8,
    candidates: Vec<(LegalAction, DefensiveIntent)>,
    input: DecisionInput,
}

fn attr_norm(attrs: &[u8; 38], idx: AttrIdx) -> f64 {
    (f64::from(attrs[idx as usize]).clamp(25.0, 99.0) - 25.0) / 74.0
}

fn unit_vec(from: [f64; 2], to: [f64; 2]) -> (f64, f64, f64) {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let dist = libm::hypot(dx, dy);
    if dist > 1.0e-6 {
        (dx / dist, dy / dist, dist)
    } else {
        (0.0, 0.0, 0.0)
    }
}

fn intent_action_id(intent: DefensiveIntent) -> String {
    match intent {
        DefensiveIntent::TightPressure => "tight_pressure".to_string(),
        DefensiveIntent::SagContain => "sag_contain".to_string(),
        DefensiveIntent::FightOverScreen => "fight_over_screen".to_string(),
        DefensiveIntent::GoUnderScreen => "go_under_screen".to_string(),
        DefensiveIntent::CallSwitch { partner_slot } => {
            format!("call_switch_slot_{partner_slot}")
        }
        DefensiveIntent::HedgeAndRecover => "hedge_and_recover".to_string(),
        DefensiveIntent::BlitzTrap => "blitz_trap".to_string(),
        DefensiveIntent::ContestJump => "contest_jump".to_string(),
        DefensiveIntent::StayDown => "stay_down".to_string(),
        DefensiveIntent::DenyPass => "deny_pass".to_string(),
        DefensiveIntent::StayHome => "stay_home".to_string(),
        DefensiveIntent::StuntAndRecover => "stunt_and_recover".to_string(),
        DefensiveIntent::HelpRotate { target_slot } => {
            format!("help_rotate_slot_{target_slot}")
        }
        DefensiveIntent::Closeout { target_slot } => {
            format!("closeout_slot_{target_slot}")
        }
        DefensiveIntent::BoxOut { target_slot } => {
            format!("box_out_slot_{target_slot}")
        }
        DefensiveIntent::ChaseRebound => "chase_rebound".to_string(),
    }
}

fn intent_label_and_desc(intent: DefensiveIntent) -> (String, String) {
    match intent {
        DefensiveIntent::TightPressure => (
            "Tight Pressure".to_string(),
            "Crowd the ball-handler tightly to disrupt rhythm and passing vision".to_string(),
        ),
        DefensiveIntent::SagContain => (
            "Sag Contain".to_string(),
            "Give a cushion to contain dribble penetration toward the rim".to_string(),
        ),
        DefensiveIntent::FightOverScreen => (
            "Fight Over Screen".to_string(),
            "Fight over the top of the screen to deny pull-up jump shots".to_string(),
        ),
        DefensiveIntent::GoUnderScreen => (
            "Go Under Screen".to_string(),
            "Slide under the screen to cut off driving lanes".to_string(),
        ),
        DefensiveIntent::CallSwitch { partner_slot } => (
            format!("Call Switch (Slot {partner_slot})"),
            format!("Switch defensive assignments with teammate slot {partner_slot}"),
        ),
        DefensiveIntent::HedgeAndRecover => (
            "Hedge & Recover".to_string(),
            "Show high on the screen to stall the ball-handler before recovering".to_string(),
        ),
        DefensiveIntent::BlitzTrap => (
            "Blitz Trap".to_string(),
            "Aggressively trap the ball-handler to force a pickup or turnover".to_string(),
        ),
        DefensiveIntent::ContestJump => (
            "Contest Jump".to_string(),
            "Jump vertically to contest or block the active shot attempt".to_string(),
        ),
        DefensiveIntent::StayDown => (
            "Stay Down".to_string(),
            "Stay grounded with a high hand to avoid biting on a pump fake".to_string(),
        ),
        DefensiveIntent::DenyPass => (
            "Deny Pass".to_string(),
            "Play in the passing lane to deny the entry or swing pass".to_string(),
        ),
        DefensiveIntent::StayHome => (
            "Stay Home".to_string(),
            "Stay attached to your assigned shooter and protect the perimeter".to_string(),
        ),
        DefensiveIntent::StuntAndRecover => (
            "Stunt & Recover".to_string(),
            "Show a brief stunt at the ball-handler before recovering to your man".to_string(),
        ),
        DefensiveIntent::HelpRotate { target_slot } => (
            format!("Help Rotate (Slot {target_slot})"),
            format!("Rotate from weak-side help to protect the paint against slot {target_slot}"),
        ),
        DefensiveIntent::Closeout { target_slot } => (
            format!("Closeout (Slot {target_slot})"),
            format!("Sprint out under control to contest perimeter shooter slot {target_slot}"),
        ),
        DefensiveIntent::BoxOut { target_slot } => (
            format!("Box Out (Slot {target_slot})"),
            format!("Seal offensive slot {target_slot} away from the basket for the rebound"),
        ),
        DefensiveIntent::ChaseRebound => (
            "Chase Rebound".to_string(),
            "Pursue the live rebound or loose ball directly".to_string(),
        ),
    }
}

fn min_commit_ticks_for(intent: DefensiveIntent, cadence_ticks: u8) -> u8 {
    let base = match intent {
        DefensiveIntent::FightOverScreen
        | DefensiveIntent::GoUnderScreen
        | DefensiveIntent::CallSwitch { .. }
        | DefensiveIntent::HedgeAndRecover
        | DefensiveIntent::BlitzTrap
        | DefensiveIntent::HelpRotate { .. }
        | DefensiveIntent::Closeout { .. }
        | DefensiveIntent::BoxOut { .. } => 3,
        DefensiveIntent::TightPressure
        | DefensiveIntent::SagContain
        | DefensiveIntent::ContestJump
        | DefensiveIntent::StayDown
        | DefensiveIntent::DenyPass
        | DefensiveIntent::StayHome
        | DefensiveIntent::StuntAndRecover
        | DefensiveIntent::ChaseRebound => 2,
    };
    base.min(cadence_ticks).max(1)
}

impl SimulationEngine {
    /// Schedules bounded event-driven wake-ups for all 5 active defenders on `def_idx`
    /// in canonical slot order (`0..5`). Each defender's cadence is computed via
    /// [`PlayerDecisionClock::compute_cadence`] within their fixed `[t_min_ticks, t_max_ticks]`.
    pub(in crate::engine) fn wake_defense_actors_on_event(
        &mut self,
        def_idx: usize,
        interrupt_commit: bool,
    ) {
        if def_idx >= 2 {
            return;
        }
        let sim_tick = self.state.sim_tick;
        let clutch_active = self.is_defense_clutch_active();
        let lineup = self.state.team_states[def_idx].active_lineup_slots;

        for (slot, &roster_idx) in lineup.iter().enumerate() {
            if roster_idx == ROSTER_IDX_NONE || usize::from(roster_idx) >= self.state.players.len()
            {
                continue;
            }
            let Some(attrs) = self.defense_player_attrs(def_idx, roster_idx) else {
                continue;
            };
            let jitter = self.defense_deterministic_u53(roster_idx, SALT_WAKE_JITTER, slot as u32);
            let player = &mut self.state.players[usize::from(roster_idx)];
            let cadence = player.decision_clock.compute_cadence(
                &attrs,
                DecisionRoleContext::Defense,
                player.cumulative_stamina,
                player.burst_energy,
                player.contact_recovery_ticks,
                clutch_active,
                jitter,
            );
            player
                .decision_clock
                .schedule_event_wake(sim_tick, cadence, interrupt_commit);
        }
    }

    /// Advances the 5-player defensive L3 intent state machine for `def_idx` on the
    /// current tick. Iterates in canonical slot order (`0..5`), evaluates only due
    /// defenders against a shared pre-tick [`CourtObservation`] snapshot, dispatches
    /// through [`DecisionRouter::provider_for_actor`] / `decide_batch` with graceful
    /// fallback to [`CodeDecisionProvider`], commits `PlayerIntent::Defense(intent)`,
    /// and bridges L1 `help_target_valid` / `help_committed_xy`.
    pub(in crate::engine) fn step_defense_decisions(&mut self, def_idx: usize) {
        if def_idx >= 2 {
            return;
        }
        let sim_tick = self.state.sim_tick;
        let side = Self::policy_side(def_idx);
        let clutch_active = self.is_defense_clutch_active();
        let lineup = self.state.team_states[def_idx].active_lineup_slots;

        let mut due_slots = [(0usize, 0u8); 5];
        let mut due_count = 0usize;
        for (slot, &roster_idx) in lineup.iter().enumerate() {
            if roster_idx == ROSTER_IDX_NONE || usize::from(roster_idx) >= self.state.players.len()
            {
                continue;
            }
            if self.state.players[usize::from(roster_idx)]
                .decision_clock
                .is_due(sim_tick)
            {
                due_slots[due_count] = (slot, roster_idx);
                due_count += 1;
            }
        }
        if due_count == 0 {
            return;
        }

        let any_needs_provider = (0..due_count).any(|i| {
            let (_, roster_idx) = due_slots[i];
            self.decision_router.should_invoke_for_actor(
                side,
                Some(roster_idx),
                DecisionKind::DefensiveDecision,
            ) || self
                .decision_router
                .provider_for_actor(side, Some(roster_idx), DecisionKind::DefensiveDecision)
                .id()
                != "code_default"
        });

        if !any_needs_provider {
            // Zero-allocation native fast path matching `CodeDecisionProvider::default()` (argmax).
            for &(slot, roster_idx) in &due_slots[..due_count] {
                let Some(attrs) = self.defense_player_attrs(def_idx, roster_idx) else {
                    continue;
                };
                let jitter =
                    self.defense_deterministic_u53(roster_idx, SALT_STEP_JITTER, slot as u32);
                let player = &self.state.players[usize::from(roster_idx)];
                let cadence_ticks = player.decision_clock.compute_cadence(
                    &attrs,
                    DecisionRoleContext::Defense,
                    player.cumulative_stamina,
                    player.burst_energy,
                    player.contact_recovery_ticks,
                    clutch_active,
                    jitter,
                );
                let situation = self.classify_defense_situation(def_idx, slot, roster_idx);
                let (scored, count) =
                    self.score_defense_candidates(def_idx, slot, roster_idx, &attrs, situation);
                if count == 0 {
                    continue;
                }
                let chosen_intent = scored[..count]
                    .iter()
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|&(intent, _)| intent)
                    .unwrap_or(scored[0].0);
                let min_commit = min_commit_ticks_for(chosen_intent, cadence_ticks);
                {
                    let player = &mut self.state.players[usize::from(roster_idx)];
                    player.decision_clock.commit_intent(
                        sim_tick,
                        PlayerIntent::Defense(chosen_intent),
                        cadence_ticks,
                        min_commit,
                    );
                }
                if let Some(target_xy) = self.defense_intent_target_xy(def_idx, roster_idx) {
                    let player = &mut self.state.players[usize::from(roster_idx)];
                    player.help_committed_xy = target_xy;
                    player.help_target_valid = true;
                    player.help_reaction_timer_ds = 0;
                } else {
                    let player = &mut self.state.players[usize::from(roster_idx)];
                    player.help_target_valid = false;
                }
            }
            return;
        }

        let mut base_obs: Option<CourtObservation> = None;
        let mut pending: Vec<PendingDefenseActor> = Vec::with_capacity(due_count);

        for &(slot, roster_idx) in &due_slots[..due_count] {
            let Some(attrs) = self.defense_player_attrs(def_idx, roster_idx) else {
                continue;
            };

            let jitter = self.defense_deterministic_u53(roster_idx, SALT_STEP_JITTER, slot as u32);
            let player = &self.state.players[usize::from(roster_idx)];
            let cadence_ticks = player.decision_clock.compute_cadence(
                &attrs,
                DecisionRoleContext::Defense,
                player.cumulative_stamina,
                player.burst_energy,
                player.contact_recovery_ticks,
                clutch_active,
                jitter,
            );

            let situation = self.classify_defense_situation(def_idx, slot, roster_idx);
            let candidates =
                self.build_defense_candidates(def_idx, slot, roster_idx, &attrs, situation);
            if candidates.is_empty() {
                continue;
            }

            let shared_obs = base_obs.get_or_insert_with(|| {
                self.build_court_observation(def_idx, None, BTreeMap::new())
            });
            let mut actor_obs = shared_obs.clone();
            actor_obs.actor_roster_idx = Some(roster_idx);
            actor_obs
                .context
                .insert("def_slot".to_string(), slot.to_string());
            actor_obs
                .context
                .insert("situation".to_string(), situation.tag_str().to_string());
            let assigned_off_slot = self.state.defense_plans[def_idx].matchups()[slot];
            actor_obs.context.insert(
                "assigned_off_slot".to_string(),
                assigned_off_slot.to_string(),
            );

            let legal_actions: Vec<LegalAction> = candidates
                .iter()
                .map(|(action, _)| action.clone())
                .collect();
            let input = DecisionInput {
                kind: DecisionKind::DefensiveDecision,
                instruction: format!(
                    "Choose the best defensive intent for slot {} ({}) in situation '{}'.",
                    slot,
                    roster_idx,
                    situation.tag_str()
                ),
                observation: actor_obs,
                legal_actions,
            };

            pending.push(PendingDefenseActor {
                slot,
                roster_idx,
                cadence_ticks,
                candidates,
                input,
            });
        }

        if pending.is_empty() {
            return;
        }

        // Group due actors that resolve to the exact same DecisionProvider instance
        // while preserving canonical first-seen order (zero HashMap iteration).
        let mut groups: Vec<(usize, Vec<usize>)> = Vec::with_capacity(pending.len());
        let mut group_ptrs: Vec<*const ()> = Vec::with_capacity(pending.len());
        for (idx, actor) in pending.iter().enumerate() {
            let provider = self.decision_router.provider_for_actor(
                side,
                Some(actor.roster_idx),
                DecisionKind::DefensiveDecision,
            );
            let data_ptr = provider as *const dyn DecisionProvider as *const ();
            if let Some(pos) = group_ptrs.iter().position(|&p| p == data_ptr) {
                groups[pos].1.push(idx);
            } else {
                group_ptrs.push(data_ptr);
                groups.push((idx, vec![idx]));
            }
        }

        let mut raw_results: Vec<Option<(String, Result<DecisionOutput, DecisionProviderError>)>> =
            (0..pending.len()).map(|_| None).collect();

        for (group_idx, (rep_idx, member_indices)) in groups.into_iter().enumerate() {
            let rep_roster = pending[rep_idx].roster_idx;
            let provider = self.decision_router.provider_for_actor(
                side,
                Some(rep_roster),
                DecisionKind::DefensiveDecision,
            );
            let provider_id = provider.id().to_string();
            let batch_inputs: Vec<DecisionInput> = member_indices
                .iter()
                .map(|&idx| pending[idx].input.clone())
                .collect();

            let philox_key = self.philox_key;
            let poss_id = self.state.possession_id;
            let mut sample_seq = 0u32;
            let mut rng_sample = || {
                let words = Philox4x32_10::generate(
                    philox_key,
                    [
                        sim_tick,
                        poss_id,
                        SALT_PROVIDER_RNG ^ (group_idx as u32),
                        sample_seq,
                    ],
                );
                sample_seq = sample_seq.wrapping_add(1);
                Philox4x32_10::words_to_u53_low(words)
            };

            let mut outputs = provider
                .decide_batch(&batch_inputs, &mut rng_sample)
                .into_iter();
            for &member_idx in &member_indices {
                let res = outputs.next().unwrap_or_else(|| {
                    Err(DecisionProviderError::Protocol(
                        "provider returned fewer batch results than inputs".to_string(),
                    ))
                });
                raw_results[member_idx] = Some((provider_id.clone(), res));
            }
        }

        // Commit decisions in canonical slot order (0..5) with graceful fallback.
        let fallback_provider = CodeDecisionProvider::default();
        for (idx, actor) in pending.into_iter().enumerate() {
            let (provider_id, result) = raw_results[idx].take().unwrap_or_else(|| {
                (
                    "unknown".to_string(),
                    Err(DecisionProviderError::Protocol(
                        "missing decision result".to_string(),
                    )),
                )
            });

            let (chosen_intent, chosen_action, record_source, confidence, probabilities, rationale) =
                match result {
                    Ok(out) => {
                        if let Some((action, intent)) =
                            actor.candidates.iter().find(|(a, _)| a.id == out.action_id)
                        {
                            (
                                *intent,
                                action.clone(),
                                out.source,
                                out.confidence,
                                out.probabilities,
                                out.rationale,
                            )
                        } else {
                            let reason = format!("illegal action_id '{}'", out.action_id);
                            let (fb_action, fb_intent) = self.fallback_defense_choice(
                                &fallback_provider,
                                &actor,
                                idx as u32,
                            );
                            (
                                fb_intent,
                                fb_action,
                                DecisionSource::ModelFallback {
                                    profile_id: provider_id,
                                    reason: reason.clone(),
                                },
                                None,
                                None,
                                Some(reason),
                            )
                        }
                    }
                    Err(err) => {
                        let reason = err.to_string();
                        let (fb_action, fb_intent) =
                            self.fallback_defense_choice(&fallback_provider, &actor, idx as u32);
                        (
                            fb_intent,
                            fb_action,
                            DecisionSource::ModelFallback {
                                profile_id: provider_id,
                                reason: reason.clone(),
                            },
                            None,
                            None,
                            Some(format!("provider error: {reason}")),
                        )
                    }
                };

            let min_commit = min_commit_ticks_for(chosen_intent, actor.cadence_ticks);
            {
                let player = &mut self.state.players[usize::from(actor.roster_idx)];
                player.decision_clock.commit_intent(
                    sim_tick,
                    PlayerIntent::Defense(chosen_intent),
                    actor.cadence_ticks,
                    min_commit,
                );
            }

            // Bridge committed L3 defensive intent cleanly into L1 positioning target.
            if let Some(target_xy) = self.defense_intent_target_xy(def_idx, actor.roster_idx) {
                let player = &mut self.state.players[usize::from(actor.roster_idx)];
                player.help_committed_xy = target_xy;
                player.help_target_valid = true;
                player.help_reaction_timer_ds = 0;
            } else {
                let player = &mut self.state.players[usize::from(actor.roster_idx)];
                player.help_target_valid = false;
            }

            if self.decision_router.record_tape()
                && self.decision_tape.len() < self.decision_router.max_tape_records()
            {
                self.decision_tape.push(DecisionRecord {
                    tick: sim_tick,
                    quarter: self.state.quarter,
                    game_clock_ds: self.state.game_clock_ds,
                    side,
                    kind: DecisionKind::DefensiveDecision,
                    actor_roster_idx: Some(actor.roster_idx),
                    action_id: chosen_action.id,
                    action_label: chosen_action.label,
                    confidence,
                    probabilities,
                    rationale,
                    cadence_ticks: Some(actor.cadence_ticks),
                    source: record_source,
                });
            }

            let _ = actor.slot;
        }
    }

    /// Deterministic L3 -> L1 positioning helper translating a defender's active
    /// [`DefensiveIntent`] into an in-bounds court coordinate `[x_m, y_m]`.
    pub(in crate::engine) fn defense_intent_target_xy(
        &self,
        def_idx: usize,
        roster_idx: u8,
    ) -> Option<[f64; 2]> {
        if def_idx >= 2 || roster_idx == ROSTER_IDX_NONE {
            return None;
        }
        let player = self.state.players.get(usize::from(roster_idx))?;
        let PlayerIntent::Defense(intent) = player.decision_clock.active_intent else {
            return None;
        };

        let off_idx = 1 - def_idx;
        let off_attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let rim = self.geom.rim_xy(off_attack_dir);
        let rim_xy = [rim.0, rim.1];
        let ball_xy = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        let self_xy = [player.x_m, player.y_m];

        let def_slot = self.state.team_states[def_idx]
            .active_lineup_slots
            .iter()
            .position(|&r| r == roster_idx);
        let matchups = self.state.defense_plans[def_idx].matchups();
        let assigned_off_slot = def_slot.map(|s| matchups[s]);
        let assigned_xy = assigned_off_slot
            .and_then(|os| self.offense_slot_xy(off_idx, os))
            .unwrap_or(ball_xy);

        let handler_xy = self
            .offense_handler_slot(off_idx)
            .and_then(|hs| self.offense_slot_xy(off_idx, hs as u8))
            .unwrap_or(ball_xy);

        let toward_rim = |anchor: [f64; 2], cushion_m: f64| -> [f64; 2] {
            let (ux, uy, dist) = unit_vec(anchor, rim_xy);
            if dist <= 1.0e-6 {
                return anchor;
            }
            let step = cushion_m.min(dist * 0.75);
            [anchor[0] + ux * step, anchor[1] + uy * step]
        };

        let raw_target = match intent {
            DefensiveIntent::TightPressure => toward_rim(handler_xy, 0.75),
            DefensiveIntent::SagContain => toward_rim(handler_xy, 2.0),
            DefensiveIntent::FightOverScreen => {
                // High-side over the screen: step slightly away from the rim along the top hip.
                let (ux, uy, dist) = unit_vec(handler_xy, rim_xy);
                if dist > 1.0e-6 {
                    [handler_xy[0] - ux * 0.65, handler_xy[1] - uy * 0.65]
                } else {
                    handler_xy
                }
            }
            DefensiveIntent::GoUnderScreen => toward_rim(handler_xy, 2.35),
            DefensiveIntent::CallSwitch { partner_slot } => {
                let partner_off_slot = matchups.get(usize::from(partner_slot)).copied();
                let switch_anchor = partner_off_slot
                    .and_then(|os| self.offense_slot_xy(off_idx, os))
                    .unwrap_or(assigned_xy);
                toward_rim(switch_anchor, 1.05)
            }
            DefensiveIntent::HedgeAndRecover => {
                // Hard show above the handler's path toward the sideline/perimeter.
                let (ux, uy, dist) = unit_vec(handler_xy, rim_xy);
                let side_sign = if handler_xy[1] >= 0.0 { 1.0 } else { -1.0 };
                if dist > 1.0e-6 {
                    [
                        handler_xy[0] - ux * 0.75,
                        handler_xy[1] - uy * 0.50 + side_sign * 0.45,
                    ]
                } else {
                    handler_xy
                }
            }
            DefensiveIntent::BlitzTrap => {
                let (ux, uy, dist) = unit_vec(handler_xy, self_xy);
                if dist > 1.0e-6 {
                    [handler_xy[0] + ux * 0.65, handler_xy[1] + uy * 0.65]
                } else {
                    toward_rim(handler_xy, 0.65)
                }
            }
            DefensiveIntent::ContestJump => toward_rim(handler_xy, 0.55),
            DefensiveIntent::StayDown => toward_rim(handler_xy, 1.15),
            DefensiveIntent::DenyPass => {
                let (ux, uy, dist) = unit_vec(assigned_xy, handler_xy);
                if dist > 1.0e-6 {
                    let step = 0.90_f64.min(dist * 0.45);
                    [assigned_xy[0] + ux * step, assigned_xy[1] + uy * step]
                } else {
                    toward_rim(assigned_xy, 0.95)
                }
            }
            DefensiveIntent::StayHome => toward_rim(assigned_xy, 1.20),
            DefensiveIntent::StuntAndRecover => {
                let home_xy = toward_rim(assigned_xy, 1.10);
                [
                    home_xy[0] * 0.65 + handler_xy[0] * 0.35,
                    home_xy[1] * 0.65 + handler_xy[1] * 0.35,
                ]
            }
            DefensiveIntent::HelpRotate { target_slot } => {
                let target_xy = self
                    .offense_slot_xy(off_idx, target_slot)
                    .unwrap_or(handler_xy);
                let (ux, uy, dist) = unit_vec(target_xy, rim_xy);
                let mut pt = if dist > 1.0e-6 {
                    let step = (dist * 0.45).clamp(1.2, 2.6).min(dist * 0.75);
                    [target_xy[0] + ux * step, target_xy[1] + uy * step]
                } else {
                    rim_xy
                };
                // Under defensive 3-second rules, keep weak-side help shading on the edge
                // of the lane rather than camping dead-center in the paint.
                if self.ruleset.clocks.defensive_3sec_enabled {
                    let radius = self.teams[def_idx].players[usize::from(roster_idx) % 15]
                        .physical
                        .collision_radius_m();
                    if self.geom.footprint_intersects_paint(
                        pt[0],
                        pt[1],
                        off_attack_dir,
                        Self::DEF_3S_LANE_EXTEND_M,
                        radius,
                    ) {
                        let lane_edge = self.geom.paint_width_m * 0.5 + radius + 0.25;
                        let side_sign = if self_xy[1] >= 0.0 { 1.0 } else { -1.0 };
                        pt[1] = side_sign * lane_edge;
                    }
                }
                pt
            }
            DefensiveIntent::Closeout { target_slot } => {
                let target_xy = self
                    .offense_slot_xy(off_idx, target_slot)
                    .unwrap_or(assigned_xy);
                toward_rim(target_xy, 0.90)
            }
            DefensiveIntent::BoxOut { target_slot } => {
                let target_xy = self
                    .offense_slot_xy(off_idx, target_slot)
                    .unwrap_or(assigned_xy);
                toward_rim(target_xy, 0.85)
            }
            DefensiveIntent::ChaseRebound => [
                ball_xy[0] * 0.65 + rim_xy[0] * 0.35,
                ball_xy[1] * 0.65 + rim_xy[1] * 0.35,
            ],
        };

        let clamped = self.clamp_defense_target_xy(raw_target);
        // Always enforce the 3-second lane tap-out safety constraint when active.
        let ((tx, ty, _, _, _), _) = self.paint_tap_out_override(
            def_idx,
            roster_idx,
            self.state.ball_in_frontcourt,
            (clamped[0], clamped[1], None, 0.9, false),
        );
        Some([tx, ty])
    }

    pub(crate) fn classify_defense_situation(
        &self,
        def_idx: usize,
        def_slot: usize,
        roster_idx: u8,
    ) -> DefenseTacticalSituation {
        // 1. Shot in flight or live rebound / loose-ball glass window.
        if self.state.game_phase == GamePhase::ShotInFlight
            || matches!(
                self.state.ball.ball_state,
                BallState::ShotFlight | BallState::Loose
            )
            || self.state.ball.shot_ctx.is_some()
        {
            return DefenseTacticalSituation::ShotOrReboundWindow;
        }

        let off_idx = 1 - def_idx;
        let matchups = self.state.defense_plans[def_idx].matchups();
        let assigned_off_slot = usize::from(matchups[def_slot]).min(4);
        let handler_slot = self.offense_handler_slot(off_idx);

        let is_on_ball = handler_slot == Some(assigned_off_slot);
        let player = &self.state.players[usize::from(roster_idx)];

        // 2. Active screen engaged on the on-ball defender.
        if is_on_ball {
            let screen_obs_engaged = self.screen_observations.iter().any(|obs| {
                obs.is_some_and(|o| {
                    o.on_ball && o.defender == roster_idx && (o.ready || o.contact || o.used)
                })
            });
            let state_screen_engaged = player.action_state == PlayerActionState::NavScreen
                || self.state.screen_ready_ticks[off_idx] > 0
                || self.state.play_screen_contact_ds[off_idx] > 0;
            let nearby_screener = (0..5).any(|s| {
                if Some(s) == handler_slot {
                    return false;
                }
                let sr = self.state.team_states[off_idx].active_lineup_slots[s];
                if sr == ROSTER_IDX_NONE {
                    return false;
                }
                let sp = &self.state.players[usize::from(sr)];
                sp.action_state == PlayerActionState::SetScreen
                    && libm::hypot(sp.x_m - player.x_m, sp.y_m - player.y_m) <= 2.8
            });

            if screen_obs_engaged || state_screen_engaged || nearby_screener {
                let partner_slot = self.find_screen_partner_slot(def_idx, def_slot, roster_idx);
                return DefenseTacticalSituation::OnBallScreenEngaged { partner_slot };
            }

            let shooter_threatening = handler_slot
                .and_then(|hs| {
                    let hr = self.state.team_states[off_idx].active_lineup_slots[hs];
                    (hr != ROSTER_IDX_NONE).then_some(hr)
                })
                .is_some_and(|hr| {
                    let hp = &self.state.players[usize::from(hr)];
                    hp.shot_windup_ticks > 0
                        || hp.pump_fake_ticks > 0
                        || self.player_has_pending_shot(hr)
                        || self.state.shot_lifecycle.is_active()
                        || matches!(
                            hp.action_state,
                            PlayerActionState::ShootJumper
                                | PlayerActionState::Layup
                                | PlayerActionState::Dunk
                        )
                });
            return DefenseTacticalSituation::OnBall {
                shooter_threatening,
            };
        }

        // 3. Off-ball defender (weak-side vs strong-side).
        let ball_xy = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        let assigned_xy = self
            .offense_slot_xy(off_idx, assigned_off_slot as u8)
            .unwrap_or([player.x_m, player.y_m]);
        let dist_to_assigned =
            libm::hypot(assigned_xy[0] - player.x_m, assigned_xy[1] - player.y_m);
        let dist_to_ball = libm::hypot(ball_xy[0] - player.x_m, ball_xy[1] - player.y_m);

        let opposite_half_y = assigned_xy[1] * ball_xy[1] < -0.5;
        let far_from_ball = dist_to_ball >= 4.2;
        let weak_side = opposite_half_y || far_from_ball;

        let closeout_target_slot = if dist_to_assigned >= 1.8 {
            Some(assigned_off_slot as u8)
        } else {
            None
        };
        let help_target_slot = handler_slot.map(|hs| hs as u8);

        DefenseTacticalSituation::OffBall {
            weak_side,
            closeout_target_slot,
            help_target_slot,
        }
    }

    fn score_defense_candidates(
        &self,
        def_idx: usize,
        def_slot: usize,
        roster_idx: u8,
        attrs: &[u8; 38],
        situation: DefenseTacticalSituation,
    ) -> ([(DefensiveIntent, f64); 8], usize) {
        let off_idx = 1 - def_idx;
        let matchups = self.state.defense_plans[def_idx].matchups();
        let assigned_off_slot = matchups[def_slot].min(4);
        let def_id = self
            .defenses
            .get(&self.state.defense_plans[def_idx].gameplan_id())
            .map_or_else(
                crate::tactics::DefensiveIdentityModulation::default,
                |gp| {
                    crate::tactics::evaluate_defensive_identity_modulation(
                        gp.base_scheme,
                        gp.help_shrink_level,
                        gp.switch_max_height_diff_cm,
                    )
                },
            );

        let perim = attr_norm(attrs, AttrIdx::PerimeterDefense);
        let inter = attr_norm(attrs, AttrIdx::InteriorDefense);
        let help_iq = attr_norm(attrs, AttrIdx::HelpDefenseIq);
        let hustle = attr_norm(attrs, AttrIdx::Hustle);
        let screen_nav = attr_norm(attrs, AttrIdx::ScreenNavigation);
        let closeout = attr_norm(attrs, AttrIdx::DefCloseout);
        let block = attr_norm(attrs, AttrIdx::Block);
        let steal = attr_norm(attrs, AttrIdx::Steal);
        let box_out = attr_norm(attrs, AttrIdx::BoxOut);
        let def_reb = attr_norm(attrs, AttrIdx::DefensiveRebound);

        let mut buf = [(DefensiveIntent::StayHome, 0.0_f64); 8];
        let mut len = 0usize;
        let mut push = |intent: DefensiveIntent, score: f64| {
            if len < buf.len() {
                buf[len] = (intent, (score * 1000.0).round() / 1000.0);
                len += 1;
            }
        };

        match situation {
            DefenseTacticalSituation::ShotOrReboundWindow => {
                let box_score = 0.60 + 0.30 * box_out + 0.10 * inter;
                let chase_score = 0.55 + 0.25 * def_reb + 0.20 * hustle;
                push(
                    DefensiveIntent::BoxOut {
                        target_slot: assigned_off_slot,
                    },
                    box_score,
                );
                push(DefensiveIntent::ChaseRebound, chase_score);
            }
            DefenseTacticalSituation::OnBallScreenEngaged { partner_slot } => {
                let handler_3pt = self
                    .offense_handler_slot(off_idx)
                    .and_then(|hs| {
                        let hr = self.state.team_states[off_idx].active_lineup_slots[hs];
                        (hr != ROSTER_IDX_NONE).then(|| {
                            let rank = (hr as usize).saturating_sub(off_idx * 15);
                            self.teams[off_idx]
                                .players
                                .get(rank)
                                .map_or(75.0, |pl| f64::from(pl.attributes[AttrIdx::ThreePoint]))
                        })
                    })
                    .unwrap_or(75.0);
                let shooter_threat = ((handler_3pt - 72.0) / 18.0).clamp(-1.0, 1.0);
                let over_bias = if shooter_threat >= 0.0 {
                    0.20 * shooter_threat
                } else {
                    0.16 * shooter_threat
                };
                let under_bias = if shooter_threat < 0.0 {
                    -0.26 * shooter_threat
                } else {
                    -0.18 * shooter_threat
                };
                push(
                    DefensiveIntent::FightOverScreen,
                    0.55
                        + 0.30 * screen_nav
                        + 0.15 * perim
                        + over_bias
                        + 0.40 * def_id.tight_perimeter_bias,
                );
                push(
                    DefensiveIntent::GoUnderScreen,
                    0.50
                        + 0.20 * help_iq
                        + 0.10 * inter
                        + under_bias
                        + def_id.drop_contain_bias,
                );
                let partner_r =
                    self.state.team_states[def_idx].active_lineup_slots[usize::from(partner_slot).min(4)];
                let protect = self.state.defense_plans[def_idx].protect_targets();
                let switch_protected = protect.as_slice().contains(&roster_idx)
                    || (partner_r != ROSTER_IDX_NONE && protect.as_slice().contains(&partner_r));
                let eff_switch_bias = if switch_protected {
                    -0.12
                } else if self.state.play_screen_contact_ds[off_idx] >= 2 {
                    def_id.switch_bias
                } else {
                    0.35 * def_id.switch_bias
                };
                push(
                    DefensiveIntent::CallSwitch { partner_slot },
                    0.52 + 0.25 * help_iq + 0.15 * perim + eff_switch_bias,
                );
                push(
                    DefensiveIntent::HedgeAndRecover,
                    0.48 + 0.25 * hustle + 0.15 * screen_nav + 0.65 * def_id.blitz_hedge_bias,
                );
                push(
                    DefensiveIntent::BlitzTrap,
                    0.40 + 0.25 * steal + 0.20 * hustle + def_id.blitz_hedge_bias,
                );
            }
            DefenseTacticalSituation::OnBall {
                shooter_threatening,
            } => {
                let player = &self.state.players[usize::from(roster_idx)];
                let near_sideline = libm::fabs(player.y_m) >= self.geom.half_width_m - 2.6;
                let late_clock = self.state.shot_clock_ds.is_some_and(|sc| sc <= 50);

                push(
                    DefensiveIntent::TightPressure,
                    0.55 + 0.30 * perim + 0.15 * steal + def_id.tight_perimeter_bias,
                );
                push(
                    DefensiveIntent::SagContain,
                    0.52 + 0.25 * help_iq + 0.15 * inter + 0.45 * def_id.drop_contain_bias,
                );
                if shooter_threatening {
                    push(
                        DefensiveIntent::ContestJump,
                        0.68 + 0.22 * block + 0.10 * closeout,
                    );
                    push(
                        DefensiveIntent::StayDown,
                        0.60 + 0.25 * help_iq + 0.10 * perim,
                    );
                }
                if near_sideline || late_clock {
                    push(
                        DefensiveIntent::BlitzTrap,
                        0.50 + 0.25 * steal + 0.20 * hustle + 0.60 * def_id.blitz_hedge_bias,
                    );
                }
            }
            DefenseTacticalSituation::OffBall {
                weak_side,
                closeout_target_slot,
                help_target_slot,
            } => {
                push(
                    DefensiveIntent::StayHome,
                    0.54 + 0.20 * perim + 0.15 * help_iq + def_id.tight_perimeter_bias,
                );
                push(
                    DefensiveIntent::DenyPass,
                    0.48
                        + 0.25 * steal
                        + 0.20 * hustle
                        + if weak_side { -0.08 } else { 0.10 }
                        + 0.60 * def_id.tight_perimeter_bias,
                );
                push(
                    DefensiveIntent::StuntAndRecover,
                    0.50 + 0.25 * help_iq + 0.15 * hustle + 0.50 * def_id.help_rotate_bias,
                );
                if weak_side {
                    let target_slot = help_target_slot.unwrap_or_else(|| {
                        self.offense_handler_slot(off_idx)
                            .map(|s| s as u8)
                            .unwrap_or(assigned_off_slot)
                    });
                    let player = &self.state.players[usize::from(roster_idx)];
                    let off_attack_dir =
                        crate::rules::attack_direction(self.state.quarter, off_idx);
                    let rim = self.geom.rim_xy(off_attack_dir);
                    let handler_attacking = self
                        .offense_handler_slot(off_idx)
                        .and_then(|hs| {
                            let hr = self.state.team_states[off_idx].active_lineup_slots[hs];
                            (hr != ROSTER_IDX_NONE).then_some(&self.state.players[usize::from(hr)])
                        })
                        .is_some_and(|hp| {
                            hp.action_state == PlayerActionState::Drive
                                || libm::hypot(hp.x_m - rim.0, hp.y_m - rim.1) <= 4.8
                        });
                    let paint_penalty = if self.ruleset.clocks.defensive_3sec_enabled
                        && player.paint_timer_ds >= 6
                    {
                        -0.35
                    } else {
                        0.0
                    };
                    let base = if handler_attacking { 0.62 } else { 0.48 };
                    push(
                        DefensiveIntent::HelpRotate { target_slot },
                        base
                            + 0.25 * help_iq
                            + 0.15 * inter
                            + paint_penalty
                            + def_id.help_rotate_bias,
                    );
                }
                if let Some(target_slot) = closeout_target_slot {
                    let xout_boost = if self.state.xout_timer_ds[def_idx] > 0
                        && self.state.xout_rotator_slot[def_idx]
                            == crate::state::CourtSlot::from_team_pos(def_idx, def_slot)
                    {
                        0.12
                    } else {
                        0.0
                    };
                    push(
                        DefensiveIntent::Closeout { target_slot },
                        0.58 + 0.25 * closeout + 0.15 * hustle + xout_boost,
                    );
                }
            }
        }

        (buf, len)
    }

    pub(crate) fn build_defense_candidates(
        &self,
        def_idx: usize,
        def_slot: usize,
        roster_idx: u8,
        attrs: &[u8; 38],
        situation: DefenseTacticalSituation,
    ) -> Vec<(LegalAction, DefensiveIntent)> {
        let (buf, len) =
            self.score_defense_candidates(def_idx, def_slot, roster_idx, attrs, situation);
        buf[..len]
            .iter()
            .map(|&(intent, rounded_score)| {
                let (label, description) = intent_label_and_desc(intent);
                let action = LegalAction {
                    id: intent_action_id(intent),
                    label,
                    description,
                    code_score: Some(rounded_score),
                };
                (action, intent)
            })
            .collect()
    }

    fn fallback_defense_choice(
        &self,
        fallback: &CodeDecisionProvider,
        actor: &PendingDefenseActor,
        actor_seq: u32,
    ) -> (LegalAction, DefensiveIntent) {
        let philox_key = self.philox_key;
        let sim_tick = self.state.sim_tick;
        let poss_id = self.state.possession_id;
        let mut draw = 0u32;
        let mut rng_sample = || {
            let words = Philox4x32_10::generate(
                philox_key,
                [sim_tick, poss_id, SALT_FALLBACK_RNG ^ actor_seq, draw],
            );
            draw = draw.wrapping_add(1);
            Philox4x32_10::words_to_u53_low(words)
        };

        if let Ok(out) = fallback.decide(&actor.input, &mut rng_sample) {
            if let Some(found) = actor.candidates.iter().find(|(a, _)| a.id == out.action_id) {
                return found.clone();
            }
        }
        actor.candidates[0].clone()
    }

    fn is_defense_clutch_active(&self) -> bool {
        let margin = self.state.team_states[0]
            .score_on_court
            .abs_diff(self.state.team_states[1].score_on_court);
        self.state.quarter >= 4 && self.state.game_clock_ds <= 1200 && margin <= 5
    }

    fn defense_player_attrs(&self, def_idx: usize, roster_idx: u8) -> Option<[u8; 38]> {
        let offset = def_idx * 15;
        let rank = usize::from(roster_idx).checked_sub(offset)?;
        self.teams[def_idx]
            .players
            .get(rank)
            .map(|s| s.attributes.0)
    }

    fn defense_deterministic_u53(&self, roster_idx: u8, salt: u32, lane: u32) -> f64 {
        let words = Philox4x32_10::generate(
            self.philox_key,
            [
                self.state.sim_tick,
                self.state.possession_id,
                (u32::from(roster_idx) << 16) ^ lane,
                salt,
            ],
        );
        Philox4x32_10::words_to_u53_low(words)
    }

    fn offense_handler_slot(&self, off_idx: usize) -> Option<usize> {
        let owner_slot = self.state.ball.owner_slot?;
        if usize::from(owner_slot) / 5 == off_idx {
            Some(usize::from(owner_slot) % 5)
        } else {
            None
        }
    }

    fn offense_slot_xy(&self, off_idx: usize, off_slot: u8) -> Option<[f64; 2]> {
        let r = *self.state.team_states[off_idx]
            .active_lineup_slots
            .get(usize::from(off_slot))?;
        if r == ROSTER_IDX_NONE {
            return None;
        }
        let p = self.state.players.get(usize::from(r))?;
        Some([p.x_m, p.y_m])
    }

    fn find_screen_partner_slot(&self, def_idx: usize, def_slot: usize, roster_idx: u8) -> u8 {
        let off_idx = 1 - def_idx;
        let matchups = self.state.defense_plans[def_idx].matchups();

        // Prefer the defender matched onto the active screener from screen_observations.
        if let Some(screener_r) = self.screen_observations.iter().find_map(|obs| {
            obs.and_then(|o| (o.on_ball && o.defender == roster_idx).then_some(o.screener))
        }) {
            if let Some(screener_off_slot) = self.state.team_states[off_idx]
                .active_lineup_slots
                .iter()
                .position(|&r| r == screener_r)
            {
                if let Some(partner) = (0..5)
                    .find(|&ds| ds != def_slot && usize::from(matchups[ds]) == screener_off_slot)
                {
                    return partner as u8;
                }
            }
        }

        // Fallback: nearest active teammate defender in canonical slot order.
        let self_p = &self.state.players[usize::from(roster_idx)];
        let mut best_slot = if def_slot == 0 { 1u8 } else { 0u8 };
        let mut best_dist = f64::INFINITY;
        for s in 0..5 {
            if s == def_slot {
                continue;
            }
            let r = self.state.team_states[def_idx].active_lineup_slots[s];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let tp = &self.state.players[usize::from(r)];
            let d = libm::hypot(tp.x_m - self_p.x_m, tp.y_m - self_p.y_m);
            if d < best_dist {
                best_dist = d;
                best_slot = s as u8;
            }
        }
        best_slot
    }

    fn clamp_defense_target_xy(&self, xy: [f64; 2]) -> [f64; 2] {
        let max_x = (self.geom.half_length_m - 0.5).max(1.0);
        let max_y = (self.geom.half_width_m - 0.5).max(1.0);
        [xy[0].clamp(-max_x, max_x), xy[1].clamp(-max_y, max_y)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::TeamSide;
    use crate::decision::{CognitiveBounds, DecisionRouter, PlayerDecisionClock};
    use crate::engine::screens::ScreenObservation;
    use crate::model::VecSimSink;
    use crate::test_common as common;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn make_live_engine(seed: u64) -> SimulationEngine {
        let spec = common::make_init_spec_with_ruleset(
            seed,
            crate::config_ir::RuleSet::nba_default(),
            "h",
            "a",
            12,
        );
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        engine.state.sim_tick = 100;
        engine.state.quarter = 1;
        engine.state.game_clock_ds = 6000;
        engine.state.shot_clock_ds = Some(160);
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.ball.ball_state = BallState::Dribble;
        // Home (team 0) on offense, Away (team 1) on defense.
        engine.state.ball.owner_slot = Some(0); // Home slot 0 is ball-handler
        engine.state.defense_plans[1].set_matchups([0, 1, 2, 3, 4]);

        // Place offense (Home, team 0) in frontcourt half-court set attacking +X.
        let off_coords = [
            (5.5, 2.5),  // slot 0: ball-handler on right wing
            (7.0, 6.2),  // slot 1: strong-side corner
            (6.0, -5.8), // slot 2: weak-side wing
            (9.5, -5.5), // slot 3: weak-side corner
            (8.5, 1.5),  // slot 4: big near elbow
        ];
        for (slot, &(x, y)) in off_coords.iter().enumerate() {
            let r = engine.state.team_states[0].active_lineup_slots[slot];
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = x;
            p.y_m = y;
            p.action_state = PlayerActionState::Idle;
            p.shot_windup_ticks = 0;
            p.pump_fake_ticks = 0;
        }
        engine.state.ball.position_m = [off_coords[0].0, off_coords[0].1, 1.0];

        // Place defense (Away, team 1) guarding their matchups.
        let def_coords = [
            (6.5, 2.2),   // slot 0: on-ball defender
            (8.0, 5.5),   // slot 1: strong-side off-ball
            (8.5, -3.5),  // slot 2: weak-side off-ball (> 1.8m from matchup -> closeout eligible)
            (10.5, -3.0), // slot 3: weak-side low-man help
            (9.5, 1.2),   // slot 4: big defender
        ];
        for (slot, &(x, y)) in def_coords.iter().enumerate() {
            let r = engine.state.team_states[1].active_lineup_slots[slot];
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = x;
            p.y_m = y;
            p.action_state = PlayerActionState::Idle;
            p.cumulative_stamina = 100.0;
            p.burst_energy = 100.0;
            p.contact_recovery_ticks = 0;
            p.decision_clock.next_eval_tick = 0;
            p.decision_clock.commit_until_tick = 0;
            p.decision_clock.pending_event_tick = None;
        }

        engine
    }

    #[test]
    fn high_iq_and_hustle_defender_reevaluates_faster_within_fixed_bounds() {
        let mut engine = make_live_engine(77);
        let def_idx = 1;
        let fast_r = engine.state.team_states[def_idx].active_lineup_slots[0];
        let slow_r = engine.state.team_states[def_idx].active_lineup_slots[1];

        // Give both defenders identical fixed physiological bounds [2, 10, base=6]
        // so the cadence difference comes purely from HelpDefenseIq + Hustle.
        let fixed_bounds = CognitiveBounds {
            t_min_ticks: 2,
            t_max_ticks: 10,
            base_ticks: 6,
        };
        engine.state.players[usize::from(fast_r)].decision_clock =
            PlayerDecisionClock::new(fixed_bounds);
        engine.state.players[usize::from(slow_r)].decision_clock =
            PlayerDecisionClock::new(fixed_bounds);

        let fast_rank = usize::from(fast_r) - def_idx * 15;
        let slow_rank = usize::from(slow_r) - def_idx * 15;

        engine.teams[def_idx].players[fast_rank].attributes.0[AttrIdx::HelpDefenseIq as usize] = 98;
        engine.teams[def_idx].players[fast_rank].attributes.0[AttrIdx::Hustle as usize] = 98;
        engine.teams[def_idx].players[fast_rank].attributes.0[AttrIdx::PerimeterDefense as usize] =
            95;

        engine.teams[def_idx].players[slow_rank].attributes.0[AttrIdx::HelpDefenseIq as usize] = 30;
        engine.teams[def_idx].players[slow_rank].attributes.0[AttrIdx::Hustle as usize] = 30;
        engine.teams[def_idx].players[slow_rank].attributes.0[AttrIdx::PerimeterDefense as usize] =
            35;

        engine.step_defense_decisions(def_idx);

        let fast_clock = engine.state.players[usize::from(fast_r)].decision_clock;
        let slow_clock = engine.state.players[usize::from(slow_r)].decision_clock;

        assert!(
            fast_clock.last_cadence_ticks >= fixed_bounds.t_min_ticks
                && fast_clock.last_cadence_ticks <= fixed_bounds.t_max_ticks,
            "fast cadence {} out of fixed bounds [{}, {}]",
            fast_clock.last_cadence_ticks,
            fixed_bounds.t_min_ticks,
            fixed_bounds.t_max_ticks
        );
        assert!(
            slow_clock.last_cadence_ticks >= fixed_bounds.t_min_ticks
                && slow_clock.last_cadence_ticks <= fixed_bounds.t_max_ticks,
            "slow cadence {} out of fixed bounds [{}, {}]",
            slow_clock.last_cadence_ticks,
            fixed_bounds.t_min_ticks,
            fixed_bounds.t_max_ticks
        );
        assert!(
            fast_clock.last_cadence_ticks < slow_clock.last_cadence_ticks,
            "expected high-IQ/hustle defender ({}) to re-evaluate faster than low-IQ/hustle ({})",
            fast_clock.last_cadence_ticks,
            slow_clock.last_cadence_ticks
        );
        assert!(fast_clock.next_eval_tick < slow_clock.next_eval_tick);

        // Verify event-driven wake strictly respects [t_min_ticks, t_max_ticks].
        let wake_tick = engine.state.sim_tick;
        engine.wake_defense_actors_on_event(def_idx, true);
        let fast_wake = engine.state.players[usize::from(fast_r)]
            .decision_clock
            .pending_event_tick
            .expect("fast wake scheduled");
        let slow_wake = engine.state.players[usize::from(slow_r)]
            .decision_clock
            .pending_event_tick
            .expect("slow wake scheduled");
        assert!(fast_wake >= wake_tick + u32::from(fixed_bounds.t_min_ticks));
        assert!(slow_wake >= wake_tick + u32::from(fixed_bounds.t_min_ticks));
        assert!(fast_wake <= slow_wake);
    }

    #[test]
    fn legal_candidate_pruning_matches_on_ball_screen_weak_side_and_rebound() {
        let mut engine = make_live_engine(101);
        let def_idx = 1;

        // 1. On-ball without screen (and shooter threatening via windup).
        let handler_r = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.players[usize::from(handler_r)].shot_windup_ticks = 2;
        let on_ball_r = engine.state.team_states[def_idx].active_lineup_slots[0];
        let on_ball_attrs = engine.defense_player_attrs(def_idx, on_ball_r).unwrap();
        let on_ball_sit = engine.classify_defense_situation(def_idx, 0, on_ball_r);
        assert_eq!(
            on_ball_sit,
            DefenseTacticalSituation::OnBall {
                shooter_threatening: true
            }
        );
        let on_ball_cands: Vec<DefensiveIntent> = engine
            .build_defense_candidates(def_idx, 0, on_ball_r, &on_ball_attrs, on_ball_sit)
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        assert!(on_ball_cands.contains(&DefensiveIntent::TightPressure));
        assert!(on_ball_cands.contains(&DefensiveIntent::SagContain));
        assert!(on_ball_cands.contains(&DefensiveIntent::ContestJump));
        assert!(on_ball_cands.contains(&DefensiveIntent::StayDown));
        assert!(!on_ball_cands.iter().any(|i| matches!(
            i,
            DefensiveIntent::HelpRotate { .. }
                | DefensiveIntent::BoxOut { .. }
                | DefensiveIntent::ChaseRebound
                | DefensiveIntent::DenyPass
                | DefensiveIntent::FightOverScreen
        )));

        // 2. Weak-side off-ball defender (slot 2 is on -Y opposite +Y ball, > 1.8m away).
        let weak_r = engine.state.team_states[def_idx].active_lineup_slots[2];
        let weak_attrs = engine.defense_player_attrs(def_idx, weak_r).unwrap();
        let weak_sit = engine.classify_defense_situation(def_idx, 2, weak_r);
        assert!(matches!(
            weak_sit,
            DefenseTacticalSituation::OffBall {
                weak_side: true,
                closeout_target_slot: Some(2),
                help_target_slot: Some(0),
            }
        ));
        let weak_cands: Vec<DefensiveIntent> = engine
            .build_defense_candidates(def_idx, 2, weak_r, &weak_attrs, weak_sit)
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        assert!(weak_cands.contains(&DefensiveIntent::StayHome));
        assert!(weak_cands.contains(&DefensiveIntent::DenyPass));
        assert!(weak_cands.contains(&DefensiveIntent::StuntAndRecover));
        assert!(weak_cands.contains(&DefensiveIntent::HelpRotate { target_slot: 0 }));
        assert!(weak_cands.contains(&DefensiveIntent::Closeout { target_slot: 2 }));
        assert!(!weak_cands.iter().any(|i| matches!(
            i,
            DefensiveIntent::TightPressure
                | DefensiveIntent::FightOverScreen
                | DefensiveIntent::ContestJump
                | DefensiveIntent::BoxOut { .. }
                | DefensiveIntent::ChaseRebound
        )));

        // 3. On-ball with active screen engaged.
        let screener_r = engine.state.team_states[0].active_lineup_slots[4];
        engine.screen_observations[0] = Some(ScreenObservation {
            screener: screener_r,
            beneficiary: handler_r,
            defender: on_ball_r,
            ready: true,
            contact: true,
            used: false,
            on_ball: true,
        });
        let screen_sit = engine.classify_defense_situation(def_idx, 0, on_ball_r);
        assert_eq!(
            screen_sit,
            DefenseTacticalSituation::OnBallScreenEngaged { partner_slot: 4 }
        );
        let screen_cands: Vec<DefensiveIntent> = engine
            .build_defense_candidates(def_idx, 0, on_ball_r, &on_ball_attrs, screen_sit)
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        assert!(screen_cands.contains(&DefensiveIntent::FightOverScreen));
        assert!(screen_cands.contains(&DefensiveIntent::GoUnderScreen));
        assert!(screen_cands.contains(&DefensiveIntent::CallSwitch { partner_slot: 4 }));
        assert!(screen_cands.contains(&DefensiveIntent::HedgeAndRecover));
        assert!(screen_cands.contains(&DefensiveIntent::BlitzTrap));
        assert!(!screen_cands.iter().any(|i| matches!(
            i,
            DefensiveIntent::StayHome
                | DefensiveIntent::HelpRotate { .. }
                | DefensiveIntent::BoxOut { .. }
        )));

        // 4. Shot in flight / rebound window.
        engine.state.game_phase = GamePhase::ShotInFlight;
        engine.state.ball.ball_state = BallState::ShotFlight;
        let reb_sit = engine.classify_defense_situation(
            def_idx,
            3,
            engine.state.team_states[def_idx].active_lineup_slots[3],
        );
        assert_eq!(reb_sit, DefenseTacticalSituation::ShotOrReboundWindow);
        let reb_r = engine.state.team_states[def_idx].active_lineup_slots[3];
        let reb_attrs = engine.defense_player_attrs(def_idx, reb_r).unwrap();
        let reb_cands: Vec<DefensiveIntent> = engine
            .build_defense_candidates(def_idx, 3, reb_r, &reb_attrs, reb_sit)
            .into_iter()
            .map(|(_, i)| i)
            .collect();
        assert_eq!(
            reb_cands,
            vec![
                DefensiveIntent::BoxOut { target_slot: 3 },
                DefensiveIntent::ChaseRebound
            ]
        );
    }

    struct OverrideOrIllegalProvider {
        id: String,
        forced_action: String,
        batch_calls: Arc<AtomicUsize>,
    }

    impl DecisionProvider for OverrideOrIllegalProvider {
        fn id(&self) -> &str {
            &self.id
        }

        fn decide(
            &self,
            _input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            Ok(DecisionOutput {
                action_id: self.forced_action.clone(),
                confidence: Some(0.99),
                probabilities: None,
                rationale: Some("custom override".to_string()),
                source: DecisionSource::Code {
                    provider_id: self.id.clone(),
                },
            })
        }

        fn decide_batch(
            &self,
            inputs: &[DecisionInput],
            rng_sample: &mut dyn FnMut() -> f64,
        ) -> Vec<Result<DecisionOutput, DecisionProviderError>> {
            self.batch_calls.fetch_add(1, Ordering::SeqCst);
            inputs.iter().map(|i| self.decide(i, rng_sample)).collect()
        }
    }

    #[test]
    fn custom_provider_override_illegal_fallback_and_deterministic_replay() {
        let def_idx = 1;
        let batch_calls = Arc::new(AtomicUsize::new(0));

        // 1. Custom provider override on slot 0 (on-ball) forcing SagContain,
        //    and illegal action provider on slot 2 (weak-side) triggering fallback.
        let mut engine_a = make_live_engine(2026);
        let slot0_r = engine_a.state.team_states[def_idx].active_lineup_slots[0];
        let slot2_r = engine_a.state.team_states[def_idx].active_lineup_slots[2];

        let mut router = DecisionRouter::default();
        router.set_player_provider(
            TeamSide::Away,
            slot0_r,
            DecisionKind::DefensiveDecision,
            Arc::new(OverrideOrIllegalProvider {
                id: "custom_onball_sag".to_string(),
                forced_action: "sag_contain".to_string(),
                batch_calls: Arc::clone(&batch_calls),
            }),
        );
        router.set_player_provider(
            TeamSide::Away,
            slot2_r,
            DecisionKind::DefensiveDecision,
            Arc::new(OverrideOrIllegalProvider {
                id: "bad_actor_model".to_string(),
                forced_action: "nonexistent_illegal_action".to_string(),
                batch_calls: Arc::clone(&batch_calls),
            }),
        );
        engine_a.set_decision_router(router.clone());
        engine_a.step_defense_decisions(def_idx);

        // Verify custom override applied to slot 0 and L1 target bridged.
        assert_eq!(
            engine_a.state.players[usize::from(slot0_r)]
                .decision_clock
                .active_intent,
            PlayerIntent::Defense(DefensiveIntent::SagContain)
        );
        let slot0_target = engine_a
            .defense_intent_target_xy(def_idx, slot0_r)
            .expect("slot 0 target");
        assert!(engine_a.state.players[usize::from(slot0_r)].help_target_valid);
        assert_eq!(
            engine_a.state.players[usize::from(slot0_r)].help_committed_xy,
            slot0_target
        );

        // Verify illegal action on slot 2 fell back gracefully to a legal CodeDecisionProvider choice.
        let slot2_intent = engine_a.state.players[usize::from(slot2_r)]
            .decision_clock
            .active_intent;
        assert!(
            matches!(slot2_intent, PlayerIntent::Defense(_)),
            "expected legal fallback Defense intent, got {slot2_intent:?}"
        );
        assert!(engine_a.state.players[usize::from(slot2_r)].help_target_valid);
        let fallback_rec = engine_a
            .decision_tape()
            .iter()
            .find(|r| r.actor_roster_idx == Some(slot2_r))
            .expect("decision tape entry for slot 2");
        assert!(matches!(
            fallback_rec.source,
            DecisionSource::ModelFallback { ref profile_id, .. } if profile_id == "bad_actor_model"
        ));
        assert!(batch_calls.load(Ordering::SeqCst) >= 2);

        // 2. Deterministic replay: identical seed + router + state produces byte-identical
        //    intents, targets, clocks, and decision tape.
        let mut engine_b = make_live_engine(2026);
        engine_b.set_decision_router(router);
        engine_b.step_defense_decisions(def_idx);

        for slot in 0..5 {
            let r = engine_a.state.team_states[def_idx].active_lineup_slots[slot];
            let pa = &engine_a.state.players[usize::from(r)];
            let pb = &engine_b.state.players[usize::from(r)];
            assert_eq!(pa.decision_clock, pb.decision_clock);
            assert_eq!(pa.help_target_valid, pb.help_target_valid);
            assert_eq!(pa.help_committed_xy, pb.help_committed_xy);
            assert_eq!(
                engine_a.defense_intent_target_xy(def_idx, r),
                engine_b.defense_intent_target_xy(def_idx, r)
            );
        }
        assert_eq!(engine_a.decision_tape(), engine_b.decision_tape());
    }

    struct FailingTransportProvider;

    impl DecisionProvider for FailingTransportProvider {
        fn id(&self) -> &str {
            "failing_transport_model"
        }

        fn decide(
            &self,
            _input: &DecisionInput,
            _rng_sample: &mut dyn FnMut() -> f64,
        ) -> Result<DecisionOutput, DecisionProviderError> {
            Err(DecisionProviderError::Transport("timeout".to_string()))
        }
    }

    #[test]
    fn all_defensive_intents_map_to_valid_l1_targets_and_transport_errors_fallback() {
        let mut engine = make_live_engine(909);
        let def_idx = 1;
        let on_ball_r = engine.state.team_states[def_idx].active_lineup_slots[0];

        // PlayerIntent::None yields None.
        engine.state.players[usize::from(on_ball_r)]
            .decision_clock
            .active_intent = PlayerIntent::None;
        assert!(engine
            .defense_intent_target_xy(def_idx, on_ball_r)
            .is_none());

        let all_intents = [
            DefensiveIntent::TightPressure,
            DefensiveIntent::SagContain,
            DefensiveIntent::FightOverScreen,
            DefensiveIntent::GoUnderScreen,
            DefensiveIntent::CallSwitch { partner_slot: 4 },
            DefensiveIntent::HedgeAndRecover,
            DefensiveIntent::BlitzTrap,
            DefensiveIntent::ContestJump,
            DefensiveIntent::StayDown,
            DefensiveIntent::DenyPass,
            DefensiveIntent::StayHome,
            DefensiveIntent::StuntAndRecover,
            DefensiveIntent::HelpRotate { target_slot: 0 },
            DefensiveIntent::Closeout { target_slot: 2 },
            DefensiveIntent::BoxOut { target_slot: 3 },
            DefensiveIntent::ChaseRebound,
        ];

        let max_x = engine.geom.half_length_m - 0.5;
        let max_y = engine.geom.half_width_m - 0.5;
        let mut tight_xy = [0.0; 2];
        let mut sag_xy = [0.0; 2];

        for intent in all_intents {
            engine.state.players[usize::from(on_ball_r)]
                .decision_clock
                .active_intent = PlayerIntent::Defense(intent);
            let xy = engine
                .defense_intent_target_xy(def_idx, on_ball_r)
                .expect("every DefensiveIntent produces an L1 target");
            assert!(xy[0].is_finite() && xy[1].is_finite());
            assert!(xy[0].abs() <= max_x + 1e-9 && xy[1].abs() <= max_y + 1e-9);
            if intent == DefensiveIntent::TightPressure {
                tight_xy = xy;
            }
            if intent == DefensiveIntent::SagContain {
                sag_xy = xy;
            }
        }

        // TightPressure must stay closer to the ball-handler than SagContain.
        let handler_r = engine.state.team_states[0].active_lineup_slots[0];
        let hx = engine.state.players[usize::from(handler_r)].x_m;
        let hy = engine.state.players[usize::from(handler_r)].y_m;
        let d_tight = libm::hypot(tight_xy[0] - hx, tight_xy[1] - hy);
        let d_sag = libm::hypot(sag_xy[0] - hx, sag_xy[1] - hy);
        assert!(
            d_tight < d_sag,
            "expected TightPressure ({d_tight:.2}m) closer to handler than SagContain ({d_sag:.2}m)"
        );

        // Transport error from a scoped provider falls back cleanly for all 5 defenders.
        let mut router = DecisionRouter::default();
        router.set_scoped_provider(
            TeamSide::Away,
            DecisionKind::DefensiveDecision,
            Arc::new(FailingTransportProvider),
        );
        engine.set_decision_router(router);
        engine.step_defense_decisions(def_idx);

        assert_eq!(engine.decision_tape().len(), 5);
        for slot in 0..5 {
            let r = engine.state.team_states[def_idx].active_lineup_slots[slot];
            let p = &engine.state.players[usize::from(r)];
            assert!(matches!(
                p.decision_clock.active_intent,
                PlayerIntent::Defense(_)
            ));
            assert!(p.help_target_valid);
        }
        assert!(engine.decision_tape().iter().all(|rec| matches!(
            rec.source,
            DecisionSource::ModelFallback { ref profile_id, .. }
                if profile_id == "failing_transport_model"
        )));
    }
}
