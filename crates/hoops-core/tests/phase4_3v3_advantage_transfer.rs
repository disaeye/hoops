//! G2 paired A/B counterfactual, public information boundary, determinism & compatibility tests
//! for Phase 4: 3v3 Advantage Transfer & Help Rotation (Low-Man Tag, Layer-2 Sink / X-Out,
//! Drive-and-Kick emergence, 0.5-second Extra Pass under closeout, Off-Ball Sightline Relocation,
//! hard public information boundary, 5-stage diagnostic probe, and INT1/HSC3 v5/v6 compatibility).

mod common;

use hoops_core::config_ir::AttrIdx;
use hoops_core::execution_hooks::{self, DecisionPoint, MatchPolicies, PolicyRegistry, TeamSide};
use hoops_core::intent_state::PlayStatus;
use hoops_core::slice::ReplayBoundary;
use hoops_core::tactics::compute_offball_sightline_relocation;
use hoops_core::wire_schema_v1::intent_state::INTENT_STATE_V1_TAG;
use hoops_core::{
    step_with_batch_ai, BallState, CommandPayload, CommandPhase, CommandSide,
    DecisionDiagnosticConfig, DribbleStatus, EngineCheckpointSnapshotV2, GamePhase,
    IngressCommand, MatchInitSpecV2, NullSimSink, PatchField, PlayerActionState,
    PlayerCoachCommand, PnrCoverageKind, SimulationEngine, SliceCheckpointV3, StateHashMode,
    StepStatus, VecSimSink,
};

