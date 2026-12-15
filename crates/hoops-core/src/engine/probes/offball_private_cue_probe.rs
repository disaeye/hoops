//! Narrow fixtures for DEC-041/051/059/062: hidden facts must not reach the
//! personal off-ball request, and facing/ball flags come from local cues.
use crate::engine::*;
use crate::execution_hooks::{self, TeamSide};
use crate::model::VecSimSink;
use crate::offball::local_spacing;
use crate::perception::{project_player_observation, PlayerMemory};
use std::sync::{Arc, Mutex};

use crate::test_common as common;

#[derive(Debug, Clone, PartialEq)]
struct RequestFact {
    roster: u8,
    view: String,
    candidates: Vec<String>,
    proposal: String,
}

type Seen = Arc<Mutex<Vec<RequestFact>>>;

fn policies(seen: Seen) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::StrictOffBall, _>("record", move |request, _| {
            let proposal = local_spacing(request.observation);
            seen.lock().unwrap().push(RequestFact {
                roster: request.observation.player.own.roster,
                view: format!("{:?}", request.observation),
                candidates: request
                    .candidates
                    .iter()
                    .map(|candidate| format!("{candidate:?}"))
                    .collect(),
                proposal: format!("{proposal:?}"),
            });
            Ok(Some(proposal))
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

fn pass(target_slot: u8, passer_slot: u8) -> PassFlightContext {
    PassFlightContext {
        passer_slot: CourtSlot::new_checked(passer_slot),
        target_slot: CourtSlot::new_checked(target_slot),
        pass_kind: 0,
        is_extra_pass: false,
        ticks_elapsed: 3,
        total_flight_ticks: 12,
        start_pos_m: [2.0, 0.0, 1.2],
        target_pos_m: [10.0, 4.0, 1.4],
        intercepted_by: None,
        will_bobble: false,
    }
}

fn scene(seen: Seen, target_slot: u8) -> SimulationEngine {
    scene_with(policies(seen), Some(target_slot))
}

fn held_scene(policies: MatchPolicies, strict_actor: bool) -> SimulationEngine {
    held_scene_at(policies, strict_actor, [10.0, 4.0])
}

fn held_scene_at(
    policies: MatchPolicies,
    strict_actor: bool,
    ball_xy: [f64; 2],
) -> SimulationEngine {
    held_scene_opts(policies, strict_actor, ball_xy, false)
}

/// `keep_linear_playbook = true` leaves the V1 play attached so the actor owns a
/// phase instruction while no V2 graph exists; used by the DEC-078 differential
/// probe that checks private-cue isolation does not depend on the actor being
/// instruction-less.
fn held_scene_opts(
    policies: MatchPolicies,
    strict_actor: bool,
    ball_xy: [f64; 2],
    keep_linear_playbook: bool,
) -> SimulationEngine {
    let mut engine = scene_with(policies, None);
    // No graph (and, unless requested, no play): without a role instruction the
    // strict decision falls back to spacing/Hold and stays planted for this probe.
    engine.playbook_graphs.clear();
    if !keep_linear_playbook {
        engine.playbooks.clear();
    }
    engine.state.ball.pass_ctx = None;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    let owner = engine.state.team_states[0].active_lineup_slots[0];
    engine.state.players[usize::from(owner)].x_m = ball_xy[0];
    engine.state.players[usize::from(owner)].y_m = ball_xy[1];
    engine.state.players[usize::from(owner)]
        .footwork
        .dribble_status = DribbleStatus::Dribbling;
    engine.state.players[usize::from(owner)].action_state = PlayerActionState::Dribble;
    engine.state.ball.position_m = [ball_xy[0], ball_xy[1], 1.1];
    engine.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
    if strict_actor {
        let roster = engine.state.team_states[0].active_lineup_slots[2];
        let player = &mut engine.state.players[usize::from(roster)];
        player.x_m = 2.0;
        player.y_m = 0.0;
        player.facing_rad = core::f64::consts::PI;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
    }
    engine
}

fn scene_with(policies: MatchPolicies, target_slot: Option<u8>) -> SimulationEngine {
    let mut spec = common::make_init_spec(42);
    let mut node = common::make_graph_node(0, 60, None, &[]);
    for (role, action) in node.actions.iter_mut().enumerate() {
        *action = common::make_graph_action(
            if role == 1 {
                PlayActionKindV2::SetScreen
            } else {
                PlayActionKindV2::SpaceAnchor
            },
            4,
            0,
            if role == 1 { 4 } else { 0 },
            0.9,
        );
    }
    spec.playbook_graphs.push(CompiledPlaybookGraphV2 {
        play_id: spec.playbooks[0].play_id,
        initial_node: 0,
        nodes: vec![node],
        edges: Vec::new(),
    });
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = if target_slot.is_some() {
        BallState::PassFlight
    } else {
        BallState::Held
    };
    engine.state.ball.pass_ctx = target_slot.map(|slot| pass(slot, 0));
    engine.state.ball.owner_slot = if target_slot.is_some() { None } else { Some(0) };
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    engine.state.transition_window_ds[0] = 0;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 450, Some(120));
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        let player = &mut engine.state.players[roster];
        player.on_court_slot = Some(slot as u8);
        player.x_m = 4.0 + slot as f64 * 1.8;
        player.y_m = -4.0 + slot as f64 * 2.0;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
        player.footwork.dribble_status = DribbleStatus::None;
    }
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        let player = &mut engine.state.players[roster];
        player.on_court_slot = Some(slot as u8);
        player.x_m = 7.0 + slot as f64 * 1.2;
        player.y_m = -5.0 + slot as f64 * 2.2;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }
    engine.state.ball.position_m = [10.0, 4.0, 1.4];
    engine.state.ball.velocity_m_s = [6.0, 2.0, 0.4];
    engine.state.active_play_id[0] = engine.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.slot_bindings[0] = RoleBindings::identity();
    engine
}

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
    let receiver = engine
        .state
        .ball
        .pass_ctx
        .filter(|pass| pass.target_slot.team_index() == 0)
        .map(|pass| pass.target_slot.lineup_pos());
    let engine_owned = core::array::from_fn(|slot| receiver == Some(slot));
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
            engine_owned,
            must_exit: &[false; 5],
        },
        None,
        &[],
        &mut plans,
    );
}

