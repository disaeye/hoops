//! M7 `hoops-core` 核心单元测试：
//! 1. Basketball Lab 1v1 / 2v2 / 3v3 空槽位（`ROSTER_IDX_NONE`）角色分配安全性与 `preferred_handler_slot` 不指空；
//! 2. `default_spacing` 0..=100 标度修复（`>=78` 偏向 `FiveOutMotion`、`<=55` 偏向 `FourOutOneIn`）与动态权重反馈；
//! 3. `SliceCheckpointV3` 与 `EngineCheckpointSnapshotV2` 往返逐字节一致。

mod common;

use hoops_core::engine::{OffensiveRole, PlayConcept};
use hoops_core::execution_hooks::MatchPolicies;
use hoops_core::slice::ReplayBoundary;
use hoops_core::*;

#[test]
fn m7_empty_slot_lineups_assign_valid_roles_without_pointing_to_none() {
    let spec =
        common::make_init_spec_with_ruleset(42, RuleSet::nba_default(), "home_lab", "away_lab", 12);
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");

    for active_count in [1usize, 2, 3, 5] {
        let mut slots = [ROSTER_IDX_NONE; 5];
        for (i, s) in slots.iter_mut().enumerate().take(active_count) {
            *s = i as u8;
        }
        engine.state.team_states[0].active_lineup_slots = slots;
        let roles = engine.assign_lineup_roles(0, PlayConcept::HighPnrSpread);
        for (i, &slot) in slots.iter().enumerate() {
            if slot == ROSTER_IDX_NONE {
                assert_eq!(roles[i], OffensiveRole::CornerSpacer);
            }
        }
        assert!(
            roles[..active_count].contains(&OffensiveRole::PrimaryInitiator),
            "active lineup of size {} must assign a PrimaryInitiator: {:?}",
            active_count,
            roles
        );
    }
}

#[test]
fn m7_default_spacing_0_to_100_scale_and_anti_repeat_decay() {
    let mut spec_wide = common::make_init_spec_with_ruleset(
        77,
        RuleSet::nba_default(),
        "wide_team",
        "paint_team",
        12,
    );
    spec_wide.home_team.tactics.default_spacing = 85;
    spec_wide.home_team.tactics.play_weights.clear();
    spec_wide.away_team.tactics.default_spacing = 50;
    spec_wide.away_team.tactics.play_weights.clear();

    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec_wide, &mut sink).expect("init engine");
    let w_wide = engine.compute_dynamic_play_weights(0, false);
    let w_paint = engine.compute_dynamic_play_weights(1, false);
    assert!(
        w_wide[PlayConcept::FiveOutMotion.as_u8() as usize]
            > w_paint[PlayConcept::FiveOutMotion.as_u8() as usize],
        "default_spacing=85 should favor FiveOutMotion more than default_spacing=50"
    );
    assert!(
        w_paint[PlayConcept::FourOutOneIn.as_u8() as usize]
            > w_wide[PlayConcept::FourOutOneIn.as_u8() as usize],
        "default_spacing=50 should favor FourOutOneIn more than default_spacing=85"
    );

    // 验证防连发衰减（连续 1 次 x0.70，连续 >=2 次 x0.42）
    let idx = PlayConcept::HighPnrSpread.as_u8() as usize;
    let base = w_wide[idx];
    engine.play_ledgers[0].last_possession_id = 1;
    engine.play_ledgers[0].last_concept = PlayConcept::HighPnrSpread;
    engine.play_ledgers[0].consecutive_same = 1;
    let r1 = engine.compute_dynamic_play_weights(0, false)[idx];
    engine.play_ledgers[0].consecutive_same = 2;
    let r2 = engine.compute_dynamic_play_weights(0, false)[idx];
    assert!((r1 / base - 0.70).abs() < 1e-6);
    assert!((r2 / base - 0.42).abs() < 1e-6);
}

#[test]
fn m7_synthetic_checkpoint_roundtrip_preserves_roles_and_ledgers() {
    let spec =
        common::make_init_spec_with_ruleset(123, RuleSet::nba_default(), "home_a", "away_b", 12);
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    let mut boundary = ReplayBoundary::opening(&engine.state).expect("opening boundary");
    let mut cmds = Vec::new();

    for _ in 0..800 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        boundary = boundary
            .observe_step(status, &engine.state)
            .expect("observe")
            .expect("boundary")
            .0;
    }

    let snap_bytes = engine
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("encode v2");
    let decoded_v2 = EngineCheckpointSnapshotV2::decode_compat(&snap_bytes).expect("decode v2");
    let mut restored_v2 = SimulationEngine::from_checkpoint_snapshot(&spec, decoded_v2, &mut sink)
        .expect("restore v2");

    let slice_bytes = engine
        .capture_slice_checkpoint(boundary)
        .expect("capture v3")
        .encode()
        .expect("encode v3");
    let decoded_v3 = SliceCheckpointV3::decode(&slice_bytes).expect("decode v3");
    let mut restored_v3 =
        SimulationEngine::from_slice_checkpoint(&spec, &decoded_v3, MatchPolicies::default())
            .expect("restore v3");

    for _ in 0..150 {
        step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        step_with_batch_ai(&mut restored_v2, &mut sink, &mut cmds);
        step_with_batch_ai(&mut restored_v3, &mut sink, &mut cmds);
        assert_eq!(engine.prev_rolling_hash, restored_v2.prev_rolling_hash);
        assert_eq!(engine.prev_rolling_hash, restored_v3.prev_rolling_hash);
    }
    assert_eq!(engine.coach_intents, restored_v3.coach_intents);
    assert_eq!(engine.play_ledgers, restored_v3.play_ledgers);
}

#[test]
fn m7_corner_spacer_spot_is_strict_three_pointer_and_inbounds_for_nba_and_fiba() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let geom = hoops_core::physics::CourtGeometry::from_rules(&rules.court);
        let nav_bounds = geom.inbounds_nav_bounds_xy(0.85, 0.42);
        let corner_y = (geom.corner_three_dist_m + 0.20)
            .min(geom.half_width_m - 0.55)
            .min(nav_bounds.max_y);
        let corner_dx = (geom.corner_break_dx() - geom.rim_offset_m).clamp(1.25, 2.2);

        for attack_dir in [1.0_f64, -1.0_f64] {
            let rim_xy = geom.rim_xy(attack_dir);
            let cx = (rim_xy.0 - attack_dir * corner_dx).clamp(nav_bounds.min_x, nav_bounds.max_x);
            for sign_y in [1.0_f64, -1.0_f64] {
                let cy = (sign_y * corner_y).clamp(nav_bounds.min_y, nav_bounds.max_y);
                assert!(
                    cx >= nav_bounds.min_x
                        && cx <= nav_bounds.max_x
                        && cy >= nav_bounds.min_y
                        && cy <= nav_bounds.max_y,
                    "corner ({cx}, {cy}) must stay inside nav_bounds"
                );
                assert!(
                    geom.is_three_pointer(cx, cy, attack_dir),
                    "corner ({cx}, {cy}) must be a legal 3PT for league={:?} attack_dir={attack_dir}",
                    rules.rule_id
                );
            }
        }
    }
}
