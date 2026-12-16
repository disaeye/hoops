//! G2 paired A/B counterfactual, determinism & compatibility tests for Phase 2:
//! 1v1 Offense-Defense Duel (drive arrival-time advantage ΔT, defensive braking/overshoot
//! & recovery, t_release shot window projection, and pump fake / closeout duel).

mod common;

use hoops_core::config_ir::AttrIdx;
use hoops_core::execution_hooks::{self, DecisionPoint, MatchPolicies, PolicyRegistry, TeamSide};
use hoops_core::intent_state::PlayStatus;
use hoops_core::tactics::{
    evaluate_drive_arrival_advantage, evaluate_pump_fake_duel, evaluate_shot_window_at_release,
    CandidateAction, DuelPlayerKinematics,
};
use hoops_core::slice::ReplayBoundary;
use hoops_core::wire_schema_v1::intent_state::INTENT_STATE_V1_TAG;
use hoops_core::{
    step_with_batch_ai, BallState, CommandSide, DecisionDiagnosticConfig, DribbleStatus,
    EngineCheckpointSnapshotV2, GamePhase, MatchInitSpecV2, NullSimSink, PlayerActionState,
    SimulationEngine, SliceCheckpointV3, StateHashMode, StepStatus, VecSimSink,
};

fn build_1v1_halfcourt_engine(
    seed: u64,
    policies: Option<MatchPolicies>,
) -> (MatchInitSpecV2, SimulationEngine) {
    let mut spec = common::make_init_spec(seed);
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    // Give slot 0 ball handler crisp shooting/handling attributes so 1v1 duel reads are clear.
    let p0 = &mut spec.home_team.players[0];
    p0.attributes[AttrIdx::ThreePoint] = 90;
    p0.attributes[AttrIdx::MidRange] = 88;
    p0.attributes[AttrIdx::BallHandle] = 88;
    p0.attributes[AttrIdx::TopSpeed] = 88;
    p0.attributes[AttrIdx::Acceleration] = 88;
    p0.attributes[AttrIdx::ShotSelectionIq] = 86;

    let mut sink = NullSimSink;
    let mut engine = match policies {
        Some(p) => SimulationEngine::new_with_policies(&spec, &mut sink, p).unwrap(),
        None => SimulationEngine::new(&spec, &mut sink).unwrap(),
    };
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    engine.state.quarter = 1;
    engine.state.q1_game_clock_ever_started = true;
    // 10.0s on shot clock: avoids early-clock suppression while keeping normal decision dynamics.
    hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 6000, Some(100));
    engine.state.transition_window_ds[0] = 0;
    engine.intent.play_status[0] = PlayStatus::Completed;

    // Q1 Home attacks +x (rim at +12.7m). Place teammates wide so primary 1v1 duel is isolated.
    let off_pos = [
        (5.5, 0.0),
        (9.5, -6.5),
        (9.5, 6.5),
        (11.8, -6.8),
        (11.8, 6.8),
    ];
    let def_pos = [
        (7.2, 0.0),
        (10.0, -6.0),
        (10.0, 6.0),
        (12.0, -6.2),
        (12.0, 6.2),
    ];
    for (slot, (x, y)) in off_pos.into_iter().enumerate() {
        let r = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        engine.state.players[r].x_m = x;
        engine.state.players[r].y_m = y;
        engine.state.players[r].vx_m_s = 0.0;
        engine.state.players[r].vy_m_s = 0.0;
        engine.state.players[r].facing_rad = 0.0;
    }
    for (slot, (x, y)) in def_pos.into_iter().enumerate() {
        let r = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[r].x_m = x;
        engine.state.players[r].y_m = y;
        engine.state.players[r].vx_m_s = 0.0;
        engine.state.players[r].vy_m_s = 0.0;
        engine.state.players[r].facing_rad = std::f64::consts::PI;
    }

    let handler_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.position_m = [5.5, 0.0, 1.1];
    engine.state.players[handler_r].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    engine.state.players[handler_r].action_state = PlayerActionState::Idle;
    engine.state.players[handler_r].feet_set_ticks = 4;

    (spec, engine)
}

fn open_cadence_policies() -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<execution_hooks::OnBallCadence, _>("always_open", |_, _| Ok(Some(true)))
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "always_open")
        .unwrap();
    policies
}

