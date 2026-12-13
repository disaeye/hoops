//! Narrow fixtures for DEC-045: the actor's own `Space`/`Cut` role instruction.
use super::*;
use crate::decision::{self, DecisionPoint, TeamSide};
use crate::intent::OffBallRoute;
use crate::model::VecSimSink;
use crate::offball::local_spacing;
use crate::perception::AssignedRole;
use std::sync::{Arc, Mutex};

use crate::test_common as common;

const SPACE_ROLE: usize = 1;
const CUT_ROLE: usize = 2;

fn spec() -> MatchInitSpecV2 {
    let mut spec = common::make_init_spec(42);
    let node = |id: u8, space: PlayActionKindV2, cut: PlayActionKindV2| {
        let mut node = common::make_graph_node(id, 60, None, &[]);
        for (role, action) in node.actions.iter_mut().enumerate() {
            *action = match role {
                0 => common::make_graph_action(PlayActionKindV2::DribbleHold, 4, 0, 0, 0.9),
                SPACE_ROLE => common::make_graph_action(space, 4, 0, 0, 0.9),
                CUT_ROLE => common::make_graph_action(cut, 0, 0, 0, 0.9),
                _ => common::make_graph_action(PlayActionKindV2::SpaceAnchor, 4, 0, 0, 0.9),
            };
            if action.action_kind == PlayActionKindV2::OffballCut {
                action.cut_kind = 1;
            }
        }
        node
    };
    let mut first = node(
        0,
        PlayActionKindV2::SpaceAnchor,
        PlayActionKindV2::OffballCut,
    );
    first.fallback_node = Some(1);
    let mut second = node(
        1,
        PlayActionKindV2::OffballCut,
        PlayActionKindV2::SpaceAnchor,
    );
    second.fallback_node = Some(2);
    let third = node(2, PlayActionKindV2::SetScreen, PlayActionKindV2::OffballCut);
    spec.playbook_graphs.push(CompiledPlaybookGraphV2 {
        play_id: spec.playbooks[0].play_id,
        initial_node: 0,
        nodes: vec![first, second, third],
        edges: Vec::new(),
    });
    spec
}

fn engine() -> SimulationEngine {
    let spec = spec();
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(
        &spec,
        &mut sink,
        policies(Arc::default(), Arc::default()),
    )
    .unwrap();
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
    engine.state.transition_window_ds[0] = 0;
    engine
}

type Seen = Arc<Mutex<Vec<(u8, Option<crate::perception::CoachInstruction>)>>>;

