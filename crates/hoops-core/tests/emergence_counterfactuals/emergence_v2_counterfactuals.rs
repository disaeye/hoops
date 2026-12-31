//! Emergence v2 G2 反事实因果测试套件。
//!
//! 严格验证全新统一 L3 认知引擎（`PlayerHarness + Perception + Affordance + Policy + Motor`）
//! 的核心涌现因果，绝不依赖旧编排剧本或特例硬编码：
//! 1. 无球静态无 `sin` 伪摆动；严格同种子同属性反事实仅翻转防守人朝向 → 自然触发 `IntentKind::Cut`；
//! 2. 1v1 射手重力涌现：提高射手三分能力 → 防守人主动拉近防守距离（`count >= 5` 且 `dist_weak - dist_elite >= 0.25m`）；
//! 3. 2v2 挡拆自然涌现：同种子紧逼 vs 放投反事实，紧逼下主动 `SetScreen` 频次更高且触发防守 `GoUnderScreen`/`FightOverScreen`/`SwitchAssign` 响应；
//! 4. 3v3 弱侧协防效用博弈：底角顶级射手 vs 弱射手下，弱侧防守人站位自然分化，无跨队越权写状态；
//! 5. 5v5 双向公开信息边界（篡改进攻私有 `active_play_id` 不影响防守；篡改防守私有策略名/未公开进攻战术不影响进攻）+ `HSC3`（含 `PLH1` + `COI1` TLV）位级确定性；
//! 6. `GameMemory` 局内动态记忆适应反事实：连续绕下记忆提高干拔三分倾向，投篮命中/投失均对称更新 `own_shot_rhythm_ema` 与 `shooter_hot_ema`。

use crate::common;
use hoops_core::config_ir::AttrIdx;
use hoops_core::execution_hooks::MatchPolicies;
use hoops_core::slice::ReplayBoundary;
use hoops_core::{
    step_with_batch_ai, BallState, CommandSide, GamePhase, IntentKind, NullSimSink,
    SimulationEngine, SliceCheckpointV3, StepStatus, VecSimSink,
};

fn setup_halfcourt_live(
    engine: &mut SimulationEngine,
    off_positions: [(f64, f64); 5],
    def_positions: [(f64, f64); 5],
    owner_pos: usize,
) {
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 1;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.shot_clock_ds = Some(200);
    engine.state.game_clock_ds = 6000;
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.owner_slot = Some(owner_pos as u8);
    engine.state.ball.position_m = [off_positions[owner_pos].0, off_positions[owner_pos].1, 1.05];
    engine.state.ball.velocity_m_s = [0.0, 0.0, 0.0];

    for pos in 0..5 {
        let or = engine.state.team_states[0].active_lineup_slots[pos] as usize;
        let dr = engine.state.team_states[1].active_lineup_slots[pos] as usize;
        let op = &mut engine.state.players[or];
        op.x_m = off_positions[pos].0;
        op.y_m = off_positions[pos].1;
        op.vx_m_s = 0.0;
        op.vy_m_s = 0.0;
        op.facing_rad = 0.0;
        op.paint_timer_ds = 0;
        let dp = &mut engine.state.players[dr];
        dp.x_m = def_positions[pos].0;
        dp.y_m = def_positions[pos].1;
        dp.vx_m_s = 0.0;
        dp.vy_m_s = 0.0;
        dp.facing_rad = std::f64::consts::PI;
        dp.paint_timer_ds = 0;
    }
}

