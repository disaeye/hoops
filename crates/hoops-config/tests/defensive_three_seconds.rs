//! Regression for the NBA defensive-three-second tap-out (p1-calibration-repair R2).
//!
//! Before the fix the only tap-out lived in one positioning branch, aimed a mere 0.75 m past the
//! lane edge and chose its side from the help target, so help defenders crossing the lane at speed
//! were sent back the wrong way: full games built from `configs/` called the violation about 5.7
//! times per game (NBA: a few tenths). The uniform, momentum-aware exit leaves about 1.3 calls per
//! game on the same fixture (residual: a defender pinned by screen contact, or one starting from
//! deep in the lane). This test pins that behaviour on real configs; the pure exit rule is covered by
//! the unit tests in `engine::defense`, and the ruling itself by
//! `m1_fsm_physics::defensive_three_seconds_awards_one_free_throw_with_frontcourt_reset_clock`.
use std::path::PathBuf;

use hoops_config::*;
use hoops_core::*;

fn configs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap()
}

fn defensive_three_second_calls(seed: u64) -> (usize, bool) {
    let bundle = ConfigBundle::load_from_dir(&configs_dir()).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            seed,
            StateHashMode::Disabled,
        )
        .unwrap();
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    let mut completed = false;
    for _ in 0..600_000 {
        cmds.clear();
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            completed = matches!(status, StepStatus::Finished { .. });
            break;
        }
    }
    let calls = sink
        .events
        .iter()
        .filter(|event| {
            matches!(
                &event.payload,
                GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                    if *rule_code == RuleCode::VIO_DEF_3S as u16
            )
        })
        .count();
    (calls, completed)
}

#[test]
fn defensive_three_seconds_tap_out_keeps_calls_rare_in_full_games() {
    // Seeds 33 and 34 are the first two games of the official calibration batch (already observed;
    // they are a regression fixture, not a held-out sample).
    let mut total = 0usize;
    for seed in [33u64, 34] {
        let (calls, completed) = defensive_three_second_calls(seed);
        assert!(completed, "seed {seed}: game must finish normally");
        println!("seed {seed}: defensive three-second calls = {calls}");
        total += calls;
    }
    // Regression guard, not a target: before the fix these two games produced 12 calls (8 and 4;
    // 17 over the three-game diagnostic), the fix leaves 4 (1 and 3). The bound sits at half the
    // old rate so a return of the old tap-out fails loudly.
    assert!(
        total <= 5,
        "defensive three-second calls over two full games = {total} (was 12 before the tap-out fix)"
    );
}
