//! Narrow fixtures for DEC-038: committed control ends an off-ball intent.
use crate::engine::*;
use crate::execution_hooks::{self, TeamSide};
use crate::intent::OffBallRoute;
use crate::model::VecSimSink;
use crate::offball::local_spacing;
use std::sync::{Arc, Mutex};

use crate::test_common as common;

type Seen = Arc<Mutex<Vec<u8>>>;

fn policies(seen: Seen) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::StrictOffBall, _>("record", move |request, _| {
            seen.lock()
                .unwrap()
                .push(request.observation.player.own.roster);
            Ok(Some(local_spacing(request.observation)))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    for side in [TeamSide::Home, TeamSide::Away] {
        policies
            .bind(
                side,
                execution_hooks::DecisionPointId::StrictOffBall,
                "record",
            )
            .unwrap();
    }
    policies
}

fn scene(seen: Seen) -> SimulationEngine {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen)).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 450, Some(120));
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        let player = &mut engine.state.players[roster];
        player.on_court_slot = Some(slot as u8);
        player.x_m = 2.0 + slot as f64 * 2.0;
        player.y_m = -4.0 + slot as f64 * 2.0;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = if slot == 0 {
            PlayerActionState::Dribble
        } else {
            PlayerActionState::Idle
        };
        player.footwork.dribble_status = if slot == 0 {
            DribbleStatus::Dribbling
        } else {
            DribbleStatus::None
        };
    }
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        let player = &mut engine.state.players[roster];
        player.on_court_slot = Some(slot as u8);
        player.x_m = 6.0 + slot as f64 * 1.5;
        player.y_m = -6.0 + slot as f64 * 2.0;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }
    engine.state.ball.position_m = [
        engine.state.players[usize::from(engine.state.team_states[0].active_lineup_slots[0])].x_m,
        engine.state.players[usize::from(engine.state.team_states[0].active_lineup_slots[0])].y_m,
        1.1,
    ];
    engine.state.active_play_id[0] = engine.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.slot_bindings[0] = RoleBindings::identity();
    engine
}

/// Mirror the engine's strict-slot selection: the committed holder is excluded.
fn apply(engine: &mut SimulationEngine) {
    let holder = engine
        .state
        .ball
        .owner_slot
        .filter(|slot| usize::from(*slot) / 5 == 0)
        .map(|slot| usize::from(slot) % 5);
    let mut enabled = [true; 5];
    if let Some(slot) = holder {
        enabled[slot] = false;
    }
    let mut plans = [None; 10];
    for (slot, plan) in plans.iter_mut().take(5).enumerate() {
        let roster = engine.state.team_states[0].active_lineup_slots[slot];
        let player = &engine.state.players[usize::from(roster)];
        *plan = Some((player.x_m, player.y_m, None, 0.8, false));
    }
    engine.apply_strict_offball(
        crate::engine::strict_policy::StrictOffballSlots {
            off: 0,
            enabled,
            engine_owned: [false; 5],
            must_exit: &[false; 5],
        },
        None,
        &[],
        &mut plans,
    );
}

fn active_route(engine: &SimulationEngine, roster: u8) -> Option<OffBallRoute> {
    engine.intent.strict_policy.as_ref()?.actors[usize::from(roster)]
        .as_ref()?
        .movement
        .active()
        .map(|active| active.route)
}

fn accepted(engine: &SimulationEngine, roster: u8) -> Option<u32> {
    engine.intent.strict_policy.as_ref()?.actors[usize::from(roster)]
        .as_ref()?
        .movement
        .active()
        .map(|active| active.accepted_at_tick)
}

#[test]
fn gaining_control_clears_the_route_and_passing_away_re_decides() {
    let seen: Seen = Arc::default();
    let mut engine = scene(seen.clone());
    let roster = engine.state.team_states[0].active_lineup_slots[1];
    apply(&mut engine);
    let first = accepted(&engine, roster).expect("a live route is accepted");

    // Committed control: the ball is now held by the former off-ball actor.
    engine.state.ball.owner_slot = Some(1);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.sim_tick += 2;
    apply(&mut engine);
    assert_eq!(
        active_route(&engine, roster),
        None,
        "a holder does not keep an off-ball route"
    );
    assert_eq!(
        accepted(&engine, roster),
        None,
        "the old intent is gone, not merely paused"
    );

    // The ball leaves again: the actor is asked anew from the current facts.
    let player = &mut engine.state.players[usize::from(roster)];
    player.x_m += 3.0;
    player.action_state = PlayerActionState::Idle;
    engine.state.ball.owner_slot = Some(0);
    engine.state.sim_tick += 4;
    apply(&mut engine);
    let resumed = accepted(&engine, roster).expect("a fresh off-ball route");
    assert!(
        resumed > first,
        "the resumed route is a new acceptance ({resumed} vs {first})"
    );
    assert_eq!(resumed, engine.state.sim_tick);
    let route = active_route(&engine, roster).expect("the new intent is active");
    assert!(
        route.is_finite(),
        "the re-decision is a usable route from the current facts: {route:?}"
    );
}

#[test]
fn control_does_not_interrupt_an_in_flight_atomic_action() {
    let seen: Seen = Arc::default();
    let mut engine = scene(seen);
    let roster = engine.state.team_states[0].active_lineup_slots[1];
    apply(&mut engine);
    assert!(active_route(&engine, roster).is_some());

    let player = &mut engine.state.players[usize::from(roster)];
    player.action_state = PlayerActionState::Catch;
    player.action_timer_ds = 3;
    engine.state.ball.owner_slot = Some(1);
    engine.state.sim_tick += 1;
    apply(&mut engine);
    assert_eq!(
        active_route(&engine, roster),
        None,
        "the off-ball intent is dropped on control"
    );
    let player = &engine.state.players[usize::from(roster)];
    assert_eq!(
        (player.action_state, player.action_timer_ds),
        (PlayerActionState::Catch, 3),
        "the in-flight action keeps running on its own contract"
    );
}

#[test]
fn a_real_match_never_keeps_a_route_on_the_ball_holder() {
    let seen: Seen = Arc::default();
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen)).unwrap();
    let mut commands = Vec::new();
    let mut checked = 0usize;
    for _ in 0..1200 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        let Some(holder) = engine.state.ball.owner_slot else {
            continue;
        };
        let Some(strict) = engine.intent.strict_policy.as_ref() else {
            continue;
        };
        let Some(actor) = strict.actors[usize::from(holder)].as_ref() else {
            continue;
        };
        assert!(
            actor.movement.active().is_none(),
            "holder {holder} kept an off-ball route at tick {}",
            engine.state.sim_tick
        );
        checked += 1;
    }
    assert!(checked > 0, "the fixture must contain held-ball ticks");
}