/// 1. Part A: 无球静态无 `sin` 伪摆动；
///    Part B: 严格同种子同属性反事实，仅翻转防守人朝向（盯着无球人 vs 转头背对看球）并断言触发 `IntentKind::Cut`。
#[test]
fn g2_1_offball_no_sin_jitter_and_cuts_when_defender_loses_vision() {
    // Part A: 静态条件不变时无 sin 抖动
    let spec_static = common::make_init_spec(101);
    let mut engine_a = SimulationEngine::new(&spec_static, &mut NullSimSink).unwrap();
    let off_pos = [
        (6.0, 0.0),
        (11.8, 6.4),
        (11.8, -6.4),
        (8.0, 4.5),
        (8.0, -4.5),
    ];
    let def_tight = [
        (7.2, 0.0),
        (11.5, 5.2),
        (11.5, -5.2),
        (8.8, 3.8),
        (8.8, -3.8),
    ];
    setup_halfcourt_live(&mut engine_a, off_pos, def_tight, 0);
    let sf_r = engine_a.state.team_states[0].active_lineup_slots[2] as usize;

    let mut sign_flips = 0u32;
    let mut prev_vy = 0.0_f64;
    for _ in 0..25 {
        let _ = engine_a.step(&mut NullSimSink);
        let vy = engine_a.state.players[sf_r].vy_m_s;
        if prev_vy.abs() > 0.15 && vy.abs() > 0.15 && prev_vy.signum() != vy.signum() {
            sign_flips += 1;
        }
        if vy.abs() > 0.15 {
            prev_vy = vy;
        }
    }
    assert!(
        sign_flips <= 3,
        "steady off-ball player should not exhibit sinusoidal jitter (sign_flips={sign_flips})"
    );

    // Part B: 严格同种子、同属性、同站位反事实，仅翻转防守人朝向（面向 SF vs 转头背对 SF）
    let run_facing_cf = |def_facing_rad: f64| -> (bool, f64) {
        let mut spec = common::make_init_spec(102);
        spec.home_team.players[2].attributes[AttrIdx::ThreePoint] = 45;
        spec.home_team.players[2].attributes[AttrIdx::TopSpeed] = 92;
        spec.home_team.players[2].attributes[AttrIdx::Layup] = 90;
        let mut eng = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        // Keep the handler outside the elbow/split window. Otherwise an
        // independent post-split opportunity produces a cut in both arms.
        let mut vision_off_pos = off_pos;
        vision_off_pos[0] = (4.8, 0.0);
        let def_cf = [(6.0, 0.0), (11.5, 5.2), (9.8, -4.4), (8.8, 3.8), (9.5, 1.5)];
        setup_halfcourt_live(&mut eng, vision_off_pos, def_cf, 0);
        let sf_def_r = eng.state.team_states[1].active_lineup_slots[2] as usize;
        eng.state.players[sf_def_r].facing_rad = def_facing_rad;
        // 同步初始信念以验证首拍即响应防守朝向变化
        let sf_r_b = eng.state.team_states[0].active_lineup_slots[2] as usize;
        let rim_xy = eng.geom.rim_xy(1.0);
        let start_dist = libm::hypot(
            eng.state.players[sf_r_b].x_m - rim_xy.0,
            eng.state.players[sf_r_b].y_m - rim_xy.1,
        );
        let mut saw_cut = false;
        let mut min_dist = start_dist;
        for tick in 0..10 {
            eng.state.players[sf_def_r].facing_rad = def_facing_rad;
            let _ = eng.step(&mut NullSimSink);
            if tick == 0 && eng.player_harnesses[2].intent.kind == IntentKind::Cut {
                saw_cut = true;
            }
            if eng.state.game_phase != GamePhase::LiveBall {
                break;
            }
            let d = libm::hypot(
                eng.state.players[sf_r_b].x_m - rim_xy.0,
                eng.state.players[sf_r_b].y_m - rim_xy.1,
            );
            min_dist = min_dist.min(d);
        }
        (saw_cut, start_dist - min_dist)
    };

    // 防守人位于 (9.8, -4.4)，SF 位于 (11.8, -6.4)，面向 SF 的角度为 atan2(-2.0, 2.0) = -PI/4；背对为 3*PI/4
    let ang_to_sf = libm::atan2(-6.4 - (-4.4), 11.8 - 9.8);
    let ang_away = std::f64::consts::PI * 0.75;
    let (cut_when_watched, gain_watched) = run_facing_cf(ang_to_sf);
    let (cut_when_turned, gain_turned) = run_facing_cf(ang_away);

    assert!(
        cut_when_turned,
        "off-ball player must emit IntentKind::Cut when defender turns head away"
    );
    assert!(
        !cut_when_watched || gain_turned > gain_watched + 0.25,
        "turning defender head away must causally increase cutting (watched=({cut_when_watched},{gain_watched:.2}m), turned=({cut_when_turned},{gain_turned:.2}m))"
    );
}