fn forced_first_tick_action_policies(target: CandidateAction) -> MatchPolicies {
    use std::sync::atomic::{AtomicBool, Ordering};
    let used = AtomicBool::new(false);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<execution_hooks::OnBallCadence, _>("always_open", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<execution_hooks::OnBallAction, _>("force_first_tick", move |req, _| {
            if !used.swap(true, Ordering::SeqCst) {
                if let Some(&act) = req.candidates.iter().find(|&&c| c == target) {
                    return Ok(Some(act));
                }
            }
            // After the first forced tick, pick the first legal follow-up (prefer Drive, else Pivot/Hold).
            if let Some(&act) = req
                .candidates
                .iter()
                .find(|&&c| matches!(c, CandidateAction::Drive { .. }))
                .or_else(|| {
                    req.candidates
                        .iter()
                        .find(|&&c| matches!(c, CandidateAction::Pivot { .. } | CandidateAction::Hold))
                })
                .or_else(|| req.candidates.first())
            {
                Ok(Some(act))
            } else {
                Ok(None)
            }
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "always_open")
        .unwrap();
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallAction::ID, "force_first_tick")
        .unwrap();
    policies
}

fn find_candidate_score(
    candidates: &[hoops_core::DiagnosticCandidateScore],
    prefix: &str,
) -> Option<f64> {
    candidates
        .iter()
        .filter(|c| c.action.starts_with(prefix))
        .map(|c| c.score)
        .fold(None, |acc, s| Some(acc.map_or(s, |a: f64| a.max(s))))
}

/// Counterfactual 1: Stationary squared-up defender vs high-speed closeout forward momentum
/// (same initial position, facing & seed) -> ΔT and drive EPV score increase monotonically,
/// strong-side vs weak-side shading differentiates corridor 0 vs corridor 1, and multi-tick
/// full-engine execution confirms greater penetration / blow-by displacement toward the rim.
#[test]
fn counterfactual_1_stationary_vs_high_speed_closeout_drive_delta_t() {
    let (_, mut eng_a) = build_1v1_halfcourt_engine(42, Some(open_cadence_policies()));
    let (_, mut eng_b) = build_1v1_halfcourt_engine(42, Some(open_cadence_policies()));

    let handler_r = usize::from(eng_a.state.team_states[0].active_lineup_slots[0]);
    let def_r = usize::from(eng_a.state.team_states[1].active_lineup_slots[0]);

    // Case A: stationary squared-up defender at (7.2, 0.0).
    eng_a.state.players[def_r].vx_m_s = 0.0;
    eng_a.state.players[def_r].vy_m_s = 0.0;
    eng_a.state.players[def_r].action_state = PlayerActionState::Idle;

    // Case B: exact same coordinates & facing, defender sprinting forward at handler (high-speed closeout).
    eng_b.state.players[def_r].vx_m_s = -5.2;
    eng_b.state.players[def_r].vy_m_s = 0.0;
    eng_b.state.players[def_r].action_state = PlayerActionState::Closeout;

    // 1. Verify pure kinematic ΔT directly, including strong/weak-side lane differentiation.
    let atk_k = DuelPlayerKinematics::from_state(
        &eng_a.state.players[handler_r],
        &eng_a.teams[0].players[0],
        &eng_a.tunables,
        false,
    );
    let def_a_k = DuelPlayerKinematics::from_state(
        &eng_a.state.players[def_r],
        &eng_a.teams[1].players[0],
        &eng_a.tunables,
        true,
    );
    let def_b_k = DuelPlayerKinematics::from_state(
        &eng_b.state.players[def_r],
        &eng_b.teams[1].players[0],
        &eng_b.tunables,
        true,
    );
    let adv_a = evaluate_drive_arrival_advantage(&eng_a.geom, 1.0, 0, &atk_k, Some(&def_a_k));
    let adv_b = evaluate_drive_arrival_advantage(&eng_b.geom, 1.0, 0, &atk_k, Some(&def_b_k));
    assert!(
        adv_b.delta_t_s > adv_a.delta_t_s + 0.25,
        "high-speed closeout should significantly raise ΔT: B={:.3}s vs A={:.3}s",
        adv_b.delta_t_s,
        adv_a.delta_t_s
    );
    assert!(adv_b.defender_overshoot_risk);

    // Strong-side vs weak-side shading: defender shifted +0.9m toward corridor 0 (+y) opens corridor 1 (-y).
    let mut def_shaded = def_a_k;
    def_shaded.y_m = 0.9;
    let adv_c0 = evaluate_drive_arrival_advantage(&eng_a.geom, 1.0, 0, &atk_k, Some(&def_shaded));
    let adv_c1 = evaluate_drive_arrival_advantage(&eng_a.geom, 1.0, 1, &atk_k, Some(&def_shaded));
    assert!(
        adv_c1.delta_t_s > adv_c0.delta_t_s + 0.08,
        "weak-side corridor 1 should have higher ΔT when defender shades +y: c1={:.3}s vs c0={:.3}s",
        adv_c1.delta_t_s,
        adv_c0.delta_t_s
    );

    // 2. Verify full engine evaluation via 5-stage diagnostic probe + multi-tick end-to-end causality.
    let cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 12,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 16,
    };
    eng_a.enable_decision_diagnostic(cfg.clone());
    eng_b.enable_decision_diagnostic(cfg);

    let mut sink_a = VecSimSink::default();
    let mut sink_b = VecSimSink::default();
    let mut cmds = Vec::new();
    let _ = step_with_batch_ai(&mut eng_a, &mut sink_a, &mut cmds);
    let _ = step_with_batch_ai(&mut eng_b, &mut sink_b, &mut cmds);

    let rec_a = eng_a
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("Case A must evaluate handler decision");
    let rec_b = eng_b
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("Case B must evaluate handler decision");

    assert!(
        rec_b.perception.drive_delta_t_ms > rec_a.perception.drive_delta_t_ms + 150,
        "probe drive_delta_t_ms must jump on closeout: B={}ms vs A={}ms",
        rec_b.perception.drive_delta_t_ms,
        rec_a.perception.drive_delta_t_ms
    );
    assert!(rec_b.perception.defender_closeout_overshoot);

    let drive_a = find_candidate_score(&rec_a.opportunity.top_candidates, "Drive(c")
        .expect("Drive candidate must be scored in A");
    let drive_b = find_candidate_score(&rec_b.opportunity.top_candidates, "Drive(c")
        .expect("Drive candidate must be scored in B");
    assert!(
        drive_b > drive_a + 0.12,
        "Drive EPV must rise significantly against high-speed closeout: B={drive_b:.3} vs A={drive_a:.3}"
    );

    // 3. Multi-tick end-to-end drive blow-by causality: force identical Drive(c0) execution in both
    // scenes and run 8 ticks to verify the handler gains strictly larger rimward separation past the
    // over-committed closeout defender than past the squared-up stationary defender.
    let (_, mut run_a) = build_1v1_halfcourt_engine(
        42,
        Some(forced_first_tick_action_policies(CandidateAction::Drive {
            corridor: 0,
        })),
    );
    let (_, mut run_b) = build_1v1_halfcourt_engine(
        42,
        Some(forced_first_tick_action_policies(CandidateAction::Drive {
            corridor: 0,
        })),
    );
    for run in [&mut run_a, &mut run_b] {
        run.state.players[def_r].x_m = 7.4;
        run.state.players[def_r].y_m = -0.35;
    }
    run_a.state.players[def_r].vx_m_s = 0.0;
    run_a.state.players[def_r].action_state = PlayerActionState::Idle;
    run_b.state.players[def_r].vx_m_s = -5.2;
    run_b.state.players[def_r].action_state = PlayerActionState::Closeout;

    let mut max_blowby_a = f64::NEG_INFINITY;
    let mut max_blowby_b = f64::NEG_INFINITY;
    for _ in 0..10 {
        let _ = step_with_batch_ai(&mut run_a, &mut sink_a, &mut cmds);
        let _ = step_with_batch_ai(&mut run_b, &mut sink_b, &mut cmds);
        max_blowby_a = max_blowby_a.max(run_a.state.players[handler_r].x_m - run_a.state.players[def_r].x_m);
        max_blowby_b = max_blowby_b.max(run_b.state.players[handler_r].x_m - run_b.state.players[def_r].x_m);
    }
    assert!(
        max_blowby_b > max_blowby_a + 0.35,
        "multi-tick drive must blow past high-speed closeout further than squared-up guard: B={max_blowby_b:.2}m vs A={max_blowby_a:.2}m"
    );
}

