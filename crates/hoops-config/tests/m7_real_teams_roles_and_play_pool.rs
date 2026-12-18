//! M7 真实配置集成测试（基于 `configs/teams/bay_motion_split.toml` 与 `boston_five_out.toml`）：
//! 1. 5 人进攻角色分配符合篮球直觉（Curry、Draymond、Looney、Klay、Porzingis）；
//! 2. 同一场比赛不同回合轮换多种 `PlayConcept`，且公开防守针对因子、PPP 效率反馈与防连发衰减生效；
//! 3. `RollBig`（Looney）非压哨三分被有效抑制，核心射手获得合理外线出手；
//! 4. `SliceCheckpointV3` 与 `EngineCheckpointSnapshotV2` 往返逐字节一致。

use std::path::Path;

use hoops_config::ConfigBundle;
use hoops_core::engine::{OffensiveRole, PlayConcept};
use hoops_core::execution_hooks::MatchPolicies;
use hoops_core::slice::ReplayBoundary;
use hoops_core::*;

fn load_real_spec(seed: u64, home: &str, away: &str) -> MatchInitSpecV2 {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
    let bundle = ConfigBundle::load_from_dir(&root).expect("load configs");
    bundle
        .build_match_init_spec("nba", home, away, seed, StateHashMode::PerTickRolling)
        .expect("build MatchInitSpecV2")
}

#[test]
fn m7_real_teams_role_assignment_matches_basketball_archetypes() {
    let spec = load_real_spec(42, "bay_motion_split", "boston_five_out");
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");

    // 1) bay_motion_split 首发 [0: Curry, 1: Podziemski, 2: Wiggins, 3: Draymond, 4: Looney]
    let bay_roles = engine.assign_lineup_roles(0, PlayConcept::SplitAction);
    assert!(
        matches!(
            bay_roles[0],
            OffensiveRole::PrimaryInitiator | OffensiveRole::MovementShooter
        ),
        "Curry should be PrimaryInitiator or MovementShooter, got {:?} (all={:?})",
        bay_roles[0],
        bay_roles
    );
    assert_eq!(
        bay_roles[3],
        OffensiveRole::HighPostHub,
        "Draymond should be HighPostHub, got {:?} (all={:?})",
        bay_roles[3],
        bay_roles
    );
    assert_eq!(
        bay_roles[4],
        OffensiveRole::RollBig,
        "Looney should be RollBig, got {:?} (all={:?})",
        bay_roles[4],
        bay_roles
    );

    // 2) bay_motion_split 第二阵容含 Klay Thompson（roster idx 6）与 Looney（roster idx 4）
    engine.state.team_states[0].active_lineup_slots = [5, 1, 6, 7, 4];
    let bay_stint2 = engine.assign_lineup_roles(0, PlayConcept::SplitAction);
    assert_eq!(
        bay_stint2[2],
        OffensiveRole::MovementShooter,
        "Klay Thompson should be MovementShooter, got {:?} (all={:?})",
        bay_stint2[2],
        bay_stint2
    );
    assert_eq!(
        bay_stint2[4],
        OffensiveRole::RollBig,
        "Looney should remain RollBig in stint 2, got {:?}",
        bay_stint2[4]
    );

    // 3) boston_five_out 首发 [0: Jrue, 1: White, 2: Brown, 3: Tatum, 4: Porzingis]
    let bos_roles = engine.assign_lineup_roles(1, PlayConcept::FiveOutMotion);
    assert_eq!(
        bos_roles[4],
        OffensiveRole::PopStretchBig,
        "Porzingis should be PopStretchBig, got {:?} (all={:?})",
        bos_roles[4],
        bos_roles
    );
    assert_eq!(
        bos_roles[0],
        OffensiveRole::PrimaryInitiator,
        "Jrue Holiday should be PrimaryInitiator, got {:?} (all={:?})",
        bos_roles[0],
        bos_roles
    );
    assert!(
        bos_roles
            .iter()
            .any(|&r| r == OffensiveRole::MovementShooter || r == OffensiveRole::CornerSpacer),
        "boston_five_out starters must include perimeter shooters, got {:?}",
        bos_roles
    );
}