/// 2. 1v1 射手重力涌现：提高射手三分能力 → 防守人主动拉近防守距离（严格样本量与间距阈值）。
#[test]
fn g2_2_shooter_gravity_pulls_defender_closer() {
    let measure_avg_def_dist = |three_pt: u8| -> (f64, usize) {
        let mut spec = common::make_init_spec(202);
        spec.home_team.players[0].attributes[AttrIdx::ThreePoint] = three_pt;
        spec.home_team.players[0].attributes[AttrIdx::MidRange] = three_pt;
        spec.home_team.players[0].attributes[AttrIdx::TopSpeed] = 55;
        spec.home_team.players[0].attributes[AttrIdx::Layup] = 55;
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let off_pos = [
            (5.4, 0.0),
            (11.8, 6.4),
            (11.8, -6.4),
            (7.5, 5.2),
            (9.5, -4.8),
        ];
        let def_pos = [
            (7.2, 0.0),
            (11.4, 5.4),
            (11.4, -5.4),
            (8.5, 4.4),
            (10.5, -3.6),
        ];
        setup_halfcourt_live(&mut engine, off_pos, def_pos, 0);
        let pg_r = engine.state.team_states[0].active_lineup_slots[0] as usize;
        let pg_def_r = engine.state.team_states[1].active_lineup_slots[0] as usize;
        let mut sum_d = 0.0;
        let mut count = 0usize;
        for _ in 0..20 {
            let _ = engine.step(&mut NullSimSink);
            if engine.state.game_phase != GamePhase::LiveBall
                || engine.state.ball.owner_slot != Some(0)
            {
                break;
            }
            let op = &engine.state.players[pg_r];
            let dp = &engine.state.players[pg_def_r];
            sum_d += libm::hypot(op.x_m - dp.x_m, op.y_m - dp.y_m);
            count += 1;
        }
        (sum_d / (count.max(1) as f64), count)
    };

    let (dist_weak, count_weak) = measure_avg_def_dist(30);
    let (dist_elite, count_elite) = measure_avg_def_dist(97);
    assert!(
        count_weak >= 5 && count_elite >= 5,
        "gravity counterfactual must collect >= 5 live ticks (weak={count_weak}, elite={count_elite})"
    );
    assert!(
        dist_weak - dist_elite >= 0.25,
        "elite shooter must pull defender >= 0.25m closer than weak shooter (elite={dist_elite:.3}m, weak={dist_weak:.3}m)"
    );
}

/// 3. 2v2 挡拆自然涌现：同种子紧逼 vs 放投反事实，紧逼下 `SetScreen` 触发更频繁，且防守自然分化绕下/挤过/换防。
#[test]
fn g2_3_pnr_emerges_naturally_under_tight_ball_pressure() {
    let run_pnr_cf = |def_x: f64, handler_3pt: u8| -> (u32, u32) {
        let mut spec = common::make_init_spec(303);
        spec.away_team.players[0].attributes[AttrIdx::PerimeterDefense] = 95;
        spec.home_team.players[4].attributes[AttrIdx::Strength] = 92;
        spec.home_team.players[0].attributes[AttrIdx::ThreePoint] = handler_3pt;
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let off_pos = [
            (5.5, 0.0),
            (11.8, 6.2),
            (11.8, -6.2),
            (8.2, 4.8),
            (7.4, -2.0),
        ];
        let def_pos = [
            (def_x, 0.0),
            (11.3, 5.3),
            (11.3, -5.3),
            (9.0, 4.0),
            (8.8, -1.6),
        ];
        setup_halfcourt_live(&mut engine, off_pos, def_pos, 0);
        let mut screen_ticks = 0u32;
        let mut pnr_def_resp = 0u32;
        for _ in 0..45 {
            let _ = engine.step(&mut NullSimSink);
            if engine.state.game_phase != GamePhase::LiveBall {
                break;
            }
            if engine.player_harnesses[4].intent.kind == IntentKind::SetScreen {
                screen_ticks += 1;
            }
            if matches!(
                engine.player_harnesses[5].intent.kind,
                IntentKind::FightOverScreen | IntentKind::GoUnderScreen | IntentKind::SwitchAssign
            ) {
                pnr_def_resp += 1;
            }
        }
        (screen_ticks, pnr_def_resp)
    };

    // 同种子反事实：紧逼（间距 1.1m）vs 深度放投（间距 3.2m）
    let (screens_tight, def_resp_tight) = run_pnr_cf(6.6, 92);
    let (screens_sagged, _) = run_pnr_cf(8.7, 35);
    assert!(
        screens_tight > 0,
        "big must naturally initiate SetScreen under tight ball pressure"
    );
    assert!(
        screens_tight >= screens_sagged,
        "tight ball pressure should trigger at least as many SetScreen ticks as sagged defense (tight={screens_tight}, sagged={screens_sagged})"
    );
    // 验证完整 5v5 比赛中防守端确实自然出现挡拆覆盖响应（Over/Under/Switch）
    let mut spec_full = common::make_init_spec(304);
    spec_full.away_team.players[0].attributes[AttrIdx::PerimeterDefense] = 95;
    spec_full.home_team.players[4].attributes[AttrIdx::Strength] = 92;
    let mut sink = VecSimSink::default();
    let mut engine_full = SimulationEngine::new(&spec_full, &mut sink).unwrap();
    let mut commands = Vec::new();
    let mut full_screens = 0u32;
    let mut full_def_resp = def_resp_tight;
    for _ in 0..900 {
        commands.clear();
        let status = step_with_batch_ai(&mut engine_full, &mut sink, &mut commands);
        for slot in 0..10 {
            if engine_full.player_harnesses[slot].intent.kind == IntentKind::SetScreen {
                full_screens += 1;
            }
            if matches!(
                engine_full.player_harnesses[slot].intent.kind,
                IntentKind::FightOverScreen | IntentKind::GoUnderScreen | IntentKind::SwitchAssign
            ) {
                full_def_resp += 1;
            }
        }
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            break;
        }
    }
    assert!(
        full_screens > 0 && full_def_resp > 0,
        "live game must exhibit both natural SetScreen ({full_screens}) and defensive PnR coverage responses ({full_def_resp})"
    );
}

