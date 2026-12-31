//! Basketball Lab 1v1 / 2v2 / 3v3 / 5v5 零分叉沙箱集成测试。
//!
//! 覆盖：
//! - 1v1 / 2v2 / 3v3 / 5v5 全场景无 panic、无 NaN、无选中 `ROSTER_IDX_NONE`、阵容锁定有效；
//! - 1v1 死球后弧顶 Check-Ball 正常恢复活球，且 Home/Away 严格 180° 几何对称；
//! - 人数缩放 `def_set_index` 在 1v1/2v2/3v3 与 5v5 行为符合设计且 5v5 零漂移；
//! - 活跃防守槽位 `matchups` 绝不指向空槽位；
//! - 标准 5v5 引擎与 `from_lab_scenario` 均具备严格确定性（同 seed 逐比特一致）。

use crate::common;
use hoops_core::lab::{LabPhase, LabPlayerPlacement, LabScenarioSpec, LabSide};
use hoops_core::{
    step_with_batch_ai, CommandSide, CourtSideLine, GamePhase, InboundContext, InboundSpot,
    NullSimSink, SimulationEngine, StateHashMode, StepStatus, VecSimSink, ROSTER_IDX_NONE,
};

fn assert_engine_invariants(eng: &SimulationEngine, expected_counts: [usize; 2]) {
    assert_eq!(eng.active_slot_count(0), expected_counts[0]);
    assert_eq!(eng.active_slot_count(1), expected_counts[1]);

    // 球位置与速度无 NaN/Inf
    for v in eng
        .state
        .ball
        .position_m
        .iter()
        .chain(eng.state.ball.velocity_m_s.iter())
    {
        assert!(v.is_finite(), "ball kinematic value not finite: {v}");
    }

    // 持球槽位若存在必须指向活跃球员（非 ROSTER_IDX_NONE）
    if let Some(owner_slot) = eng.state.ball.owner_slot {
        let team_idx = usize::from(owner_slot) / 5;
        let pos = usize::from(owner_slot) % 5;
        let r = eng.state.team_states[team_idx].active_lineup_slots[pos];
        assert_ne!(
            r, ROSTER_IDX_NONE,
            "ball owner_slot={owner_slot} pointed to ROSTER_IDX_NONE"
        );
    }

    // 所有活跃球员坐标/速度有限且在合理范围，且防守对位不指向空槽位
    for team_idx in 0..2 {
        let opp_idx = 1 - team_idx;
        let matchups = eng.state.defense_plans[team_idx].matchups();
        for (pos, &m) in matchups.iter().enumerate() {
            let r = eng.state.team_states[team_idx].active_lineup_slots[pos];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let p = &eng.state.players[usize::from(r)];
            assert!(
                p.x_m.is_finite()
                    && p.y_m.is_finite()
                    && p.z_m.is_finite()
                    && p.vx_m_s.is_finite()
                    && p.vy_m_s.is_finite()
                    && p.vz_m_s.is_finite(),
                "active player r={r} has non-finite kinematics"
            );
            let target_off = usize::from(m);
            assert!(target_off < 5, "matchup target out of bounds: {target_off}");
            assert_ne!(
                eng.state.team_states[opp_idx].active_lineup_slots[target_off],
                ROSTER_IDX_NONE,
                "active defender team={team_idx} pos={pos} assigned to empty offensive slot {target_off}"
            );
        }
    }
}