/// Counterfactual 2: High-speed closeout encountering drive/reversal produces genuine L1
/// braking overshoot displacement and `contact_recovery_ticks` lag vs steady low-speed slide,
/// while an off-ball offensive cutter executing a sharp cut/reversal is NOT polluted with
/// `contact_recovery_ticks` (negative control).
#[test]
fn counterfactual_2_high_speed_closeout_braking_overshoot_vs_steady_lateral_slide() {
    let (_, mut eng_fast) = build_1v1_halfcourt_engine(77, None);
    let (_, mut eng_steady) = build_1v1_halfcourt_engine(77, None);

    let handler_r = usize::from(eng_fast.state.team_states[0].active_lineup_slots[0]);
    let cutter_r = usize::from(eng_fast.state.team_states[0].active_lineup_slots[1]);
    let def_r = usize::from(eng_fast.state.team_states[1].active_lineup_slots[0]);

    // Both handlers actively driving toward the rim (+x, +y).
    // Off-ball cutter (slot 1) sprints sharply in -x while its play target pulls opposite,
    // exercising `steer_player_velocity` reversal path as a negative control.
    for eng in [&mut eng_fast, &mut eng_steady] {
        eng.state.players[handler_r].action_state = PlayerActionState::Drive;
        eng.state.players[handler_r].action_timer_ds = 8;
        eng.state.players[handler_r].footwork.dribble_status = DribbleStatus::Dribbling;
        eng.state.players[handler_r].vx_m_s = 3.5;
        eng.state.players[handler_r].vy_m_s = 1.2;
        eng.state.active_drive_corridor = 0;

        eng.state.players[cutter_r].x_m = 8.0;
        eng.state.players[cutter_r].y_m = -4.5;
        eng.state.players[cutter_r].vx_m_s = -4.6;
        eng.state.players[cutter_r].vy_m_s = 0.0;
        eng.state.players[cutter_r].contact_recovery_ticks = 0;

        eng.state.players[def_r].x_m = 7.3;
        eng.state.players[def_r].y_m = 0.0;
        eng.state.players[def_r].facing_rad = std::f64::consts::PI;
    }

    // Fast closeout: sprinting toward handler at -5.0 m/s.
    eng_fast.state.players[def_r].vx_m_s = -5.0;
    eng_fast.state.players[def_r].vy_m_s = 0.0;
    eng_fast.state.players[def_r].action_state = PlayerActionState::Closeout;

    // Steady low-speed guard: balanced stance, low speed.
    eng_steady.state.players[def_r].vx_m_s = 0.0;
    eng_steady.state.players[def_r].vy_m_s = 1.0;
    eng_steady.state.players[def_r].action_state = PlayerActionState::Idle;

    let mut sink_f = VecSimSink::default();
    let mut sink_s = VecSimSink::default();
    let mut cmds = Vec::new();
    let mut min_x_fast = f64::INFINITY;
    let mut min_x_steady = f64::INFINITY;
    let mut max_rec_fast = 0u8;
    let mut max_rec_steady = 0u8;
    let mut max_cutter_rec = 0u8;

    for _ in 0..6 {
        let _ = step_with_batch_ai(&mut eng_fast, &mut sink_f, &mut cmds);
        let _ = step_with_batch_ai(&mut eng_steady, &mut sink_s, &mut cmds);
        let pf = &eng_fast.state.players[def_r];
        let ps = &eng_steady.state.players[def_r];
        min_x_fast = min_x_fast.min(pf.x_m);
        min_x_steady = min_x_steady.min(ps.x_m);
        max_rec_fast = max_rec_fast.max(pf.contact_recovery_ticks);
        max_rec_steady = max_rec_steady.max(ps.contact_recovery_ticks);
        max_cutter_rec = max_cutter_rec
            .max(eng_fast.state.players[cutter_r].contact_recovery_ticks)
            .max(eng_steady.state.players[cutter_r].contact_recovery_ticks);
    }

    let overshoot_fast = (7.3 - min_x_fast).max(0.0);
    let overshoot_steady = (7.3 - min_x_steady).max(0.0);
    assert!(
        overshoot_fast > overshoot_steady + 0.40,
        "high-speed closeout must produce real braking overshoot: fast={overshoot_fast:.2}m vs steady={overshoot_steady:.2}m"
    );
    assert!(
        max_rec_fast >= 2 && max_rec_fast > max_rec_steady,
        "high-speed closeout must incur recovery delay: fast_rec={max_rec_fast} vs steady_rec={max_rec_steady}"
    );
    assert_eq!(
        max_cutter_rec, 0,
        "off-ball offensive cutter reversal must NOT be polluted with contact_recovery_ticks: got {max_cutter_rec}"
    );
}