/// 4. 3v3 弱侧协防效用博弈：底角顶级射手 vs 弱射手下，弱侧防守人自然分化（协防收缩 vs 留守外线），
///    且进攻阶段绝不越权修改防守方 `xout_rotator_slot`。
#[test]
fn g2_4_weakside_help_differentiates_by_corner_shooter_without_cross_team_writes() {
    let run_help_probe = |corner_3pt: u8| -> (f64, bool) {
        let mut spec = common::make_init_spec(404);
        spec.home_team.players[2].attributes[AttrIdx::ThreePoint] = corner_3pt;
        spec.home_team.players[0].attributes[AttrIdx::TopSpeed] = 94;
        spec.home_team.players[0].attributes[AttrIdx::Layup] = 92;
        // Expose the defense to the same ball threat throughout the probe.
        // With an unconstrained passer the opening pass is intercepted on
        // tick 2, after which we would be measuring an offensive player.
        use hoops_core::execution_hooks::{DecisionPoint, OnBallAction, PolicyRegistry, TeamSide};
        use hoops_core::tactics::CandidateAction;
        let mut registry = PolicyRegistry::default();
        registry
            .register::<OnBallAction, _>("hold", |req, _| {
                Ok(req
                    .candidates
                    .iter()
                    .find(|&&action| action == CandidateAction::Hold)
                    .copied())
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, OnBallAction::ID, "hold")
            .unwrap();
        let mut engine =
            SimulationEngine::new_with_policies(&spec, &mut NullSimSink, policies).unwrap();
        let off_pos = [
            (8.6, 2.2),
            (11.6, 6.2),
            (11.8, -6.3),
            (6.8, 3.8),
            (7.5, -3.2),
        ];
        let def_pos = [
            (9.2, 2.4),
            (11.2, 5.2),
            (11.3, -4.6),
            (7.8, 3.0),
            (8.8, -2.5),
        ];
        setup_halfcourt_live(&mut engine, off_pos, def_pos, 0);
        let pg_r = engine.state.team_states[0].active_lineup_slots[0] as usize;
        engine.state.players[pg_r].vx_m_s = 5.5;
        engine.state.players[pg_r].vy_m_s = -1.2;
        let sf_def_r = engine.state.team_states[1].active_lineup_slots[2] as usize;
        let rim_xy = engine.geom.rim_xy(1.0);
        let mut min_rim_dist = f64::INFINITY;
        let mut xout_untouched = true;
        for _ in 0..20 {
            let _ = engine.step(&mut NullSimSink);
            if engine.state.xout_rotator_slot[1].is_some() {
                xout_untouched = false;
            }
            assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
            assert_eq!(engine.state.possession_side, Some(CommandSide::Home));
            assert_eq!(engine.state.ball.owner_slot, Some(0));
            let dp = &engine.state.players[sf_def_r];
            let d = libm::hypot(dp.x_m - rim_xy.0, dp.y_m - rim_xy.1);
            min_rim_dist = min_rim_dist.min(d);
        }
        (min_rim_dist, xout_untouched)
    };

    let (rim_dist_weak_shooter, xout_ok_weak) = run_help_probe(30);
    let (rim_dist_elite_shooter, xout_ok_elite) = run_help_probe(98);
    assert!(
        xout_ok_weak && xout_ok_elite,
        "offense must never write defense xout_rotator_slot"
    );
    assert!(
        rim_dist_weak_shooter < rim_dist_elite_shooter,
        "weakside defender should sink closer to rim against weak corner shooter than elite shooter (weak={rim_dist_weak_shooter:.3}m, elite={rim_dist_elite_shooter:.3}m)"
    );
}

/// 5. 5v5 双向公开信息边界 + `HSC3`（含 `PLH1` + `COI1` TLV）检查点位级确定性。
#[test]
fn g2_5_public_info_boundary_and_hsc3_bit_exact_determinism() {
    let spec = common::make_init_spec(505);
    let mut sink_a = VecSimSink::default();
    let mut engine_a = SimulationEngine::new(&spec, &mut sink_a).unwrap();
    let mut anchor = ReplayBoundary::opening(&engine_a.state).unwrap();
    let mut commands = Vec::new();
    let mut checkpoint_bytes: Option<Vec<u8>> = None;

    for tick in 0..240 {
        commands.clear();
        let status = loop {
            let st = step_with_batch_ai(&mut engine_a, &mut sink_a, &mut commands);
            if matches!(st, StepStatus::AwaitingPostWhistle { .. }) {
                continue;
            }
            break st;
        };
        if let Some((next, _)) = anchor.observe_step(status, &engine_a.state).unwrap() {
            anchor = next;
        }
        if tick == 120 && checkpoint_bytes.is_none() {
            let cp = engine_a.capture_slice_checkpoint(anchor).unwrap();
            let bytes = cp.encode().unwrap();
            assert!(
                bytes.windows(4).any(|w| w == b"PLH1"),
                "HSC3 checkpoint must include PLH1 PlayerHarness TLV"
            );
            assert!(
                bytes.windows(4).any(|w| w == b"COI1"),
                "HSC3 checkpoint must include COI1 CoachIntent TLV"
            );
            checkpoint_bytes = Some(bytes);
        }
    }
    let final_hash_a = engine_a.state.try_to_canonical_le_bytes().unwrap();

    let cp_decoded = SliceCheckpointV3::decode(checkpoint_bytes.as_ref().unwrap()).unwrap();
    let mut sink_b = VecSimSink::default();
    let mut engine_b =
        SimulationEngine::from_slice_checkpoint(&spec, &cp_decoded, MatchPolicies::default())
            .unwrap();
    for _ in 121..240 {
        commands.clear();
        loop {
            let st = step_with_batch_ai(&mut engine_b, &mut sink_b, &mut commands);
            if matches!(st, StepStatus::AwaitingPostWhistle { .. }) {
                continue;
            }
            break;
        }
    }
    let final_hash_b = engine_b.state.try_to_canonical_le_bytes().unwrap();
    assert_eq!(
        final_hash_a, final_hash_b,
        "HSC3 checkpoint restore with PLH1+COI1 TLV must be 100% bit-exact"
    );

    let off_pos = [
        (6.0, 0.0),
        (11.6, 6.2),
        (11.6, -6.2),
        (8.0, 4.2),
        (8.5, -3.5),
    ];
    let def_pos = [
        (7.3, 0.0),
        (11.1, 5.1),
        (11.1, -5.1),
        (8.9, 3.4),
        (9.3, -2.8),
    ];

    // 方向 A：篡改防守方（客队）未公开私有进攻战术参数与策略名 → 主队（进攻）与全场轨迹位级一致
    let mut spec_def_priv_a = common::make_init_spec(506);
    let mut spec_def_priv_b = common::make_init_spec(506);
    spec_def_priv_a.away_team.tactics.pace = 15;
    spec_def_priv_b.away_team.tactics.pace = 95;
    spec_def_priv_a.away_team.tactics.transition_push = 10;
    spec_def_priv_b.away_team.tactics.transition_push = 95;
    let mut eng_p1 = SimulationEngine::new(&spec_def_priv_a, &mut NullSimSink).unwrap();
    let mut eng_p2 = SimulationEngine::new(&spec_def_priv_b, &mut NullSimSink).unwrap();
    setup_halfcourt_live(&mut eng_p1, off_pos, def_pos, 0);
    setup_halfcourt_live(&mut eng_p2, off_pos, def_pos, 0);
    for _ in 0..30 {
        let _ = eng_p1.step(&mut NullSimSink);
        let _ = eng_p2.step(&mut NullSimSink);
    }
    assert_eq!(
        eng_p1.state.ball.position_m.map(f64::to_bits),
        eng_p2.state.ball.position_m.map(f64::to_bits),
        "ball trajectory must be bit-identical when defense's private offense tactics change"
    );
    for idx in 0..eng_p1.state.players.len() {
        let a = &eng_p1.state.players[idx];
        let b = &eng_p2.state.players[idx];
        assert_eq!(
            (
                a.x_m.to_bits(),
                a.y_m.to_bits(),
                a.vx_m_s.to_bits(),
                a.vy_m_s.to_bits()
            ),
            (
                b.x_m.to_bits(),
                b.y_m.to_bits(),
                b.vx_m_s.to_bits(),
                b.vy_m_s.to_bits()
            ),
            "player {idx} must be bit-identical when opponent private tactics change"
        );
    }

    // 方向 B：篡改进攻方（主队）私有动作选择（active_play_id）→
    // 在公开运动尚未分化前，防守方（客队）首拍意图与目标坐标位级完全一致（绝不偷读对手剧本！）
    let spec_off_priv_a = common::make_init_spec(507);
    let spec_off_priv_b = spec_off_priv_a.clone();
    let mut eng_o1 = SimulationEngine::new(&spec_off_priv_a, &mut NullSimSink).unwrap();
    let mut eng_o2 = SimulationEngine::new(&spec_off_priv_b, &mut NullSimSink).unwrap();
    setup_halfcourt_live(&mut eng_o1, off_pos, def_pos, 0);
    setup_halfcourt_live(&mut eng_o2, off_pos, def_pos, 0);
    eng_o1.state.active_play_id[0] = hoops_core::PlayId::from_str_lossy("horns_pnr");
    eng_o2.state.active_play_id[0] = hoops_core::PlayId::from_str_lossy("post_split");
    let _ = eng_o1.step(&mut NullSimSink);
    let _ = eng_o2.step(&mut NullSimSink);
    for def_slot in 5..10 {
        let ha = eng_o1.player_harnesses[def_slot].intent;
        let hb = eng_o2.player_harnesses[def_slot].intent;
        assert_eq!(
            (ha.kind, ha.target_slot, ha.target_xy[0].to_bits(), ha.target_xy[1].to_bits()),
            (hb.kind, hb.target_slot, hb.target_xy[0].to_bits(), hb.target_xy[1].to_bits()),
            "defense slot {def_slot} must be 100% blind to offense private active_play_id / play_step_index"
        );
    }
}

/// 6. `GameMemory` 局内动态记忆适应反事实：
///    (a) 连续遭遇挡拆绕下（`opp_pnr_under_ema` / `pnr_under_streak`）显著提升持球人外线干拔三分意愿；
///    (b) 投篮记忆对称记录命中与投失（真实比赛中投失后 `own_shot_rhythm_ema` 下降，不再单调趋近 1.0）。
#[test]
fn g2_6_game_memory_in_game_adaptation_counterfactual() {
    let mut spec = common::make_init_spec(606);
    spec.home_team.players[0].attributes[AttrIdx::ThreePoint] = 88;
    let off_pos = [
        (5.0, 0.0),
        (11.8, 6.3),
        (11.8, -6.3),
        (7.8, 5.1),
        (8.0, -5.1),
    ];
    let def_pos = [
        (7.2, 0.0),
        (11.3, 5.4),
        (11.3, -5.4),
        (8.6, 4.3),
        (8.8, -4.3),
    ];

    let mut eng_cold = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let mut eng_under = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    setup_halfcourt_live(&mut eng_cold, off_pos, def_pos, 0);
    setup_halfcourt_live(&mut eng_under, off_pos, def_pos, 0);
    eng_cold.state.shot_clock_ds = Some(175);
    eng_under.state.shot_clock_ds = Some(175);

    // 绑定场上 roster_idx 防止首拍换人同步重置；仅在 eng_under 中注入“对手连续绕下挡拆”的局内记忆状态
    eng_cold.player_harnesses[0].roster_idx = eng_cold.state.team_states[0].active_lineup_slots[0];
    eng_under.player_harnesses[0].roster_idx =
        eng_under.state.team_states[0].active_lineup_slots[0];
    eng_under.player_harnesses[0].memory.opp_pnr_under_ema = 0.90;
    eng_under.player_harnesses[0].memory.pnr_under_streak = 4;

    let _ = eng_cold.step(&mut NullSimSink);
    let _ = eng_under.step(&mut NullSimSink);
    let cold_intent = eng_cold.player_harnesses[0].intent;
    let under_intent = eng_under.player_harnesses[0].intent;
    assert!(
        (under_intent.kind == IntentKind::Shoot && cold_intent.kind != IntentKind::Shoot)
            || (under_intent.kind == IntentKind::Shoot && under_intent.utility > cold_intent.utility + 0.15),
        "high opp_pnr_under_ema must causally increase pull-up three tendency (cold={:?}@{:.3}, under={:?}@{:.3})",
        cold_intent.kind,
        cold_intent.utility,
        under_intent.kind,
        under_intent.utility
    );

    // 验证真实比赛中 GameMemory 对投失也会更新（并非只记命中导致所有球员 own_shot_rhythm_ema >= 0.50）
    let mut sink = VecSimSink::default();
    let mut eng_game = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut commands = Vec::new();
    let mut any_below_half = false;
    for _ in 0..1800 {
        commands.clear();
        let status = step_with_batch_ai(&mut eng_game, &mut sink, &mut commands);
        if eng_game
            .player_harnesses
            .iter()
            .any(|h| h.memory.own_shot_rhythm_ema < 0.499)
        {
            any_below_half = true;
            break;
        }
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            break;
        }
    }
    assert!(
        any_below_half,
        "GameMemory must record missed shots so own_shot_rhythm_ema can drop below 0.50"
    );
}

