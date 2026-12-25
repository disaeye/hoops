//! G2 paired A/B counterfactual, public information boundary, determinism & compatibility tests
//! for Phase 4: 3v3 Advantage Transfer & Help Rotation (Low-Man Tag, Layer-2 Sink / X-Out,
//! Drive-and-Kick emergence, 0.5-second Extra Pass under closeout, Off-Ball Sightline Relocation,
//! hard public information boundary, 5-stage diagnostic probe, and INT1/HSC3 v5/v6 compatibility).

mod common;

use hoops_core::slice::ReplayBoundary;
use hoops_core::wire_schema_v1::intent_state::INTENT_STATE_V1_TAG;
use hoops_core::{
    step_with_batch_ai, DecisionDiagnosticConfig, EngineCheckpointSnapshotV2, NullSimSink,
    SimulationEngine, SliceCheckpointV3, StateHashMode, StepStatus, VecSimSink,
};

/// Counterfactual 5: Determinism, zero probe side effects (bit-identical `rolling_hash` across
/// 400 live ticks), and dual backward compatibility with legacy `INT1` snapshots & `HSC3 v5/v6`.
#[test]
fn counterfactual_5_determinism_probe_zero_side_effect_and_checkpoint_compat() {
    let mut spec = common::make_init_spec(4060);
    spec.state_hash_mode = StateHashMode::PerTickRolling;

    let mut sink_off = VecSimSink::default();
    let mut sink_on = VecSimSink::default();
    let mut eng_off = SimulationEngine::new(&spec, &mut sink_off).unwrap();
    let mut eng_on = SimulationEngine::new(&spec, &mut sink_on).unwrap();
    eng_on.enable_decision_diagnostic(DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 400,
        player_roster_idx: None,
        max_candidates: 6,
    });

    let mut boundary = ReplayBoundary::opening(&eng_off.state).unwrap();
    let mut captured_slice: Option<Vec<u8>> = None;
    let mut cmds_off = Vec::new();
    let mut cmds_on = Vec::new();
    for _ in 0..400 {
        let st_off = step_with_batch_ai(&mut eng_off, &mut sink_off, &mut cmds_off);
        let st_on = step_with_batch_ai(&mut eng_on, &mut sink_on, &mut cmds_on);
        assert_eq!(st_off, st_on);
        assert_eq!(
            eng_off.last_hashes.2, eng_on.last_hashes.2,
            "Phase 4 diagnostic probe must leave per-tick rolling_hash bit-identical"
        );
        if let Ok(Some((next_b, _))) = boundary.observe_step(st_off, &eng_off.state) {
            boundary = next_b;
            if captured_slice.is_none() {
                if let Ok(sc) = eng_off.capture_slice_checkpoint(boundary) {
                    captured_slice = Some(sc.encode().expect("encode current HSC3 v6"));
                }
            }
        }
        if matches!(
            st_off,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            break;
        }
    }

    let recs = eng_on.diagnostic_records();
    assert!(!recs.is_empty(), "diagnostic probe must capture records");

    // 1. Current checkpoint round-trip & bit-identical 30-tick post-restore continuation.
    let snap = eng_off.capture_checkpoint_snapshot();
    let bytes = snap.try_to_canonical_le_bytes().unwrap();
    let decoded = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&bytes).unwrap();
    assert_eq!(snap, decoded);

    let slice_bytes = captured_slice.expect("must capture HSC3 v6 slice checkpoint during run");
    assert_eq!(u16::from_le_bytes([slice_bytes[4], slice_bytes[5]]), 6);
    let decoded_slice = SliceCheckpointV3::decode(&slice_bytes).expect("decode HSC3 v6");

    let mut sink_restored = NullSimSink;
    let mut restored =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded, &mut sink_restored).unwrap();
    for _ in 0..30 {
        let _ = step_with_batch_ai(&mut eng_off, &mut sink_off, &mut cmds_off);
        let _ = step_with_batch_ai(&mut restored, &mut sink_restored, &mut cmds_on);
    }
    assert_eq!(
        restored.last_hashes, eng_off.last_hashes,
        "checkpoint round-trip must preserve bit-for-bit determinism"
    );

    // 2. Legacy INT1 snapshot backward-compatibility check.
    let base_no_intent = EngineCheckpointSnapshotV2 {
        intent: None,
        player_harnesses: None,
        coach_intents: None,
        action_ledgers: None,
        ..eng_off.capture_checkpoint_snapshot()
    };
    let mut legacy_int1_bytes = base_no_intent.try_to_canonical_le_bytes().unwrap();
    legacy_int1_bytes.extend_from_slice(INTENT_STATE_V1_TAG);
    eng_off.intent.write_v1_canonical_le(&mut legacy_int1_bytes);
    let decoded_int1 = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&legacy_int1_bytes)
        .expect("legacy INT1 snapshot must decode cleanly");
    assert!(decoded_int1.intent.is_some());
    let mut sink_int1_a = NullSimSink;
    let mut sink_int1_b = NullSimSink;
    let mut restored_int1_a =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded_int1.clone(), &mut sink_int1_a)
            .expect("restore engine from legacy INT1 snapshot");
    let mut restored_int1_b =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded_int1, &mut sink_int1_b)
            .expect("restore second engine from legacy INT1 snapshot");
    let mut cmds_int1_a = Vec::new();
    let mut cmds_int1_b = Vec::new();
    for _ in 0..20 {
        let st_a = step_with_batch_ai(&mut restored_int1_a, &mut sink_int1_a, &mut cmds_int1_a);
        let st_b = step_with_batch_ai(&mut restored_int1_b, &mut sink_int1_b, &mut cmds_int1_b);
        assert_eq!(
            st_a, st_b,
            "legacy INT1 restored replay must be deterministic"
        );
        assert_eq!(
            restored_int1_a.last_hashes, restored_int1_b.last_hashes,
            "legacy INT1 restored replay must produce bit-identical hashes"
        );
    }

    // 3. Legacy HSC3 v5 SliceCheckpointV3 backward-compatibility check.
    let v5_bytes = decoded_slice
        .encode_legacy_v5()
        .expect("encode legacy HSC3 v5");
    assert_eq!(u16::from_le_bytes([v5_bytes[4], v5_bytes[5]]), 5);
    let decoded_v5 = SliceCheckpointV3::decode(&v5_bytes).expect("decode legacy HSC3 v5");
    assert_eq!(
        decoded_v5.intent().hold_commitments,
        decoded_slice.intent().hold_commitments
    );
}