/// Counterfactual 3: Shot window projection over `t_release` (STRICT SINGLE-VARIABLE CONTROL):
/// Identical initial distance (2.0m), identical facing (`PI`), identical `action_state` (`Idle`),
/// varying ONLY `vx_m_s` (`-4.6 m/s` vs `0.0 m/s`) -> fast-closing defender compresses
/// `contest_at_release_cm`, closes `shot_window_clear`, and lowers `Shoot` score.
#[test]
fn counterfactual_3_shot_window_t_release_closing_vs_stationary_single_variable() {
    let (_, mut eng_closing) = build_1v1_halfcourt_engine(99, Some(open_cadence_policies()));
    let (_, mut eng_stationary) = build_1v1_halfcourt_engine(99, Some(open_cadence_policies()));

    let handler_r = usize::from(eng_closing.state.team_states[0].active_lineup_slots[0]);
    let def_r = usize::from(eng_closing.state.team_states[1].active_lineup_slots[0]);

    // Identical position (d0 = 2.2m), identical facing (PI), identical action_state (Idle).
    for eng in [&mut eng_closing, &mut eng_stationary] {
        eng.state.players[def_r].x_m = 7.95;
        eng.state.players[def_r].y_m = 0.0;
        eng.state.players[def_r].vy_m_s = 0.0;
        eng.state.players[def_r].facing_rad = std::f64::consts::PI;
        eng.state.players[def_r].action_state = PlayerActionState::Idle;
    }

    // ONLY manipulated variable: closing velocity vx_m_s.
    eng_closing.state.players[def_r].vx_m_s = -4.6;
    eng_stationary.state.players[def_r].vx_m_s = 0.0;

    // 1. Direct check of pure shot window evaluator.
    let atk_k = DuelPlayerKinematics::from_state(
        &eng_closing.state.players[handler_r],
        &eng_closing.teams[0].players[0],
        &eng_closing.tunables,
        false,
    );
    let def_c_k = DuelPlayerKinematics::from_state(
        &eng_closing.state.players[def_r],
        &eng_closing.teams[1].players[0],
        &eng_closing.tunables,
        true,
    );
    let def_s_k = DuelPlayerKinematics::from_state(
        &eng_stationary.state.players[def_r],
        &eng_stationary.teams[1].players[0],
        &eng_stationary.tunables,
        true,
    );
    let win_c = evaluate_shot_window_at_release(&atk_k, Some(&def_c_k), 2.75, 3);
    let win_s = evaluate_shot_window_at_release(&atk_k, Some(&def_s_k), 2.75, 3);
    assert!(!win_c.shot_window_clear);
    assert!(win_s.shot_window_clear);
    assert!(
        win_c.projected_c_geom > win_s.projected_c_geom + 0.30,
        "closing velocity alone must elevate projected_c_geom: closing={:.3} vs stationary={:.3}",
        win_c.projected_c_geom,
        win_s.projected_c_geom
    );

    // 2. Full engine diagnostic check.
    let cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 5,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 16,
    };
    eng_closing.enable_decision_diagnostic(cfg.clone());
    eng_stationary.enable_decision_diagnostic(cfg);

    let mut sink_c = VecSimSink::default();
    let mut sink_s = VecSimSink::default();
    let mut cmds = Vec::new();
    let _ = step_with_batch_ai(&mut eng_closing, &mut sink_c, &mut cmds);
    let _ = step_with_batch_ai(&mut eng_stationary, &mut sink_s, &mut cmds);

    let rec_c = eng_closing
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("closing case must evaluate");
    let rec_s = eng_stationary
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("stationary case must evaluate");

    assert!(
        rec_c.perception.contest_at_release_cm + 70 < rec_s.perception.contest_at_release_cm,
        "closing defender must shrink contest_at_release_cm: closing={}cm vs stationary={}cm",
        rec_c.perception.contest_at_release_cm,
        rec_s.perception.contest_at_release_cm
    );
    assert!(!rec_c.perception.shot_window_clear);
    assert!(rec_s.perception.shot_window_clear);

    let shoot_c = find_candidate_score(&rec_c.opportunity.top_candidates, "Shoot")
        .expect("Shoot scored in closing");
    let shoot_s = find_candidate_score(&rec_s.opportunity.top_candidates, "Shoot")
        .expect("Shoot scored in stationary");
    assert!(
        shoot_c + 0.15 < shoot_s,
        "Shoot score must drop solely from closing velocity: closing={shoot_c:.3} vs stationary={shoot_s:.3}"
    );
}

