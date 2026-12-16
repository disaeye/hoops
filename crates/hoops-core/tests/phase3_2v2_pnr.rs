//! G2 paired A/B counterfactual, public information boundary, determinism & compatibility tests
//! for Phase 3: 2v2 Pick-and-Roll (screen blocking-normal geometry, Over/Under chase routing,
//! Drop vs Hedge/Blitz short-roll pocket pass, Switch mismatch recognition & hard public
//! information boundary, plus 5-stage diagnostic probe and INT1/HSC3 v5/v6 compatibility).

mod common;

use hoops_core::config_ir::AttrIdx;
use hoops_core::execution_hooks::{self, DecisionPoint, MatchPolicies, PolicyRegistry, TeamSide};
use hoops_core::intent_state::PlayStatus;
use hoops_core::slice::ReplayBoundary;
use hoops_core::tactics::{
    compute_ball_screen_geometry, compute_screener_release_target, CandidateAction,
    ObservedPnrCoverage, ScreenerReleaseKind,
};
use hoops_core::wire_schema_v1::intent_state::INTENT_STATE_V1_TAG;
use hoops_core::{
    step_with_batch_ai, BallState, CommandPayload, CommandPhase, CommandSide,
    DecisionDiagnosticConfig, DribbleStatus, IngressCommand, PatchField, PlayerCoachCommand,
    EngineCheckpointSnapshotV2, GamePhase, MatchInitSpecV2, NullSimSink, PlayerActionState,
    PnrCoverageKind, SimulationEngine, SliceCheckpointV3, StateHashMode, StepStatus, VecSimSink,
};

fn build_2v2_pnr_engine(
    seed: u64,
    policies: Option<MatchPolicies>,
) -> (MatchInitSpecV2, SimulationEngine) {
    build_2v2_pnr_engine_with_def_cov(seed, policies, None)
}

