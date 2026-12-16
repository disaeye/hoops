//! G2 paired A/B counterfactual, public information boundary, determinism & compatibility tests
//! for Phase 5: 5v5 Team Identity, Offensive/Defensive Scheme Adherence, Clutch Closer Hierarchy,
//! Closing Rotation, 5-Stage Diagnostic Probe (`team_identity_profile`, `clutch_hierarchy_active`),
//! and INT1 / HSC3 v5/v6 checkpoint compatibility.

mod common;

use hoops_core::config_ir::AttrIdx;
use hoops_core::rotation::{plan_ai_substitutions, SubstitutionPlanContext};
use hoops_core::slice::ReplayBoundary;
use hoops_core::tactics::{
    evaluate_defensive_identity_modulation, evaluate_offensive_identity, TeamIdentityProfile,
};
use hoops_core::wire_schema_v1::intent_state::INTENT_STATE_V1_TAG;
use hoops_core::{
    step_with_batch_ai, BallState, CommandPayload, CommandPhase, CommandSide,
    DecisionDiagnosticConfig, EngineCheckpointSnapshotV2, GameRecordEventPayload, GamePhase,
    InlinePlayerList, IngressCommand, MatchInitSpecV2, NullSimSink, OffBallIntent, PatchField,
    PlayerCoachCommand, PlayerIntent, PnrCoverageKind, RuleSet, SimulationEngine,
    SliceCheckpointV3, StateHashMode, StepStatus, VecSimSink,
};

fn configure_five_out_tactics(spec: &mut MatchInitSpecV2) {
    spec.home_team.tactics.pace = 74;
    spec.home_team.tactics.transition_push = 76;
    spec.home_team.tactics.default_spacing = 86;
    spec.home_team.tactics.orb_crash_count = 1;
    spec.home_team.tactics.play_weights = vec![
        ("spread_pnr".to_owned(), 0.40),
        ("five_out_delay".to_owned(), 0.35),
        ("horns_flare".to_owned(), 0.25),
    ];
    for p in &mut spec.home_team.players[0..5] {
        p.attributes[AttrIdx::ThreePoint] = 88;
        p.attributes[AttrIdx::CatchAndShoot] = 88;
        p.attributes[AttrIdx::ShotRange] = 86;
        p.attributes[AttrIdx::OffBallMovement] = 82;
    }
}

fn configure_grit_paint_tactics(spec: &mut MatchInitSpecV2) {
    spec.home_team.tactics.pace = 38;
    spec.home_team.tactics.transition_push = 38;
    spec.home_team.tactics.default_spacing = 66;
    spec.home_team.tactics.orb_crash_count = 2;
    spec.home_team.tactics.play_weights = vec![
        ("post_iso".to_owned(), 0.50),
        ("horns_flare".to_owned(), 0.25),
        ("spread_pnr".to_owned(), 0.25),
    ];
    for p in &mut spec.home_team.players[0..3] {
        p.attributes[AttrIdx::ThreePoint] = 72;
        p.attributes[AttrIdx::CatchAndShoot] = 72;
    }
    for p in &mut spec.home_team.players[3..5] {
        p.physical.height_cm = 215.0;
        p.physical.standing_reach_cm = 282.0;
        p.attributes[AttrIdx::ThreePoint] = 56;
        p.attributes[AttrIdx::PostControl] = 88;
        p.attributes[AttrIdx::CloseTouch] = 88;
        p.attributes[AttrIdx::Dunk] = 88;
        p.attributes[AttrIdx::OffensiveRebound] = 90;
    }
}

fn count_home_shots(sink: &VecSimSink) -> (u32, u32) {
    let mut fga = 0u32;
    let mut tpa = 0u32;
    for ev in &sink.events {
        if let GameRecordEventPayload::ShotReleased {
            shooter_roster_idx,
            shot_value,
            ..
        } = ev.payload
        {
            if shooter_roster_idx < 15 {
                fga += 1;
                if shot_value == 3 {
                    tpa += 1;
                }
            }
        }
    }
    (fga, tpa)
}