/// Counterfactual 4: Pump fake duel — aggressive closeout vs sagging/drop defense,
/// plus full multi-tick causal loop:
/// 1) PumpFake executes against aggressive closeout -> defender bites (jump/recovery);
/// 2) While `pump_fake_ticks > 0`, 5-stage probe records `window_state == "pump_fake_active"`;
/// 3) Once `pump_fake_ticks == 0`, handler re-reads the baited defender, chooses a follow-up,
///    and cleanly resets `PlayerActionState::PumpFake` (never stuck in `PumpFake`).
#[test]
fn counterfactual_4_pump_fake_duel_aggressive_closeout_vs_sagging_drop() {
    let (_, mut eng_agg) = build_1v1_halfcourt_engine(123, Some(open_cadence_policies()));
    let (_, mut eng_sag) = build_1v1_halfcourt_engine(123, Some(open_cadence_policies()));

    let handler_r = usize::from(eng_agg.state.team_states[0].active_lineup_slots[0]);
    let def_r = usize::from(eng_agg.state.team_states[1].active_lineup_slots[0]);

    // A: Aggressive closeout (1.75m away, sprinting at -4.2 m/s).
    eng_agg.state.players[def_r].x_m = 7.25;
    eng_agg.state.players[def_r].vx_m_s = -4.2;
    eng_agg.state.players[def_r].facing_rad = std::f64::consts::PI;
    eng_agg.state.players[def_r].action_state = PlayerActionState::Closeout;

    // B: Conservative sagging / drop defense (2.6m away, stationary).
    eng_sag.state.players[def_r].x_m = 8.1;
    eng_sag.state.players[def_r].vx_m_s = 0.0;
    eng_sag.state.players[def_r].facing_rad = std::f64::consts::PI;
    eng_sag.state.players[def_r].action_state = PlayerActionState::Idle;

    // 1. Pure duel evaluator check.
    let atk_k = DuelPlayerKinematics::from_state(
        &eng_agg.state.players[handler_r],
        &eng_agg.teams[0].players[0],
        &eng_agg.tunables,
        false,
    );
    let def_agg_k = DuelPlayerKinematics::from_state(
        &eng_agg.state.players[def_r],
        &eng_agg.teams[1].players[0],
        &eng_agg.tunables,
        true,
    );
    let def_sag_k = DuelPlayerKinematics::from_state(
        &eng_sag.state.players[def_r],
        &eng_sag.teams[1].players[0],
        &eng_sag.tunables,
        true,
    );
    let win_agg = evaluate_shot_window_at_release(&atk_k, Some(&def_agg_k), 2.75, 3);
    let win_sag = evaluate_shot_window_at_release(&atk_k, Some(&def_sag_k), 2.75, 3);
    let pf_agg = evaluate_pump_fake_duel(
        7.2,
        90.0,
        88.0,
        4,
        100,
        false,
        &atk_k,
        Some(&def_agg_k),
        &win_agg,
        0.10,
    );
    let pf_sag = evaluate_pump_fake_duel(
        7.2,
        90.0,
        88.0,
        4,
        100,
        false,
        &atk_k,
        Some(&def_sag_k),
        &win_sag,
        0.10,
    );
    assert!(pf_agg.is_aggressive_closeout);
    assert!(!pf_sag.is_aggressive_closeout);
    assert!(pf_agg.duel_bonus > 0.25 && pf_sag.duel_bonus < -0.25);

    // 2. Full engine scoring comparison via probe.
    let cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 5,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 16,
    };
    eng_agg.enable_decision_diagnostic(cfg.clone());
    eng_sag.enable_decision_diagnostic(cfg);
    let mut sink_a = VecSimSink::default();
    let mut sink_s = VecSimSink::default();
    let mut cmds = Vec::new();
    let _ = step_with_batch_ai(&mut eng_agg, &mut sink_a, &mut cmds);
    let _ = step_with_batch_ai(&mut eng_sag, &mut sink_s, &mut cmds);

    let rec_a = eng_agg
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("agg evaluated");
    let rec_s = eng_sag
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("sag evaluated");

    let fake_a = find_candidate_score(&rec_a.opportunity.top_candidates, "PumpFake")
        .expect("PumpFake scored in agg");
    let fake_s = find_candidate_score(&rec_s.opportunity.top_candidates, "PumpFake")
        .expect("PumpFake scored in sag");
    let hold_s =
        find_candidate_score(&rec_s.opportunity.top_candidates, "Hold").expect("Hold scored");
    assert!(
        fake_a > fake_s + 0.45,
        "PumpFake must score far higher against aggressive closeout: agg={fake_a:.3} vs sag={fake_s:.3}"
    );
    assert!(
        fake_s < hold_s,
        "PumpFake must be suppressed below Hold against sagging defense: fake={fake_s:.3} vs hold={hold_s:.3}"
    );

    // 3. Multi-tick causal chain: PumpFake on tick 1 -> `pump_fake_active` probe on mid-fake ticks ->
    // post-fake re-read once `pump_fake_ticks == 0` -> clean state reset out of `PlayerActionState::PumpFake`.
    let (_, mut eng_fake) = build_1v1_halfcourt_engine(
        123,
        Some(forced_first_tick_action_policies(CandidateAction::PumpFake)),
    );
    let (_, mut eng_hold) = build_1v1_halfcourt_engine(
        123,
        Some(forced_first_tick_action_policies(CandidateAction::Hold)),
    );
    for eng in [&mut eng_fake, &mut eng_hold] {
        eng.state.players[def_r].x_m = 7.35;
        eng.state.players[def_r].vx_m_s = -4.2;
        eng.state.players[def_r].facing_rad = std::f64::consts::PI;
        eng.state.players[def_r].action_state = PlayerActionState::Closeout;
    }
    eng_fake.enable_decision_diagnostic(DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 12,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 8,
    });
    let mut sink_f = VecSimSink::default();
    let mut sink_h = VecSimSink::default();

    // Tick 1: PumpFake executes and baits defender.
    let _ = step_with_batch_ai(&mut eng_fake, &mut sink_f, &mut cmds);
    let _ = step_with_batch_ai(&mut eng_hold, &mut sink_h, &mut cmds);
    let def_after_fake = &eng_fake.state.players[def_r];
    let def_after_hold = &eng_hold.state.players[def_r];
    let baited = def_after_fake.action_state == PlayerActionState::ContestJump
        || def_after_fake.vz_m_s > 0.5
        || def_after_fake.z_m > 0.02
        || def_after_fake.contact_recovery_ticks > def_after_hold.contact_recovery_ticks;
    assert!(
        baited,
        "aggressive closeout defender must bite (jump or hard-brake recovery) on PumpFake: state={:?} z={:.2} vz={:.2} rec={} vs hold_rec={}",
        def_after_fake.action_state,
        def_after_fake.z_m,
        def_after_fake.vz_m_s,
        def_after_fake.contact_recovery_ticks,
        def_after_hold.contact_recovery_ticks
    );

    // Advance past `pump_fake_ticks == 0` so handler re-reads and transitions out of PumpFake.
    for _ in 0..8 {
        let _ = step_with_batch_ai(&mut eng_fake, &mut sink_f, &mut cmds);
    }

    let recs = eng_fake.diagnostic_records();
    assert!(
        recs.iter().any(|r| r.decision.window_state == "pump_fake_active" && r.intent.pump_fake_active),
        "5-stage probe must record pump_fake_active early-return ticks while pump_fake_ticks > 0"
    );
    let eval_count = recs
        .iter()
        .filter(|r| r.decision.window_state == "evaluated")
        .count();
    assert!(
        eval_count >= 2,
        "handler must perform a post-fake re-read once pump_fake_ticks reaches 0 (eval_count={eval_count}, states={:?}, phase={:?}, pf_ticks={})",
        recs.iter().map(|r| (r.tick, r.decision.window_state.as_str(), r.decision.chosen_action.as_deref(), r.intent.action_state.as_str())).collect::<Vec<_>>(),
        eng_fake.state.game_phase,
        eng_fake.state.players[handler_r].pump_fake_ticks
    );
    assert_ne!(
        eng_fake.state.players[handler_r].action_state,
        PlayerActionState::PumpFake,
        "handler must cleanly exit PlayerActionState::PumpFake after post-fake re-read"
    );
}

