use crate::common;
use std::sync::{Arc, Mutex};

use common::make_init_spec;
use hoops_core::execution_hooks::{
    CallTimeout, DecisionPointId, FullCourtPress, MatchPolicies, PolicyLifecycleNotice,
    PolicyRegistry, PolicySwitchError, SwitchPolicyBinding, TeamSide, TimeoutChoice,
};
use hoops_core::*;

fn registry(params: &[u8], notices: Arc<Mutex<Vec<PolicyLifecycleNotice>>>) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register_with_params::<CallTimeout, _>("call", params, |_, _| {
            Ok(Some(TimeoutChoice::Call))
        })
        .unwrap();
    registry
        .register::<FullCourtPress, _>("press", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register_lifecycle("call", move |notice| notices.lock().unwrap().push(notice))
        .unwrap();
    MatchPolicies::new(registry)
}

fn switch(point: DecisionPointId, policy_id: &str, not_before_tick: u32) -> SwitchPolicyBinding {
    SwitchPolicyBinding {
        side: TeamSide::Home,
        point,
        policy_id: policy_id.into(),
        not_before_tick,
    }
}

#[test]
fn safe_switches_use_sequence_order_and_leave_anchored_commands_alone() {
    let spec = make_init_spec(42);
    let notices = Arc::new(Mutex::new(Vec::new()));
    let mut sink = VecSimSink::default();
    let mut e = SimulationEngine::new_with_policies(
        &spec,
        &mut sink,
        registry(b"call-v1", notices.clone()),
    )
    .unwrap();
    let tick = e.state.sim_tick;
    for (id, at, pace) in [(1, tick, 82), (2, tick + 5, 90)] {
        e.enqueue_command(
            IngressCommand {
                client_request_id: id,
                apply_at_tick: Some(at),
                phase: CommandPhase::PreTick,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::SetPaceAndPressure {
                    pace: PatchField::Set(pace),
                    full_court_press: PatchField::Keep,
                }),
            },
            &mut sink,
        )
        .unwrap();
    }
    let next_ingress_seq = e.state.next_ingress_seq;
    assert_eq!(
        e.enqueue_policy_switch(switch(DecisionPointId::CallTimeout, "press", tick))
            .unwrap_err(),
        PolicySwitchError::Reference(
            hoops_core::execution_hooks::PolicyReferenceError::IncompatiblePoint
        )
    );
    assert_eq!(
        e.enqueue_policy_switch(switch(DecisionPointId::CallTimeout, "call", tick))
            .unwrap(),
        1
    );
    assert_eq!(
        e.enqueue_policy_switch(switch(DecisionPointId::FullCourtPress, "press", tick))
            .unwrap(),
        2
    );
    assert_eq!(e.state.next_ingress_seq, next_ingress_seq);
    e.step(&mut sink);
    let audit = e.policy_binding_audit();
    assert_eq!((audit[0].sequence, audit[0].tick), (1, tick));
    assert_eq!((audit[1].sequence, audit[1].tick), (2, tick));
    assert_eq!(audit[0].params_hash, sha256_bytes(b"call-v1"));
    assert_eq!(e.state.active_pace[0], 82);
    assert_eq!(
        e.state
            .command_queue
            .pretick_count_at(tick + 5, CommandSide::Home),
        1
    );
    assert_eq!(
        notices.lock().unwrap().as_slice(),
        &[PolicyLifecycleNotice::Activated {
            tick,
            side: TeamSide::Home,
            point: DecisionPointId::CallTimeout
        }]
    );
}

#[test]
fn control_snapshot_restores_without_activating_or_reapplying() {
    let spec = make_init_spec(42);
    let notices = Arc::new(Mutex::new(Vec::new()));
    let mut e = SimulationEngine::new_with_policies(
        &spec,
        &mut NullSimSink,
        registry(b"v1", notices.clone()),
    )
    .unwrap();
    let tick = e.state.sim_tick;
    e.enqueue_policy_switch(switch(DecisionPointId::CallTimeout, "call", tick))
        .unwrap();
    e.enqueue_policy_switch(switch(DecisionPointId::FullCourtPress, "press", tick + 100))
        .unwrap();
    e.step(&mut NullSimSink);
    let snapshot = e.snapshot_policy_control();
    assert_eq!(snapshot.pending.len(), 1);
    assert_eq!(snapshot.bindings[0].params_hash, sha256_bytes(b"v1"));
    let mut corrupted = snapshot.clone();
    corrupted.pending[0].params_hash[0] ^= 1;
    assert_eq!(
        e.restore_policy_control(&corrupted),
        Err(PolicySwitchError::ParamsMismatch)
    );
    assert_eq!(e.snapshot_policy_control(), snapshot);
    notices.lock().unwrap().clear();
    e.restore_policy_control(&snapshot).unwrap();
    assert_eq!(e.snapshot_policy_control(), snapshot);
    assert!(e.policy_binding_audit().is_empty());
    assert_eq!(
        notices.lock().unwrap().as_slice(),
        &[PolicyLifecycleNotice::Restored {
            tick: snapshot.tick
        }]
    );
}

#[test]
fn switch_waits_during_live_play_and_applies_after_an_established_control_event() {
    let spec = make_init_spec(42);
    let notices = Arc::new(Mutex::new(Vec::new()));
    let mut e =
        SimulationEngine::new_with_policies(&spec, &mut NullSimSink, registry(b"v1", notices))
            .unwrap();
    let mut commands = Vec::new();
    for _ in 0..64 {
        if e.state.game_phase == GamePhase::LiveBall && e.state.ball.owner_slot.is_some() {
            break;
        }
        step_with_batch_ai(&mut e, &mut NullSimSink, &mut commands);
    }
    assert_eq!(e.state.game_phase, GamePhase::LiveBall);
    assert!(e.state.ball.owner_slot.is_some());
    // Consume the first-control PreTick without a due switch.
    step_with_batch_ai(&mut e, &mut NullSimSink, &mut commands);
    let due = e.state.sim_tick;
    e.enqueue_policy_switch(switch(DecisionPointId::FullCourtPress, "press", due))
        .unwrap();
    step_with_batch_ai(&mut e, &mut NullSimSink, &mut commands);
    assert!(e.policy_binding_audit().is_empty());
    // Exercise the post-tick handoff using the same canonical event consumed by Stage 8.
    let side = e.state.possession_side.unwrap().opponent();
    e.push_event(GameRecordEventPayload::PossessionEstablished {
        possession_id: e.state.possession_id + 1,
        side: side as u8,
        handler_roster_idx: if side == CommandSide::Home { 0 } else { 15 },
        trigger_kind: 0,
        new_shot_clock_ds: 240,
    });
    step_with_batch_ai(&mut e, &mut NullSimSink, &mut commands);
    assert!(e.policy_binding_audit().is_empty());
    let at_boundary = e.state.sim_tick;
    step_with_batch_ai(&mut e, &mut NullSimSink, &mut commands);
    assert_eq!(e.policy_binding_audit()[0].tick, at_boundary);
}