#[test]
fn m7_real_teams_dynamic_play_pool_rotates_and_responds_to_ppp_and_coverage() {
    let spec = load_real_spec(77, "bay_motion_split", "boston_five_out");
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");

    // 1) 公开防守针对因子（1=Drop, 2=Switch, 3=Blitz）
    let base_w = engine.compute_dynamic_play_weights(0, false);

    engine.intent.observed_coverage[0] = 1;
    let drop_w = engine.compute_dynamic_play_weights(0, false);
    assert!(
        drop_w[PlayConcept::HighPnrSpread.as_u8() as usize]
            > base_w[PlayConcept::HighPnrSpread.as_u8() as usize]
    );

    engine.intent.observed_coverage[0] = 2;
    let switch_w = engine.compute_dynamic_play_weights(0, false);
    assert!(
        switch_w[PlayConcept::PostIso.as_u8() as usize]
            > base_w[PlayConcept::PostIso.as_u8() as usize]
    );

    engine.intent.observed_coverage[0] = 3;
    let blitz_w = engine.compute_dynamic_play_weights(0, false);
    assert!(
        blitz_w[PlayConcept::FiveOutMotion.as_u8() as usize]
            > base_w[PlayConcept::FiveOutMotion.as_u8() as usize]
    );
    engine.intent.observed_coverage[0] = 0;

    // 2) PPP 效率反馈因子
    let idx_horns = PlayConcept::HornsAction.as_u8() as usize;
    let idx_iso = PlayConcept::PostIso.as_u8() as usize;
    engine.play_ledgers[0].attempts[idx_horns] = 6;
    engine.play_ledgers[0].points[idx_horns] = 12;
    engine.play_ledgers[0].attempts[idx_iso] = 6;
    engine.play_ledgers[0].points[idx_iso] = 1;
    let ppp_w = engine.compute_dynamic_play_weights(0, false);
    assert!(ppp_w[idx_horns] > base_w[idx_horns]);
    assert!(ppp_w[idx_iso] < base_w[idx_iso]);

    // 3) 防连发衰减因子（需已有上一回合记录）
    engine.play_ledgers[0].last_possession_id = 1;
    engine.play_ledgers[0].last_concept = PlayConcept::HornsAction;
    engine.play_ledgers[0].consecutive_same = 1;
    let repeat1_w = engine.compute_dynamic_play_weights(0, false);
    engine.play_ledgers[0].consecutive_same = 2;
    let repeat2_w = engine.compute_dynamic_play_weights(0, false);
    assert!(
        repeat1_w[idx_horns] < ppp_w[idx_horns] && repeat2_w[idx_horns] < repeat1_w[idx_horns],
        "Consecutive repeat decay must strictly decrease weight: base={} r1={} r2={}",
        ppp_w[idx_horns],
        repeat1_w[idx_horns],
        repeat2_w[idx_horns]
    );

    // 4) 实战多回合轮换多种 PlayConcept
    let mut live_engine = SimulationEngine::new(&spec, &mut sink).expect("init live engine");
    let mut seen_home = [false; PlayConcept::COUNT];
    let mut seen_away = [false; PlayConcept::COUNT];
    let mut cmds = Vec::new();
    for _ in 0..3000 {
        step_with_batch_ai(&mut live_engine, &mut sink, &mut cmds);
        seen_home[live_engine.coach_intents[0].play_concept.as_u8() as usize] = true;
        seen_away[live_engine.coach_intents[1].play_concept.as_u8() as usize] = true;
    }
    let home_distinct = seen_home.iter().filter(|&&b| b).count();
    let away_distinct = seen_away.iter().filter(|&&b| b).count();
    assert!(
        home_distinct >= 3,
        "Home team should rotate >=3 PlayConcepts, got {}",
        home_distinct
    );
    assert!(
        away_distinct >= 3,
        "Away team should rotate >=3 PlayConcepts, got {}",
        away_distinct
    );
    let home_attempts: u16 = live_engine.play_ledgers[0].attempts.iter().sum();
    let away_attempts: u16 = live_engine.play_ledgers[1].attempts.iter().sum();
    assert!(
        home_attempts >= 4 && away_attempts >= 4,
        "PlayEfficiencyLedger must settle completed possessions: home={} away={}",
        home_attempts,
        away_attempts
    );
}