fn build_3v3_engine_with_options(
    seed: u64,
    policies: Option<MatchPolicies>,
    def_cov: Option<PnrCoverageKind>,
    help_shrink_override: Option<u8>,
) -> (MatchInitSpecV2, SimulationEngine) {
    let mut spec = common::make_init_spec(seed);
    spec.state_hash_mode = StateHashMode::PerTickRolling;

    if let Some(cov) = def_cov {
        for d in &mut spec.defenses {
            for rule in &mut d.pnr_rules {
                rule.coverage = cov;
            }
        }
    }
    if let Some(shrink) = help_shrink_override {
        for d in &mut spec.defenses {
            d.help_shrink_level = shrink;
        }
    }

    // Slot 0: primary penetrating guard / playmaker.
    {
        let p0 = &mut spec.home_team.players[0];
        p0.attributes[AttrIdx::BallHandle] = 92;
        p0.attributes[AttrIdx::TopSpeed] = 92;
        p0.attributes[AttrIdx::Acceleration] = 91;
        p0.attributes[AttrIdx::PassVision] = 92;
        p0.attributes[AttrIdx::PassAccuracy] = 92;
        p0.attributes[AttrIdx::Layup] = 88;
        p0.attributes[AttrIdx::ShotSelectionIq] = 88;
    }
    // Slot 1: elite weak-side corner 3PT shooter.
    {
        let p1 = &mut spec.home_team.players[1];
        p1.attributes[AttrIdx::ThreePoint] = 95;
        p1.attributes[AttrIdx::CatchAndShoot] = 95;
        p1.attributes[AttrIdx::OffBallMovement] = 88;
        p1.attributes[AttrIdx::ShotSelectionIq] = 88;
    }
    // Slot 3: weak-side wing connector (good passer + shooter).
    {
        let p3 = &mut spec.home_team.players[3];
        p3.attributes[AttrIdx::ThreePoint] = 86;
        p3.attributes[AttrIdx::CatchAndShoot] = 86;
        p3.attributes[AttrIdx::PassVision] = 92;
        p3.attributes[AttrIdx::PassAccuracy] = 92;
        p3.attributes[AttrIdx::BallHandle] = 86;
        p3.attributes[AttrIdx::TopSpeed] = 88;
        p3.attributes[AttrIdx::ShotSelectionIq] = 88;
    }
    // Give defenders solid speed & help IQ so help rotations are responsive.
    for d in &mut spec.away_team.players[0..5] {
        d.attributes[AttrIdx::TopSpeed] = 86;
        d.attributes[AttrIdx::Acceleration] = 86;
        d.attributes[AttrIdx::HelpDefenseIq] = 88;
        d.attributes[AttrIdx::LateralAgility] = 88;
        d.attributes[AttrIdx::PerimeterDefense] = 82;
    }

    let mut sink = NullSimSink;
    let mut engine = match policies {
        Some(p) => SimulationEngine::new_with_policies(&spec, &mut sink, p).expect("init engine"),
        None => SimulationEngine::new(&spec, &mut sink).expect("init engine"),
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
    (spec, engine)
}

fn build_3v3_engine(seed: u64) -> (MatchInitSpecV2, SimulationEngine) {
    build_3v3_engine_with_options(seed, None, None, None)
}

fn place_lineups(
    engine: &mut SimulationEngine,
    off_pos: [(f64, f64); 5],
    def_pos: [(f64, f64); 5],
) {
    for (slot, (x, y)) in off_pos.into_iter().enumerate() {
        let r = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        engine.state.players[r].x_m = x;
        engine.state.players[r].y_m = y;
        engine.state.players[r].vx_m_s = 0.0;
        engine.state.players[r].vy_m_s = 0.0;
        engine.state.players[r].facing_rad = 0.0;
        engine.state.players[r].action_state = PlayerActionState::Idle;
        engine.state.players[r].action_timer_ds = 0;
    }
    for (slot, (x, y)) in def_pos.into_iter().enumerate() {
        let r = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[r].x_m = x;
        engine.state.players[r].y_m = y;
        engine.state.players[r].vx_m_s = 0.0;
        engine.state.players[r].vy_m_s = 0.0;
        engine.state.players[r].facing_rad = std::f64::consts::PI;
        engine.state.players[r].action_state = PlayerActionState::Idle;
        engine.state.players[r].action_timer_ds = 0;
        engine.state.players[r].help_reaction_timer_ds = 0;
    }
}

fn find_candidate_score(
    record: &hoops_core::DecisionDiagnosticRecord,
    action_label: &str,
) -> Option<f64> {
    record
        .opportunity
        .top_candidates
        .iter()
        .find(|c| c.action == action_label)
        .map(|c| c.score)
}

/// Counterfactual 1: Deep paint penetration triggers weak-side Low-Man Tag and Layer-2 Sink
/// (splitting two weak-side shooters), whereas stationary perimeter dribble keeps both closer
/// to their perimeter assignments.
#[test]
fn counterfactual_1_low_man_tag_and_second_help_sink() {
    let run_case = |driving_paint: bool| -> (f64, f64) {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<execution_hooks::OnBallCadence, _>("hold_off", |_, _| Ok(Some(false)))
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "hold_off")
            .unwrap();
        let (_spec, mut engine) = build_3v3_engine_with_options(401, Some(policies), None, None);
        engine.intent.play_status[0] = PlayStatus::Completed;
        let rim = engine.geom.rim_xy(1.0);

        let handler_xy = if driving_paint {
            (9.6, 2.0)
        } else {
            (4.4, 2.4)
        };
        let off_pos = [
            handler_xy,   // slot 0: handler (strong side +y)
            (11.8, -6.6), // slot 1: weak-side corner
            (11.4, 6.6),  // slot 2: strong-side corner
            (7.4, -6.2),  // slot 3: weak-side wing (45°)
            (7.0, 5.2),   // slot 4: strong-side wing
        ];
        let def_pos = [
            (handler_xy.0 + 1.0, handler_xy.1 - 0.2), // away slot 0: on-ball
            (11.2, -5.0),                             // away slot 1: weak-side Low-Man
            (11.0, 5.5),                              // away slot 2: strong-side corner def
            (8.0, -5.0),                              // away slot 3: weak-side 2nd helper
            (7.8, 4.4),                               // away slot 4: strong-side wing def
        ];
        place_lineups(&mut engine, off_pos, def_pos);

        let h_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.position_m = [handler_xy.0, handler_xy.1, 1.05];
        engine.state.players[h_r].footwork.dribble_status = DribbleStatus::Dribbling;
        engine.state.players[h_r].feet_set_ticks = 8;
        if driving_paint {
            engine.state.players[h_r].action_state = PlayerActionState::Drive;
            engine.state.players[h_r].action_timer_ds = 12;
            engine.state.players[h_r].vx_m_s = 4.0;
            engine.state.players[h_r].vy_m_s = -1.2;
            engine.state.active_drive_corridor = 1;
            engine.state.active_drive_target_xy = [rim.0 - 0.6, 0.3];
        }

        let mut sink = NullSimSink;
        let mut cmds = Vec::new();
        for _ in 0..6 {
            let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
            if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                break;
            }
        }

        let lm_r = usize::from(engine.state.team_states[1].active_lineup_slots[1]);
        let h2_r = usize::from(engine.state.team_states[1].active_lineup_slots[3]);
        let lm_dist_rim = libm::hypot(
            engine.state.players[lm_r].x_m - rim.0,
            engine.state.players[lm_r].y_m - rim.1,
        );
        // Midpoint between weak-side wing (slot 3) and weak-side corner (slot 1)
        let s1_r = usize::from(engine.state.team_states[0].active_lineup_slots[1]);
        let s3_r = usize::from(engine.state.team_states[0].active_lineup_slots[3]);
        let split_x = 0.52 * engine.state.players[s3_r].x_m + 0.48 * engine.state.players[s1_r].x_m;
        let split_y = 0.52 * engine.state.players[s3_r].y_m + 0.48 * engine.state.players[s1_r].y_m;
        let h2_dist_split = libm::hypot(
            engine.state.players[h2_r].x_m - split_x,
            engine.state.players[h2_r].y_m - split_y,
        );
        (lm_dist_rim, h2_dist_split)
    };

    let (lm_rim_drive, h2_split_drive) = run_case(true);
    let (lm_rim_perim, h2_split_perim) = run_case(false);

    assert!(
        lm_rim_drive + 0.60 < lm_rim_perim,
        "Low-Man must pull significantly closer to rim on deep drive: drive={lm_rim_drive:.2}m vs perim={lm_rim_perim:.2}m"
    );
    assert!(
        h2_split_drive + 0.35 < h2_split_perim,
        "Layer-2 weak-side helper must sink toward the split-two midpoint when Low-Man tags: drive={h2_split_drive:.2}m vs perim={h2_split_perim:.2}m"
    );
}

