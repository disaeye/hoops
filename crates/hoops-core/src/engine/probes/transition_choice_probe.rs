//! Fixed process counterfactuals for transition choice and responsibility handoff.
use crate::engine::*;
use crate::execution_hooks::{self, DecisionPoint, MatchPolicies, PolicyRegistry, TeamSide};
use crate::model::VecSimSink;
use std::sync::{Arc, Mutex};

use crate::test_common as common;

type Seen = Arc<Mutex<Vec<execution_hooks::TransitionWindowObservation>>>;

fn policies(seen: Seen) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<execution_hooks::TransitionWindow, _>("record-transition", move |request, _| {
            seen.lock().unwrap().push(*request.observation);
            Ok(Some(execution_hooks::transition_window_ticks(
                request.observation,
                50,
            )))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    for side in [TeamSide::Home, TeamSide::Away] {
        policies
            .bind(
                side,
                execution_hooks::TransitionWindow::ID,
                "record-transition",
            )
            .unwrap();
    }
    policies
}

#[derive(Clone, Copy)]
struct FixedGeometry {
    handler_x: f64,
    defender_xs: [f64; 5],
    runner_xs: [f64; 5],
    nearest_defender_y: f64,
    transition_push: u8,
}

fn engine(geometry: FixedGeometry, seen: Seen) -> (SimulationEngine, VecSimSink) {
    let spec = common::make_init_spec(51);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen)).unwrap();
    let home = engine.state.team_states[0].active_lineup_slots;
    let away = engine.state.team_states[1].active_lineup_slots;
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = false;
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.owner_slot = Some(0);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    engine.state.transition_window_ds = [0; 2];
    engine.state.transition_lanes = None;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 2400, Some(200));
    engine.tunables.decision.transition_push_scale = 1.0;
    engine.teams[0].tactics.transition_push = geometry.transition_push;
    engine.teams[0].tactics.orb_crash_count = 0;

    for slot in 0..5 {
        let runner = &mut engine.state.players[usize::from(home[slot])];
        runner.x_m = geometry.runner_xs[slot];
        runner.y_m = (slot as f64 - 2.0) * 1.6;
        runner.vx_m_s = 0.0;
        runner.vy_m_s = 0.0;
        runner.z_m = 0.0;
        runner.vz_m_s = 0.0;
        runner.action_state = if slot == 0 {
            PlayerActionState::Dribble
        } else {
            PlayerActionState::Idle
        };
        runner.action_timer_ds = 0;
        runner.footwork.dribble_status = if slot == 0 {
            DribbleStatus::Dribbling
        } else {
            DribbleStatus::None
        };

        let defender = &mut engine.state.players[usize::from(away[slot])];
        defender.x_m = geometry.defender_xs[slot];
        defender.y_m = if slot == 0 {
            geometry.nearest_defender_y
        } else {
            (slot as f64 - 2.0) * 2.3
        };
        defender.vx_m_s = 0.0;
        defender.vy_m_s = 0.0;
        defender.z_m = 0.0;
        defender.vz_m_s = 0.0;
        defender.action_state = PlayerActionState::Idle;
        defender.action_timer_ds = 0;
    }
    engine.state.ball.position_m = [geometry.handler_x, 0.0, 1.1];
    engine.state.ball.velocity_m_s = [0.0; 3];
    (engine, sink)
}

fn advantageous_geometry() -> FixedGeometry {
    FixedGeometry {
        handler_x: -5.0,
        defender_xs: [-5.0, -6.0, -7.0, -8.0, -9.0],
        runner_xs: [-4.0, -3.5, -2.0, -8.0, -10.0],
        nearest_defender_y: 0.0,
        transition_push: 0,
    }
}

fn borderline_geometry(transition_push: u8) -> FixedGeometry {
    FixedGeometry {
        handler_x: -5.0,
        defender_xs: [-7.0, -3.0, -2.0, 3.0, 4.0],
        runner_xs: [-4.0, -3.5, -2.0, -8.0, -10.0],
        nearest_defender_y: 2.5,
        transition_push,
    }
}

fn settled_geometry() -> FixedGeometry {
    FixedGeometry {
        handler_x: 5.0,
        defender_xs: [6.0, 7.0, 8.0, 9.0, 10.0],
        runner_xs: [0.0, 1.0, 2.0, 3.0, 4.0],
        nearest_defender_y: 3.5,
        transition_push: 100,
    }
}

fn start_with_control(scene: &mut SimulationEngine) {
    let handler = scene.state.team_states[0].active_lineup_slots[0];
    let player = &mut scene.state.players[usize::from(handler)];
    player.action_state = PlayerActionState::Catch;
    player.action_timer_ds = 0;
    player.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    scene.state.ball.ball_state = BallState::Held;
    scene.state.ball.owner_slot = Some(0);
    scene.state.ball.last_team_control_side = Some(CommandSide::Home);
    scene.state.possession_side = Some(CommandSide::Home);
    scene.state.ball_in_frontcourt = false;
    scene.state.transition_window_ds = [0; 2];
    scene.state.transition_lanes = None;
}