#[test]
fn m7_real_teams_roll_big_suppresses_non_buzzer_threes_and_shooters_get_looks() {
    let mut looney_non_buzzer_3pa = 0u32;
    let mut shooter_3pa = 0u32;

    for seed in [7u64, 42, 99, 2025] {
        let spec = load_real_spec(seed, "bay_motion_split", "boston_five_out");
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        let mut cmds = Vec::new();
        for _ in 0..2400 {
            let sc_ds = engine.state.shot_clock_ds.unwrap_or(240);
            let prev_len = sink.events.len();
            step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
            for evt in &sink.events[prev_len..] {
                if let GameRecordEventPayload::ShotReleased {
                    shooter_roster_idx,
                    shot_value,
                    ..
                } = evt.payload
                {
                    if shot_value == 3 {
                        // Home (bay_motion_split): Looney=4; Curry=0, Podz=1, Wiggins=2, Klay=6
                        // Away (boston_five_out): Jrue=15, White=16, Brown=17, Tatum=18, Porzingis=19
                        if shooter_roster_idx == 4 {
                            if sc_ds > 50 {
                                looney_non_buzzer_3pa += 1;
                            }
                        } else if matches!(
                            shooter_roster_idx,
                            0 | 1 | 2 | 6 | 15 | 16 | 17 | 18 | 19
                        ) {
                            shooter_3pa += 1;
                        }
                    }
                }
            }
        }
    }

    assert_eq!(
        looney_non_buzzer_3pa, 0,
        "RollBig (Looney) should not hoist non-buzzer 3PA across 4 games, got {}",
        looney_non_buzzer_3pa
    );
    assert!(
        shooter_3pa >= 8,
        "Core perimeter shooters should generate perimeter 3PA across 4 games, got {}",
        shooter_3pa
    );
}

#[test]
fn m7_real_teams_checkpoint_v2_and_v3_roundtrip_bit_exact() {
    let spec = load_real_spec(123, "bay_motion_split", "boston_five_out");
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init engine");
    let mut boundary = ReplayBoundary::opening(&engine.state).expect("opening boundary");
    let mut cmds = Vec::new();

    for _ in 0..1200 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        boundary = boundary
            .observe_step(status, &engine.state)
            .expect("observe step")
            .expect("tick boundary")
            .0;
    }

    let snap = engine.capture_checkpoint_snapshot();
    let snap_bytes = snap
        .try_to_canonical_le_bytes()
        .expect("encode snapshot v2");
    assert!(
        snap_bytes.windows(4).any(|w| w == b"COI1") && snap_bytes.windows(4).any(|w| w == b"PEL1"),
        "EngineCheckpointSnapshotV2 must carry COI1 and PEL1 TLVs"
    );
    let decoded_snap =
        EngineCheckpointSnapshotV2::decode_compat(&snap_bytes).expect("decode snapshot v2");
    assert_eq!(decoded_snap.coach_intents, Some(engine.coach_intents));
    assert_eq!(decoded_snap.play_ledgers, Some(engine.play_ledgers));
    let mut restored_v2 =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded_snap, &mut sink)
            .expect("restore v2");

    let slice_bytes = engine
        .capture_slice_checkpoint(boundary)
        .expect("capture slice checkpoint")
        .encode()
        .expect("encode slice cp");
    assert!(
        slice_bytes.windows(4).any(|w| w == b"COI1")
            && slice_bytes.windows(4).any(|w| w == b"PEL1"),
        "SliceCheckpointV3 must carry COI1 and PEL1 TLVs"
    );
    let decoded_slice = SliceCheckpointV3::decode(&slice_bytes).expect("decode slice cp");
    let mut restored_v3 =
        SimulationEngine::from_slice_checkpoint(&spec, &decoded_slice, MatchPolicies::default())
            .expect("restore v3");

    assert_eq!(restored_v2.coach_intents, engine.coach_intents);
    assert_eq!(restored_v2.play_ledgers, engine.play_ledgers);
    assert_eq!(restored_v3.coach_intents, engine.coach_intents);
    assert_eq!(restored_v3.play_ledgers, engine.play_ledgers);

    for _ in 0..200 {
        step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        step_with_batch_ai(&mut restored_v2, &mut sink, &mut cmds);
        step_with_batch_ai(&mut restored_v3, &mut sink, &mut cmds);
        assert_eq!(engine.prev_rolling_hash, restored_v2.prev_rolling_hash);
        assert_eq!(engine.prev_rolling_hash, restored_v3.prev_rolling_hash);
    }
    assert_eq!(engine.coach_intents, restored_v3.coach_intents);
    assert_eq!(engine.play_ledgers, restored_v3.play_ledgers);
}
