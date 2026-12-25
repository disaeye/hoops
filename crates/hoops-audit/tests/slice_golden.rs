use std::path::Path;

use hoops_config::ConfigBundle;
use hoops_core::execution_hooks::MatchPolicies;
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
fn old_slice_initialization_schema_is_rejected() {
    for bytes in [
        include_bytes!("fixtures/slice/nba.hslice").as_slice(),
        include_bytes!("fixtures/slice/fiba.hslice").as_slice(),
    ] {
        assert!(matches!(
            SliceArchive::from_bytes(bytes),
            Err(hoops_output::slice_archive::SliceArchiveError::Decode(
                hoops_core::DecodeError::UnsupportedVersion { version: 2 }
            ))
        ));
    }
}

// Generated with slice-export --possession 1 --forfeit-at 550, using NBA/42
// and FIBA/7. The old fixtures above remain frozen as rejection probes.
#[test]
fn frozen_slice_archives_decode_and_validate_metadata() {
    let fixtures: &[(&[u8], u64)] = &[
        (include_bytes!("fixtures/slice/nba-v3.hslice"), 42),
        (include_bytes!("fixtures/slice/fiba-v3.hslice"), 7),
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

/// Read-only diagnostic for DEC-076: replay the frozen fixture the way the
/// pre-split gate did and report which recorded field disagrees first.
/// Run with `--ignored --nocapture`.
#[test]
#[ignore = "read-only diagnostic; prints the first field that disagrees"]
fn diag_frozen_fixture_field_mismatch() {
    let fixtures: &[(&[u8], u64)] = &[
        (include_bytes!("fixtures/slice/nba-v3.hslice"), 42),
        (include_bytes!("fixtures/slice/fiba-v3.hslice"), 7),
    ];
    for &(bytes, seed) in fixtures {
        let archive = SliceArchive::from_bytes(bytes).expect("valid frozen slice");
        let expected = &archive.slices[0];
        let run = match run_slice(SliceRunInput {
            init_spec: &archive.init_spec,
            boundary: &archive.boundaries[0],
            policies: MatchPolicies::default(),
            inputs: &expected.inputs,
            overrides: &[],
        }) {
            Ok(run) => run,
            Err(e) => {
                eprintln!("{seed}: run_slice error: {e:?}");
                continue;
            }
        };
        eprintln!(
            "{seed}: ticks run=({},{})",
            run.start_tick, run.last_completed_tick
        );
        eprintln!(
            "{seed}: stop_reason run={:?} fixture={:?}",
            run.stop_reason, expected.stop_reason
        );
        let sha_match = slice_output_sha256(&run) == expected.output_sha256;
        eprintln!("{seed}: output_sha256 match={sha_match}");
        let journal_match = run.journal_entries == expected.journal_entries;
        eprintln!(
            "{seed}: journal_entries match={journal_match} (run={} fixture={})",
            run.journal_entries.len(),
            expected.journal_entries.len()
        );
        if !journal_match {
            for (i, (a, b)) in run
                .journal_entries
                .iter()
                .zip(&expected.journal_entries)
                .enumerate()
            {
                if a != b {
                    eprintln!(
                        "{seed}: first journal divergence at entry {i}: run={a:?} fixture={b:?}"
                    );
                    break;
                }
            }
        }
        let cp_match = run.next_boundary.checkpoint.encode().unwrap()
            == archive.boundaries[1].checkpoint.encode().unwrap();
        eprintln!("{seed}: next checkpoint match={cp_match}");
        let frames_match = run.outputs.public_frames.len();
        eprintln!(
            "{seed}: run produced {} public frames, {} debug frames, {} events, consumed_inputs={}",
            frames_match,
            run.outputs.debug_frames.len(),
            run.outputs.events.len(),
            run.consumed_inputs
        );
    }
}

/// Read-only DEC-076 diagnostic for selected player motion/action and ball-position
/// fields at the same end tick. This is not a whole-checkpoint comparison.
#[test]
#[ignore = "read-only diagnostic; prints the first differing state fields"]
fn diag_frozen_fixture_end_state_diff() {
    let fixtures: &[(&[u8], u64)] = &[
        (include_bytes!("fixtures/slice/nba-v3.hslice"), 42),
        (include_bytes!("fixtures/slice/fiba-v3.hslice"), 7),
    ];
    for &(bytes, seed) in fixtures {
        let archive = SliceArchive::from_bytes(bytes).expect("valid frozen slice");
        let expected = &archive.slices[0];
        let Ok(run) = run_slice(SliceRunInput {
            init_spec: &archive.init_spec,
            boundary: &archive.boundaries[0],
            policies: MatchPolicies::default(),
            inputs: &expected.inputs,
            overrides: &[],
        }) else {
            continue;
        };
        let a = archive.boundaries[1].checkpoint.core();
        let b = run.next_boundary.checkpoint.core();
        let end_tick = a.state.sim_tick;
        eprintln!(
            "{seed}: fixture end tick {end_tick}, replay end tick {}",
            b.state.sim_tick
        );
        if a.state.sim_tick != b.state.sim_tick {
            eprintln!("{seed}: different end tick; skipping field diff");
            continue;
        }
        let mut diffs = 0;
        for i in 0..a.state.players.len() {
            let (pa, pb) = (&a.state.players[i], &b.state.players[i]);
            let fields = [
                ("x", pa.x_m, pb.x_m),
                ("y", pa.y_m, pb.y_m),
                ("vx", pa.vx_m_s, pb.vx_m_s),
                ("vy", pa.vy_m_s, pb.vy_m_s),
                ("facing", pa.facing_rad, pb.facing_rad),
                ("z", pa.z_m, pb.z_m),
            ];
            for (name, va, vb) in fields {
                if (va - vb).abs() > 1e-9 {
                    if diffs < 12 {
                        eprintln!("{seed}: player {i} {name}: fixture={va:.4} replay={vb:.4}");
                    }
                    diffs += 1;
                }
            }
            if pa.action_state != pb.action_state {
                if diffs < 12 {
                    eprintln!(
                        "{seed}: player {i} action_state: fixture={:?} replay={:?}",
                        pa.action_state, pb.action_state
                    );
                }
                diffs += 1;
            }
        }
        let (ba, bb) = (&a.state.ball, &b.state.ball);
        for (name, va, vb) in [
            ("ball_x", ba.position_m[0], bb.position_m[0]),
            ("ball_y", ba.position_m[1], bb.position_m[1]),
            ("ball_z", ba.position_m[2], bb.position_m[2]),
        ] {
            if (va - vb).abs() > 1e-9 {
                if diffs < 12 {
                    eprintln!("{seed}: {name}: fixture={va:.4} replay={vb:.4}");
                }
                diffs += 1;
            }
        }
        eprintln!("{seed}: differing selected player/ball fields = {diffs}");
    }
}
