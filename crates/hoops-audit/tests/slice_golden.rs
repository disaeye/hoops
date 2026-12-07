use std::path::Path;

use hoops_config::ConfigBundle;
use hoops_core::decision::MatchPolicies;
use hoops_core::journal::PossessionJournal;
use hoops_core::slice::{
    run_period_transition, run_slice, ReplayBoundary, ReplaySegment, SliceBoundary, SliceRunInput,
    SliceRunOutput, SliceStopReason,
};
use hoops_core::{
    step_with_batch_ai, AcceptedSliceInput, CommandPayload, CommandPhase, CommandSide,
    GameEndReason, IngressCommand, NullSimSink, PlayerCoachCommand, SimulationEngine, SliceInput,
    StateHashMode, VecSimSink,
};
use hoops_output::slice_archive::{
    slice_output_sha256, ArchivedSlice, SliceArchive, SliceFileKind,
};

#[test]
fn frozen_slice_archives_decode_and_validate_metadata() {
    let fixtures: &[(&[u8], u64)] = &[
        (include_bytes!("fixtures/slice/nba.hslice"), 42),
        (include_bytes!("fixtures/slice/fiba.hslice"), 7),
    ];
    for &(bytes, seed) in fixtures {
        let archive = SliceArchive::from_bytes(bytes).expect("valid frozen slice format");
        assert_eq!(archive.kind, SliceFileKind::Standalone);
        assert_eq!(archive.init_spec.seed, seed);
        assert_eq!(archive.slices.len(), 1);
        assert_eq!(archive.boundaries.len(), 2);

        let b0 = archive.boundaries[0].checkpoint.encode().unwrap();
        let b1 = archive.boundaries[1].checkpoint.encode().unwrap();
        assert!(!b0.is_empty() && !b1.is_empty());

        let reencoded = archive.to_bytes().unwrap();
        let roundtrip = SliceArchive::from_bytes(&reencoded).expect("roundtrip slice archive");
        assert_eq!(roundtrip.kind, SliceFileKind::Standalone);
        assert_eq!(roundtrip.init_spec.seed, seed);
        assert_eq!(
            roundtrip.slices[0].stop_reason,
            archive.slices[0].stop_reason
        );
        assert_eq!(
            roundtrip.slices[0].output_sha256,
            archive.slices[0].output_sha256
        );
        assert_eq!(
            roundtrip.slices[0].journal_entries,
            archive.slices[0].journal_entries
        );
        assert_eq!(roundtrip.boundaries[0].checkpoint.encode().unwrap(), b0);
        assert_eq!(roundtrip.boundaries[1].checkpoint.encode().unwrap(), b1);
    }
}

