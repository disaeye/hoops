mod common;

use common::make_init_spec;
use hoops_core::execution_hooks::{
    DecisionPoint, MatchPolicies, OnBallAction, OnBallCadence, PolicyRegistry, TeamSide,
};
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::tactics::CandidateAction;
use hoops_core::*;

fn scene(policies: MatchPolicies, immediate_release_only: bool) -> SimulationEngine {
    let mut engine =
        SimulationEngine::new_with_policies(&make_init_spec(42), &mut NullSimSink, policies)
            .unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 4800, Some(120));
    let positions = [
        (5.5, 0.0),
        (6.3, -3.8),
        (8.0, 4.9),
        (10.0, 6.0),
        (10.4, -6.0),
        (3.0, 0.5),
        (3.2, -2.0),
        (5.5, 4.8),
        (7.0, 6.4),
        (7.5, -5.6),
    ];
    for (slot, (x, y)) in positions.into_iter().enumerate() {
        let p = &mut engine.state.players[(slot / 5) * 15 + slot % 5];
        p.x_m = x;
        p.y_m = y;
    }
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.position_m = [5.5, 0.0, 1.22];
    engine.state.ball.live_ball_03s_restricted = immediate_release_only;
    engine.state.players[0].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    engine.state.players[0].feet_set_ticks = 6;
    engine
}

/// ISS-039: a registered on-ball policy must receive the facts needed to explain
/// a late-game choice — quarter, score, both clocks, attack direction, the
/// holder's own footwork and control state, the visible outlets, and the action
/// the engine has already committed to.
/// `scene` is written in first-half coordinates. From the third period on the
/// basket authority mirrors the floor, so a second-half scene must be mirrored
/// with it rather than the fixture assuming a fixed attacking side.
fn second_half_scene(policies: MatchPolicies, quarter: u8) -> SimulationEngine {
    let mut engine = scene(policies, false);
    engine.state.quarter = quarter;
    engine.state.q1_game_clock_ever_started = true;
    for player in engine.state.players.iter_mut() {
        player.x_m = -player.x_m;
        player.facing_rad = core::f64::consts::PI - player.facing_rad;
    }
    engine.state.ball.position_m[0] = -engine.state.ball.position_m[0];
    engine
}

/// A defended holding scene: nobody is open, so an accepted Hold should persist
/// instead of re-reading the floor on every tick.
fn holding_scene(policies: MatchPolicies) -> SimulationEngine {
    let mut engine = second_half_scene(policies, 4);
    set_clocks_exact_ds(&mut engine.state, 600, Some(120));
    // Keep all teammates outside the holder's outlet range and defenders away
    // from the holder; this is a safe, but intentionally unattractive, Hold.
    for slot in 1..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        engine.state.players[roster].x_m = 12.0;
        engine.state.players[roster].y_m = (slot as f64 - 3.0) * 0.8;
    }
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[roster].x_m = 0.0;
        engine.state.players[roster].y_m = (slot as f64 - 2.0) * 1.2;
    }
    engine
}

fn hold_first_policy(asked: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallCadence, _>("open", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<OnBallAction, _>("hold", move |req, _| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(req
                .candidates
                .iter()
                .find(|&&action| action == CandidateAction::Hold)
                .copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallCadence::ID, "open")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "hold")
        .unwrap();
    policies
}

/// ISS-040: an accepted Hold is a commitment with a lifetime, not a one-tick no-op.
#[test]
fn an_accepted_hold_persists_without_re_deciding_every_tick() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let mut engine = holding_scene(hold_first_policy(asked.clone()));
    let mut sink = VecSimSink::default();
    let start = engine.state.sim_tick;
    let start_xy = (engine.state.players[0].x_m, engine.state.players[0].y_m);
    let mut seen_ticks = Vec::new();
    for _ in 0..12 {
        let before = asked.load(Ordering::Relaxed);
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        if asked.load(Ordering::Relaxed) > before {
            seen_ticks.push(engine.state.ball.owner_slot);
        }
        if engine.state.ball.owner_slot != Some(0) {
            break;
        }
    }
    assert!(
        asked.load(Ordering::Relaxed) < 12,
        "the commitment must suppress some of the 12 re-reads, got {}",
        asked.load(Ordering::Relaxed)
    );
    assert!(engine.state.sim_tick > start);
    // Persisting is not standing still: the holder keeps moving under its own
    // ordinary movement rather than being frozen by the commitment.
    let moved = libm::hypot(
        engine.state.players[0].x_m - start_xy.0,
        engine.state.players[0].y_m - start_xy.1,
    );
    assert!(
        moved > 1.0e-3,
        "the holding player must still move, displacement {moved}"
    );
}
