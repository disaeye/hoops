//! Local fixtures for in-progress throw-in continuity independent of strategy binding.
use crate::engine::*;
use crate::execution_hooks::{
    DecisionPointId, InboundRoles, PolicyRegistry, SetPieceRoles, SwitchPolicyBinding,
};
use crate::journal::PossessionJournal;
use crate::model::VecSimSink;
use crate::slice::{run_slice, ReplayBoundary, SliceBoundary, SlicePolicyOverride, SliceRunInput};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use crate::test_common as common;

const ALTERNATE: SetPieceRoles = SetPieceRoles {
    initiator: 2,
    receiver: 1,
};

fn policies(calls: Arc<AtomicUsize>) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<InboundRoles, _>("alternate_inbound", move |request, _| {
            assert!(request.candidates.contains(&ALTERNATE));
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(Some(ALTERNATE))
        })
        .unwrap();
    MatchPolicies::new(registry)
}

// Reach a made-basket award through actual simulation. The setup, then one
// completed net-drop step, are separate replay positions within the new play.
fn after_made_basket(
    spec: &MatchInitSpecV2,
    calls: Arc<AtomicUsize>,
) -> (SimulationEngine, ReplayBoundary, PossessionJournal) {
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(spec, &mut sink, policies(calls)).unwrap();
    let mut anchor = ReplayBoundary::opening(&engine.state).unwrap();
    let mut journal = PossessionJournal::default();
    journal
        .observe_tick(0, &engine.state, &sink.events)
        .unwrap();
    for _ in 0..4000 {
        let tick = engine.state.sim_tick;
        let event_start = sink.events.len();
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        anchor = anchor
            .observe_step(status, &engine.state)
            .unwrap()
            .unwrap()
            .0;
        journal
            .observe_tick(tick, &engine.state, &sink.events[event_start..])
            .unwrap();
        if engine.state.game_phase == GamePhase::InboundSetup
            && engine
                .state
                .inbound_context
                .is_some_and(|inb| inb.post_made_fg)
        {
            assert_eq!(
                (
                    engine.state.inbound_sub_stage,
                    engine.state.inbound_stage_ticks
                ),
                (0, 0)
            );
            return (engine, anchor, journal);
        }
    }
    panic!("no naturally reached made-basket throw-in");
}

fn step_net_drop(
    engine: &mut SimulationEngine,
    anchor: ReplayBoundary,
    journal: &mut PossessionJournal,
    side: CommandSide,
) -> ReplayBoundary {
    let mut sink = VecSimSink::default();
    let tick = engine.state.sim_tick;
    let team = side.team_index().unwrap();
    let thrower = engine.state.team_states[team].active_lineup_slots[4] as usize;
    let before = (
        engine.state.players[thrower].x_m,
        engine.state.players[thrower].y_m,
    );
    let status = engine.step(&mut sink);
    let (next, stop) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
    assert_eq!(stop, None);
    journal
        .observe_tick(tick, &engine.state, &sink.events)
        .unwrap();
    assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
    let context = engine.state.inbound_context.unwrap();
    assert!(!context.inbound_ball_at_disposal);
    assert_eq!(
        (
            engine.state.inbound_sub_stage,
            engine.state.inbound_stage_ticks
        ),
        (0, 1)
    );
    let after = (
        engine.state.players[thrower].x_m,
        engine.state.players[thrower].y_m,
    );
    assert_ne!(before, after, "the legacy thrower has already moved");
    next
}

fn schedule_switch(engine: &mut SimulationEngine, side: CommandSide) -> u64 {
    engine
        .enqueue_policy_switch(SwitchPolicyBinding {
            side: SimulationEngine::policy_side(side.team_index().unwrap()),
            point: DecisionPointId::InboundRoles,
            policy_id: "alternate_inbound".into(),
            not_before_tick: engine.state.sim_tick,
        })
        .unwrap()
}

fn finish_throw_in(engine: &mut SimulationEngine) -> (SetPieceRoles, VecSimSink) {
    let mut sink = VecSimSink::default();
    let mut thrower = None;
    for _ in 0..64 {
        engine.step(&mut sink);
        if engine.state.game_phase == GamePhase::InboundSetup
            && engine.state.ball.ball_state == BallState::PassFlight
        {
            let slot = engine.state.ball.last_touched_by_slot.unwrap() % 5;
            assert_eq!(*thrower.get_or_insert(slot), slot);
        }
        if engine.state.game_phase == GamePhase::LiveBall {
            let receiver = engine.state.ball.owner_slot.unwrap() % 5;
            return (
                SetPieceRoles {
                    initiator: thrower.unwrap(),
                    receiver,
                },
                sink,
            );
        }
    }
    panic!("expected a released and completed throw-in");
}