/// Counterfactual 2: Drive-and-Kick emergence (strict single-variable A/B).
/// Weak-side defender collapsed in paint vs glued to corner shooter.
#[test]
fn counterfactual_2_drive_and_kick_emergence_help_pull_vs_stay_home() {
    let run_case = |help_collapsed: bool| -> (u8, u16, f64, bool) {
        let (_spec, mut engine) = build_3v3_engine(402);
        let rim = engine.geom.rim_xy(1.0);
        let off_pos = [
            (9.6, 1.4),   // slot 0: driving handler
            (11.8, -6.6), // slot 1: weak-side corner elite 3PT shooter
            (11.5, 6.6),  // slot 2: strong corner
            (6.8, -6.2),  // slot 3: weak wing
            (6.6, 5.4),   // slot 4: strong wing
        ];
        let weak_corner_def = if help_collapsed {
            (12.0, -0.4) // collapsed onto true low-man rim-protection tag spot
        } else {
            (11.6, -5.8) // stays home on corner shooter
        };
        let def_pos = [
            (10.8, 1.5),     // away slot 0: on-ball defender
            weak_corner_def, // away slot 1: SINGLE VARIABLE
            (11.2, 5.7),     // away slot 2: stays home
            (7.4, -5.4),     // away slot 3: stays home
            (7.3, 4.7),      // away slot 4: stays home
        ];
        place_lineups(&mut engine, off_pos, def_pos);

        let h_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.position_m = [9.6, 1.4, 1.05];
        engine.state.players[h_r].footwork.dribble_status = DribbleStatus::Dribbling;
        engine.state.players[h_r].action_state = PlayerActionState::Drive;
        engine.state.players[h_r].action_timer_ds = 6;
        engine.state.players[h_r].vx_m_s = 3.2;
        engine.state.players[h_r].vy_m_s = -0.8;
        engine.state.players[h_r].facing_rad = -0.75; // seeing weak side
        engine.state.players[h_r].feet_set_ticks = 8;
        engine.state.players[h_r].decision_clock.next_eval_tick = 0;
        engine.state.active_drive_corridor = 1;
        engine.state.active_drive_target_xy = [rim.0 - 0.5, 0.2];
        if help_collapsed {
            let d1_r = usize::from(engine.state.team_states[1].active_lineup_slots[1]);
            engine.state.players[d1_r].vy_m_s = 1.6;
        }

        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 20,
            player_roster_idx: Some(h_r as u8),
            max_candidates: 16,
        });

        let mut sink = NullSimSink;
        let mut cmds = Vec::new();
        let mut kicked_to_corner = false;
        for _ in 0..12 {
            let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
            if engine.state.ball.owner_slot == Some(1)
                || engine
                    .state
                    .ball
                    .pass_ctx
                    .is_some_and(|p| p.target_slot.raw() == 1)
            {
                kicked_to_corner = true;
            }
            if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                break;
            }
        }

        let recs = engine.diagnostic_records();
        let eval_rec = recs
            .iter()
            .find(|r| r.opportunity.mode != "skipped")
            .or_else(|| recs.first())
            .expect("must record handler decision");
        let pass_score = find_candidate_score(eval_rec, "Pass(slot=1)").unwrap_or(-9.9);
        (
            eval_rec.perception.help_pull_count,
            eval_rec.perception.advantage_pass_target_open_cm,
            pass_score,
            kicked_to_corner,
        )
    };

    let (pull_a, open_a, pass_score_a, kicked_a) = run_case(true);
    let (pull_b, open_b, pass_score_b, kicked_b) = run_case(false);

    assert!(
        pull_a >= 1 && pull_b == 0,
        "help_pull_count must reflect collapsed help: A={pull_a}, B={pull_b}"
    );
    assert!(
        open_a >= 200 && open_b == 0,
        "advantage_pass_target_open_cm must rise sharply on help pull: A={open_a}cm, B={open_b}cm"
    );
    assert!(
        pass_score_a > pass_score_b + 0.15,
        "Drive-and-kick Pass(slot=1) score must rise when corner defender helps: A={pass_score_a:.3}, B={pass_score_b:.3}"
    );
    assert!(
        kicked_a && !kicked_b,
        "Multi-tick execution must kick out to open corner on help pull (A={kicked_a}) and NOT blindly kick when guarded (B={kicked_b})"
    );
}

