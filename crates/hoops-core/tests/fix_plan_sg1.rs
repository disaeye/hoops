//! FIX_PLAN 子目标 1 的回归测试：回合事件语义（ISS-013）。
mod common;

use common::make_init_spec_with_ruleset;
use hoops_core::rules::*;
use hoops_core::*;

// ---------------------------------------------------------------------------
// ISS-013：接球脱手后由目标球员救回，不是新的回合。
// ---------------------------------------------------------------------------

/// 散球（传球脱手）场景：球在 recoverer 手边静止，其他球员都远离。
fn loose_pass_scene(
    passer: u8,
    recoverer: u8,
    recoverer_side: usize,
) -> (SimulationEngine, VecSimSink) {
    let spec = make_init_spec_with_ruleset(321, RuleSet::nba_default(), "home", "away", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::ReboundScramble;
    engine.state.scramble_ticks = 0;
    engine.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
        prior_offense: CommandSide::Home,
        passer_roster_idx: passer,
    });
    engine.loose_pass_target_roster = Some(passer + 1);
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.possession_id = 7;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 6000, Some(1400));
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Loose;
    engine.state.ball.owner_slot = None;
    engine.state.ball.position_m = [8.0, 0.0, 1.0];
    engine.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    for team_idx in 0..2 {
        for p_pos in 0..5 {
            let r = engine.state.team_states[team_idx].active_lineup_slots[p_pos];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let p = &mut engine.state.players[usize::from(r)];
            if r == recoverer {
                p.x_m = 8.4;
                p.y_m = 0.3;
            } else {
                p.x_m = -9.0;
                p.y_m = ((p_pos as f64) - 2.0) * 2.5;
            }
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.z_m = 0.0;
            p.on_court_slot = Some((team_idx * 5 + p_pos) as u8);
        }
    }
    let _ = recoverer_side;
    (engine, sink)
}

fn event_counts(sink: &VecSimSink, passer: u8, recoverer: u8) -> (usize, usize) {
    let completed = sink
        .events
        .iter()
        .filter(|e| {
            matches!(
                &e.payload,
                GameRecordEventPayload::PassCompleted {
                    passer_roster_idx,
                    catcher_roster_idx,
                    bobbled_recovered: 1,
                } if *passer_roster_idx == passer && *catcher_roster_idx == recoverer
            )
        })
        .count();
    let established = sink
        .events
        .iter()
        .filter(|e| {
            matches!(
                &e.payload,
                GameRecordEventPayload::PossessionEstablished { .. }
            )
        })
        .count();
    (completed, established)
}

#[test]
fn a_loose_pass_recovered_by_its_target_completes_the_pass_without_a_new_possession() {
    let (mut engine, mut sink) = loose_pass_scene(0, 1, 0);
    for _ in 0..6 {
        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        if engine.state.game_phase == GamePhase::LiveBall {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
    assert_eq!(engine.state.possession_id, 7, "same possession");
    assert_eq!(engine.state.ball.owner_slot, Some(1));
    let (completed, established) = event_counts(&sink, 0, 1);
    assert_eq!(completed, 1, "target recovery is a bobbled pass completion");
    assert_eq!(
        established, 0,
        "no PossessionEstablished inside the same possession"
    );
    assert_eq!(engine.loose_pass_target_roster, None, "scratch is cleared");
}

#[test]
fn a_loose_pass_recovered_by_another_teammate_is_neither_a_pass_nor_a_new_possession() {
    let (mut engine, mut sink) = loose_pass_scene(0, 2, 0);
    for _ in 0..6 {
        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        if engine.state.game_phase == GamePhase::LiveBall {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
    assert_eq!(engine.state.possession_id, 7);
    assert_eq!(engine.state.ball.owner_slot, Some(2));
    let (completed, established) = event_counts(&sink, 0, 2);
    assert_eq!(completed, 0, "not the pass target");
    assert_eq!(established, 0);
}

#[test]
fn a_loose_pass_recovered_by_the_defense_still_establishes_a_new_possession() {
    let (mut engine, mut sink) = loose_pass_scene(0, 15, 1);
    for _ in 0..6 {
        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        if engine.state.game_phase == GamePhase::LiveBall {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
    assert_eq!(engine.state.possession_side, Some(CommandSide::Away));
    assert_ne!(
        engine.state.possession_id, 7,
        "defense recovery starts a new possession"
    );
    let (completed, established) = event_counts(&sink, 0, 15);
    assert_eq!(completed, 0);
    assert_eq!(established, 1);
}
