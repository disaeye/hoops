use crate::common;
use common::make_init_spec;
use hoops_core::execution_hooks::{
    DecisionPointId, FullCourtPress, MatchPolicies, PolicyRegistry, SwitchPolicyBinding, TeamSide,
};
use hoops_core::slice::{ReplayBoundary, ReplayPosition};
use hoops_core::*;

fn ready(tick: u32) -> ReplayPosition {
    ReplayPosition::ReadyForPreTick {
        next_tick_to_execute: tick,
    }
}

fn pace(id: u64, tick: u32) -> IngressCommand {
    IngressCommand {
        client_request_id: id,
        apply_at_tick: Some(tick),
        phase: CommandPhase::PreTick,
        side: CommandSide::Home,
        payload: CommandPayload::Player(PlayerCoachCommand::SetPaceAndPressure {
            pace: PatchField::Set(85),
            full_court_press: PatchField::Keep,
        }),
    }
}

fn setup_half_tick(engine: &mut SimulationEngine) {
    let t = engine.state.sim_tick;
    let call = RuleCallSnapshot {
        rule_code: RuleCode::FOUL_CHARGE,
        offending_side: CommandSide::Home,
        offender_roster_idx: 0,
        victim_roster_idx: Some(15),
        interruption_spot: InboundSpot::FrontcourtSideline28ft,
        ..RuleCallSnapshot::default()
    };
    engine.state.game_phase = GamePhase::WhistlePendingCommit;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: t,
        ruling_id: 7,
    };
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id: 7,
        whistle_tick: t,
        window_open_tick: t,
        request_seq: 0,
        window_epoch: 0,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::Open,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: call,
        ground_truth: call,
        eligible_sides: EligibleSidesMask(3),
        period_expired_after_ruling: false,
    });
}

#[test]
fn scheduled_command_belongs_to_receipt_slice_and_is_not_reissued_from_checkpoint() {
    let spec = make_init_spec(42);
    let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let anchor = ReplayBoundary::opening(&engine.state).unwrap();
    let cmd = pace(1, 5);
    let (original, record) = engine.accept_slice_command(cmd, &mut NullSimSink).unwrap();
    let records = [record.unwrap()];
    assert_eq!(
        SliceIngress::select(&records, ready(1), ready(2), 1, 1).unwrap(),
        records
    );
    let status = engine.step(&mut NullSimSink);
    let next = anchor
        .observe_step(status, &engine.state)
        .unwrap()
        .unwrap()
        .0;
    let checkpoint = engine.capture_slice_checkpoint(next).unwrap();
    let mut restored =
        SimulationEngine::from_slice_checkpoint(&spec, &checkpoint, MatchPolicies::default())
            .unwrap();
    assert!(SliceIngress::select(
        &records,
        next.position(),
        ready(6),
        checkpoint.next_ingress_seq(),
        checkpoint.next_policy_sequence()
    )
    .unwrap()
    .is_empty());
    let mut out = VecSimSink::default();
    assert_eq!(
        restored.accept_slice_command(cmd, &mut out).unwrap(),
        (original, None)
    );
    assert!(out.anchored_commands.is_empty());
    assert!(matches!(
        restored.replay_slice_input(&records[0], &mut out),
        Err(SliceIngressError::InvalidOrder)
    ));
    while restored.state.sim_tick <= 5 {
        step_with_batch_ai(&mut restored, &mut out, &mut Vec::new());
    }
    assert_eq!(restored.state.active_pace[0], 85);
    assert_eq!(restored.state.player_commands_accepted_count, 1);
}