fn build_2v2_pnr_engine_with_def_cov(
    seed: u64,
    policies: Option<MatchPolicies>,
    def_cov: Option<PnrCoverageKind>,
) -> (MatchInitSpecV2, SimulationEngine) {
    let mut spec = common::make_init_spec(seed);
    if let Some(pb) = spec.playbooks.first_mut() {
        if let Some(ph) = pb.phases.first_mut() {
            // Role 4 sets ball screen (action kind 2 = SetScreen) for role 0.
            ph.actions[4].0 = 2;
            ph.actions[4].2 = 0;
        }
    }
    if let Some(cov) = def_cov {
        for d in &mut spec.defenses {
            for rule in &mut d.pnr_rules {
                rule.coverage = cov;
            }
            d.switch_max_height_diff_cm = match cov {
                PnrCoverageKind::Switch => 40.0,
                PnrCoverageKind::Drop => 0.0,
                _ => 12.0,
            };
        }
    }
    spec.state_hash_mode = StateHashMode::PerTickRolling;

    // Slot 0: agile small guard ball handler with strong 3PT, mid-range, passing & ball-handle.
    {
        let p0 = &mut spec.home_team.players[0];
        p0.physical.height_cm = 190.0;
        p0.attributes[AttrIdx::ThreePoint] = 92;
        p0.attributes[AttrIdx::MidRange] = 88;
        p0.attributes[AttrIdx::BallHandle] = 90;
        p0.attributes[AttrIdx::TopSpeed] = 91;
        p0.attributes[AttrIdx::Acceleration] = 90;
        p0.attributes[AttrIdx::LateralAgility] = 90;
        p0.attributes[AttrIdx::PassAccuracy] = 90;
        p0.attributes[AttrIdx::ShotSelectionIq] = 88;
    }
    // Slot 4: big screener / roller.
    {
        let p4 = &mut spec.home_team.players[4];
        p4.physical.height_cm = 212.0;
        p4.attributes[AttrIdx::ScreenSetting] = 88;
                p4.attributes[AttrIdx::Strength] = 88;
        p4.attributes[AttrIdx::TopSpeed] = 70;
        p4.attributes[AttrIdx::ThreePoint] = 52;
        p4.attributes[AttrIdx::MidRange] = 72;
    }
    // Away slot 0: agile guard defender; Away slot 4: slower 213cm big defender.
    {
        let d0 = &mut spec.away_team.players[0];
        d0.physical.height_cm = 191.0;
        d0.attributes[AttrIdx::TopSpeed] = 87;
        d0.attributes[AttrIdx::LateralAgility] = 86;
        d0.attributes[AttrIdx::PerimeterDefense] = 82;
    }
    {
        let d4 = &mut spec.away_team.players[4];
        d4.physical.height_cm = 213.0;
        d4.attributes[AttrIdx::TopSpeed] = 62;
        d4.attributes[AttrIdx::LateralAgility] = 58;
        d4.attributes[AttrIdx::InteriorDefense] = 85;
    }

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
    hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 6000, Some(100));
    engine.state.transition_window_ds[0] = 0;
    engine.intent.play_status[0] = PlayStatus::Executing;
    if let Some(pb) = spec.playbooks.first() {
        engine.state.active_play_id[0] = pb.play_id;
        engine.state.play_phase_idx[0] = 0;
    }

    // Q1 Home attacks +x (rim at ~+12.75m). Put spacing teammates wide in corners/wings so 2v2 PnR is clean.
    let off_pos = [
        (5.6, 0.0),   // slot 0: ball handler
        (11.6, -6.8), // slot 1: weak corner
        (11.6, 6.8),  // slot 2: strong corner
        (6.8, -6.4),  // slot 3: opposite wing
        (6.9, 0.7),   // slot 4: ball screener
    ];
    let def_pos = [
        (6.9, 0.0),   // away slot 0: chase defender
        (11.4, -5.8), // away slot 1
        (11.4, 5.8),  // away slot 2
        (7.8, -5.6),  // away slot 3
        (10.0, 0.5),  // away slot 4: big defender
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
    let screener_r = usize::from(engine.state.team_states[0].active_lineup_slots[4]);
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.position_m = [5.6, 0.0, 1.1];
    engine.state.players[handler_r].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    engine.state.players[handler_r].action_state = PlayerActionState::Idle;
    engine.state.players[handler_r].feet_set_ticks = 4;

    engine.state.players[screener_r].action_state = PlayerActionState::SetScreen;
    engine.state.players[screener_r].feet_set_ticks = 6;
    engine.state.screen_ready_ticks[0] = 4;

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

fn force_drive_policies(corridor: u8) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<execution_hooks::OnBallCadence, _>("always_open", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<execution_hooks::OnBallAction, _>("force_drive", move |req, _| {
            if let Some(&act) = req.candidates.iter().find(|&&c| {
                matches!(c, CandidateAction::Drive { corridor: cc } if cc == corridor)
            }) {
                return Ok(Some(act));
            }
            if let Some(&act) = req
                .candidates
                .iter()
                .find(|&&c| matches!(c, CandidateAction::Drive { .. }))
            {
                return Ok(Some(act));
            }
            Ok(req.candidates.first().copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "always_open")
        .unwrap();
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallAction::ID, "force_drive")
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

fn find_pass_to_slot_score(
    candidates: &[hoops_core::DiagnosticCandidateScore],
    slot: u8,
) -> Option<f64> {
    let needle = format!("Pass(slot={slot}");
    candidates
        .iter()
        .filter(|c| c.action.starts_with(&needle))
        .map(|c| c.score)
        .fold(None, |acc, s| Some(acc.map_or(s, |a: f64| a.max(s))))
}

/// Counterfactual 1: Blocking-normal aligned screen vs skewed/off-line invalid screen
/// (same seed, same handler & defenders) -> aligned screen achieves much higher `angle_quality`,
/// triggers physical screen contact / chase-nav drag in multi-tick simulation, and produces
/// greater handler-to-chase separation & penetration toward the rim.
#[test]
fn counterfactual_1_screen_angle_blocking_normal_vs_skewed() {
    let (_, mut eng_good) = build_2v2_pnr_engine(42, Some(force_drive_policies(0)));
    let (_, mut eng_bad) = build_2v2_pnr_engine(42, Some(force_drive_policies(0)));

    let handler_r = usize::from(eng_good.state.team_states[0].active_lineup_slots[0]);
    let screener_r = usize::from(eng_good.state.team_states[0].active_lineup_slots[4]);
    let chase_r = usize::from(eng_good.state.team_states[1].active_lineup_slots[0]);

    let rim = eng_good.geom.rim_xy(1.0);
    let handler_xy = (5.6, 0.0);
    let chase_xy = (6.9, 0.0);
    let ideal = compute_ball_screen_geometry(handler_xy, (6.9, 0.7), 0.0, chase_xy, rim, 1.0);

    // Case A: Screener planted at the exact blocking-normal anchor & facing blocking normal.
    let good_anchor = ideal.anchor_xy;
    eng_good.state.players[screener_r].x_m = good_anchor.0;
    eng_good.state.players[screener_r].y_m = good_anchor.1;
    eng_good.state.players[screener_r].facing_rad = ideal.ideal_facing_rad;
    eng_good.state.players[handler_r].x_m = handler_xy.0;
    eng_good.state.players[handler_r].y_m = handler_xy.1;
    eng_good.state.players[chase_r].x_m = chase_xy.0;
    eng_good.state.players[chase_r].y_m = chase_xy.1;

    // Case B: Screener planted skewed/off-line far below the chase vector (does not block chase path).
    let bad_anchor = (6.3, -2.4);
    eng_bad.state.players[screener_r].x_m = bad_anchor.0;
    eng_bad.state.players[screener_r].y_m = bad_anchor.1;
    eng_bad.state.players[screener_r].facing_rad = -std::f64::consts::FRAC_PI_2;
    eng_bad.state.players[handler_r].x_m = handler_xy.0;
    eng_bad.state.players[handler_r].y_m = handler_xy.1;
    eng_bad.state.players[chase_r].x_m = chase_xy.0;
    eng_bad.state.players[chase_r].y_m = chase_xy.1;

    let geom_good = compute_ball_screen_geometry(
        handler_xy,
        good_anchor,
        ideal.ideal_facing_rad,
        chase_xy,
        rim,
        1.0,
    );
    let geom_bad = compute_ball_screen_geometry(
        handler_xy,
        bad_anchor,
        -std::f64::consts::FRAC_PI_2,
        chase_xy,
        rim,
        1.0,
    );
    assert!(
        geom_good.angle_quality > 0.75,
        "blocking-normal screen must have high angle_quality, got {:.3}",
        geom_good.angle_quality
    );
    assert!(
        geom_bad.angle_quality < 0.25,
        "skewed off-line screen must have low angle_quality, got {:.3}",
        geom_bad.angle_quality
    );

    let cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 15,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 12,
    };
    eng_good.enable_decision_diagnostic(cfg.clone());
    eng_bad.enable_decision_diagnostic(cfg);

    let mut sink_g = VecSimSink::default();
    let mut sink_b = VecSimSink::default();
    let mut cmds = Vec::new();
    let mut max_contact_good: u8 = 0;
    let mut max_contact_bad: u8 = 0;
    let mut max_sep_good: f64 = 0.0;
    let mut max_sep_bad: f64 = 0.0;

    for _ in 0..10 {
        let _ = step_with_batch_ai(&mut eng_good, &mut sink_g, &mut cmds);
        let _ = step_with_batch_ai(&mut eng_bad, &mut sink_b, &mut cmds);
        max_contact_good =
            max_contact_good.max(eng_good.state.players[chase_r].contact_recovery_ticks);
        max_contact_bad =
            max_contact_bad.max(eng_bad.state.players[chase_r].contact_recovery_ticks);
        let sep_g = libm::hypot(
            eng_good.state.players[handler_r].x_m - eng_good.state.players[chase_r].x_m,
            eng_good.state.players[handler_r].y_m - eng_good.state.players[chase_r].y_m,
        );
        let sep_b = libm::hypot(
            eng_bad.state.players[handler_r].x_m - eng_bad.state.players[chase_r].x_m,
            eng_bad.state.players[handler_r].y_m - eng_bad.state.players[chase_r].y_m,
        );
        max_sep_good = max_sep_good.max(sep_g);
        max_sep_bad = max_sep_bad.max(sep_b);
    }

    let rec_g = eng_good
        .diagnostic_records()
        .first()
        .expect("good screen must emit diagnostic record");
    let rec_b = eng_bad
        .diagnostic_records()
        .first()
        .expect("bad screen must emit diagnostic record");
    assert!(
        rec_g.perception.pnr_screen_angle_quality > rec_b.perception.pnr_screen_angle_quality + 0.40,
        "diagnostic probe must reflect higher screen_angle_quality: good={:.3} vs bad={:.3}",
        rec_g.perception.pnr_screen_angle_quality,
        rec_b.perception.pnr_screen_angle_quality
    );
    assert!(
        max_contact_good > max_contact_bad || max_sep_good > max_sep_bad + 0.12,
        "aligned screen must either induce greater chase contact recovery (good={max_contact_good} vs bad={max_contact_bad}) or larger handler separation (good={max_sep_good:.3}m vs bad={max_sep_bad:.3}m)"
    );
}

/// Counterfactual 2: Under vs Over/Tight chase defender (same seed, handler & screener) ->
/// offense observes `Under` solely from public positions, opens the pull-up shot window,
/// and raises pull-up `Shoot` score significantly above the Over/Tight case.
#[test]
fn counterfactual_2_under_vs_over_chase_pullup_emergence() {
    let (_, mut eng_under) = build_2v2_pnr_engine(77, Some(open_cadence_policies()));
    let (_, mut eng_over) = build_2v2_pnr_engine(77, Some(open_cadence_policies()));

    let handler_r = usize::from(eng_under.state.team_states[0].active_lineup_slots[0]);
    let screener_r = usize::from(eng_under.state.team_states[0].active_lineup_slots[4]);
    let chase_r = usize::from(eng_under.state.team_states[1].active_lineup_slots[0]);
    let big_r = usize::from(eng_under.state.team_states[1].active_lineup_slots[4]);

    // Position handler just beyond the 3PT arc at (5.2, 0.0), screener planted at (6.5, 0.7).
    for eng in [&mut eng_under, &mut eng_over] {
        eng.state.players[handler_r].x_m = 5.2;
        eng.state.players[handler_r].y_m = 0.0;
        eng.state.ball.position_m = [5.2, 0.0, 1.1];
        eng.state.players[screener_r].x_m = 6.5;
        eng.state.players[screener_r].y_m = 0.7;
        eng.state.players[big_r].x_m = 10.4;
        eng.state.players[big_r].y_m = 0.4;
    }

    // Case A (Under): chase defender ducks underneath the screen toward the rim, leaving shooting room above.
    eng_under.state.players[chase_r].x_m = 7.25;
    eng_under.state.players[chase_r].y_m = 0.15;
    eng_under.state.players[chase_r].vx_m_s = 1.6;
    eng_under.state.players[chase_r].vy_m_s = 0.0;

    // Case B (Over / Tight): chase defender fights tightly over the top of the screen contesting pull-up.
    eng_over.state.players[chase_r].x_m = 6.25;
    eng_over.state.players[chase_r].y_m = 0.05;
    eng_over.state.players[chase_r].vx_m_s = -0.5;
    eng_over.state.players[chase_r].vy_m_s = 0.0;

    let cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 12,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 16,
    };
    eng_under.enable_decision_diagnostic(cfg.clone());
    eng_over.enable_decision_diagnostic(cfg);

    let mut sink_u = VecSimSink::default();
    let mut sink_o = VecSimSink::default();
    let mut cmds = Vec::new();
    for _ in 0..10 {
        let _ = step_with_batch_ai(&mut eng_under, &mut sink_u, &mut cmds);
        let _ = step_with_batch_ai(&mut eng_over, &mut sink_o, &mut cmds);
    }

    let rec_u = eng_under
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("Under case must evaluate handler");
    let rec_o = eng_over
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("Over case must evaluate handler");

    assert_eq!(
        rec_u.perception.observed_pnr_coverage, "under",
        "chase ducking underneath screen must be observed as 'under'"
    );
    assert_ne!(
        rec_o.perception.observed_pnr_coverage, "under",
        "tight over-the-top chase must not be observed as 'under', got {}",
        rec_o.perception.observed_pnr_coverage
    );
    assert!(
        rec_u.perception.shot_window_clear,
        "Under coverage must leave a clear pull-up shot window"
    );

    let shoot_u = find_candidate_score(&rec_u.opportunity.top_candidates, "Shoot")
        .expect("Under case must score Shoot");
    let shoot_o = find_candidate_score(&rec_o.opportunity.top_candidates, "Shoot")
        .expect("Over case must score Shoot");
    assert!(
        shoot_u > shoot_o + 0.25,
        "Under coverage must significantly boost pull-up Shoot score: under={shoot_u:.3} vs over={shoot_o:.3}"
    );

    // Multi-tick end-to-end execution check: Under triggers pull-up Shoot while Over pivots away
    // from a contested pull-up toward Drive/Pass.
    let under_shot = eng_under.diagnostic_records().iter().any(|r| {
        r.decision
            .chosen_action
            .as_deref()
            .is_some_and(|a| a.starts_with("Shoot"))
    });
    let over_chose_drive_or_pass = eng_over.diagnostic_records().iter().any(|r| {
        r.decision
            .chosen_action
            .as_deref()
            .is_some_and(|a| a.starts_with("Drive") || a.starts_with("Pass"))
    });
    assert!(
        under_shot,
        "Under multi-tick rollout must trigger pull-up Shoot; actions={:?}",
        eng_under
            .diagnostic_records()
            .iter()
            .filter_map(|r| r.decision.chosen_action.as_deref())
            .collect::<Vec<_>>()
    );
    assert!(
        over_chose_drive_or_pass
            || !rec_o
                .decision
                .chosen_action
                .as_deref()
                .is_some_and(|a| a.starts_with("Shoot")),
        "Over/Tight multi-tick rollout must shift away from contested pull-up toward Drive/Pass; actions={:?}",
        eng_over
            .diagnostic_records()
            .iter()
            .filter_map(|r| r.decision.chosen_action.as_deref())
            .collect::<Vec<_>>()
    );
}

/// Counterfactual 3: Drop vs Hedge/Blitz big positioning ->
/// Drop is observed as `drop` and favors handler pull-up/floater/drive, whereas Hedge/Blitz
/// is observed as `hedge_or_blitz`, significantly boosts pocket `Pass` to the screener, and
/// drives the screener into the short-roll pocket window (while Drop stretch bigs pop out).
#[test]
fn counterfactual_3_drop_vs_hedge_blitz_short_roll_pocket_pass() {
    let (_, mut eng_drop) = build_2v2_pnr_engine(108, Some(open_cadence_policies()));
    let (_, mut eng_hedge) = build_2v2_pnr_engine(108, Some(open_cadence_policies()));

    let handler_r = usize::from(eng_drop.state.team_states[0].active_lineup_slots[0]);
    let screener_r = usize::from(eng_drop.state.team_states[0].active_lineup_slots[4]);
    let chase_r = usize::from(eng_drop.state.team_states[1].active_lineup_slots[0]);
    let big_r = usize::from(eng_drop.state.team_states[1].active_lineup_slots[4]);

    for eng in [&mut eng_drop, &mut eng_hedge] {
        eng.state.players[handler_r].x_m = 6.2;
        eng.state.players[handler_r].y_m = 0.0;
        eng.state.ball.position_m = [6.2, 0.0, 1.1];
        eng.state.players[screener_r].x_m = 7.4;
        eng.state.players[screener_r].y_m = 0.85;
        eng.state.players[chase_r].x_m = 7.25;
        eng.state.players[chase_r].y_m = -0.05;
    }

    // Case A (Drop): big sags deep in paint at (10.3, 0.4).
    eng_drop.state.players[big_r].x_m = 10.3;
    eng_drop.state.players[big_r].y_m = 0.4;

    // Case B (Hedge/Blitz): big steps high to screen level at (7.15, 1.15) pressuring the handler.
    eng_hedge.state.players[big_r].x_m = 7.15;
    eng_hedge.state.players[big_r].y_m = 1.15;
    eng_hedge.state.players[big_r].vx_m_s = -1.2;

    let cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 5,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 16,
    };
    eng_drop.enable_decision_diagnostic(cfg.clone());
    eng_hedge.enable_decision_diagnostic(cfg);

    let mut sink_d = VecSimSink::default();
    let mut sink_h = VecSimSink::default();
    let mut cmds = Vec::new();
    let _ = step_with_batch_ai(&mut eng_drop, &mut sink_d, &mut cmds);
    let _ = step_with_batch_ai(&mut eng_hedge, &mut sink_h, &mut cmds);

    let rec_d = eng_drop
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("Drop case must evaluate handler");
    let rec_h = eng_hedge
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("Hedge case must evaluate handler");

    assert_eq!(
        rec_d.perception.observed_pnr_coverage, "drop",
        "deep paint big must be observed as 'drop'"
    );
    assert_eq!(
        rec_h.perception.observed_pnr_coverage, "hedge_or_blitz",
        "high-showing big at screen level must be observed as 'hedge_or_blitz'"
    );

    let pass_scr_d = find_pass_to_slot_score(&rec_d.opportunity.top_candidates, 4)
        .expect("Drop case must score Pass to screener slot 4");
    let pass_scr_h = find_pass_to_slot_score(&rec_h.opportunity.top_candidates, 4)
        .expect("Hedge case must score Pass to screener slot 4");
    assert!(
        pass_scr_h > pass_scr_d + 0.15,
        "Hedge/Blitz must significantly raise pocket Pass score to screener: hedge={pass_scr_h:.3} vs drop={pass_scr_d:.3}"
    );

    // Verify screener release target under Hedge/Blitz moves into the short-roll pocket,
    // whereas under Drop a stretch big pops above the arc.
    let rim = eng_hedge.geom.rim_xy(1.0);
    let (short_kind, short_roll_xy, _) = compute_screener_release_target(
        ObservedPnrCoverage::HedgeOrBlitz,
        (7.4, 0.85),
        (6.2, 0.0),
        rim,
        1.0,
        52,
        0.75,
        false,
        0.0,
    );
    let (pop_kind, drop_pop_xy, _) = compute_screener_release_target(
        ObservedPnrCoverage::Drop,
        (7.4, 0.85),
        (6.2, 0.0),
        rim,
        1.0,
        84,
        0.35,
        true,
        0.0,
    );
    assert_eq!(short_kind, ScreenerReleaseKind::ShortRoll);
    assert_eq!(pop_kind, ScreenerReleaseKind::PopOut);
    assert!(
        short_roll_xy.0 > 7.4 + 0.5 && short_roll_xy.0 < rim.0 - 2.5,
        "Hedge/Blitz short-roll target must step into the mid-lane pocket, got {:?}",
        short_roll_xy
    );
    assert!(
        drop_pop_xy.0 < short_roll_xy.0 - 1.5,
        "Drop stretch-big pop target must space behind arc compared to short-roll pocket: pop={:?} vs short_roll={:?}",
        drop_pop_xy,
        short_roll_xy
    );

    // Multi-tick end-to-end rollout: advance screener into RollToRim (action kind 3) under
    // Hedge/Blitz vs Drop and verify (a) positive `pnr_roller_advantage_cm` once roller slips
    // past the hedging big, (b) screener actually displaces toward the short-roll pocket in the
    // full engine, and (c) handler exhibits stronger Pass-to-screener tendency under Hedge/Blitz.
    let (_, mut eng_roll_hedge) =
        build_2v2_pnr_engine_with_def_cov(108, Some(open_cadence_policies()), Some(PnrCoverageKind::Blitz));
    let (_, mut eng_roll_drop) =
        build_2v2_pnr_engine_with_def_cov(108, Some(open_cadence_policies()), Some(PnrCoverageKind::Drop));
    for eng in [&mut eng_roll_hedge, &mut eng_roll_drop] {
        if let Some(pb) = eng.playbooks.first_mut() {
            if let Some(ph) = pb.phases.first_mut() {
                ph.actions[4].0 = 3; // RollToRim
            }
        }
        eng.state.players[handler_r].x_m = 6.2;
        eng.state.players[handler_r].y_m = 0.0;
        eng.state.ball.position_m = [6.2, 0.0, 1.1];
        eng.state.players[screener_r].x_m = 8.3;
        eng.state.players[screener_r].y_m = 0.55;
        eng.state.players[screener_r].action_state = PlayerActionState::Idle;
        eng.state.players[chase_r].x_m = 7.15;
        eng.state.players[chase_r].y_m = -0.05;
        eng.state.screen_ready_ticks[0] = 4;
    }
    // Hedge/Blitz big high near handler at (7.05, 1.05) -> roller at (8.3, 0.55) is wide open in short-roll pocket.
    eng_roll_hedge.state.players[big_r].x_m = 7.05;
    eng_roll_hedge.state.players[big_r].y_m = 1.05;
    eng_roll_hedge.state.players[big_r].vx_m_s = -1.0;
    // Drop big sagging deep near roller/rim at (9.5, 0.45) -> roller has less separation.
    eng_roll_drop.state.players[big_r].x_m = 9.5;
    eng_roll_drop.state.players[big_r].y_m = 0.45;

    let roll_cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 12,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 16,
    };
    eng_roll_hedge.enable_decision_diagnostic(roll_cfg.clone());
    eng_roll_drop.enable_decision_diagnostic(roll_cfg);
    let scr_x0 = eng_roll_hedge.state.players[screener_r].x_m;
    let mut max_scr_x = scr_x0;
    let mut s_rh = VecSimSink::default();
    let mut s_rd = VecSimSink::default();
    for _ in 0..8 {
        let _ = step_with_batch_ai(&mut eng_roll_hedge, &mut s_rh, &mut cmds);
        let _ = step_with_batch_ai(&mut eng_roll_drop, &mut s_rd, &mut cmds);
        max_scr_x = max_scr_x.max(eng_roll_hedge.state.players[screener_r].x_m);
    }
    let rec_rh = eng_roll_hedge
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("short-roll Hedge case must evaluate handler");
    let rec_rd = eng_roll_drop
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("short-roll Drop case must evaluate handler");
    assert!(
        rec_rh.perception.pnr_roller_advantage_cm > rec_rd.perception.pnr_roller_advantage_cm,
        "Hedge/Blitz short-roll must yield larger pnr_roller_advantage_cm: hedge={}cm vs drop={}cm",
        rec_rh.perception.pnr_roller_advantage_cm,
        rec_rd.perception.pnr_roller_advantage_cm
    );
    assert!(
        max_scr_x > scr_x0 + 0.15,
        "screener must advance toward the short-roll pocket during multi-tick rollout: start={scr_x0:.2}m max={max_scr_x:.2}m"
    );
    let hedge_pass_score = find_pass_to_slot_score(&rec_rh.opportunity.top_candidates, 4)
        .expect("short-roll Hedge must score Pass(slot=4)");
    let drop_pass_score = find_pass_to_slot_score(&rec_rd.opportunity.top_candidates, 4)
        .expect("short-roll Drop must score Pass(slot=4)");
    assert!(
        hedge_pass_score > drop_pass_score + 0.20,
        "short-roll pocket Pass score must be much higher under Hedge/Blitz: hedge={hedge_pass_score:.3} vs drop={drop_pass_score:.3}"
    );
}