#[test]
fn switch_after_net_drop_preserves_the_pair() {
    let spec = common::make_init_spec(42);
    let calls = Arc::new(AtomicUsize::new(0));
    let (mut engine, anchor, mut journal) = after_made_basket(&spec, calls.clone());
    let side = engine.state.inbound_context.unwrap().side;
    let team = side.team_index().unwrap();
    let default = SetPieceRoles {
        initiator: 4,
        receiver: engine.preferred_handler_pos(team, Some(4)) as u8,
    };
    let anchor = step_net_drop(&mut engine, anchor, &mut journal, side);
    let encoded = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let restore = |calls| {
        SimulationEngine::from_slice_checkpoint(
            &spec,
            &SliceCheckpointV3::decode(&encoded).unwrap(),
            policies(calls),
        )
        .unwrap()
    };
    let mut baseline = restore(Arc::new(AtomicUsize::new(0)));
    let tick = engine.state.sim_tick;
    let sequence = schedule_switch(&mut engine, side);
    let mut restored = restore(Arc::new(AtomicUsize::new(0)));
    assert_eq!(schedule_switch(&mut restored, side), sequence);
    // Reproduce the pre-fix payload, which never stored a legacy pair.
    let mut old = restore(Arc::new(AtomicUsize::new(0)));
    old.intent.inbound_roles = None;
    let old_bytes = old
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let mut old = SimulationEngine::from_slice_checkpoint(
        &spec,
        &SliceCheckpointV3::decode(&old_bytes).unwrap(),
        policies(calls.clone()),
    )
    .unwrap();
    assert_eq!(schedule_switch(&mut old, side), sequence);
    let (baseline_pair, baseline_output) = finish_throw_in(&mut baseline);
    assert_eq!(baseline_pair, default);
    let (pair, output) = finish_throw_in(&mut engine);
    let (replayed_pair, replayed) = finish_throw_in(&mut restored);
    let [switch] = engine.policy_binding_audit() else {
        panic!("one binding switch expected")
    };
    assert_eq!((switch.sequence, switch.tick), (sequence, tick));
    assert_eq!(
        restored.policy_binding_audit(),
        engine.policy_binding_audit()
    );
    assert_eq!(
        pair, default,
        "binding changed, but this throw-in already used its roles"
    );
    assert_eq!(replayed_pair, pair);
    let (old_pair, old_output) = finish_throw_in(&mut old);
    assert_eq!(old_pair, pair);
    assert_eq!(old_output.hashes, output.hashes);
    assert!(engine.intent.inbound_roles.is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(output.hashes, baseline_output.hashes);
    assert_eq!(output.public_frames, baseline_output.public_frames);
    assert_eq!(output.events, baseline_output.events);
    assert_eq!(output.hashes, replayed.hashes);
    assert_eq!(output.events, replayed.events);
    assert_eq!(output.debug_frames, replayed.debug_frames);
    assert_eq!(output.self_coach_frames, replayed.self_coach_frames);

    // The next naturally reached award for this team must use the now-bound policy.
    let mut subsequent = VecSimSink::default();
    for _ in 0..12000 {
        if engine.state.game_phase == GamePhase::InboundSetup
            && engine
                .state
                .inbound_context
                .is_some_and(|inb| inb.side == side && inb.post_made_fg)
        {
            assert!(engine.intent.inbound_roles.is_none());
            assert_eq!(finish_throw_in(&mut engine).0, ALTERNATE);
            assert!(calls.load(Ordering::Relaxed) > 0);
            return;
        }
        step_with_batch_ai(&mut engine, &mut subsequent, &mut Vec::new());
    }
    panic!("expected another made-basket award for {side:?}");
}

#[test]
fn switch_before_first_walk_chooses_the_new_pair() {
    let spec = common::make_init_spec(42);
    let calls = Arc::new(AtomicUsize::new(0));
    let (mut engine, _, _) = after_made_basket(&spec, calls.clone());
    let side = engine.state.inbound_context.unwrap().side;
    schedule_switch(&mut engine, side);
    let (pair, _) = finish_throw_in(&mut engine);
    assert_eq!(pair, ALTERNATE);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn slice_override_after_net_drop_preserves_the_pair() {
    let spec = common::make_init_spec(42);
    let calls = Arc::new(AtomicUsize::new(0));
    let (mut engine, anchor, mut journal) = after_made_basket(&spec, calls.clone());
    let side = engine.state.inbound_context.unwrap().side;
    let anchor = step_net_drop(&mut engine, anchor, &mut journal, side);
    // Forfeit after this restart so run_slice has a bounded normal stop.
    engine
        .accept_slice_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: Some(engine.state.sim_tick + 42), // Stop cleanly right after throw-in before next possession whistle
                phase: CommandPhase::PreTick,
                side,
                payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
            },
            &mut NullSimSink,
        )
        .unwrap();
    let encoded = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    engine.intent.inbound_roles = None;
    let old_bytes = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let run = |bytes, overrides| {
        run_slice(SliceRunInput {
            init_spec: &spec,
            boundary: &SliceBoundary {
                checkpoint: SliceCheckpointV3::decode(bytes).unwrap(),
                journal: journal.clone(),
            },
            policies: policies(calls.clone()),
            inputs: &[],
            overrides,
        })
    };
    let overrides = [SlicePolicyOverride {
        side: SimulationEngine::policy_side(side.team_index().unwrap()),
        point: DecisionPointId::InboundRoles,
        policy_id: "alternate_inbound".into(),
    }];
    let baseline = run(&encoded, &[]).unwrap();
    let overridden = run(&encoded, &overrides).unwrap();
    assert!(matches!(
        run(&old_bytes, &overrides),
        Err(crate::slice::SliceRunError::InvalidOverride(
            "legacy inbound roles already in use"
        ))
    ));
    assert!(baseline.outputs.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::PossessionEstablished {
            trigger_kind: 1,
            ..
        }
    )));
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "must not re-pick consumed roles"
    );
    assert_eq!(overridden.stop_reason, baseline.stop_reason);
    assert_eq!(overridden.outputs.hashes, baseline.outputs.hashes);
    assert_eq!(overridden.outputs.events, baseline.outputs.events);
    assert_eq!(
        overridden.outputs.public_frames,
        baseline.outputs.public_frames
    );
    assert_eq!(
        overridden.outputs.debug_frames,
        baseline.outputs.debug_frames
    );
    assert_eq!(
        overridden.outputs.self_coach_frames,
        baseline.outputs.self_coach_frames
    );
}