#[test]
fn the_hidden_receiver_does_not_change_who_is_asked() {
    let mut asks: Vec<Vec<u8>> = Vec::new();
    let mut observations: Vec<Vec<RequestFact>> = Vec::new();
    for target in [3u8, 4u8] {
        let seen: Seen = Arc::default();
        let mut engine = scene(seen.clone(), target);
        apply(&mut engine);
        let mut requests = seen.lock().unwrap().clone();
        requests.sort_by_key(|request| request.roster);
        asks.push(requests.iter().map(|request| request.roster).collect());
        observations.push(requests);
    }
    assert_eq!(
        asks[0], asks[1],
        "the same visible play must ask the same actors"
    );
    assert_eq!(
        observations[0], observations[1],
        "the request body must not depend on the hidden intended receiver"
    );
    assert!(
        !asks[0].is_empty(),
        "the fixture must actually ask the strict actors"
    );
}

#[test]
fn a_hidden_ball_position_does_not_change_the_request_when_own_facing_is_fixed() {
    let mut observed = Vec::new();
    for ball_xy in [[0.0, 10.0], [0.0, -10.0]] {
        let seen: Seen = Arc::default();
        let mut engine = held_scene_at(policies(seen.clone()), true, ball_xy);
        apply(&mut engine);
        let actor = engine.state.team_states[0].active_lineup_slots[2];
        let request = seen
            .lock()
            .unwrap()
            .iter()
            .find(|request| request.roster == actor)
            .cloned()
            .expect("the strict actor is asked from its local observation");
        observed.push(request);
    }
    assert_eq!(
        observed[0], observed[1],
        "moving the ball between two hidden positions must not change request, candidates, or proposal"
    );
    assert!(observed[0].candidates.is_empty());
}

