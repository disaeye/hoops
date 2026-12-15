//! Local fixtures for short-handed role bindings. No hook in production builds.
use crate::engine::*;
use crate::model::VecSimSink;
use crate::tactics::assign_playbook_roles;

use crate::test_common as common;

/// Remove one Home player from the court and rebind roles the way the engine
/// does, so the unassigned role is a real `0xFF` and not a hand-written one.
fn shorthanded(engine: &mut SimulationEngine, empty_slot: usize) -> RoleBindings {
    let removed = engine.state.team_states[0].active_lineup_slots[empty_slot];
    assert_ne!(removed, ROSTER_IDX_NONE);
    engine.state.team_states[0].active_lineup_slots[empty_slot] = ROSTER_IDX_NONE;
    engine.state.players[usize::from(removed)].on_court_slot = None;
    let active: Vec<(u8, &CompiledPlayerSnapshot)> = engine.state.team_states[0]
        .active_lineup_slots
        .iter()
        .enumerate()
        .filter(|(_, &roster)| roster != ROSTER_IDX_NONE)
        .map(|(slot, &roster)| {
            (
                slot as u8,
                &engine.teams[0].players[usize::from(roster) % 15],
            )
        })
        .collect();
    assert_eq!(active.len(), 4);
    let playbook = engine.playbooks[0].clone();
    let binding = RoleBindings::from_raw_slots(assign_playbook_roles(&playbook, &active));
    let unassigned = (0..5)
        .filter(|&role| binding.slot_for_role(role).is_none())
        .count();
    assert_eq!(
        unassigned, 1,
        "four players leave one role open: {binding:?}"
    );
    engine.state.slot_bindings[0] = binding;
    binding
}

/// A node where exactly one role sets a screen for `target_role`; every other
/// role holds its anchor, so the screen lookup has a single candidate.
fn single_screen_node(screener: usize, target_role: usize) -> CompiledPlayNodeV2 {
    let mut node = common::make_graph_node(0, 40, None, &[]);
    node.actions[screener] =
        common::make_graph_action(PlayActionKindV2::SetScreen, 4, 0, target_role as u8, 0.9);
    node
}

fn open_role(binding: &RoleBindings) -> usize {
    (0..5)
        .find(|&role| binding.slot_for_role(role).is_none())
        .expect("one role is unassigned")
}

fn handler_role(binding: &RoleBindings) -> usize {
    binding
        .role_for_slot(0)
        .expect("the handler's role is assigned")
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
fn legacy_exit_with_unassigned_target_role_keeps_playing() {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let binding = shorthanded(&mut engine, 3);
    let role = open_role(&binding);
    live_frontcourt(&mut engine);
    // The fixture's own play has one timer phase. Add the phase shape under test:
    // an exit whose target is the role four players leave open, resolved before
    // the exit kind is even checked.
    let mut playbook = engine.playbooks[0].clone();
    let mut second = playbook.phases[0];
    second.exit_trigger_kind = PhaseExitTriggerKind::OnPassCompleted;
    second.exit_target_role = role as u8;
    second.max_duration_ds = 30;
    second.exit_fallback_ds = 24;
    playbook.phases.push(second);
    let phase = 1;
    engine.playbooks[0] = playbook.clone();
    engine.state.active_play_id[0] = playbook.play_id;
    engine.state.play_phase_idx[0] = phase as u8;
    engine.state.play_phase_elapsed_ds[0] = 8;
    let mut sink = VecSimSink::default();
    for _ in 0..40 {
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    }
    assert!(engine.state.sim_tick > 1, "the simulation kept running");
    assert!(
        engine.state.play_phase_idx[0] != phase as u8 || engine.state.play_phase_elapsed_ds[0] > 0,
        "the phase either advanced on its timer or kept counting"
    );
}

#[test]
fn v2_screen_edge_with_unassigned_screener_role_is_skipped() {
    let mut spec = common::make_init_spec(42);
    let play_id = spec.playbooks[0].play_id;
    common::attach_play_graph(
        &mut spec,
        CompiledPlaybookGraphV2 {
            play_id,
            initial_node: 0,
            nodes: vec![common::make_graph_node(0, 40, None, &[])],
            edges: Vec::new(),
        },
    );
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let binding = shorthanded(&mut engine, 3);
    let (screener, handler) = (open_role(&binding), handler_role(&binding));
    live_frontcourt(&mut engine);
    // The only screen in this node is performed by the open role and targets the
    // handler's role, so the lookup has to read the unassigned binding.
    let node = single_screen_node(screener, handler);
    assert_eq!(
        engine.graph_screen_positions(0, &node),
        None,
        "a screen performed by an unassigned role has no positions"
    );
    for condition in [
        PlayEdgeConditionV2::ObservedCoverage {
            coverage: PnrCoverageKind::Drop,
        },
        PlayEdgeConditionV2::DefenderOverplaysScreen {
            side_tag: 0,
            min_cosine: 0.0,
        },
        PlayEdgeConditionV2::TargetAdvantage {
            role: screener as u8,
            min_separation_m: 0.0,
        },
        PlayEdgeConditionV2::PassCompletedToRole {
            role: screener as u8,
        },
    ] {
        assert!(
            !engine.graph_condition_matches(0, 1, &node, condition, 10),
            "an unassigned role cannot satisfy {condition:?}"
        );
    }
}

#[test]
fn five_man_binding_still_resolves_screens() {
    let mut spec = common::make_init_spec(42);
    let play_id = spec.playbooks[0].play_id;
    common::attach_play_graph(
        &mut spec,
        CompiledPlaybookGraphV2 {
            play_id,
            initial_node: 0,
            nodes: vec![common::make_graph_node(0, 40, None, &[])],
            edges: Vec::new(),
        },
    );
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    live_frontcourt(&mut engine);
    assert_eq!(engine.state.slot_bindings[0], RoleBindings::identity());
    let handler = handler_role(&engine.state.slot_bindings[0]);
    let node = single_screen_node(1, handler);
    assert!(
        engine.graph_screen_positions(0, &node).is_some(),
        "a fully assigned screen still resolves"
    );
}
