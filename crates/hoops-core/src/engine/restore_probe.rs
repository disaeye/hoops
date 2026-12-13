//! Checkpoint restore must continue a match exactly as the continuous run did:
//! the same per-tick hashes, including across post-whistle system commands. This
//! is what WAL recovery, what-if branches and sharded WASM verification rely on.
use super::*;
use crate::model::VecSimSink;
use crate::test_common as common;

fn run(
    engine: &mut SimulationEngine,
    sink: &mut VecSimSink,
    cmds: &mut Vec<AnchoredCommand>,
    until_tick: u32,
) {
    while engine.state.sim_tick < until_tick {
        step_with_batch_ai(engine, sink, cmds);
    }
}

#[test]
fn restored_engine_replays_the_continuous_tick_hashes() {
    let spec = common::make_init_spec(42);
    let anchor = 1000;
    let end = 1500;

    let mut sink = VecSimSink::default();
    let mut cmds = Vec::new();
    let mut continuous = SimulationEngine::new(&spec, &mut sink).unwrap();
    run(&mut continuous, &mut sink, &mut cmds, end);
    let reference: Vec<_> = sink
        .hashes
        .iter()
        .filter(|(t, _, _, _)| *t >= anchor)
        .collect();
    assert_eq!(reference.len(), (end - anchor) as usize);

    let mut sink = VecSimSink::default();
    let mut cmds = Vec::new();
    let mut prefix = SimulationEngine::new(&spec, &mut sink).unwrap();
    run(&mut prefix, &mut sink, &mut cmds, anchor);
    let encoded = prefix
        .try_capture_checkpoint_snapshot()
        .unwrap()
        .try_encode()
        .unwrap();
    let decoded = EngineCheckpointSnapshotV2::from_canonical_le_bytes_v2(&encoded).unwrap();
    let mut restored =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded, &mut sink).unwrap();
    assert_eq!(restored.state.sim_tick, anchor);
    assert_eq!(
        restored
            .try_capture_checkpoint_snapshot()
            .unwrap()
            .try_encode()
            .unwrap(),
        encoded,
        "a restore must re-encode to the same canonical checkpoint"
    );
    run(&mut restored, &mut sink, &mut cmds, end);
    let restored_records: Vec<_> = sink
        .hashes
        .iter()
        .filter(|(t, _, _, _)| *t >= anchor)
        .collect();
    assert_eq!(restored_records.len(), reference.len());
    assert_eq!(
        restored_records, reference,
        "restored run diverged from the continuous run"
    );

    // The host-side restore entry used by the companion WASM verifier takes the
    // same encoded bytes and accepts a corrupt checkpoint as a zero handle.
    let spec_bytes = spec.to_canonical_le_bytes();
    let handle = crate::wasm_abi::host_engine_from_checkpoint(&spec_bytes, &encoded);
    assert_ne!(handle, 0);
    crate::wasm_abi::host_engine_destroy(handle);
    assert_eq!(
        crate::wasm_abi::host_engine_from_checkpoint(&spec_bytes, &[0u8; 8]),
        0
    );
}