#[test]
fn a_hidden_receiver_does_not_cancel_an_off_ball_screen() {
    let mut assignments = Vec::new();
    for target in [4u8, 3u8] {
        let seen: Seen = Arc::default();
        let mut engine = scene(seen, target);
        let mut sink = VecSimSink::default();
        engine.step(&mut sink);
        let screener_slot = 1usize;
        let screener = engine.state.team_states[0].active_lineup_slots[screener_slot];
        let actor = engine
            .intent
            .strict_policy
            .as_ref()
            .and_then(|state| state.actors[usize::from(screener)].as_ref());
        assignments.push(actor.and_then(|actor| actor.assignment.map(|a| a.role)));
    }
    assert_eq!(
        assignments[0], assignments[1],
        "the screener's delivered task must not depend on the intended receiver"
    );
    assert!(
        matches!(
            assignments[0],
            Some(crate::perception::AssignedRole::Screen { .. })
        ),
        "the off-ball screen must still be assigned: {:?}",
        assignments[0]
    );
}

#[test]
fn a_strict_actor_does_not_turn_toward_a_ball_it_cannot_see() {
    let seen: Seen = Arc::default();
    let mut strict = held_scene(policies(seen), true);
    let mut legacy = held_scene(MatchPolicies::default(), true);
    let roster = strict.state.team_states[0].active_lineup_slots[2];
    let before = strict.state.players[usize::from(roster)].facing_rad;
    apply(&mut strict);
    let mut sink = VecSimSink::default();
    strict.step(&mut sink);
    let after = strict.state.players[usize::from(roster)].facing_rad;
    assert!(
        (after - before).abs() < 0.05,
        "an unseen ball must not turn the strict actor: {before} -> {after}"
    );
    let mut sink = VecSimSink::default();
    legacy.step(&mut sink);
    let legacy_after = legacy.state.players[usize::from(roster)].facing_rad;
    assert!(
        (legacy_after - before).abs() > 0.05,
        "the legacy path keeps its ball-facing behaviour for contrast: {before} -> {legacy_after}"
    );
}

#[test]
fn a_hidden_ball_does_not_steer_a_strict_actor_that_owns_a_linear_play() {
    // With the linear playbook attached the actor owns a phase instruction and will
    // move, so "facing unchanged" is no longer the observable (a moving player faces
    // its own motion). The isolation property is differential instead: move the hidden
    // ball and the strict actor's next step must be bit-identical.
    let run = |ball_xy: [f64; 2]| {
        let mut strict = held_scene_opts(policies(Arc::default()), true, ball_xy, true);
        assert!(
            !strict.playbooks.is_empty() && strict.playbook_graphs.is_empty(),
            "fixture must keep a linear play without a V2 graph"
        );
        let roster = strict.state.team_states[0].active_lineup_slots[2];
        assert!(
            !crate::perception::sight_line_clear([2.0, 0.0], core::f64::consts::PI, ball_xy),
            "fixture ball must be outside the actor's sight cone"
        );
        apply(&mut strict);
        let mut sink = VecSimSink::default();
        strict.step(&mut sink);
        let p = &strict.state.players[usize::from(roster)];
        (p.x_m, p.y_m, p.vx_m_s, p.vy_m_s, p.facing_rad)
    };
    let a = run([10.0, 4.0]);
    let b = run([10.0, -4.0]);
    assert!(
        a == b,
        "a hidden ball position leaked into the strict actor's motion under a linear play: {a:?} vs {b:?}"
    );
    assert!(
        a.4 != core::f64::consts::PI || a.2 != 0.0 || a.3 != 0.0,
        "fixture must actually make the linear-play actor move"
    );
}

