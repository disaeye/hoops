use std::path::Path;

use hoops_config::ConfigBundle;
use hoops_core::execution_hooks::MatchPolicies;
use hoops_core::slice::{run_slice, start_slice_match, SliceRunInput, SliceStopReason};
use hoops_core::*;
use hoops_output::slice_archive::*;

fn sample() -> SliceArchive {
    let bundle =
        ConfigBundle::load_from_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs"))
            .unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::PerTickRolling,
        )
        .unwrap();
    let (opening, _) = start_slice_match(&spec, MatchPolicies::default()).unwrap();
    let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let (_, record) = engine
        .accept_slice_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: Some(70),
                phase: CommandPhase::PreTick,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
            },
            &mut NullSimSink,
        )
        .unwrap();
    let mut inputs = vec![record.unwrap()];
    let mut commands = Vec::new();
    loop {
        let status = step_with_batch_ai(&mut engine, &mut NullSimSink, &mut commands);
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            break;
        }
    }
    inputs.extend(commands.into_iter().map(|cmd| AcceptedSliceInput {
        accepted_at_tick: cmd.enqueued_at_tick,
        accepted_phase: CommandPhase::PostWhistle,
        input: SliceInput::Command(cmd),
    }));

    let mut boundaries = vec![opening];
    let mut slices = Vec::new();
    let mut remaining = &inputs[..];
    loop {
        let output = run_slice(SliceRunInput {
            init_spec: &spec,
            boundary: boundaries.last().unwrap(),
            policies: MatchPolicies::default(),
            inputs: remaining,
            overrides: &[],
        })
        .unwrap();
        slices.push(ArchivedSlice::from_run(remaining, &output).unwrap());
        remaining = &remaining[output.consumed_inputs..];
        boundaries.push(output.next_boundary);
        if matches!(output.stop_reason, SliceStopReason::GameOver { .. }) {
            break;
        }
    }
    assert!(remaining.is_empty());
    assert!(slices.len() >= 2);
    SliceArchive {
        kind: SliceFileKind::Match,
        init_spec: spec,
        boundaries,
        slices,
    }
}

#[test]
fn full_index_round_trips_and_extracted_slice_replays_by_itself() {
    let archive = sample();
    let bytes = archive.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"HPSX");
    let decoded = SliceArchive::from_bytes(&bytes).unwrap();
    assert_eq!(decoded.to_bytes().unwrap(), bytes);
    assert_eq!(
        decoded.init_spec.to_canonical_le_bytes(),
        archive.init_spec.to_canonical_le_bytes()
    );
    assert_eq!(decoded.boundaries.len(), decoded.slices.len() + 1);
    assert_eq!(decoded.slices[0].inputs, archive.slices[0].inputs);
    assert!(decoded.slices.iter().any(|s| !s.journal_entries.is_empty()));

    let standalone = decoded.standalone(decoded.slices.len() - 1).unwrap();
    let bytes = standalone.to_bytes().unwrap();
    assert_eq!(&bytes[..4], b"HSLC");
    let standalone = SliceArchive::from_bytes(&bytes).unwrap();
    let slice = &standalone.slices[0];
    let replay = run_slice(SliceRunInput {
        init_spec: &standalone.init_spec,
        boundary: &standalone.boundaries[0],
        policies: MatchPolicies::default(),
        inputs: &slice.inputs,
        overrides: &[],
    })
    .unwrap();
    assert_eq!(replay.stop_reason, slice.stop_reason);
    assert_eq!(slice_output_sha256(&replay), slice.output_sha256);
    assert_eq!(replay.journal_entries, slice.journal_entries);
    assert_eq!(
        replay.next_boundary.journal,
        standalone.boundaries[1].journal
    );
    assert_eq!(
        replay.next_boundary.checkpoint.encode().unwrap(),
        standalone.boundaries[1].checkpoint.encode().unwrap()
    );
}

#[test]
fn rejects_version_damage_wrong_configuration_and_misaligned_inputs() {
    let mut archive = sample();
    let bytes = archive.to_bytes().unwrap();
    let mut invalid = bytes.clone();
    invalid[4] = 99;
    assert!(matches!(
        SliceArchive::from_bytes(&invalid),
        Err(SliceArchiveError::Decode(DecodeError::UnsupportedVersion {
            version: 99
        }))
    ));
    invalid = bytes.clone();
    invalid[20] ^= 1;
    assert!(matches!(
        SliceArchive::from_bytes(&invalid),
        Err(SliceArchiveError::Decode(DecodeError::ChecksumMismatch))
    ));
    invalid = bytes.clone();
    invalid.push(0);
    assert!(matches!(
        SliceArchive::from_bytes(&invalid),
        Err(SliceArchiveError::Decode(DecodeError::TrailingBytes { .. }))
    ));
    assert!(SliceArchive::from_bytes(&bytes[..bytes.len() - 1]).is_err());

    archive.init_spec.seed += 1;
    assert!(matches!(
        archive.to_bytes(),
        Err(SliceArchiveError::Invalid("match spec hash mismatch"))
    ));
    archive.init_spec.seed -= 1;
    archive.slices[0].inputs.clear();
    assert!(matches!(
        archive.validate(),
        Err(SliceArchiveError::Invalid("end input watermarks"))
    ));
}