#[test]
fn a_pretick_reservation_may_be_received_in_postwhistle_before_close() {
    let spec = make_init_spec(42);
    let mut live = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let mut replay = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    setup_half_tick(&mut live);
    let t = live.state.sim_tick;
    let mut live_sink = VecSimSink::default();
    let (reservation, record) = live
        .accept_slice_command(pace(1, t + 3), &mut live_sink)
        .unwrap();
    let record = record.unwrap();
    assert_eq!(record.accepted_phase, CommandPhase::PostWhistle);
    assert_eq!(reservation.enqueued_phase, CommandPhase::PreTick);
    assert_eq!(reservation.resolved_tick, t + 3);
    let close = live
        .accept_slice_command(
            IngressCommand {
                side: CommandSide::System,
                phase: CommandPhase::PostWhistle,
                client_request_id: 2,
                apply_at_tick: None,
                payload: CommandPayload::System(SystemCommand::CloseChallengeWindow {
                    ruling_id: 7,
                    window_epoch: 0,
                }),
            },
            &mut live_sink,
        )
        .unwrap()
        .1
        .unwrap();
    let inputs = [record, close];
    let mut cursor = SliceIngress::new(&inputs, ready(t), 1, 1).unwrap();
    let mut sink = VecSimSink::default();
    assert_eq!(cursor.apply_at_cursor(&mut replay, &mut sink).unwrap(), 0);
    setup_half_tick(&mut replay);
    assert!(matches!(
        replay.step(&mut sink),
        StepStatus::AwaitingPostWhistle { .. }
    ));
    assert_eq!(cursor.apply_at_cursor(&mut replay, &mut sink).unwrap(), 2);
    cursor.finish().unwrap();
    assert_eq!(live.step(&mut live_sink), replay.step(&mut sink));
    assert_eq!(
        live.capture_checkpoint_snapshot(),
        replay.capture_checkpoint_snapshot()
    );
    assert_eq!(live_sink.events, sink.events);
    assert_eq!(live_sink.hashes, sink.hashes);
}

#[test]
fn rejects_forged_anchor_sequence_order_and_quota_before_commit() {
    let spec = make_init_spec(42);
    let mut live = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let mut replay = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let t = live.state.sim_tick;
    let record = live
        .accept_slice_command(pace(1, t + 1), &mut NullSimSink)
        .unwrap()
        .1
        .unwrap();
    let duplicate = [record.clone(), record.clone()];
    assert!(matches!(
        SliceIngress::new(&duplicate, ready(t), 1, 1),
        Err(SliceIngressError::Sequence { .. })
    ));
    let mut forged = record.clone();
    let SliceInput::Command(ref mut cmd) = forged.input else {
        unreachable!()
    };
    cmd.resolved_tick += 1;
    assert!(matches!(
        replay.replay_slice_input(&forged, &mut NullSimSink),
        Err(SliceIngressError::AnchorMismatch)
    ));
    assert_eq!(replay.state.next_ingress_seq, 1);
    replay.state.player_commands_accepted_count = MAX_PLAYER_COMMANDS_PER_GAME;
    assert!(matches!(
        replay.replay_slice_input(&record, &mut NullSimSink),
        Err(SliceIngressError::CommandRejected(
            CommandRejectReason::GameCommandLimitExceeded
        ))
    ));
    assert_eq!(replay.state.next_ingress_seq, 1);
    assert!(matches!(
        SliceIngress::new(&[record], ready(t + 1), 1, 1),
        Err(SliceIngressError::InvalidOrder)
    ));
}

fn press_policy(params: &[u8]) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register_with_params::<FullCourtPress, _>("press", params, |_, _| Ok(Some(true)))
        .unwrap();
    MatchPolicies::new(registry)
}

#[test]
fn policy_receipt_uses_separate_sequence_and_checks_params() {
    let spec = make_init_spec(42);
    let mut live =
        SimulationEngine::new_with_policies(&spec, &mut NullSimSink, press_policy(b"v1")).unwrap();
    let mut replay =
        SimulationEngine::new_with_policies(&spec, &mut NullSimSink, press_policy(b"v1")).unwrap();
    let mut incompatible =
        SimulationEngine::new_with_policies(&spec, &mut NullSimSink, press_policy(b"v2")).unwrap();
    let record = live
        .accept_slice_policy_switch(SwitchPolicyBinding {
            side: TeamSide::Home,
            point: DecisionPointId::FullCourtPress,
            policy_id: "press".into(),
            not_before_tick: live.state.sim_tick,
        })
        .unwrap();
    assert_eq!(live.state.next_ingress_seq, 1);
    assert_eq!(live.next_slice_policy_sequence(), 2);
    assert!(matches!(
        incompatible.replay_slice_input(&record, &mut NullSimSink),
        Err(SliceIngressError::PolicyFingerprint)
    ));
    assert_eq!(incompatible.next_slice_policy_sequence(), 1);
    replay
        .replay_slice_input(&record, &mut NullSimSink)
        .unwrap();
    assert_eq!(
        live.snapshot_policy_control(),
        replay.snapshot_policy_control()
    );
    assert!(matches!(
        replay.replay_slice_input(&record, &mut NullSimSink),
        Err(SliceIngressError::Sequence { .. })
    ));
}