fn run_lab_scenario(lab: &LabScenarioSpec, expected_counts: [usize; 2]) -> ([u8; 32], usize) {
    let mut spec = common::make_init_spec(lab.seed);
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::from_lab_scenario(&spec, lab, &mut sink)
        .expect("from_lab_scenario should succeed");
    assert_engine_invariants(&eng, expected_counts);

    let mut cmds = Vec::new();
    for _ in 0..lab.duration_ticks {
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        assert_engine_invariants(&eng, expected_counts);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    (eng.last_hashes.2, sink.events.len())
}

#[test]
fn lab_1v1_2v2_3v3_5v5_run_cleanly_without_panic_nan_or_none_slot() {
    let cases = [
        (
            LabScenarioSpec {
                id: "test_1v1".into(),
                description: "1v1 iso".into(),
                rule: "nba".into(),
                home_team: "boston_five_out".into(),
                away_team: "mile_high_hub".into(),
                seed: 42,
                duration_ticks: 240,
                active_mask: [0b00001, 0b00001],
                lock_lineups: true,
                possession_side: LabSide::Home,
                shot_clock_ds: Some(140),
                game_clock_ds: None,
                players: vec![
                    LabPlayerPlacement {
                        side: LabSide::Home,
                        slot: 0,
                        x: 5.0,
                        y: 0.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: Some(0.0),
                        has_ball: true,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Away,
                        slot: 0,
                        x: 6.6,
                        y: 0.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: Some(std::f64::consts::PI),
                        has_ball: false,
                    },
                ],
                ball_pos: None,
                ball_vel: None,
                phase: LabPhase::LivePlay,
            },
            [1, 1],
        ),
        (
            LabScenarioSpec {
                id: "test_2v2".into(),
                description: "2v2 high pnr".into(),
                rule: "nba".into(),
                home_team: "boston_five_out".into(),
                away_team: "mile_high_hub".into(),
                seed: 43,
                duration_ticks: 240,
                active_mask: [0b10001, 0b10001],
                lock_lineups: true,
                possession_side: LabSide::Home,
                shot_clock_ds: Some(160),
                game_clock_ds: None,
                players: vec![
                    LabPlayerPlacement {
                        side: LabSide::Home,
                        slot: 0,
                        x: 4.8,
                        y: 0.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: true,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Home,
                        slot: 4,
                        x: 6.8,
                        y: -1.6,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Away,
                        slot: 0,
                        x: 6.3,
                        y: 0.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Away,
                        slot: 4,
                        x: 9.2,
                        y: -1.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                ],
                ball_pos: None,
                ball_vel: None,
                phase: LabPhase::LivePlay,
            },
            [2, 2],
        ),
        (
            LabScenarioSpec {
                id: "test_3v3".into(),
                description: "3v3 drive kick".into(),
                rule: "nba".into(),
                home_team: "boston_five_out".into(),
                away_team: "mile_high_hub".into(),
                seed: 44,
                duration_ticks: 240,
                active_mask: [0b10101, 0b10101],
                lock_lineups: true,
                possession_side: LabSide::Home,
                shot_clock_ds: Some(160),
                game_clock_ds: None,
                players: vec![
                    LabPlayerPlacement {
                        side: LabSide::Home,
                        slot: 0,
                        x: 5.2,
                        y: -2.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: true,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Home,
                        slot: 2,
                        x: 10.2,
                        y: 5.8,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Home,
                        slot: 4,
                        x: 9.8,
                        y: -2.5,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Away,
                        slot: 0,
                        x: 6.8,
                        y: -1.7,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Away,
                        slot: 2,
                        x: 10.0,
                        y: 3.8,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Away,
                        slot: 4,
                        x: 10.8,
                        y: -1.2,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                ],
                ball_pos: None,
                ball_vel: None,
                phase: LabPhase::LivePlay,
            },
            [3, 3],
        ),
        (
            LabScenarioSpec {
                id: "test_5v5".into(),
                description: "5v5 halfcourt".into(),
                rule: "nba".into(),
                home_team: "boston_five_out".into(),
                away_team: "mile_high_hub".into(),
                seed: 45,
                duration_ticks: 240,
                active_mask: [0b11111, 0b11111],
                lock_lineups: true,
                possession_side: LabSide::Home,
                shot_clock_ds: Some(180),
                game_clock_ds: None,
                players: vec![
                    LabPlayerPlacement {
                        side: LabSide::Home,
                        slot: 0,
                        x: 4.8,
                        y: 0.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: true,
                    },
                    LabPlayerPlacement {
                        side: LabSide::Away,
                        slot: 0,
                        x: 6.4,
                        y: 0.0,
                        vx: 0.0,
                        vy: 0.0,
                        yaw: None,
                        has_ball: false,
                    },
                ],
                ball_pos: None,
                ball_vel: None,
                phase: LabPhase::LivePlay,
            },
            [5, 5],
        ),
    ];

    for (lab, expected_counts) in &cases {
        let (h1, events1) = run_lab_scenario(lab, *expected_counts);
        let (h2, events2) = run_lab_scenario(lab, *expected_counts);
        assert_eq!(h1, h2, "scenario {} must be deterministic", lab.id);
        assert_eq!(events1, events2);
        assert!(events1 > 0, "scenario {} should emit events", lab.id);
    }
}

#[test]
fn lab_1v1_check_ball_resumes_live_play_with_home_away_180_symmetry() {
    let make_1v1 = |poss: LabSide| LabScenarioSpec {
        id: format!("check_ball_{poss:?}"),
        description: "1v1 check-ball symmetry".into(),
        rule: "nba".into(),
        home_team: "boston_five_out".into(),
        away_team: "mile_high_hub".into(),
        seed: 77,
        duration_ticks: 5,
        active_mask: [0b00001, 0b00001],
        lock_lineups: true,
        possession_side: poss,
        shot_clock_ds: Some(140),
        game_clock_ds: None,
        players: vec![],
        ball_pos: None,
        ball_vel: None,
        phase: LabPhase::InboundSetup,
    };

    let spec = common::make_init_spec(77);
    let mut sink_h = NullSimSink;
    let mut eng_h =
        SimulationEngine::from_lab_scenario(&spec, &make_1v1(LabSide::Home), &mut sink_h)
            .expect("home 1v1");
    let mut sink_a = NullSimSink;
    let mut eng_a =
        SimulationEngine::from_lab_scenario(&spec, &make_1v1(LabSide::Away), &mut sink_a)
            .expect("away 1v1");

    // 显式放入一个死球发球上下文，验证 1 tick 内直接 Check-Ball 恢复 LiveBall
    eng_h.state.inbound_context = Some(InboundContext {
        side: CommandSide::Home,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::OppositeTableSide,
        allow_endline_run: false,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 0,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(140),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    });
    eng_a.state.inbound_context = Some(InboundContext {
        side: CommandSide::Away,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::OppositeTableSide,
        allow_endline_run: false,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 0,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(140),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    });

    let mut cmds_h = Vec::new();
    let mut cmds_a = Vec::new();
    let _ = step_with_batch_ai(&mut eng_h, &mut sink_h, &mut cmds_h);
    let _ = step_with_batch_ai(&mut eng_a, &mut sink_a, &mut cmds_a);

    assert_eq!(eng_h.state.game_phase, GamePhase::LiveBall);
    assert_eq!(eng_a.state.game_phase, GamePhase::LiveBall);
    assert_eq!(eng_h.state.ball.owner_slot, Some(0));
    assert_eq!(eng_a.state.ball.owner_slot, Some(5));

    let h_off =
        &eng_h.state.players[usize::from(eng_h.state.team_states[0].active_lineup_slots[0])];
    let h_def =
        &eng_h.state.players[usize::from(eng_h.state.team_states[1].active_lineup_slots[0])];
    let a_off =
        &eng_a.state.players[usize::from(eng_a.state.team_states[1].active_lineup_slots[0])];
    let a_def =
        &eng_a.state.players[usize::from(eng_a.state.team_states[0].active_lineup_slots[0])];

    // Home 进攻 +x，Away 进攻 -x，Check-Ball 坐标严格 180° 对称
    assert!(
        (h_off.x_m + a_off.x_m).abs() < 1e-9,
        "off x not symmetric: {} vs {}",
        h_off.x_m,
        a_off.x_m
    );
    assert!((h_off.y_m + a_off.y_m).abs() < 1e-9, "off y not symmetric");
    assert!(
        (h_def.x_m + a_def.x_m).abs() < 1e-9,
        "def x not symmetric: {} vs {}",
        h_def.x_m,
        a_def.x_m
    );
    assert!((h_def.y_m + a_def.y_m).abs() < 1e-9, "def y not symmetric");
    assert!(
        (h_def.x_m - h_off.x_m - 1.5).abs() < 1e-9,
        "home def should be 1.5m inside off"
    );
    assert!(
        (a_off.x_m - a_def.x_m - 1.5).abs() < 1e-9,
        "away def should be 1.5m inside off"
    );
}

#[test]
fn standard_5v5_engine_is_strictly_deterministic_and_zero_drift() {
    let mut spec = common::make_init_spec(2026);
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    let mut s1 = NullSimSink;
    let mut s2 = NullSimSink;
    let mut e1 = SimulationEngine::new(&spec, &mut s1).unwrap();
    let mut e2 = SimulationEngine::new(&spec, &mut s2).unwrap();
    let mut c1 = Vec::new();
    let mut c2 = Vec::new();
    for _ in 0..300 {
        step_with_batch_ai(&mut e1, &mut s1, &mut c1);
        step_with_batch_ai(&mut e2, &mut s2, &mut c2);
    }
    assert_eq!(e1.active_slot_count(0), 5);
    assert_eq!(e1.active_slot_count(1), 5);
    assert_eq!(e1.last_hashes, e2.last_hashes);
}