#[test]
fn transition_opportunity_uses_committed_defenders_and_advantage_not_team_push() {
    let seen = Seen::default();
    let (mut fast, fast_sink) = engine(advantageous_geometry(), seen.clone());
    start_with_control(&mut fast);
    fast.start_offensive_possession(0, false, true);
    let fast_window = fast.state.transition_window_ds[0];
    assert!(
        (14..=48).contains(&fast_window),
        "advantage should open a real transition window"
    );
    assert_eq!(fast.teams[0].tactics.transition_push, 0);
    assert_eq!(fast.tunables.decision.transition_push_scale, 1.0);
    assert_eq!(
        seen.lock().unwrap().last().unwrap().defenders_ahead_of_ball,
        0
    );

    let seen = Seen::default();
    let (mut set, set_sink) = engine(settled_geometry(), seen.clone());
    start_with_control(&mut set);
    set.start_offensive_possession(0, false, true);
    assert_eq!(
        set.state.transition_window_ds[0], 0,
        "a set defense should deny the automatic run"
    );
    assert_eq!(
        seen.lock().unwrap().last().unwrap().defenders_ahead_of_ball,
        5
    );
    assert_eq!(
        fast.state.possession_id, set.state.possession_id,
        "same committed control fact"
    );
    assert_eq!(
        fast_sink
            .events
            .iter()
            .filter(|e| matches!(
                e.payload,
                GameRecordEventPayload::PossessionEstablished { .. }
            ))
            .count(),
        0
    );
    assert_eq!(
        set_sink
            .events
            .iter()
            .filter(|e| matches!(
                e.payload,
                GameRecordEventPayload::PossessionEstablished { .. }
            ))
            .count(),
        0
    );
}

#[test]
fn tactic_push_tunes_only_a_borderline_opportunity_and_cannot_create_one_against_set_defense() {
    let mut windows = Vec::new();
    for push in [0u8, 100] {
        let (mut engine, _) = engine(borderline_geometry(push), Seen::default());
        engine.policies = MatchPolicies::default();
        engine.tunables.decision.transition_push_scale = 1.0;
        engine.teams[0].tactics.transition_push = push;
        start_with_control(&mut engine);
        engine.start_offensive_possession(0, false, true);
        windows.push(engine.state.transition_window_ds[0]);
    }
    assert_ne!(
        windows[0], windows[1],
        "preference may tune a real borderline opportunity"
    );
    assert!(
        windows.iter().all(|window| *window == 0 || *window >= 14),
        "a borderline opportunity is either explicitly inactive or has a valid live window"
    );

    let (mut settled, _) = engine(settled_geometry(), Seen::default());
    settled.tunables.decision.transition_push_scale = 1.0;
    settled.teams[0].tactics.transition_push = 100;
    start_with_control(&mut settled);
    settled.start_offensive_possession(0, false, true);
    assert_eq!(
        settled.state.transition_window_ds[0], 0,
        "maximum transition_push cannot turn a set defense into a fast-break window"
    );
}

#[test]
fn end_transition_policy_ends_only_lane_duty_not_control_or_the_new_play() {
    let ended = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&ended);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<execution_hooks::EndTransition, _>("record-end", move |request, _| {
            record.lock().unwrap().push(*request.observation);
            Ok(Some(true))
        })
        .unwrap();
    registry
        .register::<execution_hooks::TransitionWindow, _>("open", |_, _| Ok(Some(24)))
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(
            TeamSide::Home,
            execution_hooks::EndTransition::ID,
            "record-end",
        )
        .unwrap();
    policies
        .bind(
            TeamSide::Home,
            execution_hooks::TransitionWindow::ID,
            "open",
        )
        .unwrap();

    let (mut engine, mut sink) = engine(advantageous_geometry(), Seen::default());
    engine.policies = policies;
    start_with_control(&mut engine);
    engine.start_offensive_possession(0, false, true);
    assert_eq!(engine.state.transition_window_ds[0], 24);
    engine.state.ball.position_m[0] = 5.0;
    engine.state.ball_in_frontcourt = true;
    for slot in 0..5 {
        let r = engine.state.team_states[0].active_lineup_slots[slot];
        engine.state.players[usize::from(r)].x_m = 6.0 + slot as f64;
    }
    for slot in 0..5 {
        let roster = engine.state.team_states[1].active_lineup_slots[slot];
        let defender = &mut engine.state.players[usize::from(roster)];
        defender.x_m = -2.0 - slot as f64;
        defender.y_m = -4.0 + slot as f64 * 2.0;
    }
    assert!(matches!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    let window = ended.lock().unwrap();
    assert_eq!(window.len(), 1);
    assert!(window[0].frontcourt_players >= 4);
    assert_eq!(window[0].remaining_ds, 23);
    assert_eq!(
        engine.state.ball.owner_slot,
        Some(0),
        "ending pace is not a turnover or handoff"
    );
    assert_eq!(engine.state.possession_side, Some(CommandSide::Home));
    assert_eq!(
        engine.state.transition_window_ds[0], 0,
        "the accepted end-transition policy closes the window"
    );
    assert!(
        engine.state.transition_lanes.is_none(),
        "lane duties are released on the handoff"
    );
}

#[test]
fn settled_defense_context_changes_the_accepted_transition_intent_with_control_fixed() {
    for (geometry, expected) in [(advantageous_geometry(), true), (settled_geometry(), false)] {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<execution_hooks::TransitionWindow, _>("geometry-only", |request, _| {
                Ok(Some(execution_hooks::transition_window_ticks(
                    request.observation,
                    50,
                )))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(
                TeamSide::Home,
                execution_hooks::TransitionWindow::ID,
                "geometry-only",
            )
            .unwrap();
        let (mut engine, _) = engine(geometry, Seen::default());
        engine.policies = policies;
        start_with_control(&mut engine);
        engine.start_offensive_possession(0, false, true);
        assert_eq!(engine.state.transition_window_ds[0] > 0, expected);
    }
}
