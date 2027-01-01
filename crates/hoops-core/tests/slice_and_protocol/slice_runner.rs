use crate::common;
use common::make_init_spec;
use hoops_core::execution_hooks::{
    DecisionPointId, JumpTap, MatchPolicies, PolicyRegistry, StrictOffBall, TapDirection, TeamSide,
};
use hoops_core::journal::PossessionJournal;
use hoops_core::slice::*;
use hoops_core::*;

fn tap_registry() -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<JumpTap, _>("positive", |_, _| Ok(Some(TapDirection::PositiveY)))
        .unwrap();
    MatchPolicies::new(registry)
}

#[test]
fn chained_and_independent_slices_match_continuous_output() {
    check_slices(MatchPolicies::default, false);
}

#[test]
fn strict_continuity_survives_chaining_and_encoded_boundaries() {
    check_slices(
        || {
            let mut registry = PolicyRegistry::default();
            registry
                .register::<StrictOffBall, _>("local", |req, _| {
                    Ok(Some(hoops_core::offball::local_spacing(req.observation)))
                })
                .unwrap();
            let mut policies = MatchPolicies::new(registry);
            for side in [TeamSide::Home, TeamSide::Away] {
                policies
                    .bind(side, DecisionPointId::StrictOffBall, "local")
                    .unwrap();
            }
            policies
        },
        true,
    );
}

fn check_slices(policies: impl Fn() -> MatchPolicies, strict: bool) {
    let spec = make_init_spec(42);
    let (mut boundary, _) = start_slice_match(&spec, policies()).unwrap();
    let mut continuous =
        SimulationEngine::new_with_policies(&spec, &mut NullSimSink, policies()).unwrap();
    let mut anchor = ReplayBoundary::opening(&continuous.state).unwrap();
    let (record, mut pending) = continuous
        .accept_slice_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: Some(if strict { 550 } else { 150 }),
                phase: CommandPhase::PreTick,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
            },
            &mut NullSimSink,
        )
        .unwrap();
    let mut inputs = vec![pending.take().unwrap()];
    let mut offset = 0;
    let mut pieces = 0;
    let mut saw_plh1_on_input = false;
    let mut saw_coi1_on_input = false;
    loop {
        let mut expected = VecSimSink::default();
        if pieces == 0 {
            expected.anchored_commands.push(record);
        }
        let stop = loop {
            let mut commands = Vec::new();
            let status = step_with_batch_ai(&mut continuous, &mut expected, &mut commands);
            inputs.extend(commands.into_iter().map(|c| AcceptedSliceInput {
                accepted_at_tick: c.enqueued_at_tick,
                accepted_phase: CommandPhase::PostWhistle,
                input: SliceInput::Command(c),
            }));
            let (next, stop) = anchor
                .observe_step(status, &continuous.state)
                .unwrap()
                .unwrap();
            anchor = next;
            if let Some(stop) = stop {
                break stop;
            }
        };
        let call = |boundary: &SliceBoundary| {
            run_slice(SliceRunInput {
                init_spec: &spec,
                boundary,
                policies: policies(),
                inputs: &inputs[offset..],
                overrides: &[],
            })
            .unwrap()
        };
        let output = call(&boundary);
        assert_eq!(output.stop_reason, stop);
        assert_eq!(output.outputs.public_frames, expected.public_frames);
        assert_eq!(output.outputs.debug_frames, expected.debug_frames);
        assert_eq!(output.outputs.self_coach_frames, expected.self_coach_frames);
        assert_eq!(output.outputs.events, expected.events);
        assert_eq!(output.outputs.hashes, expected.hashes);
        assert_eq!(output.outputs.anchored_commands, expected.anchored_commands);
        let encoded = boundary.checkpoint.encode().unwrap();
        // Emergence v2 persists L3 player harnesses (PLH1) and L4 coach intents (COI1)
        // across slice checkpoint boundaries instead of deprecated SPS1 spacing slots.
        saw_plh1_on_input |= encoded.windows(4).any(|w| w == b"PLH1");
        saw_coi1_on_input |= encoded.windows(4).any(|w| w == b"COI1");
        let independently_restored = SliceBoundary {
            checkpoint: SliceCheckpointV3::decode(&encoded).unwrap(),
            journal: serde_json::from_slice(&serde_json::to_vec(&boundary.journal).unwrap())
                .unwrap(),
        };
        let standalone = call(&independently_restored);
        assert_eq!(
            standalone.next_boundary.checkpoint.encode().unwrap(),
            output.next_boundary.checkpoint.encode().unwrap()
        );
        assert_eq!(
            standalone.next_boundary.journal,
            output.next_boundary.journal
        );
        assert_eq!(standalone.journal_entries, output.journal_entries);
        assert_eq!(
            standalone.outputs.public_frames,
            output.outputs.public_frames
        );
        assert_eq!(standalone.outputs.debug_frames, output.outputs.debug_frames);
        assert_eq!(
            standalone.outputs.self_coach_frames,
            output.outputs.self_coach_frames
        );
        assert_eq!(standalone.outputs.events, output.outputs.events);
        assert_eq!(standalone.outputs.hashes, output.outputs.hashes);
        assert_eq!(
            output.next_boundary.checkpoint.encode().unwrap(),
            continuous
                .capture_slice_checkpoint(anchor)
                .unwrap()
                .encode()
                .unwrap()
        );
        pieces += 1;
        offset += output.consumed_inputs;
        boundary = output.next_boundary;
        if matches!(stop, SliceStopReason::GameOver { .. }) {
            break;
        }
    }
    assert!(pieces >= 2);
    assert_eq!(offset, inputs.len());
    assert!(
        saw_plh1_on_input,
        "slice checkpoints must preserve PLH1 harness state across boundaries"
    );
    assert!(
        saw_coi1_on_input,
        "slice checkpoints must preserve COI1 coach intent state across boundaries"
    );
}