/// Counterfactual 3: 0.5-second Extra Pass / One-More Swing under closeout (strict single-variable A/B).
/// Freshly-caught wing under high-speed closeout with wide-open adjacent corner vs tightly guarded corner.
#[test]
fn counterfactual_3_extra_pass_05s_under_closeout_open_vs_guarded_adjacent() {
    let run_case = |corner_open: bool| -> (bool, f64, f64, bool) {
        let (_spec, mut engine) = build_3v3_engine(403);
        let off_pos = [
            (5.4, 2.2),   // slot 0: previous passer
            (11.8, -6.6), // slot 1: adjacent corner elite shooter
            (11.4, 6.6),  // slot 2: opposite corner
            (7.8, -5.8),  // slot 3: fresh-catch wing ball handler
            (6.8, 5.2),   // slot 4: opposite wing
        ];
        let corner_def = if corner_open {
            (10.8, -2.0) // rotation-lagged inside -> corner wide open
        } else {
            (11.6, -5.9) // tightly glued to corner shooter
        };
        let def_pos = [
            (6.2, 2.0),  // away slot 0
            corner_def,  // away slot 1: SINGLE VARIABLE
            (11.2, 5.8), // away slot 2
            (8.9, -4.1), // away slot 3: high-speed closeout onto wing handler
            (7.4, 4.6),  // away slot 4
        ];
        place_lineups(&mut engine, off_pos, def_pos);

        let h_r = usize::from(engine.state.team_states[0].active_lineup_slots[3]);
        let d3_r = usize::from(engine.state.team_states[1].active_lineup_slots[3]);
        engine.state.ball.owner_slot = Some(3);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.position_m = [7.8, -5.8, 1.1];
        engine.state.ball.last_passer_roster_idx =
            Some(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.ball.last_pass_completed_tick = engine.state.sim_tick;
        engine.state.players[h_r].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
        engine.state.players[h_r].feet_set_ticks = 1; // fresh 0.5s catch window
        engine.state.players[h_r].facing_rad = -0.25; // facing toward rim/corner
        engine.state.players[h_r].decision_clock.next_eval_tick = 0;

        // High-speed closeout velocity directly toward slot 3
        engine.state.players[d3_r].action_state = PlayerActionState::Closeout;
        engine.state.players[d3_r].vx_m_s = -2.8;
        engine.state.players[d3_r].vy_m_s = -3.8;

        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 20,
            player_roster_idx: Some(h_r as u8),
            max_candidates: 16,
        });

        let mut sink = NullSimSink;
        let mut cmds = Vec::new();
        let mut swung_to_corner = false;
        for _ in 0..10 {
            let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
            if engine.state.ball.owner_slot == Some(1)
                || engine
                    .state
                    .ball
                    .pass_ctx
                    .is_some_and(|p| p.target_slot.raw() == 1)
            {
                swung_to_corner = true;
            }
            if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                break;
            }
        }

        let recs = engine.diagnostic_records();
        let eval_rec = recs
            .iter()
            .find(|r| r.opportunity.mode != "skipped")
            .expect("must evaluate fresh-catch decision");
        let pass_score = find_candidate_score(eval_rec, "Pass(slot=1)").unwrap_or(-9.9);
        let hold_score = find_candidate_score(eval_rec, "Hold").unwrap_or(-9.9);
        (
            eval_rec.perception.extra_pass_window,
            pass_score,
            hold_score,
            swung_to_corner,
        )
    };

    let (win_a, pass_a, hold_a, swung_a) = run_case(true);
    let (win_b, pass_b, _hold_b, swung_b) = run_case(false);

    assert!(
        win_a && !win_b,
        "extra_pass_window must be true only when adjacent corner is open: A={win_a}, B={win_b}"
    );
    assert!(
        pass_a > pass_b + 0.45 && pass_a > hold_a,
        "0.5s extra pass must clearly outscore guarded baseline and Hold: pass_A={pass_a:.3}, pass_B={pass_b:.3}, hold_A={hold_a:.3}"
    );
    assert!(
        swung_a && !swung_b,
        "Multi-tick execution must complete one-more swing when open (A={swung_a}) and NOT blindly pass when guarded (B={swung_b})"
    );
}

