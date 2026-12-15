//! L4 教练决策入口：统一决策观测构建、`invoke_decision` 路由、暂停与挑战决策。

use crate::engine::SimulationEngine;
use crate::enums::*;
use crate::execution_hooks;
use crate::model::ChallengeWindowSnapshotV1;
use crate::rotation::player_fatigue;

impl SimulationEngine {
    pub(in crate::engine) fn build_court_observation(
        &self,
        team_idx: usize,
        actor_roster_idx: Option<u8>,
        context: std::collections::BTreeMap<String, String>,
    ) -> crate::decision::CourtObservation {
        let side = Self::policy_side(team_idx);
        let attack_direction = crate::rules::attack_direction(self.state.quarter, team_idx);
        let mut players = Vec::with_capacity(10);
        for t in 0..2 {
            for slot in 0..5 {
                let r = self.state.team_states[t].active_lineup_slots[slot];
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let p = &self.state.players[usize::from(r)];
                let global_slot = (t * 5 + slot) as u8;
                players.push(crate::decision::ObservedPlayer {
                    roster_idx: r,
                    slot: slot as u8,
                    is_offense: t == team_idx,
                    has_ball: self.state.ball.owner_slot == Some(global_slot),
                    x_m: (p.x_m * 100.0).round() / 100.0,
                    y_m: (p.y_m * 100.0).round() / 100.0,
                    vx_m_s: (p.vx_m_s * 100.0).round() / 100.0,
                    vy_m_s: (p.vy_m_s * 100.0).round() / 100.0,
                    stamina: ((1.0 - player_fatigue(p, &self.tunables)).clamp(0.0, 1.0) * 1000.0)
                        .round()
                        / 1000.0,
                    personal_fouls: p.personal_fouls,
                    action_state: format!("{:?}", p.action_state),
                });
            }
        }
        crate::decision::CourtObservation {
            tick: self.state.sim_tick,
            quarter: self.state.quarter,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: self.state.shot_clock_ds,
            home_score: self.state.team_states[0].score_on_court,
            away_score: self.state.team_states[1].score_on_court,
            side,
            actor_roster_idx,
            attack_direction,
            ball_xyz_m: [
                (self.state.ball.position_m[0] * 100.0).round() / 100.0,
                (self.state.ball.position_m[1] * 100.0).round() / 100.0,
                (self.state.ball.position_m[2] * 100.0).round() / 100.0,
            ],
            active_play_id: Some(self.state.active_play_id[team_idx].as_str().to_string()),
            players,
            context,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn invoke_decision(
        &mut self,
        team_idx: usize,
        kind: crate::decision::DecisionKind,
        actor_roster_idx: Option<u8>,
        instruction: &str,
        legal_actions: Vec<crate::decision::LegalAction>,
        context: std::collections::BTreeMap<String, String>,
        rng_sample: &mut dyn FnMut() -> f64,
    ) -> Option<String> {
        if legal_actions.is_empty() {
            return None;
        }
        let side = Self::policy_side(team_idx);
        let observation = self.build_court_observation(team_idx, actor_roster_idx, context);
        let input = crate::decision::DecisionInput {
            kind,
            instruction: instruction.to_string(),
            observation,
            legal_actions,
        };
        let provider = self
            .decision_router
            .provider_for_actor(side, actor_roster_idx, kind);
        let provider_id = provider.id().to_string();
        match provider.decide(&input, rng_sample) {
            Ok(out) => {
                let matched = input.legal_actions.iter().find(|a| a.id == out.action_id);
                if let Some(action) = matched {
                    if self.decision_router.record_tape()
                        && self.decision_tape.len() < self.decision_router.max_tape_records()
                    {
                        self.decision_tape.push(crate::decision::DecisionRecord {
                            tick: self.state.sim_tick,
                            quarter: self.state.quarter,
                            game_clock_ds: self.state.game_clock_ds,
                            side,
                            kind,
                            actor_roster_idx,
                            action_id: action.id.clone(),
                            action_label: action.label.clone(),
                            confidence: out.confidence,
                            probabilities: out.probabilities,
                            rationale: out.rationale,
                            cadence_ticks: actor_roster_idx.and_then(|r| {
                                self.state
                                    .players
                                    .get(usize::from(r))
                                    .map(|p| p.decision_clock.last_cadence_ticks)
                            }),
                            source: out.source,
                        });
                    }
                    Some(action.id.clone())
                } else {
                    if self.decision_router.record_tape()
                        && self.decision_tape.len() < self.decision_router.max_tape_records()
                    {
                        self.decision_tape.push(crate::decision::DecisionRecord {
                            tick: self.state.sim_tick,
                            quarter: self.state.quarter,
                            game_clock_ds: self.state.game_clock_ds,
                            side,
                            kind,
                            actor_roster_idx,
                            action_id: input.legal_actions[0].id.clone(),
                            action_label: input.legal_actions[0].label.clone(),
                            confidence: None,
                            probabilities: None,
                            rationale: Some(format!("illegal action '{}' rejected", out.action_id)),
                            cadence_ticks: actor_roster_idx.and_then(|r| {
                                self.state
                                    .players
                                    .get(usize::from(r))
                                    .map(|p| p.decision_clock.last_cadence_ticks)
                            }),
                            source: crate::decision::DecisionSource::ModelFallback {
                                profile_id: provider_id,
                                reason: format!("illegal action_id '{}'", out.action_id),
                            },
                        });
                    }
                    None
                }
            }
            Err(err) => {
                if self.decision_router.record_tape()
                    && self.decision_tape.len() < self.decision_router.max_tape_records()
                {
                    self.decision_tape.push(crate::decision::DecisionRecord {
                        tick: self.state.sim_tick,
                        quarter: self.state.quarter,
                        game_clock_ds: self.state.game_clock_ds,
                        side,
                        kind,
                        actor_roster_idx,
                        action_id: input.legal_actions[0].id.clone(),
                        action_label: input.legal_actions[0].label.clone(),
                        confidence: None,
                        probabilities: None,
                        rationale: Some(format!("provider error: {err}")),
                        cadence_ticks: actor_roster_idx.and_then(|r| {
                            self.state
                                .players
                                .get(usize::from(r))
                                .map(|p| p.decision_clock.last_cadence_ticks)
                        }),
                        source: crate::decision::DecisionSource::ModelFallback {
                            profile_id: provider_id,
                            reason: err.to_string(),
                        },
                    });
                }
                None
            }
        }
    }

    pub(in crate::engine) fn choose_auto_timeout(
        &mut self,
        team_idx: usize,
        def_idx: usize,
    ) -> execution_hooks::TimeoutChoice {
        use execution_hooks::TimeoutChoice::{Call, Continue};
        let team = self.team_policy_observation(team_idx);
        let observation = execution_hooks::TimeoutObservation {
            team,
            remaining_timeouts: self.state.team_states[team_idx].timeouts_remaining,
            opponent_scoring_run: u16::from(self.state.scoring_run_pts[def_idx]),
        };
        let side = Self::policy_side(team_idx);
        let has_custom_gm = self
            .decision_router
            .has_custom_provider(side, crate::decision::DecisionKind::GameManagement);
        if self
            .decision_router
            .should_invoke(side, crate::decision::DecisionKind::GameManagement)
        {
            let mut ctx = std::collections::BTreeMap::new();
            ctx.insert(
                "remaining_timeouts".to_string(),
                observation.remaining_timeouts.to_string(),
            );
            ctx.insert(
                "opponent_scoring_run".to_string(),
                observation.opponent_scoring_run.to_string(),
            );
            let legal = vec![
                crate::decision::LegalAction {
                    id: "continue".to_string(),
                    label: "Continue Play".to_string(),
                    description: "Keep playing without calling a timeout".to_string(),
                    code_score: Some(0.5),
                },
                crate::decision::LegalAction {
                    id: "call_timeout".to_string(),
                    label: "Call Timeout".to_string(),
                    description: "Stop the opponent run or draw up a play with a timeout"
                        .to_string(),
                    code_score: Some({
                        let deficit = i32::from(observation.team.score[def_idx])
                            - i32::from(observation.team.score[team_idx]);
                        let run = observation.opponent_scoring_run;
                        if run >= 8
                            || (observation.team.quarter >= 4
                                && observation.team.game_clock_ds <= 900
                                && (1..=6).contains(&deficit)
                                && run >= 2)
                        {
                            1.0
                        } else {
                            0.2
                        }
                    }),
                },
            ];
            let mut zero_rng = || 0.5;
            if let Some(chosen_id) = self.invoke_decision(
                team_idx,
                crate::decision::DecisionKind::GameManagement,
                None,
                "Decide whether to call a timeout or continue play.",
                legal,
                ctx,
                &mut zero_rng,
            ) {
                if has_custom_gm {
                    return if chosen_id == "call_timeout" {
                        Call
                    } else {
                        Continue
                    };
                }
            }
        }
        let candidates = [Continue, Call];
        let proposed = execution_hooks::decide_without_rng(
            self.policies.at::<execution_hooks::CallTimeout>(team.side),
            &observation,
            &candidates,
            &observation,
            |obs| {
                let deficit =
                    i32::from(obs.team.score[def_idx]) - i32::from(obs.team.score[team_idx]);
                let run = obs.opponent_scoring_run;
                Some(
                    if run >= 8
                        || (obs.team.quarter >= 4
                            && obs.team.game_clock_ds <= 900
                            && (1..=6).contains(&deficit)
                            && run >= 2)
                    {
                        Call
                    } else {
                        Continue
                    },
                )
            },
            |choice| candidates.contains(choice),
        );
        self.accept_policy::<execution_hooks::CallTimeout>(team_idx, proposed)
            .unwrap_or(Continue)
    }

    /// Batch coaching sees the public ruling, never `PendingRuling::ground_truth`.
    /// Requesting a challenge is still exclusively an external command.
    pub(in crate::engine) fn batch_challenge_choice(
        &mut self,
        team_idx: usize,
        window: ChallengeWindowSnapshotV1,
    ) -> execution_hooks::ChallengeChoice {
        use execution_hooks::ChallengeChoice::NoRequest;
        let team = self.team_policy_observation(team_idx);
        let runtime = &self.state.team_states[team_idx];
        let observation = execution_hooks::ChallengeObservation {
            team,
            window,
            remaining_challenges: runtime.challenges_remaining,
            remaining_timeouts: runtime.timeouts_remaining,
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies
                .at::<execution_hooks::ChallengeWindow>(team.side),
            &observation,
            &[NoRequest],
            &(),
            |_| Some(NoRequest),
            |choice| *choice == NoRequest,
        );
        self.accept_policy::<execution_hooks::ChallengeWindow>(team_idx, proposed)
            .unwrap_or(NoRequest)
    }
}