#[test]
fn the_ball_flight_flag_comes_from_local_height_not_the_internal_class() {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let roster = engine.state.team_states[0].active_lineup_slots[0];
    let view = |engine: &mut SimulationEngine, state: BallState, z: f64| {
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.ball.ball_state = state;
        engine.state.ball.pass_ctx = None;
        engine.state.ball.owner_slot = None;
        engine.state.ball.position_m = [5.0, 0.0, z];
        engine.state.ball.velocity_m_s = [3.0, 0.0, 0.2];
        let player = &mut engine.state.players[usize::from(roster)];
        player.on_court_slot = Some(0);
        player.x_m = 2.0;
        player.y_m = 0.0;
        player.facing_rad = 0.0;
        project_player_observation(&engine.state, roster, &mut PlayerMemory::default(), None)
            .and_then(|view| view.ball.current().map(|cue| cue.airborne))
    };
    let passing = view(&mut engine, BallState::PassFlight, 1.4);
    let loose = view(&mut engine, BallState::Loose, 1.4);
    assert_eq!(
        passing, loose,
        "the same visible ball must not change class because of an internal state"
    );
    assert_eq!(passing, Some(true), "a ball above the floor is in the air");
    let rolling = view(
        &mut engine,
        BallState::PassFlight,
        crate::model::BALL_RADIUS_M,
    );
    assert_eq!(
        rolling,
        Some(false),
        "a low ball on the floor is not in the air even while the engine calls it a pass"
    );

    // Verify the derived cue at the registered decision boundary too, across
    // hidden physics classes with identical visible height and velocity.
    let mut requests = Vec::new();
    for class in [
        BallState::PassFlight,
        BallState::Loose,
        BallState::ShotFlight,
    ] {
        let seen: Seen = Arc::default();
        let mut engine = scene(seen.clone(), 4);
        engine.state.ball.ball_state = class;
        engine.state.ball.pass_ctx = None;
        engine.state.ball.owner_slot = None;
        engine.state.ball.position_m = [8.0, 0.0, 1.6];
        engine.state.ball.velocity_m_s = [1.0, 0.0, 0.4];
        apply(&mut engine);
        let actor = engine.state.team_states[0].active_lineup_slots[2];
        let request = seen
            .lock()
            .unwrap()
            .iter()
            .find(|request| request.roster == actor)
            .cloned()
            .expect("the actor receives a policy request");
        requests.push(request);
    }
    assert!(
        requests.windows(2).all(|pair| pair[0] == pair[1]),
        "internal flight class changed the strict request: {requests:?}"
    );
}

#[test]
fn kernel_owned_targets_still_ask_without_arbitrating_the_proposal() {
    for reason in ["paint_exit", "in_flight_receiver"] {
        let seen: Seen = Arc::default();
        let mut engine = scene(seen.clone(), 4);
        let mut plans = [None; 10];
        for (slot, plan) in plans.iter_mut().take(5).enumerate() {
            let roster = engine.state.team_states[0].active_lineup_slots[slot];
            let player = &engine.state.players[usize::from(roster)];
            *plan = Some((player.x_m, player.y_m, None, 0.8, false));
        }
        let legacy: Vec<_> = plans.to_vec();
        let mut must_exit = [false; 5];
        let mut engine_owned = [false; 5];
        let slot = if reason == "paint_exit" { 1 } else { 4 };
        if reason == "paint_exit" {
            must_exit[slot] = true;
        } else {
            engine_owned[slot] = true;
        }
        engine.apply_strict_offball(
            crate::engine::strict_policy::StrictOffballSlots {
                off: 0,
                enabled: [true; 5],
                engine_owned,
                must_exit: &must_exit,
            },
            None,
            &[],
            &mut plans,
        );
        let target = engine.state.team_states[0].active_lineup_slots[slot];
        assert_eq!(
            plans[slot], legacy[slot],
            "{reason} target remains kernel-owned"
        );
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .any(|request| request.roster == target),
            "{reason} must still invoke the policy with that actor's own observation"
        );
        let actor = engine
            .intent
            .strict_policy
            .as_ref()
            .and_then(|state| state.actors[usize::from(target)].as_ref())
            .expect("an explicit request must allocate actor state");
        assert!(
            actor.movement.active().is_none(),
            "{reason} proposal must not be accepted"
        );
    }
}