/// Counterfactual 4: (a) Off-ball sightline relocation clears obstructed passing lane during drive;
/// (b) Hard public information boundary proof: mutating opponent private `defense_plans`
/// (`pnr_rules`, `help_shrink_level`, `matchups`) and internal `xout_timer_ds` while holding
/// public geometry identical yields bit-for-bit identical 3v3 observations, candidate scores
/// (`to_bits()`), and decision.
#[test]
fn counterfactual_4_offball_relocation_and_public_info_boundary() {
    // Part A: Pure sightline relocation geometry + live multi-tick spacing shift.
    let (_spec_rel, mut eng_rel) = build_3v3_engine(404);
    let geom = eng_rel.geom;
    let handler_xy = (8.8, 1.2);
    let drive_target_xy = (12.2, 0.2);
    let base_target = (11.6, -6.5);
    let blocker = (10.2, -2.65);
    let defenders_xy = [Some(blocker), None, None, None, None];
    let (rx, ry, _spd) = compute_offball_sightline_relocation(
        base_target,
        0.82,
        handler_xy,
        drive_target_xy,
        &defenders_xy,
        1.0,
        &geom,
    );
    let shift_m = libm::hypot(rx - base_target.0, ry - base_target.1);
    assert!(
        shift_m >= 0.75,
        "Obstructed sightline must trigger perimeter relocation shift >= 0.75m, got {shift_m:.3}m"
    );

    // Live multi-tick off-ball relocation while handler drives
    let off_pos = [
        (8.6, 1.4),
        (11.4, -5.8),
        (11.4, 6.4),
        (7.2, -5.6),
        (6.8, 5.4),
    ];
    let def_pos = [
        (9.6, 1.1),
        (10.0, -2.2), // sitting in passing lane
        (11.0, 5.6),
        (7.8, -4.8),
        (7.4, 4.8),
    ];
    place_lineups(&mut eng_rel, off_pos, def_pos);
    let h_r = usize::from(eng_rel.state.team_states[0].active_lineup_slots[0]);
    let s1_r = usize::from(eng_rel.state.team_states[0].active_lineup_slots[1]);
    let s1_start = (
        eng_rel.state.players[s1_r].x_m,
        eng_rel.state.players[s1_r].y_m,
    );
    eng_rel.state.ball.owner_slot = Some(0);
    eng_rel.state.ball.ball_state = BallState::Held;
    eng_rel.state.ball.position_m = [8.6, 1.4, 1.05];
    eng_rel.state.players[h_r].action_state = PlayerActionState::Drive;
    eng_rel.state.players[h_r].action_timer_ds = 10;
    eng_rel.state.players[h_r].vx_m_s = 3.5;
    eng_rel.state.active_drive_corridor = 1;
    eng_rel.state.active_drive_target_xy = [12.2, 0.2];

    let mut sink = NullSimSink;
    let mut cmds = Vec::new();
    for _ in 0..8 {
        let _ = step_with_batch_ai(&mut eng_rel, &mut sink, &mut cmds);
    }
    let s1_moved = libm::hypot(
        eng_rel.state.players[s1_r].x_m - s1_start.0,
        eng_rel.state.players[s1_r].y_m - s1_start.1,
    );
    assert!(
        s1_moved >= 0.45,
        "Off-ball shooter must actively relocate during drive: moved={s1_moved:.3}m"
    );

    // Part B: Hard public information boundary proof.
    type BoundarySig = (u8, u16, bool, Option<String>, Vec<(String, u64)>);
    let mut baseline_sig: Option<BoundarySig> = None;

    let cases = [
        (PnrCoverageKind::Drop, 20u8, false, 0u8),
        (PnrCoverageKind::Blitz, 95u8, true, 14u8),
        (PnrCoverageKind::Switch, 55u8, true, 8u8),
    ];

    for (cov, shrink, swap_matchups, xout_ds) in cases {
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
            .bind(
                TeamSide::Home,
                execution_hooks::OnBallCadence::ID,
                "always_open",
            )
            .unwrap();
        policies
            .bind(
                TeamSide::Away,
                execution_hooks::DefenseTarget::ID,
                "hold_still",
            )
            .unwrap();

        let (spec_b, mut engine) =
            build_3v3_engine_with_options(405, Some(policies), Some(cov), Some(shrink));
        let off_pos = [
            (9.4, 1.3),
            (11.8, -6.6),
            (11.4, 6.6),
            (7.4, -6.0),
            (6.8, 5.2),
        ];
        let def_pos = [
            (10.4, 1.0),
            (11.0, -1.8),
            (11.1, 5.7),
            (8.0, -5.2),
            (7.5, 4.6),
        ];
        place_lineups(&mut engine, off_pos, def_pos);

        let h_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.position_m = [9.4, 1.3, 1.05];
        engine.state.players[h_r].footwork.dribble_status = DribbleStatus::Dribbling;
        engine.state.players[h_r].feet_set_ticks = 6;
        engine.state.players[h_r].decision_clock.next_eval_tick = 0;
        engine.state.xout_timer_ds[1] = xout_ds;
        engine.state.xout_rotator_slot[1] = if xout_ds > 0 {
            hoops_core::state::CourtSlot::from_team_pos(1, 3)
        } else {
            None
        };

        let mut sink_b = VecSimSink::default();
        if swap_matchups {
            let away_big = engine.state.team_states[1].active_lineup_slots[4];
            let home_handler = engine.state.team_states[0].active_lineup_slots[0];
            engine
                .enqueue_command(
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
                    &mut sink_b,
                )
                .unwrap();
        }

        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 2,
            player_roster_idx: Some(h_r as u8),
            max_candidates: 16,
        });

        let mut c = Vec::new();
        let _ = step_with_batch_ai(&mut engine, &mut sink_b, &mut c);
        if swap_matchups {
            assert_ne!(
                engine.state.defense_plans[1].matchups(),
                [0, 1, 2, 3, 4],
                "Away private matchups must be mutated"
            );
        }

        let rec = engine
            .diagnostic_records()
            .iter()
            .find(|r| r.decision.window_state == "evaluated")
            .expect("must evaluate handler on tick 0");
        let sig: BoundarySig = (
            rec.perception.help_pull_count,
            rec.perception.advantage_pass_target_open_cm,
            rec.perception.extra_pass_window,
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
                "PUBLIC INFORMATION BOUNDARY VIOLATION: mutating private defense_plans/xout_timer (cov={cov:?}, shrink={shrink}, swap={swap_matchups}, xout={xout_ds}) altered offensive perception or scoring!"
            );
        } else {
            baseline_sig = Some(sig);
        }
    }
}