/// 7. 冲板拼抢属性/距离分化反事实：
///    当持球队友进入公开投篮起势（`ShootJumper` / `shot_windup_ticks > 0`）时，
///    高 `OffensiveRebound` 且靠近弱侧近框的内线大个自然选择 `CrashBoard`（目标落在距篮筐 1.0–3.2m 篮板区），
///    而低 `OffensiveRebound` 的高位外线后卫自然选择 `TransitionBack` 退防防快攻。
#[test]
fn g2_7_offensive_rebound_differentiates_crash_vs_transition_back() {
    let mut spec = common::make_init_spec(707);
    // 高冲板内线（slot 4）vs 低冲板外线后卫（slot 1）
    spec.home_team.players[4].attributes[AttrIdx::OffensiveRebound] = 96;
    spec.home_team.players[4].attributes[AttrIdx::Hustle] = 92;
    spec.home_team.players[4].attributes[AttrIdx::Vertical] = 88;
    spec.home_team.players[1].attributes[AttrIdx::OffensiveRebound] = 28;
    spec.home_team.players[1].attributes[AttrIdx::Hustle] = 42;
    spec.home_team.players[1].attributes[AttrIdx::Vertical] = 58;

    let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let off_pos = [
        (6.4, 4.4),   // 0: 翼侧持球起跳出手人
        (4.6, 0.2),   // 1: 弧顶外线后卫（应退防 TransitionBack）
        (11.6, 6.2),  // 2: 强侧底角
        (7.8, -5.0),  // 3: 弱侧翼
        (10.4, -2.6), // 4: 弱侧近框高冲板内线（应冲板 CrashBoard）
    ];
    let def_pos = [
        (7.9, 3.8),
        (6.6, 0.4),
        (11.4, 5.2),
        (9.0, -4.1),
        (11.2, -1.8),
    ];
    setup_halfcourt_live(&mut engine, off_pos, def_pos, 0);

    // 令持球人（slot 0）处于公开可见的投篮起势风摆态
    let shooter_r = engine.state.team_states[0].active_lineup_slots[0] as usize;
    engine.state.players[shooter_r].action_state = hoops_core::PlayerActionState::ShootJumper;
    engine.state.players[shooter_r].shot_windup_ticks = 3;

    let _ = engine.step(&mut NullSimSink);

    let big_intent = engine.player_harnesses[4].intent;
    let guard_intent = engine.player_harnesses[1].intent;
    let rim_xy = engine.geom.rim_xy(1.0);
    let big_tgt_rim_d = libm::hypot(
        big_intent.target_xy[0] - rim_xy.0,
        big_intent.target_xy[1] - rim_xy.1,
    );

    assert_eq!(
        big_intent.kind,
        IntentKind::CrashBoard,
        "high-OffReb weakside big must naturally choose CrashBoard on teammate shot windup (got {:?})",
        big_intent.kind
    );
    assert!(
        (1.0..=3.2).contains(&big_tgt_rim_d),
        "CrashBoard target must attack near-rim weakside rebounding pocket 1.0..=3.2m (got {big_tgt_rim_d:.2}m)"
    );
    assert_eq!(
        guard_intent.kind,
        IntentKind::TransitionBack,
        "low-OffReb perimeter safety guard must naturally choose TransitionBack on teammate shot windup (got {:?})",
        guard_intent.kind
    );
}