fn policies(seen: Seen, proposals: Arc<Mutex<Vec<(u8, OffBallRoute)>>>) -> MatchPolicies {
    let mut registry = decision::PolicyRegistry::default();
    registry
        .register::<decision::AssignRoles, _>("identity_roles", |_, _| Ok(Some([0, 1, 2, 3, 4])))
        .unwrap();
    registry
        .register::<decision::StrictOffBall, _>("record", move |request, _| {
            let roster = request.observation.player.own.roster;
            seen.lock()
                .unwrap()
                .push((roster, request.observation.player.instruction));
            let intent = local_spacing(request.observation);
            proposals.lock().unwrap().push((roster, intent.route));
            Ok(Some(intent))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, decision::AssignRoles::ID, "identity_roles")
        .unwrap();
    for side in [TeamSide::Home, TeamSide::Away] {
        policies
            .bind(side, decision::DecisionPointId::StrictOffBall, "record")
            .unwrap();
    }
    policies
}

/// The lineup position bound to a play role: `slot_bindings[role]`.
fn role_slot(engine: &SimulationEngine, role: usize) -> usize {
    engine.state.slot_bindings[0]
        .slot_for_role(role)
        .expect("role assigned")
}

fn role_roster(engine: &SimulationEngine, role: usize) -> u8 {
    engine.state.team_states[0].active_lineup_slots[role_slot(engine, role)]
}

fn assignment(engine: &SimulationEngine, roster: u8) -> Option<AssignedRole> {
    engine.intent.strict_policy.as_ref()?.actors[usize::from(roster)]
        .as_ref()?
        .assignment
        .map(|instruction| instruction.role)
}

fn active_route(engine: &SimulationEngine, roster: u8) -> Option<OffBallRoute> {
    engine.intent.strict_policy.as_ref()?.actors[usize::from(roster)]
        .as_ref()?
        .movement
        .active()
        .map(|active| active.route)
}

fn drop_sink() -> VecSimSink {
    VecSimSink::default()
}

#[test]
fn each_actor_receives_only_its_own_space_or_cut_and_can_execute_it() {
    let seen: Seen = Arc::default();
    let proposals = Arc::new(Mutex::new(Vec::new()));
    let mut engine = engine();
    engine.policies = policies(seen.clone(), proposals.clone());
    let mut sink = drop_sink();
    for _ in 0..3 {
        engine.step(&mut sink);
    }

    let space_roster = role_roster(&engine, SPACE_ROLE);
    let cut_roster = role_roster(&engine, CUT_ROLE);
    let handler_roster = role_roster(&engine, 0);
    let space_anchor = match assignment(&engine, space_roster) {
        Some(AssignedRole::Space { anchor_m }) => anchor_m,
        other => panic!("role {SPACE_ROLE} must receive Space, got {other:?}"),
    };
    let cut_anchor = match assignment(&engine, cut_roster) {
        Some(AssignedRole::Cut { anchor_m }) => anchor_m,
        other => panic!("role {CUT_ROLE} must receive Cut, got {other:?}"),
    };
    assert_ne!(space_anchor, cut_anchor);
    assert_eq!(assignment(&engine, handler_roster), None);

    let seen = seen.lock().unwrap().clone();
    for (roster, instruction) in &seen {
        if let Some(instruction) = instruction {
            assert_eq!(instruction.recipient, *roster, "only the actor's own role");
        }
    }
    let delivered = |roster: u8| {
        seen.iter()
            .rev()
            .filter(|(r, _)| *r == roster)
            .find_map(|(_, instruction)| instruction.map(|i| i.role))
    };
    assert!(matches!(
        delivered(space_roster),
        Some(AssignedRole::Space { .. })
    ));
    assert!(matches!(
        delivered(cut_roster),
        Some(AssignedRole::Cut { .. })
    ));
    assert_eq!(delivered(handler_roster), None);

    // Execution: the accepted route follows the delivered task, not a fallback.
    assert!(
        matches!(active_route(&engine, space_roster), Some(OffBallRoute::Space { anchor_m }) if anchor_m == space_anchor),
        "space role must execute its own anchor: {:?}",
        active_route(&engine, space_roster)
    );
    assert!(
        matches!(active_route(&engine, cut_roster), Some(OffBallRoute::Cut { anchor_m }) if anchor_m == cut_anchor),
        "cut role must execute its own anchor: {:?}",
        active_route(&engine, cut_roster)
    );
}

#[test]
fn a_phase_handoff_consumes_old_screen_contact_before_resetting_the_counter() {
    let spec = spec();
    let mut sink = drop_sink();
    let mut engine = SimulationEngine::new_with_policies(
        &spec,
        &mut sink,
        policies(Arc::default(), Arc::default()),
    )
    .unwrap();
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
        player.x_m = 2.0 + slot as f64 * 2.0;
        player.y_m = -4.0 + slot as f64 * 2.0;
        player.z_m = 0.0;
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
        player.x_m = 6.0 + slot as f64 * 1.5;
        player.y_m = -6.0 + slot as f64 * 2.0;
        player.z_m = 0.0;
        player.action_state = PlayerActionState::Idle;
    }
    engine.state.ball.position_m = [2.0, -4.0, 1.1];
    engine.state.active_play_id[0] = engine.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.slot_bindings[0] = RoleBindings::identity();
    engine.state.transition_window_ds[0] = 0;
    let screener = role_roster(&engine, SPACE_ROLE);
    let handler = role_roster(&engine, 0);
    engine.state.players[usize::from(handler)].x_m = 3.0;
    engine.state.players[usize::from(handler)].y_m = 0.0;
    engine.state.ball.position_m = [3.0, 0.0, 1.1];
    engine.state.players[usize::from(screener)].x_m = 4.9;
    engine.state.players[usize::from(screener)].y_m = 0.9;
    engine.state.players[usize::from(screener)].action_state = PlayerActionState::SetScreen;
    engine.playbook_graphs[0].nodes[0].actions[SPACE_ROLE] =
        common::make_graph_action(PlayActionKindV2::SetScreen, 4, 0, 0, 0.9);
    // First tick establishes the old node's personal ScreenProgress as Planted.
    engine.step(&mut sink);
    let actor = engine.intent.strict_policy.as_mut().unwrap().actors[usize::from(screener)]
        .as_mut()
        .unwrap();
    assert_eq!(
        actor.screen.stage(),
        Some(crate::screen_intent::ScreenStage::Planted),
        "phase={:?} node_action={:?} owner={:?} screen_obs={:?} contact={:?}",
        engine.state.play_phase_idx[0],
        engine.playbook_graphs[0].nodes[0].actions[SPACE_ROLE].action_kind,
        engine.state.ball.owner_slot,
        engine.screen_observations,
        engine.state.play_screen_contact_ds[0],
    );

    // Arrange one already observed contact and force the old node to hand off
    // on this tick. The contact must be consumed while node 0 still owns the
    // instruction; after the handoff the public counter is reset and cannot be
    // consumed again by node 1.
    actor.contact_tick = Some(engine.state.sim_tick.saturating_sub(1));
    engine.playbook_graphs[0].nodes[0].max_duration_ds = 1;
    engine.state.play_phase_elapsed_ds[0] = 0;
    engine.state.players[usize::from(screener)].action_state = PlayerActionState::SetScreen;
    engine.step(&mut sink);

    assert_eq!(engine.state.play_phase_idx[0], 1, "the old node handed off");
    assert_eq!(
        engine.state.play_screen_contact_ds[0], 0,
        "handoff reset is post-consumption"
    );
    assert_eq!(
        engine.intent.strict_policy.as_ref().unwrap().actors[usize::from(screener)]
            .as_ref()
            .unwrap()
            .screen
            .stage(),
        Some(crate::screen_intent::ScreenStage::Engaged),
        "the contact was consumed by the old node before the new node became active"
    );

    // The handoff is a committed replay boundary. Restore it and execute one
    // tick under the new node: the old screen progress must not recreate the
    // old contact or remain attached to the new role.
    engine.pending_audit.clear_for_next_tick();
    let anchor = crate::slice::ReplayBoundary::restore_position(
        &engine.state,
        engine.state.quarter,
        crate::slice::ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let encoded = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let checkpoint = crate::SliceCheckpointV3::decode(&encoded).unwrap();
    let mut restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &checkpoint,
        policies(Arc::default(), Arc::default()),
    )
    .unwrap();
    assert_eq!(restored.state.play_phase_idx[0], 1);
    assert_eq!(restored.state.play_screen_contact_ds[0], 0);
    assert_eq!(
        restored.intent.strict_policy.as_ref().unwrap().actors[usize::from(screener)]
            .as_ref()
            .unwrap()
            .screen
            .stage(),
        Some(crate::screen_intent::ScreenStage::Engaged),
        "the checkpoint preserves the committed screen state, not a second contact"
    );

    let mut restored_sink = drop_sink();
    restored.step(&mut restored_sink);
    assert_eq!(restored.state.play_phase_idx[0], 1);
    assert_eq!(restored.state.play_screen_contact_ds[0], 0);
    assert_eq!(
        restored.intent.strict_policy.as_ref().unwrap().actors[usize::from(screener)]
            .as_ref()
            .unwrap()
            .screen
            .stage(),
        None,
        "the new node clears the old screen assignment without re-consuming contact"
    );
}