fn run_multi_possession(
    spec: &MatchInitSpecV2,
    ticks: usize,
    enable_probe: bool,
) -> (SimulationEngine, VecSimSink, usize, usize, usize, usize) {
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(spec, &mut sink).expect("init engine");
    if enable_probe {
        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: ticks as u32,
            player_roster_idx: None,
            max_candidates: 8,
        });
    }
    let mut cmds = Vec::new();
    let mut perimeter_intent_ticks = 0usize;
    let mut dunker_intent_ticks = 0usize;
    let mut cut_intent_ticks = 0usize;
    let mut total_home_offball_ticks = 0usize;

    for _ in 0..ticks {
        let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        assert!(matches!(st, StepStatus::TickCompleted { .. }), "{st:?}");
        if engine.state.possession_side == Some(CommandSide::Home)
            && engine.state.game_phase == GamePhase::LiveBall
        {
            for &r in &engine.state.team_states[0].active_lineup_slots {
                if r == hoops_core::ROSTER_IDX_NONE {
                    continue;
                }
                let p = &engine.state.players[usize::from(r)];
                total_home_offball_ticks += 1;
                let attack_dir = hoops_core::rules::attack_direction(engine.state.quarter, 0);
                let rim = engine.geom.rim_xy(attack_dir);
                let d_rim = libm::sqrt((p.x_m - rim.0).powi(2) + (p.y_m - rim.1).powi(2));
                if p.x_m * attack_dir > 0.0 {
                    if d_rim >= 6.8 {
                        perimeter_intent_ticks += 1;
                    } else if d_rim <= 4.2 {
                        dunker_intent_ticks += 1;
                    }
                }
                if matches!(p.offball_cut_kind, 1 | 2 | 4 | 5)
                    || matches!(
                        p.decision_clock.active_intent,
                        PlayerIntent::OffBall(
                            OffBallIntent::CutToRim | OffBallIntent::BackdoorCut
                        )
                    )
                {
                    cut_intent_ticks += 1;
                }
            }
        }
    }
    (
        engine,
        sink,
        perimeter_intent_ticks,
        dunker_intent_ticks,
        cut_intent_ticks,
        total_home_offball_ticks,
    )
}

#[test]
fn counterfactual_1_offensive_identity_five_out_vs_grit_paint() {
    let mut spec_five = common::make_init_spec(501);
    spec_five.state_hash_mode = StateHashMode::PerTickRolling;
    configure_five_out_tactics(&mut spec_five);

    let mut spec_grit = common::make_init_spec(501);
    spec_grit.state_hash_mode = StateHashMode::PerTickRolling;
    configure_grit_paint_tactics(&mut spec_grit);

    let (eng_five, sink_five, perim_five, dunker_five, _cut_five, _tot_five) =
        run_multi_possession(&spec_five, 2400, true);
    let (eng_grit, sink_grit, perim_grit, dunker_grit, _cut_grit, _tot_grit) =
        run_multi_possession(&spec_grit, 2400, true);

    // 1. Verify diagnostic probe captures accurate Phase 5 team_identity_profile.
    let five_profiles: Vec<&str> = eng_five
        .diagnostic_records()
        .iter()
        .filter(|r| r.player_roster_idx < 15)
        .map(|r| r.perception.team_identity_profile.as_str())
        .collect();
    let grit_profiles: Vec<&str> = eng_grit
        .diagnostic_records()
        .iter()
        .filter(|r| r.player_roster_idx < 15)
        .map(|r| r.perception.team_identity_profile.as_str())
        .collect();
    assert!(!five_profiles.is_empty(), "five_out probe records must be non-empty");
    assert!(!grit_profiles.is_empty(), "grit_paint probe records must be non-empty");
    assert!(
        five_profiles.iter().all(|&p| p == "five_out"),
        "expected five_out profile, got {five_profiles:?}"
    );
    assert!(
        grit_profiles.iter().all(|&p| p == "grit_paint"),
        "expected grit_paint profile, got {grit_profiles:?}"
    );

    // 2. Verify multi-possession shot distribution & off-ball spatial identity diverge directionally.
    let (fga_five, tpa_five) = count_home_shots(&sink_five);
    let (fga_grit, tpa_grit) = count_home_shots(&sink_grit);

    assert!(
        fga_five >= 4 && fga_grit >= 4,
        "need sufficient live FGA: five={fga_five}, grit={fga_grit}"
    );
    let share_five = f64::from(tpa_five) / f64::from(fga_five.max(1));
    let share_grit = f64::from(tpa_grit) / f64::from(fga_grit.max(1));
    assert!(
        share_five > share_grit,
        "five_out 3PA share ({share_five:.3}, {tpa_five}/{fga_five}) must exceed grit_paint ({share_grit:.3}, {tpa_grit}/{fga_grit})"
    );
    assert!(
        perim_five > perim_grit || dunker_grit > dunker_five,
        "spatial off-ball intent must separate five_out (perim={perim_five}, dunker={dunker_five}) from grit_paint (perim={perim_grit}, dunker={dunker_grit})"
    );
}

