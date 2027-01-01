//! Local fixtures for short-handed 4-player lineups. No hook in production builds.
use crate::engine::*;
use crate::model::VecSimSink;

use crate::test_common as common;

fn remove_home_slot(engine: &mut SimulationEngine, empty_slot: usize) {
    let removed = engine.state.team_states[0].active_lineup_slots[empty_slot];
    assert_ne!(removed, ROSTER_IDX_NONE);
    engine.state.team_states[0].active_lineup_slots[empty_slot] = ROSTER_IDX_NONE;
    engine.state.players[usize::from(removed)].on_court_slot = None;
}

fn live_frontcourt(engine: &mut SimulationEngine) {
    let state = &mut engine.state;
    state.game_phase = GamePhase::LiveBall;
    state.q1_game_clock_ever_started = true;
    state.game_clock_running = true;
    state.shot_clock_running = true;
    set_clocks_exact_ds(state, 4000, Some(240));
    state.possession_side = Some(CommandSide::Home);
    state.ball.ball_state = BallState::Held;
    state.ball.owner_slot = Some(0);
    state.ball.last_team_control_side = Some(CommandSide::Home);
    state.ball.position_m = [4.0, 0.0, 1.2];
    state.ball_in_frontcourt = true;
    let handler = state.team_states[0].active_lineup_slots[0];
    state.players[usize::from(handler)].x_m = 4.0;
    state.players[usize::from(handler)].y_m = 0.0;
}

#[test]
fn shorthanded_four_man_lineup_keeps_playing() {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    remove_home_slot(&mut engine, 3);
    live_frontcourt(&mut engine);
    let mut sink = VecSimSink::default();
    for _ in 0..40 {
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    }
    assert!(engine.state.sim_tick > 1, "the simulation kept running");
}