#[test]
fn a_new_phase_supersedes_the_instruction_and_the_route() {
    let seen: Seen = Arc::default();
    let proposals = Arc::new(Mutex::new(Vec::new()));
    let mut engine = engine();
    engine.policies = policies(seen.clone(), proposals.clone());
    let mut sink = drop_sink();
    for _ in 0..3 {
        engine.step(&mut sink);
    }
    let space_roster = role_roster(&engine, SPACE_ROLE);
    let before = engine.intent.strict_policy.as_ref().unwrap().actors[usize::from(space_roster)]
        .as_ref()
        .unwrap()
        .assignment
        .unwrap();
    assert!(matches!(
        active_route(&engine, space_roster),
        Some(OffBallRoute::Space { .. })
    ));
    let space_slot = engine.state.players[usize::from(space_roster)]
        .on_court_slot
        .unwrap() as usize;
    let global_slot = usize::from(space_slot);
    engine.state.offball_spacing_hysteresis.slots[global_slot] =
        Some(crate::state::OffballSpacingSlotCommitment {
            possession_id: engine.state.possession_id,
            roster_idx: space_roster,
            target_slot_id: 4,
            lock_remaining_ticks: crate::state::DEFAULT_LOCK_TICKS,
        });
    // A stable-space hysteresis record must not freeze an explicitly issued
    // strict route. The engine clears it when the active play task supersedes it.
    engine.step(&mut sink);
    assert!(matches!(
        active_route(&engine, space_roster),
        Some(OffBallRoute::Space { .. })
    ));
    assert!(engine.state.offball_spacing_hysteresis.slots[global_slot].is_none());

    // The play advances to a phase where the same role must cut.
    engine.state.offball_spacing_hysteresis.slots[global_slot] =
        Some(crate::state::OffballSpacingSlotCommitment {
            possession_id: engine.state.possession_id,
            roster_idx: space_roster,
            target_slot_id: 4,
            lock_remaining_ticks: crate::state::DEFAULT_LOCK_TICKS,
        });
    engine.state.play_phase_idx[0] = 1;
    for _ in 0..2 {
        engine.step(&mut sink);
    }
    let after = engine.intent.strict_policy.as_ref().unwrap().actors[usize::from(space_roster)]
        .as_ref()
        .unwrap()
        .assignment
        .unwrap();
    assert!(
        matches!(after.role, AssignedRole::Cut { .. }),
        "new phase must deliver Cut: {:?}",
        after.role
    );
    assert!(
        after.sent_tick > before.sent_tick,
        "a new task is a new instruction: {:?} -> {:?}",
        before.sent_tick,
        after.sent_tick
    );
    assert!(
        matches!(
            active_route(&engine, space_roster),
            Some(OffBallRoute::Cut { .. })
        ),
        "the accepted route follows the new task: {:?}",
        active_route(&engine, space_roster)
    );
}

