//! Boundary completeness (`DEC-075`): every engine-side commitment survives
//! both checkpoint paths, historical snapshots keep their pre-`INT1`
//! semantics, and the one tick-transient commitment is provably absent between
//! steps (which is why it is legitimately not checkpointed).
use crate::engine::hold_probe::{hold_registry, hold_registry_unbound, holding_scene, step};
use crate::engine::*;
use crate::intent_state::EngineIntentState;
use crate::slice::{ReplayBoundary, ReplaySegment};
use std::sync::{atomic::AtomicUsize, Arc};

fn play_anchor(engine: &SimulationEngine) -> ReplayBoundary {
    ReplayBoundary::restore_position(
        &engine.state,
        engine.state.quarter,
        ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .expect("live play boundary")
}

/// What the original engine produced on its next step. Both restores are
/// taken *before* this step, so each restored engine must reproduce it.
struct NextStep {
    hashes: ([u8; 32], [u8; 32], [u8; 32]),
    state: Vec<u8>,
    intent: EngineIntentState,
}

fn take_next_step(engine: &mut SimulationEngine) -> NextStep {
    step(engine);
    NextStep {
        hashes: engine.last_hashes,
        state: engine
            .state
            .try_to_canonical_le_bytes()
            .expect("encode state"),
        intent: engine.intent.clone(),
    }
}

/// The strongest form of "restore is faithful": the restored engine takes the
/// very same next step (state, event and rolling hashes) as the original.
fn assert_same_next_step(restored: &mut SimulationEngine, expected: &NextStep, what: &str) {
    let actual = take_next_step(restored);
    assert_eq!(actual.hashes, expected.hashes, "{what}: next step diverged");
    assert_eq!(actual.state, expected.state, "{what}: next state diverged");
    assert_eq!(
        actual.intent, expected.intent,
        "{what}: intent diverged after the step"
    );
}

#[test]
fn both_checkpoint_paths_carry_the_live_intent_and_the_next_step_is_identical() {
    let (spec, mut engine, _asked) = holding_scene();
    step(&mut engine);
    assert!(
        engine.intent.hold_commitments[0].is_some(),
        "scene must carry a live Hold commitment"
    );

    // Path A: EngineCheckpointSnapshotV2 (WAL / what-if).
    let snapshot = engine.capture_checkpoint_snapshot();
    assert!(
        snapshot.intent.is_some(),
        "production capture carries the intent block"
    );
    let bytes = snapshot.try_to_canonical_le_bytes().expect("encode");
    assert!(
        bytes
            .windows(4)
            .any(|w| w == crate::wire_schema_v1::INTENT_STATE_TAG),
        "the production capture appends the INT1 tail"
    );
    let decoded = EngineCheckpointSnapshotV2::decode_compat(&bytes).expect("round trip");
    assert_eq!(decoded.intent.as_ref(), Some(&engine.intent));
    let mut sink = crate::model::VecSimSink::default();
    let mut restored_wal = SimulationEngine::from_checkpoint_snapshot(&spec, decoded, &mut sink)
        .expect("restore from snapshot");
    assert_eq!(
        restored_wal.intent, engine.intent,
        "WAL/what-if restore keeps every commitment"
    );
    restored_wal.policies = hold_registry(Arc::new(AtomicUsize::new(0)), None);

    // Path B: SliceCheckpointV3 v6 (slices) + legacy v5 backward compatibility.
    let checkpoint = engine
        .capture_slice_checkpoint(play_anchor(&engine))
        .expect("capture");
    let encoded = checkpoint.encode().expect("encode v6");
    assert_eq!(u16::from_le_bytes([encoded[4], encoded[5]]), 6);
    let decoded_ck = SliceCheckpointV3::decode(&encoded).expect("decode v6");
    let encoded_v5 = checkpoint.encode_legacy_v5().expect("encode v5");
    assert_eq!(u16::from_le_bytes([encoded_v5[4], encoded_v5[5]]), 5);
    let decoded_v5 = SliceCheckpointV3::decode(&encoded_v5).expect("decode v5");
    assert_eq!(
        decoded_v5.intent().hold_commitments,
        engine.intent.hold_commitments
    );
    assert_eq!(
        decoded_v5.intent().play_status,
        [crate::intent_state::PlayStatus::Forming; 2]
    );
    assert_eq!(decoded_ck.intent(), &engine.intent);
    // `from_slice_checkpoint` replays the policy-control snapshot (bindings)
    // onto the registry it is given, so hand it the implementations unbound.
    let mut restored_slice = SimulationEngine::from_slice_checkpoint(
        &spec,
        &decoded_ck,
        hold_registry_unbound(Arc::new(AtomicUsize::new(0)), None),
    )
    .expect("restore from slice checkpoint");
    assert_eq!(
        restored_slice.intent, engine.intent,
        "slice restore keeps every commitment"
    );

    let expected = take_next_step(&mut engine);
    assert_same_next_step(&mut restored_wal, &expected, "WAL/what-if restore");
    assert_same_next_step(&mut restored_slice, &expected, "slice restore");
}

#[test]
fn a_historical_snapshot_without_the_intent_tail_restores_fresh_commitments() {
    let (spec, mut engine, _asked) = holding_scene();
    step(&mut engine);
    let mut historical = engine.capture_checkpoint_snapshot();
    historical.intent = None;
    let bytes = historical.try_to_canonical_le_bytes().expect("encode");
    let decoded = EngineCheckpointSnapshotV2::decode_compat(&bytes).expect("legacy decode");
    assert!(decoded.intent.is_none(), "no INT1 tail is read as None");
    let mut sink = crate::model::VecSimSink::default();
    let restored = SimulationEngine::from_checkpoint_snapshot(&spec, decoded, &mut sink)
        .expect("restore historical snapshot");
    assert_eq!(
        restored.intent,
        EngineIntentState::initial(),
        "historical snapshots keep pre-INT1 semantics"
    );
    assert!(restored.intent.hold_commitments.iter().all(Option::is_none));
    assert_eq!(restored.intent.self_coach[1].side, 1);
}

#[test]
fn a_v4_slice_body_is_normalised_into_the_same_intent() {
    let (_spec, mut engine, _asked) = holding_scene();
    step(&mut engine);
    let checkpoint = engine
        .capture_slice_checkpoint(play_anchor(&engine))
        .expect("capture");
    let v3 = checkpoint.encode_legacy_v3().expect("legacy v3 encode");
    let legacy = SliceCheckpointV3::decode(&v3).expect("decode v3");
    assert!(
        legacy.intent().hold_commitments.iter().all(Option::is_none),
        "v3 predates Hold commitments"
    );
    assert_eq!(
        legacy.intent().self_coach,
        engine.intent.self_coach,
        "v3 still carries the sidecars"
    );
    // Re-encoding the decoded legacy body is canonical v5 and round-trips.
    let re = legacy.encode().expect("re-encode");
    assert_eq!(
        SliceCheckpointV3::decode(&re).expect("decode").intent(),
        legacy.intent()
    );
}

#[test]
fn the_pending_play_phase_never_survives_a_step_boundary() {
    // `pending_play_phase` is set and committed inside one step; a checkpoint
    // is always taken between steps, so it must be absent whenever a capture
    // happens. If this ever fails, the field has become cross-tick state and
    // must join `EngineIntentState`.
    let (spec, mut engine, _asked) = holding_scene();
    let _ = spec;
    for _ in 0..40 {
        step(&mut engine);
        assert_eq!(
            engine.pending_play_phase, [None; 2],
            "pending phase leaked past a step"
        );
        let snapshot = engine.capture_checkpoint_snapshot();
        assert!(snapshot.intent.is_some());
    }
}