/// Counterfactual 5: Determinism, zero probe side effects (bit-identical `rolling_hash` across
/// 400 live ticks), and dual backward compatibility with legacy `INT1` snapshots & `HSC3 v5/v6`.
#[test]
fn counterfactual_5_determinism_probe_zero_side_effect_and_checkpoint_compat() {
    let mut spec = common::make_init_spec(4060);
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
            "Phase 4 diagnostic probe must leave per-tick rolling_hash bit-identical"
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
    let mut sink_int1_a = NullSimSink;
    let mut sink_int1_b = NullSimSink;
    let mut restored_int1_a = SimulationEngine::from_checkpoint_snapshot(
        &spec,
        decoded_int1.clone(),
        &mut sink_int1_a,
    )
    .expect("restore engine from legacy INT1 snapshot");
    let mut restored_int1_b =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded_int1, &mut sink_int1_b)
            .expect("restore second engine from legacy INT1 snapshot");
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

/// Counterfactual 6: (a) X-Out rotation closes out toward the live perimeter pass target and
/// cleanly exits (`xout_timer_ds == 0`, `xout_rotator_slot == None`, exits `Closeout`) as soon as
/// the ball enters `ShotInFlight`; (b) ordinary perimeter swing with no penetration/screen/rotation
/// and a closely guarded receiver (`< 2.2m`) must NOT falsely trigger X-Out.
#[test]
fn counterfactual_6_xout_rotation_clean_exit_and_no_false_trigger() {
    // Part A: Drive-and-kick triggers X-Out -> rotator closes out toward wing target -> shot exits cleanly.
    let (_spec_a, mut eng_a) = build_3v3_engine_with_options(407, None, None, Some(75));
    let off_a = [
        (10.6, 1.4),  // handler in paint/drive zone
        (11.4, -6.2), // open weak-side corner shooter
        (11.2, 6.2),
        (7.6, -5.6),  // weak-side wing
        (6.8, 5.0),
    ];
    let def_a = [
        (11.8, 1.6),
        (12.1, -0.4), // Low-Man tagged at rim (leaves clean kickout lane to corner)
        (11.0, 5.4),
        (8.4, -4.6),  // weak-side wing defender (rotator candidate, 3.4m from corner)
        (7.5, 4.4),
    ];
    place_lineups(&mut eng_a, off_a, def_a);
    let h_r = usize::from(eng_a.state.team_states[0].active_lineup_slots[0]);
    let s1_r = usize::from(eng_a.state.team_states[0].active_lineup_slots[1]);
    eng_a.state.ball.owner_slot = Some(0);
    eng_a.state.ball.ball_state = BallState::Held;
    eng_a.state.ball.position_m = [10.6, 1.4, 1.05];
    eng_a.state.players[h_r].footwork.dribble_status = DribbleStatus::Dribbling;
    eng_a.state.players[h_r].action_state = PlayerActionState::Drive;
    eng_a.state.players[h_r].action_timer_ds = 6;
    eng_a.state.players[h_r].vx_m_s = 3.0;
    eng_a.state.active_drive_corridor = 1;
    eng_a.state.players[h_r].feet_set_ticks = 8;
    eng_a.state.players[h_r].decision_clock.next_eval_tick = 0;
    eng_a.state.players[h_r].facing_rad = libm::atan2(-6.2 - 1.4, 11.4 - 10.6);

    // Manually execute a live drive-and-kick pass via engine stepping by letting handler pass or
    // setting up active X-Out from paint kickout and verifying Closeout -> ShotInFlight clean exit.
    let mut sink_a = NullSimSink;
    let mut cmds_a = Vec::new();
    let mut xout_triggered = false;
    let mut saw_closeout = false;
    let mut rot_r_opt: Option<usize> = None;
    for _ in 0..10 {
        let _ = step_with_batch_ai(&mut eng_a, &mut sink_a, &mut cmds_a);
        if eng_a.state.xout_timer_ds[1] > 0 {
            xout_triggered = true;
            if let Some(slot) = eng_a.state.xout_rotator_slot[1] {
                let r = usize::from(eng_a.state.team_states[1].active_lineup_slots[slot.lineup_pos()]);
                rot_r_opt = Some(r);
                if eng_a.state.players[r].action_state == PlayerActionState::Closeout {
                    saw_closeout = true;
                }
            }
            if saw_closeout {
                break;
            }
        }
    }
    assert!(
        xout_triggered && saw_closeout,
        "Paint drive-and-kick must trigger X-Out and put rotator in Closeout (triggered={xout_triggered}, closeout={saw_closeout})"
    );
    let rot_r = rot_r_opt.expect("rotator roster idx");
    // Now transition ball to ShotInFlight (simulating shooter releasing the catch-and-shoot 3).
    eng_a.state.ball.ball_state = BallState::ShotFlight;
    eng_a.state.ball.owner_slot = None;
    eng_a.state.ball.pass_ctx = None;
    eng_a.state.ball.position_m = [eng_a.state.players[s1_r].x_m, eng_a.state.players[s1_r].y_m, 2.4];
    eng_a.state.ball.velocity_m_s = [2.5, 4.0, 5.5];
    let _ = step_with_batch_ai(&mut eng_a, &mut sink_a, &mut cmds_a);
    assert_eq!(
        eng_a.state.xout_timer_ds[1], 0,
        "X-Out timer must clear immediately once ball enters ShotInFlight"
    );
    assert_eq!(
        eng_a.state.xout_rotator_slot[1], None,
        "X-Out rotator slot must clear immediately once ball enters ShotInFlight"
    );
    assert_ne!(
        eng_a.state.players[rot_r].action_state,
        PlayerActionState::Closeout,
        "Rotator must exit Closeout once ShotInFlight begins"
    );

    // Part B: Paired negative — ordinary perimeter swing with no penetration/screen/active X-Out
    // and tightly guarded receiver (< 2.2m) must NOT falsely trigger X-Out.
    let (_spec_b, mut eng_b) = build_3v3_engine_with_options(408, None, None, Some(55));
    let off_b = [
        (6.4, 3.8),   // perimeter handler (dist_to_rim > 6.5m)
        (6.8, -4.4),  // perimeter wing receiver
        (11.4, 6.2),
        (11.2, -6.2),
        (9.2, 0.2),
    ];
    let def_b = [
        (7.3, 3.5),
        (7.6, -4.0),  // closely guarding slot 1 (~0.89m < 2.2m)
        (11.0, 5.5),
        (10.8, -5.5),
        (9.8, 0.2),
    ];
    place_lineups(&mut eng_b, off_b, def_b);
    let h_rb = usize::from(eng_b.state.team_states[0].active_lineup_slots[0]);
    let p_prev = eng_b.state.team_states[0].active_lineup_slots[2];
    eng_b.state.ball.owner_slot = Some(0);
    eng_b.state.ball.ball_state = BallState::Held;
    eng_b.state.ball.position_m = [6.4, 3.8, 1.05];
    eng_b.state.ball.last_passer_roster_idx = Some(p_prev);
    eng_b.state.ball.last_pass_completed_tick = 0; // pass_age <= 12 -> is_extra == true
    eng_b.state.screen_ready_ticks[0] = 0;
    eng_b.state.xout_timer_ds[1] = 0;
    eng_b.state.players[h_rb].feet_set_ticks = 6;

    // Force an ordinary perimeter pass to tightly guarded slot 1 via coach/engine step.
    let mut sink_b = NullSimSink;
    let mut cmds_b = Vec::new();
    for _ in 0..8 {
        let _ = step_with_batch_ai(&mut eng_b, &mut sink_b, &mut cmds_b);
        assert_eq!(
            eng_b.state.xout_timer_ds[1], 0,
            "Ordinary perimeter action with no paint penetration/screen/open target must NOT falsely trigger X-Out"
        );
    }
}