/// Counterfactual 4: Switch mismatch recognition (small-on-big blow-by) + HARD public information
/// boundary proof: mutating private `defense_plans` without changing any public court state MUST
/// leave offensive `observed_pnr_coverage`, candidate scores, and chosen action 100% bit-identical.
#[test]
fn counterfactual_4_switch_mismatch_and_public_information_boundary() {
    // --- Part A: Switch mismatch vs original guard matchup (same coordinates, swapped defenders) ---
    let (_, mut eng_switch) = build_2v2_pnr_engine(303, Some(open_cadence_policies()));
    let (_, mut eng_noswitch) = build_2v2_pnr_engine(303, Some(open_cadence_policies()));

    let handler_r = usize::from(eng_switch.state.team_states[0].active_lineup_slots[0]);
    let screener_r = usize::from(eng_switch.state.team_states[0].active_lineup_slots[4]);
    let guard_def_r = usize::from(eng_switch.state.team_states[1].active_lineup_slots[0]);
    let big_def_r = usize::from(eng_switch.state.team_states[1].active_lineup_slots[4]);

    for eng in [&mut eng_switch, &mut eng_noswitch] {
        eng.state.players[handler_r].x_m = 6.0;
        eng.state.players[handler_r].y_m = 0.0;
        eng.state.ball.position_m = [6.0, 0.0, 1.1];
        eng.state.players[screener_r].x_m = 7.2;
        eng.state.players[screener_r].y_m = 0.7;
    }

    // Case A (Switched): slow 213cm big defender guards handler at (7.1, 0.1); guard defender guards screener at (7.6, 0.9).
    eng_switch.state.players[big_def_r].x_m = 7.1;
    eng_switch.state.players[big_def_r].y_m = 0.1;
    eng_switch.state.players[guard_def_r].x_m = 7.6;
    eng_switch.state.players[guard_def_r].y_m = 0.9;

    // Case B (No switch): exact same two defensive spots, but agile 191cm guard is on handler and big is on screener.
    eng_noswitch.state.players[guard_def_r].x_m = 7.1;
    eng_noswitch.state.players[guard_def_r].y_m = 0.1;
    eng_noswitch.state.players[big_def_r].x_m = 7.6;
    eng_noswitch.state.players[big_def_r].y_m = 0.9;

    let cfg = DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 4,
        player_roster_idx: Some(handler_r as u8),
        max_candidates: 16,
    };
    eng_switch.enable_decision_diagnostic(cfg.clone());
    eng_noswitch.enable_decision_diagnostic(cfg);

    let mut sink_s = VecSimSink::default();
    let mut sink_n = VecSimSink::default();
    let mut cmds = Vec::new();
    let _ = step_with_batch_ai(&mut eng_switch, &mut sink_s, &mut cmds);
    let _ = step_with_batch_ai(&mut eng_noswitch, &mut sink_n, &mut cmds);

    let rec_s = eng_switch
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("Switch case must evaluate handler");
    let rec_n = eng_noswitch
        .diagnostic_records()
        .iter()
        .find(|r| r.decision.window_state == "evaluated")
        .expect("No-switch case must evaluate handler");

    assert_eq!(
        rec_s.perception.observed_pnr_coverage, "switch",
        "big guarding small handler with guard on screener must be observed as 'switch'"
    );
    assert_ne!(
        rec_n.perception.observed_pnr_coverage, "switch",
        "original guard-on-guard matchup at same coordinates must not be observed as 'switch'"
    );

    let drive_s = find_candidate_score(&rec_s.opportunity.top_candidates, "Drive")
        .expect("Switch case must score Drive");
    let drive_n = find_candidate_score(&rec_n.opportunity.top_candidates, "Drive")
        .expect("No-switch case must score Drive");
    assert!(
        drive_s > drive_n + 0.08,
        "Switch small-on-big mismatch must significantly boost Drive score: switch={drive_s:.3} vs noswitch={drive_n:.3}"
    );

    // --- Part B: Hard Public Information Boundary Proof ---
    // Mutating ONLY private `defense_plans[1].pnr_coverage` while holding public court positions
    // identical MUST produce bit-identical offensive perception, candidate scores, and chosen action.
    let coverages = [
        PnrCoverageKind::Drop,
        PnrCoverageKind::Blitz,
        PnrCoverageKind::Switch,
        PnrCoverageKind::Ice,
    ];
    type BoundarySig = (String, f64, i16, Option<String>, Vec<(String, u64)>);
    let mut baseline_sig: Option<BoundarySig> = None;

    for cov in coverages {
        for swap_matchups in [false, true] {
            // Mutate ONLY private defensive gameplan PnR coverage AND private defensive matchup table
            // via the Away AssignMatchups hook; do NOT move any player on the court.
            // Hold Away defenders stationary at identical public court positions on tick 0 so any
            // difference in offensive perception/scoring could ONLY come from leaking private
            // defense_plans (pnr_coverage / matchups).
            let mut registry = PolicyRegistry::default();
            registry
                .register::<execution_hooks::OnBallCadence, _>("always_open", |_, _| Ok(Some(true)))
                .unwrap();
            registry
                .register::<execution_hooks::DefenseTarget, _>("hold_still", |req, _| {
                    Ok(Some(execution_hooks::MovementChoice {
                        target_m: req.observation.position_m,
                        tempo: 0.0,
                        action: None,
                        cut: None,
                    }))
                })
                .unwrap();
            let mut policies = MatchPolicies::new(registry);
            policies
                .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "always_open")
                .unwrap();
            policies
                .bind(TeamSide::Away, execution_hooks::DefenseTarget::ID, "hold_still")
                .unwrap();
            let (spec_b, mut eng) = build_2v2_pnr_engine_with_def_cov(
                515,
                Some(policies),
                Some(cov),
            );
            let mut sink = VecSimSink::default();
            if swap_matchups {
                let away_big = eng.state.team_states[1].active_lineup_slots[4];
                let home_handler = eng.state.team_states[0].active_lineup_slots[0];
                eng.enqueue_command(
                    IngressCommand {
                        client_request_id: 1,
                        apply_at_tick: None,
                        phase: CommandPhase::PreTick,
                        side: CommandSide::Away,
                        payload: CommandPayload::Player(PlayerCoachCommand::SetDefensiveGameplan {
                            gameplan_id: PatchField::Set(spec_b.defenses[0].gameplan_id),
                            protect_targets: PatchField::Keep,
                            pnr_rule_override: PatchField::Keep,
                            matchup_override: PatchField::Set((away_big, home_handler)),
                        }),
                    },
                    &mut sink,
                )
                .unwrap();
            }
            eng.enable_decision_diagnostic(DecisionDiagnosticConfig {
                from_tick: 0,
                to_tick: 2,
                player_roster_idx: Some(handler_r as u8),
                max_candidates: 16,
            });
            let mut c = Vec::new();
            let _ = step_with_batch_ai(&mut eng, &mut sink, &mut c);
            if swap_matchups {
                assert_ne!(
                    eng.state.defense_plans[1].matchups(),
                    [0, 1, 2, 3, 4],
                    "Away private matchup table must actually be mutated via SetDefensiveGameplan"
                );
            }
        let rec = eng
            .diagnostic_records()
            .iter()
            .find(|r| r.decision.window_state == "evaluated")
            .expect("must evaluate handler on tick 0");
        let sig = (
            rec.perception.observed_pnr_coverage.clone(),
            rec.perception.pnr_screen_angle_quality,
            rec.perception.pnr_roller_advantage_cm,
            rec.decision.chosen_action.clone(),
            rec.opportunity
                .top_candidates
                .iter()
                .map(|cand| (cand.action.clone(), cand.score.to_bits()))
                .collect::<Vec<_>>(),
        );
            if let Some(ref base) = baseline_sig {
                assert_eq!(
                    &sig, base,
                    "PUBLIC INFORMATION BOUNDARY VIOLATION: mutating private defense_plans (cov={cov:?}, swap_matchups={swap_matchups}) altered offensive perception or scoring!"
                );
            } else {
                baseline_sig = Some(sig);
            }
        }
    }
}