/// Counterfactual 5: Determinism, zero probe side effects (bit-identical `rolling_hash`),
/// and dual backward compatibility with BOTH legacy `INT1` snapshots & `HSC3 v5` checkpoints.
#[test]
fn counterfactual_5_determinism_probe_zero_side_effect_and_checkpoint_compat() {
    let mut spec = common::make_init_spec(2026);
    spec.state_hash_mode = StateHashMode::PerTickRolling;

    let mut sink_off = VecSimSink::default();
    let mut sink_on = VecSimSink::default();
    let mut eng_off = SimulationEngine::new(&spec, &mut sink_off).unwrap();
    let mut eng_on = SimulationEngine::new(&spec, &mut sink_on).unwrap();
    eng_on.enable_decision_diagnostic(DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 250,
        player_roster_idx: None,
        max_candidates: 5,
    });

    let mut boundary = ReplayBoundary::opening(&eng_off.state).unwrap();
    let mut captured_slice: Option<Vec<u8>> = None;
    let mut cmds_off = Vec::new();
    let mut cmds_on = Vec::new();
    for _ in 0..250 {
        let st_off = step_with_batch_ai(&mut eng_off, &mut sink_off, &mut cmds_off);
        let st_on = step_with_batch_ai(&mut eng_on, &mut sink_on, &mut cmds_on);
        assert_eq!(st_off, st_on);
        if let Ok(Some((next_b, _))) = boundary.observe_step(st_off, &eng_off.state) {
            boundary = next_b;
            if captured_slice.is_none() {
                if let Ok(sc) = eng_off.capture_slice_checkpoint(boundary) {
                    captured_slice = Some(sc.encode().expect("encode current HSC3 v6"));
                }
            }
        }
        if matches!(st_off, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    assert_eq!(
        eng_off.last_hashes.2, eng_on.last_hashes.2,
        "enabling Phase 2 diagnostic probe must leave rolling_hash bit-for-bit identical"
    );
    let recs = eng_on.diagnostic_records();
    assert!(!recs.is_empty(), "diagnostic probe must capture records");
    assert!(
        recs.iter().any(|r| r.perception.drive_delta_t_ms != 0),
        "probe must populate non-trivial drive_delta_t_ms"
    );
    assert!(
        recs.iter().any(|r| r.perception.contest_at_release_cm > 0),
        "probe must populate contest_at_release_cm"
    );

    // 1. Current checkpoint roundtrip & bit-exact resume.
    let snap = eng_off.capture_checkpoint_snapshot();
    let bytes = snap.try_to_canonical_le_bytes().unwrap();
    let decoded = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&bytes).unwrap();
    assert_eq!(snap, decoded);

    let slice_bytes = captured_slice.expect("must capture HSC3 v6 slice checkpoint during run");
    assert_eq!(
        u16::from_le_bytes([slice_bytes[4], slice_bytes[5]]),
        6,
        "current SliceCheckpointV3 must emit HSC3 version 6"
    );
    let decoded_slice = SliceCheckpointV3::decode(&slice_bytes).expect("decode current HSC3 v6");

    let mut sink_restored = NullSimSink;
    let mut restored =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded, &mut sink_restored).unwrap();
    for _ in 0..20 {
        let _ = step_with_batch_ai(&mut eng_off, &mut sink_off, &mut cmds_off);
        let _ = step_with_batch_ai(&mut restored, &mut sink_restored, &mut cmds_on);
    }
    assert_eq!(
        restored.last_hashes, eng_off.last_hashes,
        "checkpoint round-trip must preserve bit-for-bit determinism"
    );

    // 2a. Legacy INT1 snapshot backward-compatibility check.
    let base_no_intent = EngineCheckpointSnapshotV2 {
        intent: None,
        ..eng_off.capture_checkpoint_snapshot()
    };
    let mut legacy_int1_bytes = base_no_intent.try_to_canonical_le_bytes().unwrap();
    legacy_int1_bytes.extend_from_slice(INTENT_STATE_V1_TAG);
    eng_off.intent.write_v1_canonical_le(&mut legacy_int1_bytes);
    let decoded_int1 = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&legacy_int1_bytes)
        .expect("legacy INT1 snapshot must decode cleanly");
    assert!(decoded_int1.intent.is_some());

    // 2b. Legacy HSC3 v5 SliceCheckpointV3 backward-compatibility check.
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
