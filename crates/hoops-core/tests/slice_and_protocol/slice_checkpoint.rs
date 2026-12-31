use crate::common;
use common::make_init_spec;
use hoops_core::execution_hooks::{
    DecisionPointId, FullCourtPress, MatchPolicies, PolicyRegistry, SwitchPolicyBinding, TeamSide,
};
use hoops_core::slice::ReplayBoundary;
use hoops_core::*;

fn policies(params: &[u8]) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register_with_params::<FullCourtPress, _>("press", params, |_, _| Ok(Some(true)))
        .unwrap();
    MatchPolicies::new(registry)
}

fn advance(e: &mut SimulationEngine, b: ReplayBoundary, sink: &mut VecSimSink) -> ReplayBoundary {
    let status = step_with_batch_ai(e, sink, &mut Vec::new());
    b.observe_step(status, &e.state).unwrap().unwrap().0
}

fn assert_outputs(a: &VecSimSink, b: &VecSimSink) {
    assert_eq!(a.public_frames, b.public_frames);
    assert_eq!(a.debug_frames, b.debug_frames);
    assert_eq!(a.events, b.events);
    assert_eq!(a.audits, b.audits);
    assert_eq!(a.anchored_commands, b.anchored_commands);
    assert_eq!(a.hashes, b.hashes);
    assert_eq!(a.self_coach_frames, b.self_coach_frames);
}

#[test]
fn native_checkpoint_carries_policy_control_and_accepted_commands() {
    let spec = make_init_spec(42);
    let mut engine =
        SimulationEngine::new_with_policies(&spec, &mut NullSimSink, policies(b"v1")).unwrap();
    let boundary = ReplayBoundary::opening(&engine.state).unwrap();
    let req = SwitchPolicyBinding {
        side: TeamSide::Home,
        point: DecisionPointId::FullCourtPress,
        policy_id: "press".into(),
        not_before_tick: engine.state.sim_tick,
    };
    engine.enqueue_policy_switch(req).unwrap();
    let tick = engine.state.sim_tick;
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 11,
                apply_at_tick: Some(tick + 15),
                phase: CommandPhase::PreTick,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::SetPaceAndPressure {
                    pace: PatchField::Set(85),
                    full_court_press: PatchField::Keep,
                }),
            },
            &mut NullSimSink,
        )
        .unwrap();
    let encoded = engine
        .capture_slice_checkpoint(boundary)
        .unwrap()
        .encode()
        .unwrap();
    let checkpoint = SliceCheckpointV3::decode(&encoded).unwrap();
    assert_eq!(checkpoint.next_ingress_seq(), engine.state.next_ingress_seq);
    assert_eq!(checkpoint.encode().unwrap(), encoded);
    assert!(matches!(
        SimulationEngine::from_slice_checkpoint(&spec, &checkpoint, policies(b"different")),
        Err(SliceCheckpointError::Policy(_))
    ));
    let mut restored =
        SimulationEngine::from_slice_checkpoint(&spec, &checkpoint, policies(b"v1")).unwrap();
    assert_eq!(
        engine.snapshot_policy_control(),
        restored.snapshot_policy_control()
    );
    assert_eq!(
        engine.capture_checkpoint_snapshot(),
        restored.capture_checkpoint_snapshot()
    );
    let mut a = VecSimSink::default();
    let mut b = VecSimSink::default();
    let (mut left, mut right) = (boundary, checkpoint.boundary());
    for _ in 0..24 {
        left = advance(&mut engine, left, &mut a);
        right = advance(&mut restored, right, &mut b);
    }
    assert_outputs(&a, &b);
    assert_eq!(
        engine.policy_binding_audit(),
        restored.policy_binding_audit()
    );
    assert_eq!(engine.state.active_pace[0], 85);
    assert_eq!(left, right);
    assert_eq!(
        engine
            .capture_slice_checkpoint(left)
            .unwrap()
            .encode()
            .unwrap(),
        restored
            .capture_slice_checkpoint(right)
            .unwrap()
            .encode()
            .unwrap()
    );
}

#[test]
fn capture_after_live_play_restores_immediate_frames_and_next_output() {
    let spec = make_init_spec(7);
    let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let mut boundary = ReplayBoundary::opening(&engine.state).unwrap();
    let mut prefix = VecSimSink::default();
    for _ in 0..96 {
        boundary = advance(&mut engine, boundary, &mut prefix);
    }
    assert!(prefix
        .self_coach_frames
        .iter()
        .any(|(_, f)| f.decision_action != SELF_COACH_NONE));
    let bytes = engine
        .capture_slice_checkpoint(boundary)
        .unwrap()
        .encode()
        .unwrap();
    let c = SliceCheckpointV3::decode(&bytes).unwrap();
    let mut restored =
        SimulationEngine::from_slice_checkpoint(&spec, &c, MatchPolicies::default()).unwrap();
    assert_eq!(
        restored.last_public_frame.to_bytes(),
        engine.last_public_frame.to_bytes()
    );
    assert_eq!(
        restored.last_debug_frame.to_bytes(),
        engine.last_debug_frame.to_bytes()
    );
    assert_eq!(restored.last_hashes, engine.last_hashes);
    assert_eq!(restored.intent.self_coach, engine.intent.self_coach);
    assert_eq!(
        restored.build_frames(engine.state.sim_tick),
        engine.build_frames(engine.state.sim_tick)
    );
    let mut a = VecSimSink::default();
    let mut b = VecSimSink::default();
    let (mut left, mut right) = (boundary, c.boundary());
    for _ in 0..20 {
        left = advance(&mut engine, left, &mut a);
        right = advance(&mut restored, right, &mut b);
    }
    assert_eq!(left, right);
    assert_outputs(&a, &b);
}

#[test]
fn rejects_corruption_other_match_and_half_tick() {
    let spec = make_init_spec(42);
    let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let boundary = ReplayBoundary::opening(&engine.state).unwrap();
    let c = engine.capture_slice_checkpoint(boundary).unwrap();
    let mut bytes = c.encode().unwrap();
    bytes[10] ^= 1;
    assert!(matches!(
        SliceCheckpointV3::decode(&bytes),
        Err(SliceCheckpointError::Decode(DecodeError::ChecksumMismatch))
    ));
    assert!(matches!(
        SimulationEngine::from_slice_checkpoint(&make_init_spec(43), &c, MatchPolicies::default()),
        Err(SliceCheckpointError::ConfigMismatch)
    ));
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: engine.state.sim_tick,
        ruling_id: 2,
    };
    assert!(matches!(
        engine.capture_slice_checkpoint(boundary),
        Err(SliceCheckpointError::Boundary(_))
    ));
}