#[test]
fn a_withdrawn_role_clears_the_instruction_and_the_stale_route() {
    let seen: Seen = Arc::default();
    let proposals = Arc::new(Mutex::new(Vec::new()));
    let mut engine = engine();
    engine.policies = policies(seen.clone(), proposals.clone());
    let mut sink = drop_sink();
    for _ in 0..3 {
        engine.step(&mut sink);
    }
    let space_roster = role_roster(&engine, SPACE_ROLE);
    let stale = match assignment(&engine, space_roster) {
        Some(AssignedRole::Space { anchor_m }) => anchor_m,
        other => panic!("space role delivered first: {other:?}"),
    };
    assert!(active_route(&engine, space_roster).is_some());

    // The phase ends and the team plays without an assigned play.
    engine.state.active_play_id[0] = PlayId::new("no_active_play").unwrap();
    engine.step(&mut sink);
    assert_eq!(
        assignment(&engine, space_roster),
        None,
        "a withdrawn role is not re-sent"
    );
    assert_ne!(
        active_route(&engine, space_roster),
        Some(OffBallRoute::Space { anchor_m: stale }),
        "the actor must not keep walking to an anchor nobody assigned"
    );
    let seen = seen.lock().unwrap().clone();
    let last = seen
        .iter()
        .rev()
        .find(|(roster, _)| *roster == space_roster)
        .expect("the actor is still asked");
    assert_eq!(last.1, None, "the next observation carries no instruction");
}

#[test]
fn restored_state_keeps_the_delivered_role_and_its_route() {
    let seen: Seen = Arc::default();
    let proposals = Arc::new(Mutex::new(Vec::new()));
    let spec = spec();
    let mut sink = drop_sink();
    let mut engine =
        SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen, proposals)).unwrap();
    let mut anchor = crate::slice::ReplayBoundary::opening(&engine.state).unwrap();
    let mut commands = Vec::new();
    for _ in 0..40 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        let (next, _) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
        anchor = next;
        if engine.state.game_phase == GamePhase::LiveBall
            && engine
                .state
                .ball
                .owner_slot
                .is_some_and(|slot| slot / 5 == 0)
        {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
    for _ in 0..3 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        let (next, _) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
        anchor = next;
    }
    let space_roster = role_roster(&engine, SPACE_ROLE);
    let delivered = assignment(&engine, space_roster).expect("space role delivered");
    let route = active_route(&engine, space_roster).expect("space route accepted");

    let saved = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &crate::SliceCheckpointV3::decode(&saved).unwrap(),
        policies(Arc::default(), Arc::default()),
    )
    .unwrap();
    assert_eq!(assignment(&restored, space_roster), Some(delivered));
    assert_eq!(active_route(&restored, space_roster), Some(route));
}