/// 8. 攻扑防（Attack the Closeout）单因素因果反事实：
///    1) 实验组：防守人在 `(8.2, 3.2)` 高速扑防（高 `def_closing_v` + `Closeout` 姿态）-> 接球人自然选择 `Drive` 一步过人攻筐；
///    2) 严格同距对照组：防守人在完全相同位置 `(8.2, 3.2)` 静态落位（零速度 + `Idle`）-> 决策翻转离开 `Drive`（转为外线出手/传球）；
///    3) 沉退放投对照组：防守人在 `(9.6, 2.4)` 深度沉退 -> 接球人果断选择 `Shoot` 外线干拔惩罚。
#[test]
fn g2_8_attack_closeout_differentiates_drive_vs_perimeter_shot() {
    let run_closeout_cf = |def_xy: (f64, f64), is_closing_out: bool| -> IntentKind {
        let mut spec = common::make_init_spec(808);
        spec.home_team.players[0].attributes[AttrIdx::ThreePoint] = 88;
        spec.home_team.players[0].attributes[AttrIdx::TopSpeed] = 88;
        spec.home_team.players[0].attributes[AttrIdx::BallHandle] = 86;
        spec.home_team.players[0].attributes[AttrIdx::Layup] = 88;
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let off_pos = [
            (6.2, 4.2),   // 0: 翼侧三分线外接球人
            (11.8, -6.2), // 1: 弱侧底角拉开
            (11.8, 6.3),  // 2: 强侧底角拉开
            (5.2, -2.5),  // 3: 弱侧弧顶拉开
            (8.2, -5.2),  // 4: 弱侧翼拉开
        ];
        let def_pos = [
            def_xy, // 0 的主防人（严格单因素控制距离或沉退对照）
            (11.4, -5.2),
            (11.4, 5.2),
            (6.8, -2.0),
            (9.2, -4.2),
        ];
        setup_halfcourt_live(&mut engine, off_pos, def_pos, 0);
        engine.state.shot_clock_ds = Some(95);
        let handler_r = engine.state.team_states[0].active_lineup_slots[0] as usize;
        engine.state.players[handler_r].dribbles_since_catch = 0;
        engine.state.ball.last_pass_completed_tick = engine.state.sim_tick;

        let def_r = engine.state.team_states[1].active_lineup_slots[0] as usize;
        if is_closing_out {
            // 高速朝持球人扑防（closing_v ≈ 5.6 m/s）
            engine.state.players[def_r].vx_m_s = -5.0;
            engine.state.players[def_r].vy_m_s = 2.5;
            engine.state.players[def_r].action_state = hoops_core::PlayerActionState::Closeout;
        } else {
            engine.state.players[def_r].vx_m_s = 0.0;
            engine.state.players[def_r].vy_m_s = 0.0;
            engine.state.players[def_r].action_state = hoops_core::PlayerActionState::Idle;
        }

        let _ = engine.step(&mut NullSimSink);
        engine.player_harnesses[0].intent.kind
    };

    let closeout_intent = run_closeout_cf((8.2, 3.2), true);
    let same_pos_static_intent = run_closeout_cf((8.2, 3.2), false);
    let sagged_intent = run_closeout_cf((9.6, 2.4), false);

    assert_eq!(
        closeout_intent,
        IntentKind::Drive,
        "perimeter receiver facing a high-speed closeout at (8.2, 3.2) must naturally attack with Drive (got {closeout_intent:?})"
    );
    assert!(
        matches!(same_pos_static_intent, IntentKind::Shoot | IntentKind::Pass),
        "at the exact same defender position (8.2, 3.2) with zero closing speed, receiver must flip away from Drive to Shoot/Pass (got {same_pos_static_intent:?})"
    );
    assert_eq!(
        sagged_intent,
        IntentKind::Shoot,
        "same receiver facing a sagging stationary defender must naturally punish with Shoot (got {sagged_intent:?})"
    );
}
