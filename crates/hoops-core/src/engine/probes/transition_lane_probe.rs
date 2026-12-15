//! Narrow fixtures for DEC-073: the actor's own locked fast-break lane.
use crate::engine::*;
use crate::execution_hooks::{self, TeamSide};
use crate::intent::OffBallRoute;
use crate::model::VecSimSink;
use crate::offball::{local_spacing, TransitionLaneCue};
use std::sync::{Arc, Mutex};

use crate::test_common as common;

type Seen = Arc<Mutex<Vec<Tracked>>>;

#[derive(Debug, Clone, Copy)]
struct Tracked {
    roster: u8,
    lane: Option<TransitionLaneCue>,
}

fn policies(seen: Seen, assignments: Arc<Mutex<Vec<[u8; 5]>>>) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::StrictOffBall, _>("record", move |request, _| {
            seen.lock().unwrap().push(Tracked {
                roster: request.observation.player.own.roster,
                lane: request.observation.own_transition_lane,
            });
            Ok(Some(local_spacing(request.observation)))
        })
        .unwrap();
    registry
        .register::<execution_hooks::TransitionLaneAssignment, _>("count", move |_, _| {
            // Returning `None` keeps the legacy projection, but still records
            // that the engine asked for a fresh assignment.
            assignments.lock().unwrap().push([0; 5]);
            Ok(None)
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
        policies
            .bind(
                side,
                execution_hooks::DecisionPointId::TransitionLaneAssignment,
                "count",
            )
            .unwrap();
    }
    policies
}

fn scene(seen: Seen, assignments: Arc<Mutex<Vec<[u8; 5]>>>) -> SimulationEngine {
    scene_with(policies(seen, assignments))
}

fn scene_with(policies: MatchPolicies) -> SimulationEngine {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = false;
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 450, Some(200));
    engine.state.transition_window_ds[0] = 20;
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        let player = &mut engine.state.players[roster];
        player.on_court_slot = Some(slot as u8);
        player.x_m = -9.0 + slot as f64 * 1.4;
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
        player.x_m = 4.0 + slot as f64 * 1.5;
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

fn cue(engine: &SimulationEngine, slot: usize) -> Option<TransitionLaneCue> {
    engine.transition_lane_cue(0, slot)
}

fn route(engine: &SimulationEngine, roster: u8) -> Option<OffBallRoute> {
    engine.intent.strict_policy.as_ref()?.actors[usize::from(roster)]
        .as_ref()?
        .movement
        .active()
        .map(|active| active.route)
}

fn last_seen(seen: &Seen, roster: u8) -> Option<Tracked> {
    seen.lock()
        .unwrap()
        .iter()
        .rev()
        .find(|tracked| tracked.roster == roster)
        .copied()
}

#[test]
fn a_locked_transition_lane_reaches_only_its_own_actor() {
    let seen: Seen = Arc::default();
    // Let the engine set up its own court assignment, then arm the recorder so a
    // fresh actor has no commitment before the request under test.
    let mut engine = scene_with(MatchPolicies::default());
    let mut sink = VecSimSink::default();
    engine.step(&mut sink);
    assert!(
        engine.state.transition_lanes.is_some(),
        "an active fast break must lock a plan"
    );
    engine.policies = policies(seen.clone(), Arc::new(Mutex::new(Vec::new())));
    let targets = engine.transition_lane_targets(0);
    // The caller has already produced this tick's legacy plans for every slot.
    let mut plans = [None; 10];
    for (slot, plan) in plans.iter_mut().take(5).enumerate() {
        let roster = engine.state.team_states[0].active_lineup_slots[slot];
        let player = &engine.state.players[usize::from(roster)];
        *plan = Some((player.x_m, player.y_m, None, 0.8, false));
    }
    engine.apply_strict_offball(
        crate::engine::strict_policy::StrictOffballSlots {
            off: 0,
            enabled: [false, true, true, true, true],
            engine_owned: [false; 5],
            must_exit: &[false; 5],
        },
        None,
        &[],
        &mut plans,
    );
    for (slot, &expected_target) in targets.iter().enumerate().skip(1) {
        let roster = engine.state.team_states[0].active_lineup_slots[slot];
        let own = cue(&engine, slot).expect("every bound actor sees its own lane");
        assert_eq!(
            own.anchor_m,
            [expected_target.0, expected_target.1],
            "slot {slot} sees another slot's target"
        );
        let tracked = last_seen(&seen, roster).expect("the actor was asked");
        assert_eq!(
            tracked.lane,
            Some(own),
            "the request must carry the same lane the engine computed"
        );
        assert!(
            matches!(route(&engine, roster), Some(OffBallRoute::CustomSpot { anchor_m }) if anchor_m == own.anchor_m),
            "slot {slot} must execute its lane spot: {:?}",
            route(&engine, roster)
        );
    }
    assert_eq!(
        cue(&engine, 0),
        None,
        "the ball handler has no off-ball lane duty"
    );
}