#[test]
fn slice_override_uses_same_start_without_sticking_to_next_boundary() {
    let spec = make_init_spec(42);
    let (start, _) = start_slice_match(&spec, tap_registry()).unwrap();
    let before = start.checkpoint.encode().unwrap();
    let run = |overrides| {
        run_slice(SliceRunInput {
            init_spec: &spec,
            boundary: &start,
            policies: tap_registry(),
            inputs: &[],
            overrides,
        })
        .unwrap()
    };
    let baseline = run(&[]);
    let changed = run(
        &[TeamSide::Home, TeamSide::Away].map(|side| SlicePolicyOverride {
            side,
            point: DecisionPointId::JumpTap,
            policy_id: "positive".into(),
        }),
    );
    assert_eq!(start.checkpoint.encode().unwrap(), before);
    assert_ne!(baseline.outputs.hashes, changed.outputs.hashes);
    let restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &changed.next_boundary.checkpoint,
        tap_registry(),
    )
    .unwrap();
    assert!(restored.snapshot_policy_control().bindings.is_empty());
}

#[test]
fn period_transition_consumes_only_its_tick() {
    let mut spec = make_init_spec(42);
    spec.ruleset.clocks.quarter_sec = 1;
    let (mut b, _) = start_slice_match(&spec, MatchPolicies::default()).unwrap();
    for _ in 0..16 {
        let s = run_slice(SliceRunInput {
            init_spec: &spec,
            boundary: &b,
            policies: MatchPolicies::default(),
            inputs: &[],
            overrides: &[],
        })
        .unwrap();
        b = s.next_boundary;
        if s.stop_reason == SliceStopReason::PeriodEnded {
            break;
        }
    }
    assert_eq!(
        b.checkpoint.boundary().segment(),
        ReplaySegment::PeriodTransition
    );
    let make_input = || SliceRunInput {
        init_spec: &spec,
        boundary: &b,
        policies: MatchPolicies::default(),
        inputs: &[],
        overrides: &[],
    };
    assert!(matches!(
        run_slice(make_input()),
        Err(SliceRunError::WrongSegment)
    ));
    let transition = run_period_transition(make_input()).unwrap();
    assert_eq!(transition.start_tick, transition.last_completed_tick);
    assert_eq!(transition.outputs.public_frames.len(), 1);
    assert_eq!(
        transition.stop_reason,
        SliceStopReason::PeriodTransitionComplete
    );
    assert_eq!(transition.next_boundary.checkpoint.boundary().quarter(), 2);
    assert!(transition.journal_entries.is_empty());
    assert_eq!(
        transition.next_boundary.journal.last_completed_tick(),
        Some(transition.last_completed_tick)
    );
}

#[test]
fn journal_from_another_tick_is_rejected_before_replay() {
    let spec = make_init_spec(42);
    let (mut b, _) = start_slice_match(&spec, MatchPolicies::default()).unwrap();
    b.journal = PossessionJournal::default();
    assert!(matches!(
        run_slice(SliceRunInput {
            init_spec: &spec,
            boundary: &b,
            policies: MatchPolicies::default(),
            inputs: &[],
            overrides: &[],
        }),
        Err(SliceRunError::JournalAnchor)
    ));
}