#[test]
fn current_engine_slices_replay_and_chain_identically() {
    let bundle =
        ConfigBundle::load_from_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs"))
            .unwrap();
    for &(rule, seed) in &[("nba", 42u64), ("fiba", 7u64)] {
        let spec = bundle
            .build_match_init_spec(
                rule,
                "boston_five_out",
                "mile_high_hub",
                seed,
                StateHashMode::PerTickRolling,
            )
            .unwrap();
        let mut init_sink = VecSimSink::default();
        let mut engine =
            SimulationEngine::new_with_policies(&spec, &mut init_sink, MatchPolicies::default())
                .unwrap();
        let mut anchor = ReplayBoundary::opening(&engine.state).unwrap();
        let mut journal = PossessionJournal::default();
        journal
            .observe_tick(0, &engine.state, &init_sink.events)
            .unwrap();
        let init_boundary = SliceBoundary {
            checkpoint: engine.capture_slice_checkpoint(anchor).unwrap(),
            journal: journal.clone(),
        };

        let mut boundaries = vec![init_boundary];
        let mut slices = Vec::new();
        let mut continuous_outputs = Vec::new();
        let mut pending = engine
            .accept_slice_command(
                IngressCommand {
                    client_request_id: 1,
                    apply_at_tick: Some(550),
                    phase: CommandPhase::PreTick,
                    side: CommandSide::Home,
                    payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
                },
                &mut NullSimSink,
            )
            .unwrap()
            .1;

        loop {
            let start_tick = engine.state.sim_tick;
            let mut sink = VecSimSink::default();
            let mut entries = Vec::new();
            let mut recorded = Vec::new();
            if let Some(record) = pending.take() {
                if let SliceInput::Command(anchored) = record.input {
                    sink.anchored_commands.push(anchored);
                }
                recorded.push(record);
            }
            let stop_reason = loop {
                let tick = engine.state.sim_tick;
                let event_start = sink.events.len();
                let mut accepted = Vec::new();
                let status = step_with_batch_ai(&mut engine, &mut sink, &mut accepted);
                recorded.extend(accepted.into_iter().map(|cmd| AcceptedSliceInput {
                    accepted_at_tick: cmd.enqueued_at_tick,
                    accepted_phase: CommandPhase::PostWhistle,
                    input: SliceInput::Command(cmd),
                }));
                let (next, stop) = anchor
                    .observe_step(status, &engine.state)
                    .unwrap()
                    .expect("expected completed tick");
                anchor = next;
                entries.extend(
                    journal
                        .observe_tick(tick, &engine.state, &sink.events[event_start..])
                        .unwrap(),
                );
                if let Some(reason) = stop {
                    break reason;
                }
            };
            assert!(
                !matches!(
                    stop_reason,
                    SliceStopReason::GameOver {
                        reason: GameEndReason::DeterminismInvariantViolation
                            | GameEndReason::MaxSimTicksExceeded
                    }
                ),
                "{rule}/{seed} stopped unexpectedly: {stop_reason:?}"
            );
            let next_boundary = SliceBoundary {
                checkpoint: engine.capture_slice_checkpoint(anchor).unwrap(),
                journal: journal.clone(),
            };
            let continuous_out = SliceRunOutput {
                start_tick,
                last_completed_tick: engine.state.sim_tick - 1,
                stop_reason,
                consumed_inputs: sink.anchored_commands.len(),
                outputs: sink,
                journal_entries: entries,
                next_boundary: next_boundary.clone(),
            };
            slices.push(ArchivedSlice::from_run(&recorded, &continuous_out).unwrap());
            continuous_outputs.push(continuous_out);
            boundaries.push(next_boundary);
            if matches!(stop_reason, SliceStopReason::GameOver { .. }) {
                break;
            }
        }
        assert!(slices.len() >= 2, "{rule}/{seed} produced too few slices");

        let mut carried = boundaries[0].clone();
        for (i, (archived, expected)) in slices.iter().zip(&continuous_outputs).enumerate() {
            let expected_sha = slice_output_sha256(expected);
            let run_mode = |boundary: &SliceBoundary| {
                let input = SliceRunInput {
                    init_spec: &spec,
                    boundary,
                    policies: MatchPolicies::default(),
                    inputs: &archived.inputs,
                    overrides: &[],
                };
                if boundary.checkpoint.boundary().segment() == ReplaySegment::PeriodTransition {
                    run_period_transition(input).unwrap()
                } else {
                    run_slice(input).unwrap()
                }
            };

            let independent = run_mode(&boundaries[i]);
            assert_eq!(independent.stop_reason, expected.stop_reason);
            assert_eq!(slice_output_sha256(&independent), expected_sha);
            assert_eq!(independent.journal_entries, expected.journal_entries);
            assert_eq!(
                independent.next_boundary.journal,
                expected.next_boundary.journal
            );
            assert_eq!(
                independent.next_boundary.checkpoint.encode().unwrap(),
                expected.next_boundary.checkpoint.encode().unwrap()
            );

            let chained = run_mode(&carried);
            assert_eq!(chained.stop_reason, expected.stop_reason);
            assert_eq!(slice_output_sha256(&chained), expected_sha);
            assert_eq!(chained.journal_entries, expected.journal_entries);
            assert_eq!(
                chained.next_boundary.journal,
                expected.next_boundary.journal
            );
            assert_eq!(
                chained.next_boundary.checkpoint.encode().unwrap(),
                expected.next_boundary.checkpoint.encode().unwrap()
            );
            carried = chained.next_boundary;
        }

        let archive = SliceArchive {
            kind: SliceFileKind::Match,
            init_spec: spec,
            boundaries,
            slices,
        };
        let encoded = archive.to_bytes().unwrap();
        let decoded = SliceArchive::from_bytes(&encoded).unwrap();
        assert_eq!(decoded.slices.len(), continuous_outputs.len());
        let standalone = decoded.standalone(1).unwrap();
        assert_eq!(standalone.kind, SliceFileKind::Standalone);
    }
}
