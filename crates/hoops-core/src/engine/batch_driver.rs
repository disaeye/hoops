//! 确定性批处理哨后控制器（`AiPostWhistleController`, §3.3）。

use super::SimulationEngine;
use crate::execution_hooks;
use crate::model::SimSink;
use crate::{commands::*, enums::*};

/// Deterministic Batch post-whistle driver (`AiPostWhistleController`, §3.3).
pub fn step_with_batch_ai(
    engine: &mut SimulationEngine,
    sink: &mut impl SimSink,
    recorded_commands: &mut Vec<AnchoredCommand>,
) -> StepStatus {
    let mut status = engine.step(sink);
    while let StepStatus::AwaitingPostWhistle {
        ruling_id,
        window_state,
        ..
    } = status
    {
        if window_state == ChallengeWindowState::Open {
            if let Some(window) = engine.active_challenge_window_snapshot() {
                let mut challenge_submitted = false;
                for team in 0..2 {
                    let execution_hooks::ChallengeChoice::NoRequest =
                        engine.batch_challenge_choice(team, window);
                    if challenge_submitted {
                        continue;
                    }
                    let side_bit = 1u8 << team;
                    let eligible = (window.eligible_sides_mask & side_bit) != 0;
                    let has_ch = engine.state.team_states[team].challenges_remaining > 0;
                    let has_to = !engine.ruleset.challenges.requires_and_charges_timeout
                        || engine.state.team_states[team].timeouts_remaining > 0;
                    if engine.ruleset.challenges.mode > 0 && eligible && has_ch && has_to {
                        let policy_side = SimulationEngine::policy_side(team);
                        let should_eval = engine.decision_router.should_invoke(
                            policy_side,
                            crate::decision::DecisionKind::GameManagement,
                        ) || (engine.state.quarter >= 4
                            && engine.state.game_clock_ds <= 1800
                            && (engine.state.team_states[0].score_on_court as i32
                                - engine.state.team_states[1].score_on_court as i32)
                                .abs()
                                <= 8);
                        if should_eval {
                            let mut ctx = std::collections::BTreeMap::new();
                            ctx.insert(
                                "situation".to_string(),
                                "coach_challenge_window".to_string(),
                            );
                            ctx.insert("ruling_id".to_string(), window.ruling_id.to_string());
                            ctx.insert(
                                "initial_rule_code".to_string(),
                                window.initial_rule_code.to_string(),
                            );
                            ctx.insert(
                                "challenges_remaining".to_string(),
                                engine.state.team_states[team]
                                    .challenges_remaining
                                    .to_string(),
                            );
                            ctx.insert(
                                "timeouts_remaining".to_string(),
                                engine.state.team_states[team]
                                    .timeouts_remaining
                                    .to_string(),
                            );
                            let late_clutch =
                                engine.state.quarter >= 4 && engine.state.game_clock_ds <= 1200;
                            let legal = vec![
                                crate::decision::LegalAction {
                                    id: "no_challenge".to_string(),
                                    label: "No Challenge".to_string(),
                                    description: "Let the on-court ruling stand and preserve challenge/timeout".to_string(),
                                    code_score: Some(if late_clutch { 0.45 } else { 0.80 }),
                                },
                                crate::decision::LegalAction {
                                    id: "challenge_call".to_string(),
                                    label: "Challenge Call".to_string(),
                                    description: "Use a coach's challenge to trigger replay review of this ruling".to_string(),
                                    code_score: Some(if late_clutch { 0.75 } else { 0.30 }),
                                },
                            ];
                            let mut rng = || 0.5;
                            if engine
                                .invoke_decision(
                                    team,
                                    crate::decision::DecisionKind::GameManagement,
                                    None,
                                    "Decide whether to use a coach's challenge on the current whistle ruling.",
                                    legal,
                                    ctx,
                                    &mut rng,
                                )
                                .as_deref()
                                == Some("challenge_call")
                            {
                                let cmd_side = if team == 0 {
                                    CommandSide::Home
                                } else {
                                    CommandSide::Away
                                };
                                let ch_cmd = IngressCommand {
                                    client_request_id: engine.state.next_ingress_seq,
                                    apply_at_tick: None,
                                    phase: CommandPhase::PostWhistle,
                                    side: cmd_side,
                                    payload: CommandPayload::Player(
                                        PlayerCoachCommand::ChallengeCall {
                                            target: ChallengeTarget::Ruling(window.ruling_id),
                                            expected_window_epoch: Some(window.window_epoch),
                                        },
                                    ),
                                };
                                if let Ok(anchored) = engine.enqueue_command(ch_cmd, sink) {
                                    recorded_commands.push(anchored);
                                    challenge_submitted = true;
                                }
                            }
                        }
                    }
                }
                if challenge_submitted {
                    status = engine.step(sink);
                    continue;
                }
            }
        }
        if let Some(ruling) = engine.state.active_pending_ruling.as_ref() {
            let sys_payload = match window_state {
                ChallengeWindowState::PendingRefereeGrant { .. } => {
                    SystemCommand::ConfirmChallengeGrant {
                        ruling_id,
                        request_seq: ruling.request_seq,
                    }
                }
                _ => SystemCommand::CloseChallengeWindow {
                    ruling_id,
                    window_epoch: ruling.window_epoch,
                },
            };
            let cmd = IngressCommand {
                client_request_id: engine.state.next_ingress_seq,
                apply_at_tick: None,
                phase: CommandPhase::PostWhistle,
                side: CommandSide::System,
                payload: CommandPayload::System(sys_payload),
            };
            if let Ok(anchored) = engine.enqueue_command(cmd, sink) {
                recorded_commands.push(anchored);
            }
        }
        status = engine.step(sink);
    }
    status
}