/// Counterfactual 5: Determinism, zero probe side effects (bit-identical `rolling_hash` across
/// 400 live ticks), and dual backward compatibility with legacy `INT1` snapshots & `HSC3 v5/v6`.
#[test]
fn counterfactual_5_determinism_probe_zero_side_effect_and_checkpoint_compat() {
    let mut spec = common::make_init_spec(3030);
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
            "Phase 3 diagnostic probe must leave per-tick rolling_hash bit-identical"
        );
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

    let recs = eng_on.diagnostic_records();
    assert!(!recs.is_empty(), "diagnostic probe must capture records");
    assert!(
        recs.iter()
            .all(|r| !r.perception.observed_pnr_coverage.is_empty()),
        "all diagnostic records must populate observed_pnr_coverage"
    );

    // 1. Current checkpoint round-trip & bit-identical post-restore continuation.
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
        ..eng_off.capture_checkpoint_snapshot()
    };
    let mut legacy_int1_bytes = base_no_intent.try_to_canonical_le_bytes().unwrap();
    legacy_int1_bytes.extend_from_slice(INTENT_STATE_V1_TAG);
    eng_off.intent.write_v1_canonical_le(&mut legacy_int1_bytes);
    let decoded_int1 = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&legacy_int1_bytes)
        .expect("legacy INT1 snapshot must decode cleanly");
    assert!(decoded_int1.intent.is_some());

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
