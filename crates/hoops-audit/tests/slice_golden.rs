use hoops_core::decision::MatchPolicies;
use hoops_core::sha256_bytes;
use hoops_core::slice::{run_slice, SliceRunInput};
use hoops_output::slice_archive::{slice_output_sha256, SliceArchive, SliceFileKind};

#[test]
fn short_track_b_fixtures_replay_independently() {
    let fixtures: &[(&[u8], u64, u32, u32)] = &[
        (include_bytes!("fixtures/slice/nba.hslice"), 42, 16, 64),
        (include_bytes!("fixtures/slice/fiba.hslice"), 7, 16, 209),
    ];
    for &(bytes, seed, first, last) in fixtures {
        let archive = SliceArchive::from_bytes(bytes).expect("valid frozen slice");
        assert_eq!(archive.kind, SliceFileKind::Standalone);
        assert_eq!(archive.init_spec.seed, seed);
        let expected = &archive.slices[0];
        let run = run_slice(SliceRunInput {
            init_spec: &archive.init_spec,
            boundary: &archive.boundaries[0],
            policies: MatchPolicies::default(),
            inputs: &expected.inputs,
            overrides: &[],
        })
        .unwrap_or_else(|e| panic!("seed {seed}, fixture {:?}: {e}", sha256_bytes(bytes)));
        assert_eq!((run.start_tick, run.last_completed_tick), (first, last));
        assert_eq!(run.stop_reason, expected.stop_reason);
        assert_eq!(slice_output_sha256(&run), expected.output_sha256);
        assert_eq!(run.journal_entries, expected.journal_entries);
        assert_eq!(run.next_boundary.journal, archive.boundaries[1].journal);
        assert_eq!(
            run.next_boundary.checkpoint.encode().unwrap(),
            archive.boundaries[1].checkpoint.encode().unwrap()
        );
    }
}