#[test]
fn counterfactual_2_defensive_scheme_identity_switch_vs_drop_vs_blitz() {
    // Pure modulation monotonicity across the 3 canonical defensive philosophies.
    let m_switch = evaluate_defensive_identity_modulation(1, 40, 20.0);
    let m_drop = evaluate_defensive_identity_modulation(0, 58, 12.0);
    let m_blitz = evaluate_defensive_identity_modulation(2, 74, 10.0);
    assert!(m_switch.switch_bias > m_drop.switch_bias);
    assert!(m_switch.tight_perimeter_bias > m_drop.tight_perimeter_bias);
    assert!(m_drop.drop_contain_bias > m_switch.drop_contain_bias);
    assert!(m_blitz.blitz_hedge_bias > m_drop.blitz_hedge_bias);
    assert!(m_blitz.help_rotate_bias > m_switch.help_rotate_bias);

    // Strict single-variable paired A/B/C: hold `pnr_rules` FIXED across all 3 runs,
    // vary ONLY `base_scheme` + `help_shrink_level` (+ `switch_max_height_diff_cm`),
    // and observe L3 `DefensiveIntent` distributions directly.
    let build_with_def = |base_scheme: u8, help_shrink: u8, switch_hdiff: f64| {
        let mut spec = common::make_init_spec(502);
        spec.state_hash_mode = StateHashMode::PerTickRolling;
        configure_five_out_tactics(&mut spec);
        for d in &mut spec.defenses {
            d.base_scheme = base_scheme;
            d.help_shrink_level = help_shrink;
            d.switch_max_height_diff_cm = switch_hdiff;
            // Hold pnr_rules strictly fixed to isolate Phase 5 L4->L3 scheme identity modulation.
            for rule in &mut d.pnr_rules {
                rule.coverage = PnrCoverageKind::Drop;
            }
        }
        spec
    };

    let spec_switch = build_with_def(1, 40, 20.0);
    let spec_drop = build_with_def(0, 58, 12.0);
    let spec_blitz = build_with_def(2, 74, 10.0);

    #[derive(Debug, Default)]
    struct DefIntentCounts {
        switch_tight: usize, // CallSwitch + StayHome + TightPressure
        drop_contain: usize, // SagContain + GoUnderScreen
        blitz_help: usize,   // BlitzTrap + HedgeAndRecover + HelpRotate
        total_def_ticks: usize,
    }

    let measure_def_scheme = |spec: &MatchInitSpecV2| {
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(spec, &mut sink).expect("init engine");
        let mut router = hoops_core::decision::DecisionRouter::default();
        router.set_scoped_provider(
            hoops_core::execution_hooks::TeamSide::Away,
            hoops_core::decision::DecisionKind::DefensiveDecision,
            std::sync::Arc::new(hoops_core::decision::CodeDecisionProvider::default()),
        );
        engine.set_decision_router(router);
        let mut cmds = Vec::new();
        let mut counts = DefIntentCounts::default();
        for _ in 0..2400 {
            let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
            assert!(matches!(st, StepStatus::TickCompleted { .. }));
            if engine.state.possession_side == Some(CommandSide::Home)
                && engine.state.game_phase == GamePhase::LiveBall
                && engine.state.ball_in_frontcourt
            {
                for &r in &engine.state.team_states[1].active_lineup_slots {
                    if r == hoops_core::ROSTER_IDX_NONE {
                        continue;
                    }
                    let dp = &engine.state.players[usize::from(r)];
                    if let hoops_core::PlayerIntent::Defense(di) = dp.decision_clock.active_intent {
                        counts.total_def_ticks += 1;
                        match di {
                            hoops_core::DefensiveIntent::CallSwitch { .. }
                            | hoops_core::DefensiveIntent::StayHome
                            | hoops_core::DefensiveIntent::TightPressure => {
                                counts.switch_tight += 1;
                            }
                            hoops_core::DefensiveIntent::SagContain
                            | hoops_core::DefensiveIntent::GoUnderScreen => {
                                counts.drop_contain += 1;
                            }
                            hoops_core::DefensiveIntent::BlitzTrap
                            | hoops_core::DefensiveIntent::HedgeAndRecover
                            | hoops_core::DefensiveIntent::HelpRotate { .. } => {
                                counts.blitz_help += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        (engine.last_hashes.2, counts)
    };

    let (hash_sw, c_sw) = measure_def_scheme(&spec_switch);
    let (hash_dr, c_dr) = measure_def_scheme(&spec_drop);
    let (hash_bl, c_bl) = measure_def_scheme(&spec_blitz);

    assert_ne!(hash_sw, hash_dr, "switch_all and drop_base must produce distinct trajectories");
    assert_ne!(hash_dr, hash_bl, "drop_base and blitz_heavy must produce distinct trajectories");
    assert_ne!(hash_sw, hash_bl, "switch_all and blitz_heavy must produce distinct trajectories");
    assert!(c_sw.total_def_ticks > 0 && c_dr.total_def_ticks > 0 && c_bl.total_def_ticks > 0);

    let rate = |n: usize, tot: usize| n as f64 / (tot.max(1) as f64);
    let sw_tight_rate = rate(c_sw.switch_tight, c_sw.total_def_ticks);
    let dr_tight_rate = rate(c_dr.switch_tight, c_dr.total_def_ticks);
    let bl_tight_rate = rate(c_bl.switch_tight, c_bl.total_def_ticks);

    let sw_drop_rate = rate(c_sw.drop_contain, c_sw.total_def_ticks);
    let dr_drop_rate = rate(c_dr.drop_contain, c_dr.total_def_ticks);
    let bl_drop_rate = rate(c_bl.drop_contain, c_bl.total_def_ticks);

    let sw_blitz_rate = rate(c_sw.blitz_help, c_sw.total_def_ticks);
    let dr_blitz_rate = rate(c_dr.blitz_help, c_dr.total_def_ticks);
    let bl_blitz_rate = rate(c_bl.blitz_help, c_bl.total_def_ticks);

    assert!(
        sw_tight_rate > dr_tight_rate && sw_tight_rate > bl_tight_rate,
        "Switch scheme must maximize CallSwitch/StayHome/TightPressure share: switch={sw_tight_rate:.3} ({c_sw:?}) vs drop={dr_tight_rate:.3} ({c_dr:?}) vs blitz={bl_tight_rate:.3} ({c_bl:?})"
    );
    assert!(
        dr_drop_rate > sw_drop_rate && dr_drop_rate > bl_drop_rate,
        "Drop scheme must maximize SagContain/GoUnderScreen share: drop={dr_drop_rate:.3} ({c_dr:?}) vs switch={sw_drop_rate:.3} ({c_sw:?}) vs blitz={bl_drop_rate:.3} ({c_bl:?})"
    );
    assert!(
        bl_blitz_rate > sw_blitz_rate && bl_blitz_rate > dr_blitz_rate,
        "Blitz scheme must maximize BlitzTrap/HedgeAndRecover/HelpRotate share: blitz={bl_blitz_rate:.3} ({c_bl:?}) vs switch={sw_blitz_rate:.3} ({c_sw:?}) vs drop={dr_blitz_rate:.3} ({c_dr:?})"
    );
}

#[test]
fn counterfactual_3_motion_and_high_post_hub_causality() {
    // High-Post Hub + Motion team vs Static low-motion team on identical opponent & seed.
    let mut spec_hub_motion = common::make_init_spec(503);
    spec_hub_motion.state_hash_mode = StateHashMode::PerTickRolling;
    spec_hub_motion.home_team.tactics.pace = 68;
    spec_hub_motion.home_team.tactics.transition_push = 70;
    spec_hub_motion.home_team.tactics.default_spacing = 82;
    spec_hub_motion.home_team.tactics.play_weights = vec![
        ("high_post_hub".to_owned(), 0.45),
        ("split_action".to_owned(), 0.35),
        ("horns_flare".to_owned(), 0.20),
    ];
    // Configure slot 4 as a high-post playmaking hub big (pure public attributes).
    {
        let hub = &mut spec_hub_motion.home_team.players[4];
        hub.physical.height_cm = 211.0;
        hub.attributes[AttrIdx::PassVision] = 96;
        hub.attributes[AttrIdx::PassAccuracy] = 94;
        hub.attributes[AttrIdx::PostControl] = 92;
    }
    for p in &mut spec_hub_motion.home_team.players[0..4] {
        p.attributes[AttrIdx::OffBallMovement] = 88;
        p.attributes[AttrIdx::Acceleration] = 86;
    }

    let mut spec_static = common::make_init_spec(503);
    spec_static.state_hash_mode = StateHashMode::PerTickRolling;
    configure_grit_paint_tactics(&mut spec_static);

    // Pure classification check: hub + motion -> PostHub; pure motion without hub big -> Motion.
    let hub_snaps: [Option<&hoops_core::CompiledPlayerSnapshot>; 5] =
        core::array::from_fn(|i| spec_hub_motion.home_team.players.get(i));
    let hub_id = evaluate_offensive_identity(
        &spec_hub_motion.home_team.tactics,
        spec_hub_motion.home_team.tactics.pace,
        &hub_snaps,
    );
    assert_eq!(hub_id.profile, TeamIdentityProfile::PostHub);
    assert!(hub_id.hub_entry_bias > 0.12);
    assert!(hub_id.motion_cut_pass_bias > 0.08);
    assert!(hub_id.offball.cut_activity_delta > 0.06);

    let mut spec_pure_motion = spec_hub_motion.clone();
    spec_pure_motion.home_team.tactics.play_weights = vec![
        ("split_action".to_owned(), 0.50),
        ("horns_flare".to_owned(), 0.30),
        ("motion_weak".to_owned(), 0.20),
    ];
    spec_pure_motion.home_team.players[4].attributes[AttrIdx::PassVision] = 68;
    let motion_snaps: [Option<&hoops_core::CompiledPlayerSnapshot>; 5] =
        core::array::from_fn(|i| spec_pure_motion.home_team.players.get(i));
    let motion_id = evaluate_offensive_identity(
        &spec_pure_motion.home_team.tactics,
        spec_pure_motion.home_team.tactics.pace,
        &motion_snaps,
    );
    assert_eq!(motion_id.profile, TeamIdentityProfile::Motion);

    // Full multi-possession run: hub/motion must generate more active off-ball cutting than static grit.
    let (_eng_hm, _sink_hm, _p_hm, _d_hm, cut_hm, _tot_hm) =
        run_multi_possession(&spec_hub_motion, 2000, false);
    let (_eng_st, _sink_st, _p_st, _d_st, cut_st, _tot_st) =
        run_multi_possession(&spec_static, 2000, false);
    assert!(
        cut_hm > cut_st,
        "motion/hub system must generate significantly more off-ball cut activity ({cut_hm}) than static grit ({cut_st})"
    );
}

#[test]
fn counterfactual_4_clutch_hierarchy_and_public_info_boundary() {
    // -----------------------------------------------------------------------
    // Part A: Clutch Closer Hierarchy & Closing Lineup Rotation (Q4 close vs Q1 blowout)
    // -----------------------------------------------------------------------
    let mut spec = common::make_init_spec_with_ruleset(504, RuleSet::nba_default(), "h", "a", 12);
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    spec.home_team.tactics.primary_handlers = InlinePlayerList::from_slice(&[0, 1, 2]).unwrap();
    {
        let p0 = &mut spec.home_team.players[0];
        p0.attributes[AttrIdx::ComposureClutch] = 68;
        p0.attributes[AttrIdx::BallHandle] = 74;
        p0.attributes[AttrIdx::ShotSelectionIq] = 72;
        p0.attributes[AttrIdx::ThreePoint] = 72;
    }
    {
        let p2 = &mut spec.home_team.players[2];
        p2.attributes[AttrIdx::ComposureClutch] = 98;
        p2.attributes[AttrIdx::BallHandle] = 95;
        p2.attributes[AttrIdx::ShotSelectionIq] = 95;
        p2.attributes[AttrIdx::ThreePoint] = 95;
        p2.attributes[AttrIdx::PassVision] = 90;
    }

    let run_clock_window = |quarter: u8, clock_ds: u16, home_pts: u16, away_pts: u16| {
        let mut sink = NullSimSink;
        let mut eng = SimulationEngine::new(&spec, &mut sink).expect("init engine");
        eng.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 20,
            player_roster_idx: None,
            max_candidates: 8,
        });
        eng.state.game_phase = GamePhase::LiveBall;
        eng.state.quarter = quarter;
        eng.state.game_clock_running = true;
        eng.state.shot_clock_running = true;
        hoops_core::rules::set_clocks_exact_ds(&mut eng.state, clock_ds, Some(140));
        eng.state.possession_side = Some(CommandSide::Home);
        eng.state.ball_in_frontcourt = true;
        eng.state.team_states[0].score_on_court = home_pts;
        eng.state.team_states[1].score_on_court = away_pts;
        eng.state.ball.owner_slot = Some(0);
        eng.state.ball.last_team_control_side = Some(CommandSide::Home);
        eng.state.ball.ball_state = BallState::Held;
        let dir = hoops_core::rules::attack_direction(quarter, 0);
        let off_xy = [
            (dir * 6.2, 0.2),
            (dir * 10.6, 6.0),
            (dir * 10.6, -6.0),
            (dir * 5.2, 4.6),
            (dir * 8.4, -2.6),
        ];
        let def_xy = [
            (dir * 7.4, 0.3),
            (dir * 10.2, 5.0),
            (dir * 10.2, -5.0),
            (dir * 6.2, 4.0),
            (dir * 9.0, -2.0),
        ];
        for slot in 0..5 {
            let hr = usize::from(eng.state.team_states[0].active_lineup_slots[slot]);
            eng.state.players[hr].x_m = off_xy[slot].0;
            eng.state.players[hr].y_m = off_xy[slot].1;
            eng.state.players[hr].vx_m_s = 0.0;
            eng.state.players[hr].vy_m_s = 0.0;
            eng.state.players[hr].feet_set_ticks = 6;
            let ar = usize::from(eng.state.team_states[1].active_lineup_slots[slot]);
            eng.state.players[ar].x_m = def_xy[slot].0;
            eng.state.players[ar].y_m = def_xy[slot].1;
            eng.state.players[ar].vx_m_s = 0.0;
            eng.state.players[ar].vy_m_s = 0.0;
        }
        eng.state.ball.position_m = [off_xy[0].0, off_xy[0].1, 1.05];
        let mut cmds = Vec::new();
        for _ in 0..8 {
            let _ = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        }
        eng
    };

    let eng_clutch = run_clock_window(4, 1800, 98, 100);
    let eng_q1 = run_clock_window(1, 5000, 28, 10);

    let clutch_flags: Vec<bool> = eng_clutch
        .diagnostic_records()
        .iter()
        .filter(|r| r.player_roster_idx < 15)
        .map(|r| r.perception.clutch_hierarchy_active)
        .collect();
    let q1_flags: Vec<bool> = eng_q1
        .diagnostic_records()
        .iter()
        .filter(|r| r.player_roster_idx < 15)
        .map(|r| r.perception.clutch_hierarchy_active)
        .collect();
    assert!(
        !clutch_flags.is_empty() && clutch_flags.iter().all(|&f| f),
        "Q4 close game must activate clutch_hierarchy_active in diagnostic probe: {clutch_flags:?}"
    );
    assert!(
        !q1_flags.is_empty() && q1_flags.iter().all(|&f| !f),
        "Q1 blowout must NOT activate clutch_hierarchy_active: {q1_flags:?}"
    );

    // Rotation closing lineup check: put starter rank 2 on bench (replaced by bench rank 7),
    // verify Q4 close game (clock 2400 ds = 4:00 left, margin 2) brings rank 2 back even with
    // `closing_lineup_ranks = None`, whereas Q1 blowout does not.
    let mut sink_rot = NullSimSink;
    let mut eng_rot = SimulationEngine::new(&spec, &mut sink_rot).expect("init rot engine");
    for p in &mut eng_rot.state.players {
        p.stint_lock_remaining_live_ticks = 0;
        p.cumulative_stamina = 78.0;
    }
    eng_rot.state.team_states[0].active_lineup_slots[2] = 7;
    eng_rot.state.players[2].on_court_slot = None;
    eng_rot.state.players[7].on_court_slot = Some(2);
    eng_rot.state.team_states[0].score_on_court = 96;
    eng_rot.state.team_states[1].score_on_court = 98;

    let subs_clutch = plan_ai_substitutions(&SubstitutionPlanContext {
        team_side: CommandSide::Home,
        team_offset: 0,
        team_snap: &spec.home_team,
        team_state: &eng_rot.state.team_states[0],
        opp_score: 98,
        players: &eng_rot.state.players,
        quarter: 4,
        game_clock_ds: 2400,
        ruleset: &spec.ruleset,
        tunables: &spec.tunables,
        canonical_team_id: 0,
        defense_strategy: None,
        opponent: None,
        upcoming_offense: None,
    });
    assert!(
        subs_clutch.iter().any(|&(out_r, in_r, tier)| out_r == 7 && in_r == 2 && tier == 4),
        "Q4 close clutch window must sub resting closer starter (rank 2) back in for bench (rank 7); got {:?}",
        subs_clutch.iter().copied().collect::<Vec<_>>()
    );

    let subs_q1 = plan_ai_substitutions(&SubstitutionPlanContext {
        team_side: CommandSide::Home,
        team_offset: 0,
        team_snap: &spec.home_team,
        team_state: &eng_rot.state.team_states[0],
        opp_score: 80,
        players: &eng_rot.state.players,
        quarter: 1,
        game_clock_ds: 5000,
        ruleset: &spec.ruleset,
        tunables: &spec.tunables,
        canonical_team_id: 0,
        defense_strategy: None,
        opponent: None,
        upcoming_offense: None,
    });
    assert!(
        !subs_q1.iter().any(|&(_, in_r, _)| in_r == 2),
        "Q1 non-clutch window must not force clutch closing subs; got {:?}",
        subs_q1.iter().copied().collect::<Vec<_>>()
    );

    // Regression 1 (P1): With a `quarter_mask=15, 3600..1200` bench rotation_script,
    // Q4 clutch window (game_clock_ds=2400, margin=2) must NOT sub out on-court starters
    // for bench players, and must still bring resting closer starter (rank 2) back in.
    let mut spec_with_script = spec.clone();
    spec_with_script.home_team.tactics.rotation_script =
        hoops_core::config_ir::CompiledRotationScript {
            stints: vec![hoops_core::config_ir::CompiledRotationStint {
                quarter_mask: 15,
                start_game_clock_ds: 3600,
                end_game_clock_ds: 1200,
                target_lineup_ranks: [5, 6, 7, 8, 9],
            }],
        };
    let subs_clutch_script = plan_ai_substitutions(&SubstitutionPlanContext {
        team_side: CommandSide::Home,
        team_offset: 0,
        team_snap: &spec_with_script.home_team,
        team_state: &eng_rot.state.team_states[0],
        opp_score: 98,
        players: &eng_rot.state.players,
        quarter: 4,
        game_clock_ds: 2400,
        ruleset: &spec_with_script.ruleset,
        tunables: &spec_with_script.tunables,
        canonical_team_id: 0,
        defense_strategy: None,
        opponent: None,
        upcoming_offense: None,
    });
    assert!(
        subs_clutch_script.iter().any(|&(out_r, in_r, tier)| out_r == 7 && in_r == 2 && tier == 4),
        "Q4 clutch window with bench rotation_script must still sub closer rank 2 back in; got {:?}",
        subs_clutch_script.iter().copied().collect::<Vec<_>>()
    );
    assert!(
        !subs_clutch_script.iter().any(|&(out_r, in_r, _)| out_r < 5 && in_r >= 5),
        "Q4 clutch window must skip bench rotation_script and NEVER pull healthy starters for bench; got {:?}",
        subs_clutch_script.iter().copied().collect::<Vec<_>>()
    );

    // Regression 2 (P1): Fouled-out (`foul_out_seq.is_some()`) or ejected (`ejected == true`)
    // starters must NEVER be subbed back in by closing lineup logic.
    eng_rot.state.players[2].foul_out_seq = Some(1);
    let subs_fouled_out = plan_ai_substitutions(&SubstitutionPlanContext {
        team_side: CommandSide::Home,
        team_offset: 0,
        team_snap: &spec_with_script.home_team,
        team_state: &eng_rot.state.team_states[0],
        opp_score: 98,
        players: &eng_rot.state.players,
        quarter: 4,
        game_clock_ds: 2400,
        ruleset: &spec_with_script.ruleset,
        tunables: &spec_with_script.tunables,
        canonical_team_id: 0,
        defense_strategy: None,
        opponent: None,
        upcoming_offense: None,
    });
    assert!(
        !subs_fouled_out.iter().any(|&(_, in_r, _)| in_r == 2),
        "Fouled-out closer must NEVER be subbed back in; got {:?}",
        subs_fouled_out.iter().copied().collect::<Vec<_>>()
    );
    eng_rot.state.players[2].foul_out_seq = None;
    eng_rot.state.players[2].ejected = true;
    let subs_ejected = plan_ai_substitutions(&SubstitutionPlanContext {
        team_side: CommandSide::Home,
        team_offset: 0,
        team_snap: &spec_with_script.home_team,
        team_state: &eng_rot.state.team_states[0],
        opp_score: 98,
        players: &eng_rot.state.players,
        quarter: 4,
        game_clock_ds: 2400,
        ruleset: &spec_with_script.ruleset,
        tunables: &spec_with_script.tunables,
        canonical_team_id: 0,
        defense_strategy: None,
        opponent: None,
        upcoming_offense: None,
    });
    assert!(
        !subs_ejected.iter().any(|&(_, in_r, _)| in_r == 2),
        "Ejected closer must NEVER be subbed back in; got {:?}",
        subs_ejected.iter().copied().collect::<Vec<_>>()
    );

    // -----------------------------------------------------------------------
    // Part B: Hard Public Information Boundary Proof
    // Mutating opponent's private `defense_plans[1]` (gameplan, pnr coverage, help_shrink,
    // matchups) without changing defenders' public positions must leave offensive Phase 5
    // identity, clutch read, every EPV candidate score (to_bits()), and chosen action
    // 100% bit-for-bit identical.
    // -----------------------------------------------------------------------
    type BoundarySig = (String, bool, Option<String>, Vec<(String, u64)>);
    let mut baseline_sig: Option<BoundarySig> = None;

    for (base_scheme, shrink, cov, swap_matchups) in [
        (0u8, 55u8, PnrCoverageKind::Drop, false),
        (1u8, 35u8, PnrCoverageKind::Switch, true),
        (2u8, 80u8, PnrCoverageKind::Blitz, true),
    ] {
        let mut s = common::make_init_spec(505);
        s.state_hash_mode = StateHashMode::PerTickRolling;
        configure_five_out_tactics(&mut s);
        for d in &mut s.defenses {
            d.base_scheme = base_scheme;
            d.help_shrink_level = shrink;
            for rule in &mut d.pnr_rules {
                rule.coverage = cov;
            }
        }
        use hoops_core::execution_hooks::{DecisionPoint, MatchPolicies, PolicyRegistry, TeamSide};
        let mut registry = PolicyRegistry::default();
        registry
            .register::<hoops_core::execution_hooks::DefenseTarget, _>("hold_still", |req, _| {
                Ok(Some(hoops_core::execution_hooks::MovementChoice {
                    target_m: req.observation.position_m,
                    tempo: 0.0,
                    action: None,
                    cut: None,
                }))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(
                TeamSide::Away,
                hoops_core::execution_hooks::DefenseTarget::ID,
                "hold_still",
            )
            .unwrap();
        let mut sink = NullSimSink;
        let mut eng = SimulationEngine::new_with_policies(&s, &mut sink, policies)
            .expect("init engine with hold_still");
        eng.state.game_phase = GamePhase::LiveBall;
        eng.state.quarter = 4;
        eng.state.game_clock_running = true;
        eng.state.shot_clock_running = true;
        eng.state.q1_game_clock_ever_started = true;
        eng.state.transition_window_ds[0] = 0;
        eng.intent.play_status[0] = hoops_core::intent_state::PlayStatus::Executing;
        if let Some(pb) = s.playbooks.first() {
            eng.state.active_play_id[0] = pb.play_id;
            eng.state.play_phase_idx[0] = 0;
        }
        hoops_core::rules::set_clocks_exact_ds(&mut eng.state, 1500, Some(110));
        eng.state.possession_side = Some(CommandSide::Home);
        eng.state.ball_in_frontcourt = true;
        eng.state.team_states[0].score_on_court = 101;
        eng.state.team_states[1].score_on_court = 102;
        eng.state.ball.owner_slot = Some(0);
        eng.state.ball.last_team_control_side = Some(CommandSide::Home);
        eng.state.ball.ball_state = BallState::Held;

        let dir = hoops_core::rules::attack_direction(4, 0);
        let off_xy = [
            (dir * 6.4, 0.2),
            (dir * 10.8, 6.2),
            (dir * 10.8, -6.2),
            (dir * 5.5, 4.8),
            (dir * 8.6, -2.5),
        ];
        let def_xy = [
            (dir * 7.5, 0.3),
            (dir * 10.5, 5.2),
            (dir * 10.6, -5.1),
            (dir * 6.4, 4.2),
            (dir * 9.2, -2.1),
        ];
        for slot in 0..5 {
            let hr = usize::from(eng.state.team_states[0].active_lineup_slots[slot]);
            eng.state.players[hr].x_m = off_xy[slot].0;
            eng.state.players[hr].y_m = off_xy[slot].1;
            eng.state.players[hr].vx_m_s = 0.0;
            eng.state.players[hr].vy_m_s = 0.0;
            eng.state.players[hr].feet_set_ticks = 6;
            let ar = usize::from(eng.state.team_states[1].active_lineup_slots[slot]);
            eng.state.players[ar].x_m = def_xy[slot].0;
            eng.state.players[ar].y_m = def_xy[slot].1;
            eng.state.players[ar].vx_m_s = 0.0;
            eng.state.players[ar].vy_m_s = 0.0;
        }
        eng.state.ball.position_m = [off_xy[0].0, off_xy[0].1, 1.05];

        if swap_matchups {
            let away_big = eng.state.team_states[1].active_lineup_slots[4];
            let home_handler = eng.state.team_states[0].active_lineup_slots[0];
            eng.enqueue_command(
                IngressCommand {
                    client_request_id: 99,
                    apply_at_tick: Some(eng.state.sim_tick),
                    phase: CommandPhase::PreTick,
                    side: CommandSide::Away,
                    payload: CommandPayload::Player(PlayerCoachCommand::SetDefensiveGameplan {
                        gameplan_id: PatchField::Set(s.defenses[0].gameplan_id),
                        protect_targets: PatchField::Keep,
                        pnr_rule_override: PatchField::Keep,
                        matchup_override: PatchField::Set((away_big, home_handler)),
                    }),
                },
                &mut sink,
            )
            .unwrap();
        }

        let h0 = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
        eng.state.players[h0].action_state = hoops_core::PlayerActionState::Idle;
        eng.state.players[h0].action_timer_ds = 0;
        eng.state.players[h0].footwork.dribble_status = hoops_core::DribbleStatus::Dribbling;
        eng.state.players[h0].feet_set_ticks = 10;
        eng.state.players[h0].decision_clock.next_eval_tick = 0;
        eng.state.players[h0].decision_clock.last_cadence_ticks = 0;

        eng.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 3,
            player_roster_idx: Some(h0 as u8),
            max_candidates: 16,
        });

        let mut cmds = Vec::new();
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        assert!(matches!(st, StepStatus::TickCompleted { .. }));
        if swap_matchups {
            assert_ne!(
                eng.state.defense_plans[1].matchups(),
                [0, 1, 2, 3, 4],
                "Away private matchups must be mutated"
            );
        }

        let rec = eng
            .diagnostic_records()
            .iter()
            .find(|r| r.decision.window_state == "evaluated")
            .unwrap_or_else(|| panic!("must evaluate offensive handler on tick 0; records={:?}", eng.diagnostic_records()));
        let sig: BoundarySig = (
            rec.perception.team_identity_profile.clone(),
            rec.perception.clutch_hierarchy_active,
            rec.decision.chosen_action.clone(),
            rec.opportunity
                .top_candidates
                .iter()
                .map(|c| (c.action.clone(), c.score.to_bits()))
                .collect(),
        );
        if let Some(ref base) = baseline_sig {
            assert_eq!(
                &sig, base,
                "PUBLIC INFORMATION BOUNDARY VIOLATION: mutating private defense_plans (scheme={base_scheme}, shrink={shrink}, swap={swap_matchups}) altered offensive identity/scoring!"
            );
        } else {
            baseline_sig = Some(sig);
        }
    }
}

#[test]
fn counterfactual_5_determinism_probe_zero_side_effect_and_int1_checkpoint_compat() {
    let mut spec = common::make_init_spec(506);
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    configure_five_out_tactics(&mut spec);

    let mut sink_off = VecSimSink::default();
    let mut sink_on = VecSimSink::default();
    let mut eng_off = SimulationEngine::new(&spec, &mut sink_off).expect("init eng_off");
    let mut eng_on = SimulationEngine::new(&spec, &mut sink_on).expect("init eng_on");
    eng_on.enable_decision_diagnostic(DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 400,
        player_roster_idx: None,
        max_candidates: 8,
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
            "Phase 5 diagnostic probe must leave per-tick rolling_hash bit-identical"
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

    assert!(
        !eng_on.diagnostic_records().is_empty(),
        "diagnostic probe must capture Phase 5 records"
    );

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

    // 2. Legacy INT1 snapshot restore + continuation determinism check.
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

    let mut sink_int1_a = NullSimSink;
    let mut sink_int1_b = NullSimSink;
    let mut restored_int1_a = SimulationEngine::from_checkpoint_snapshot(
        &spec,
        decoded_int1.clone(),
        &mut sink_int1_a,
    )
    .expect("restore engine A from legacy INT1 snapshot");
    let mut restored_int1_b =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded_int1, &mut sink_int1_b)
            .expect("restore engine B from legacy INT1 snapshot");
    let mut cmds_int1_a = Vec::new();
    let mut cmds_int1_b = Vec::new();
    for _ in 0..20 {
        let st_a = step_with_batch_ai(&mut restored_int1_a, &mut sink_int1_a, &mut cmds_int1_a);
        let st_b = step_with_batch_ai(&mut restored_int1_b, &mut sink_int1_b, &mut cmds_int1_b);
        assert_eq!(st_a, st_b, "legacy INT1 restored replay must be deterministic");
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