#[test]
fn a_completed_pass_transfers_only_the_two_involved_lanes() {
    let seen: Seen = Arc::default();
    let assignments = Arc::new(Mutex::new(Vec::new()));
    let mut engine = scene(seen, assignments);
    engine.lock_transition_lanes(0, 0);
    let before = engine.state.transition_lanes.expect("locked plan");
    let new_handler = 2usize;
    // The completed pass moves control before the duty transfer is locked.
    engine.state.ball.owner_slot = Some(new_handler as u8);
    engine.lock_transition_lanes(0, new_handler);
    let after = engine.state.transition_lanes.expect("locked plan");
    assert_eq!(
        after.lanes.iter().filter(|&&lane| lane == 5).count(),
        1,
        "exactly one actor carries the ball duty"
    );
    let old_handler = before.lanes.iter().position(|&lane| lane == 5).unwrap();
    assert_eq!(
        after.lanes[new_handler], 5,
        "the new handler owns the ball duty"
    );
    assert_eq!(
        after.lanes[old_handler], before.lanes[new_handler],
        "the old handler takes the new handler's former lane"
    );
    for slot in 0..5 {
        if slot != old_handler && slot != new_handler {
            assert_eq!(after.lanes[slot], before.lanes[slot]);
        }
    }
    // The released actor now follows the duty slot instead of a fresh assignment.
    assert_eq!(
        cue(&engine, old_handler).map(|lane| lane.lane),
        Some(before.lanes[new_handler])
    );
}

#[test]
fn ending_the_transition_releases_the_lane_and_the_route() {
    let seen: Seen = Arc::default();
    let assignments = Arc::new(Mutex::new(Vec::new()));
    let mut engine = scene(seen, assignments);
    let mut sink = VecSimSink::default();
    engine.step(&mut sink);
    let roster = engine.state.team_states[0].active_lineup_slots[1];
    assert!(matches!(
        route(&engine, roster),
        Some(OffBallRoute::CustomSpot { .. })
    ));
    engine.state.transition_window_ds[0] = 1;
    engine.step(&mut sink);
    assert_eq!(engine.state.transition_window_ds[0], 0);
    assert!(engine.state.transition_lanes.is_none(), "plan released");
    assert_eq!(cue(&engine, 1), None, "the actor sees no lane any more");
    assert!(
        !matches!(
            route(&engine, roster),
            Some(OffBallRoute::CustomSpot { .. })
        ),
        "a released lane duty must not keep running its spot: {:?}",
        route(&engine, roster)
    );
}

#[test]
fn a_restored_transition_keeps_the_same_lanes_and_lane_spots() {
    let seen: Seen = Arc::default();
    let assignments = Arc::new(Mutex::new(Vec::new()));
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine =
        SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen, assignments.clone()))
            .unwrap();
    let mut anchor = crate::slice::ReplayBoundary::opening(&engine.state).unwrap();
    let mut commands = Vec::new();
    let mut found = false;
    for _ in 0..12000 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        let (next, _) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
        anchor = next;
        if engine.state.transition_window_ds[0] > 0
            && engine
                .state
                .transition_lanes
                .is_some_and(|plan| plan.side == 0)
        {
            found = true;
            break;
        }
    }
    assert!(found, "the fixture must reach a home fast break");
    let step = |engine: &mut SimulationEngine,
                sink: &mut VecSimSink,
                anchor: &mut crate::slice::ReplayBoundary| {
        let status = step_with_batch_ai(engine, sink, &mut Vec::new());
        let (next, _) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
        *anchor = next;
    };
    for _ in 0..2 {
        step(&mut engine, &mut sink, &mut anchor);
    }
    let plan = engine.state.transition_lanes.expect("locked plan");
    let cues: Vec<_> = (0..5).map(|slot| cue(&engine, slot)).collect();

    let saved = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &crate::SliceCheckpointV3::decode(&saved).unwrap(),
        policies(Arc::default(), assignments.clone()),
    )
    .unwrap();
    assert_eq!(restored.state.transition_lanes, Some(plan));
    assert_eq!(
        restored.state.transition_window_ds[0],
        engine.state.transition_window_ds[0]
    );
    for (slot, &expected_cue) in cues.iter().enumerate() {
        assert_eq!(
            cue(&restored, slot),
            expected_cue,
            "slot {slot} must see the restored duty"
        );
    }
    // Re-locking the restored plan reuses it: no fresh assignment is drawn.
    let asked = assignments.lock().unwrap().len();
    let mut restored = restored;
    let handler = restored
        .state
        .transition_lanes
        .map(|plan| plan.lanes.iter().position(|&lane| lane == 5).unwrap_or(0))
        .unwrap_or(0);
    restored.lock_transition_lanes(0, handler);
    assert_eq!(
        assignments.lock().unwrap().len(),
        asked,
        "a restored plan must not be reassigned"
    );
    assert_eq!(restored.state.transition_lanes, Some(plan));
}

#[test]
fn re_locking_an_existing_plan_does_not_assign_again() {
    let seen: Seen = Arc::default();
    let assignments = Arc::new(Mutex::new(Vec::new()));
    let mut engine = scene(seen, assignments.clone());
    let mut sink = VecSimSink::default();
    engine.step(&mut sink);
    let asked_after_lock = assignments.lock().unwrap().len();
    assert_eq!(asked_after_lock, 1, "the first lock asks the policy once");
    let before = engine.state.transition_lanes.expect("locked plan");
    engine.lock_transition_lanes(0, 0);
    assert_eq!(
        assignments.lock().unwrap().len(),
        asked_after_lock,
        "an existing matching plan is reused, not re-assigned"
    );
    assert_eq!(engine.state.transition_lanes, Some(before));
}
