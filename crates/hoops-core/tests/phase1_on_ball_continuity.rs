//! G2 counterfactual & determinism tests for Phase 1: On-Ball Decision Continuity & Play Lifecycle.

mod common;

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use hoops_core::config_ir::{AttrIdx, CompiledPlaybookGraphV2, PlayActionKindV2};
use hoops_core::decision::{CognitiveBounds, DecisionRoleContext, PlayerDecisionClock};
use hoops_core::execution_hooks::{self, DecisionPoint, MatchPolicies, PolicyRegistry, TeamSide};
use hoops_core::intent_state::PlayStatus;
use hoops_core::slice::ReplayBoundary;
use hoops_core::tactics::CandidateAction;
use hoops_core::wire_schema_v1::intent_state::{INTENT_STATE_TAG, INTENT_STATE_V1_TAG};
use hoops_core::{
    step_with_batch_ai, BallState, CommandSide, DecisionDiagnosticConfig, DribbleStatus,
    EngineCheckpointSnapshotV2, GamePhase, MatchInitSpecV2, NullSimSink, PassFlightContext,
    PlayerActionState, ScrambleOrigin, SimulationEngine, SliceCheckpointV3, StateHashMode,
    StepStatus, VecSimSink,
};

fn build_live_halfcourt_engine(
    seed: u64,
    policies: Option<MatchPolicies>,
) -> (MatchInitSpecV2, SimulationEngine) {
    let mut spec = common::make_init_spec(seed);
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    let play_id = spec.playbooks[0].play_id;
    // Single-node terminal graph (no outgoing edges, no fallback) so duration expiry is deterministic.
    common::attach_play_graph(
        &mut spec,
        CompiledPlaybookGraphV2 {
            play_id,
            initial_node: 0,
            nodes: vec![common::make_graph_node(0, 10, None, &[])],
            edges: Vec::new(),
        },
    );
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
    hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 6000, Some(180));
    engine.state.active_play_id[0] = play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.play_phase_elapsed_ds[0] = 0;
    engine.state.transition_window_ds[0] = 0;
    engine.intent.play_status[0] = PlayStatus::Executing;

    // Q1 Home attacks +x (rim at +12.7m).
    let off_pos = [
        (5.5, 0.0),
        (7.5, -5.2),
        (8.0, 5.2),
        (10.5, -6.2),
        (10.5, 6.2),
    ];
    let def_pos = [
        (7.2, 0.0),
        (8.6, -4.6),
        (9.0, 4.6),
        (10.8, -5.4),
        (10.8, 5.4),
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
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [5.5, 0.0, 1.1];
    engine.state.players[handler_r].footwork.dribble_status = DribbleStatus::Dribbling;
    engine.state.players[handler_r].action_state = PlayerActionState::Dribble;
    engine.state.players[handler_r].feet_set_ticks = 3;

    (spec, engine)
}

fn hold_only_policies() -> (Arc<AtomicUsize>, MatchPolicies) {
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_clone = asked.clone();
    let mut registry = PolicyRegistry::default();
    registry
        .register::<execution_hooks::OnBallCadence, _>("open", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<execution_hooks::OnBallAction, _>("hold_only", move |req, _| {
            asked_clone.fetch_add(1, Ordering::Relaxed);
            Ok(req
                .candidates
                .iter()
                .find(|&&a| a == CandidateAction::Hold)
                .copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "open")
        .unwrap();
    policies
        .bind(
            TeamSide::Home,
            execution_hooks::OnBallAction::ID,
            "hold_only",
        )
        .unwrap();
    (asked, policies)
}

fn step_n(engine: &mut SimulationEngine, n: usize) {
    let mut sink = VecSimSink::default();
    let mut cmds = Vec::new();
    for _ in 0..n {
        step_with_batch_ai(engine, &mut sink, &mut cmds);
    }
}

/// Scenario 1 (A/B): Terminal play expires (`PlayStatus::Expired`) with an open teammate vs
/// a paired control arm where the play has NOT expired -> expired arm releases stale Hold/FollowPlay
/// and triggers autonomous re-evaluation, while active-play control keeps the play executing.
#[test]
fn terminal_play_expiration_with_open_teammate_releases_constraint_and_reevaluates() {
    fn run_arm(elapsed_ds: u16, open_wing: bool) -> (bool, bool, bool, bool) {
        let (_spec, mut engine) = build_live_halfcourt_engine(101, None);
        let def1_r = usize::from(engine.state.team_states[1].active_lineup_slots[1]);
        if open_wing {
            // Pull wing defender far away so slot 1 is wide open on the 3pt wing.
            engine.state.players[def1_r].x_m = 11.8;
            engine.state.players[def1_r].y_m = 4.5;
        } else {
            // Keep wing defender tight on slot 1.
            engine.state.players[def1_r].x_m = 8.1;
            engine.state.players[def1_r].y_m = -4.9;
        }
        let handler_r = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.play_phase_elapsed_ds[0] = elapsed_ds;
        engine.intent.hold_commitments[0] = Some(hoops_core::intent_state::HoldCommitment {
            possession_id: engine.state.possession_id,
            owner_slot: 0,
            holder_roster: handler_r,
            accepted_tick: engine.state.sim_tick,
        });
        engine.intent.hold_accepted_open_outlet[0] = open_wing;
        engine.intent.hold_accepted_min_def_cm[0] = 170;

        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 40,
            player_roster_idx: Some(handler_r),
            max_candidates: 5,
        });

        step_n(&mut engine, 4);

        let records = engine.diagnostic_records();
        let saw_expired = records.iter().any(|r| r.intent.play_status == "expired");
        let saw_play_expired_interrupt = records
            .iter()
            .any(|r| r.intent.intent_interrupt_reason.as_deref() == Some("play_expired"));
        let saw_evaluated_after_expire = records
            .iter()
            .any(|r| r.intent.play_status == "expired" && r.decision.window_state == "evaluated");
        let any_follow_play_after_expire = records
            .iter()
            .filter(|r| r.intent.play_status == "expired" && r.decision.window_state == "evaluated")
            .any(|r| {
                r.opportunity
                    .top_candidates
                    .iter()
                    .any(|c| c.action == "FollowPlay")
            });
        (
            saw_expired,
            saw_play_expired_interrupt,
            saw_evaluated_after_expire,
            any_follow_play_after_expire,
        )
    }

    // Arm A: terminal play elapsed reaches max_duration_ds (10) with open teammate.
    let (exp_a, int_a, eval_a, fp_a) = run_arm(10, true);
    assert!(
        exp_a,
        "terminal play exceeding max_duration_ds without advantage must enter PlayStatus::Expired"
    );
    assert!(
        int_a,
        "PlayStatus::Expired must interrupt stale HoldCommitment with play_expired reason"
    );
    assert!(
        eval_a,
        "handler must re-evaluate autonomous basketball once play expires"
    );
    assert!(
        !fp_a,
        "expired play must release FollowPlay constraint from legal options"
    );

    // Arm B (paired control): play has NOT expired (elapsed = 2, max = 10) -> no premature play_expired interrupt.
    let (exp_b, int_b, _eval_b, _fp_b) = run_arm(2, true);
    assert!(
        !exp_b && !int_b,
        "control arm with active non-expired play must NOT trigger PlayStatus::Expired or play_expired interrupt"
    );
}

/// Scenario 2 (A/B): Terminal play expires with primary defender out of position vs
/// paired control arm with primary defender tightly squared up -> out-of-position arm re-evaluates
/// and acts aggressively (drive/shoot/pass), whereas non-expired control does not interrupt early.
#[test]
fn terminal_play_expiration_with_defender_out_of_position_triggers_attack_reevaluation() {
    fn run_attack_arm(def_out_of_position: bool, elapsed_ds: u16) -> (bool, bool, Option<String>) {
        let (_spec, mut engine) = build_live_halfcourt_engine(202, None);
        let def0_r = usize::from(engine.state.team_states[1].active_lineup_slots[0]);
        if def_out_of_position {
            // Primary defender blown out of position (high and off-line), lane to rim open.
            engine.state.players[def0_r].x_m = 4.2;
            engine.state.players[def0_r].y_m = 2.6;
        } else {
            // Primary defender squarely in front of handler.
            engine.state.players[def0_r].x_m = 6.7;
            engine.state.players[def0_r].y_m = 0.0;
        }

        let handler_r = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.play_phase_elapsed_ds[0] = elapsed_ds;
        engine.intent.hold_commitments[0] = Some(hoops_core::intent_state::HoldCommitment {
            possession_id: engine.state.possession_id,
            owner_slot: 0,
            holder_roster: handler_r,
            accepted_tick: engine.state.sim_tick,
        });
        engine.intent.hold_accepted_open_outlet[0] = true;
        engine.intent.hold_accepted_min_def_cm[0] = if def_out_of_position { 290 } else { 120 };

        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 40,
            player_roster_idx: Some(handler_r),
            max_candidates: 5,
        });

        step_n(&mut engine, 6);

        let records = engine.diagnostic_records();
        let saw_play_expired = records
            .iter()
            .any(|r| r.intent.intent_interrupt_reason.as_deref() == Some("play_expired"));
        let first_action = records.iter().find_map(|r| {
            (r.intent.play_status == "expired")
                .then(|| r.execution.applied_action.clone())
                .flatten()
        });
        let attacked = records.iter().any(|r| {
            r.intent.play_status == "expired"
                && r.execution.applied_action.as_deref().is_some_and(|a| {
                    a.starts_with("Drive(") || a == "Shoot" || a.starts_with("Pass(")
                })
        });
        (saw_play_expired, attacked, first_action)
    }

    // Arm A: expired play + defender out of position -> interrupts and attacks/acts.
    let (expired_a, attacked_a, action_a) = run_attack_arm(true, 10);
    assert!(
        expired_a && attacked_a,
        "expired play with out-of-position defender must interrupt and attack/act (got action={action_a:?})"
    );

    // Arm B (paired control): same out-of-position defender, but play is still active (elapsed=1) ->
    // no play_expired interrupt occurs.
    let (expired_b, _attacked_b, _) = run_attack_arm(true, 1);
    assert!(
        !expired_b,
        "control arm with active play must not trigger play_expired interrupt"
    );
}

/// Scenario 3 (A/B Negative): Late-game clock burn (leading in Q4, low game clock, safe shot clock)
/// vs paired non-clock-burn control (trailing in Q4 with identical clocks and Expired play) ->
/// clock-burn arm preserves Hold without premature interruption, while control arm interrupts immediately.
#[test]
fn late_game_clock_burn_preserves_legitimate_long_hold() {
    fn run_q4_arm(home_score: u16, away_score: u16) -> usize {
        let (asked, policies) = hold_only_policies();
        let (_spec, mut engine) = build_live_halfcourt_engine(303, Some(policies));
        engine.state.quarter = 4;
        engine.state.team_states[0].score_on_court = home_score;
        engine.state.team_states[1].score_on_court = away_score;
        hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 450, Some(180));
        // Flip coordinates for Q4 (Home attacks -x).
        for r in 0..30 {
            engine.state.players[r].x_m = -engine.state.players[r].x_m;
            engine.state.players[r].facing_rad =
                std::f64::consts::PI - engine.state.players[r].facing_rad;
        }
        engine.state.ball.position_m[0] = -engine.state.ball.position_m[0];
        engine.intent.play_status[0] = PlayStatus::Expired;

        step_n(&mut engine, 1);
        assert_eq!(asked.load(Ordering::Relaxed), 1, "initial Hold accepted");
        assert!(
            engine.intent.hold_commitments[0].is_some(),
            "HoldCommitment must be recorded"
        );

        step_n(&mut engine, 8);
        asked.load(Ordering::Relaxed)
    }

    // Arm A: leading by 4 in Q4 -> legitimate clock burn preserves Hold across 8 ticks.
    let asked_leading = run_q4_arm(104, 100);
    assert_eq!(
        asked_leading, 1,
        "late-game clock burn (leading in Q4) must preserve Hold without premature re-evaluation"
    );

    // Arm B (paired control): trailing by 4 in Q4 -> NOT clock burn, PlayStatus::Expired interrupts Hold!
    let asked_trailing = run_q4_arm(100, 104);
    assert!(
        asked_trailing > 1,
        "non-clock-burn control (trailing in Q4) must interrupt Hold on PlayStatus::Expired (asked={asked_trailing})"
    );
}

/// Scenario 4 (A/B Negative): Actively forming ball screen (`PlayStatus::Forming` and `Executing`) ->
/// wing defender starts tight on tick 1 (`hold_accepted_open_outlet == false`) and pulls away on
/// tick 2 to create a newly open outlet. Paired control without approaching screener interrupts via
/// `OpenWindow`, while the forming-screen arm causally suppresses the interrupt and stays patient.
#[test]
fn actively_forming_ball_screen_keeps_handler_patient() {
    fn run_screen_arm(with_approaching_screener: bool, initial_status: PlayStatus) -> usize {
        let (asked, policies) = hold_only_policies();
        let mut spec = common::make_init_spec(404);
        spec.state_hash_mode = StateHashMode::PerTickRolling;
        let play_id = spec.playbooks[0].play_id;
        let mut screen_node = common::make_graph_node(0, 40, None, &[]);
        screen_node.actions[0] =
            common::make_graph_action(PlayActionKindV2::DribbleHold, 0, 1, 0, 0.9);
        if with_approaching_screener {
            screen_node.actions[4] =
                common::make_graph_action(PlayActionKindV2::SetScreen, 4, 1, 0, 0.9);
        }
        common::attach_play_graph(
            &mut spec,
            CompiledPlaybookGraphV2 {
                play_id,
                initial_node: 0,
                nodes: vec![screen_node],
                edges: Vec::new(),
            },
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        engine.state.quarter = 1;
        engine.state.q1_game_clock_ever_started = true;
        hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 6000, Some(180));
        engine.state.active_play_id[0] = play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = if initial_status == PlayStatus::Executing {
            8
        } else {
            0
        };
        engine.state.transition_window_ds[0] = 0;
        engine.state.slot_bindings[0] =
            hoops_core::state::RoleBindings::from_raw_slots([0, 1, 2, 3, 4]);
        engine.intent.play_status[0] = initial_status;

        // Tick 1: ALL defenders tight so `hold_accepted_open_outlet[0] == false` on Hold accept.
        let off_pos = [
            (5.5, 0.0),
            (7.0, -4.5),
            (8.5, 5.5),
            (10.5, -6.2),
            (8.2, 1.5),
        ];
        let def_pos = [
            (7.2, 0.0),
            (7.7, -4.1), // tightly guarding slot 1 on tick 1
            (9.2, 5.1),
            (10.8, -5.5),
            (9.2, 1.8),
        ];
        for (slot, (x, y)) in off_pos.into_iter().enumerate() {
            let r = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
            engine.state.players[r].x_m = x;
            engine.state.players[r].y_m = y;
        }
        for (slot, (x, y)) in def_pos.into_iter().enumerate() {
            let r = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
            engine.state.players[r].x_m = x;
            engine.state.players[r].y_m = y;
        }
        let handler_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [5.5, 0.0, 1.1];
        engine.state.players[handler_r].footwork.dribble_status = DribbleStatus::Dribbling;
        engine.state.players[handler_r].action_state = PlayerActionState::Dribble;

        step_n(&mut engine, 1);
        assert_eq!(asked.load(Ordering::Relaxed), 1, "initial Hold accepted");
        assert!(
            !engine.intent.hold_accepted_open_outlet[0],
            "tick 1 must start with no open outlet so tick 2 creates a genuinely new open outlet"
        );

        // Tick 2: pull wing defender (slot 1) far away to open an outlet on slot 1.
        let def1_r = usize::from(engine.state.team_states[1].active_lineup_slots[1]);
        engine.state.players[def1_r].x_m = 11.8;
        engine.state.players[def1_r].y_m = 4.5;

        step_n(&mut engine, 3);
        asked.load(Ordering::Relaxed)
    }

    // Arm A1: forming ball screen in PlayStatus::Forming suppresses OpenWindow interrupt.
    assert_eq!(
        run_screen_arm(true, PlayStatus::Forming),
        1,
        "approaching ball screen in Forming must keep handler patient despite newly opened wing outlet"
    );
    // Arm A2: forming ball screen in PlayStatus::Executing (non-initial phase) also suppresses interrupt.
    assert_eq!(
        run_screen_arm(true, PlayStatus::Executing),
        1,
        "approaching ball screen in Executing must also keep handler patient"
    );
    // Arm B (paired control): identical newly opened wing outlet WITHOUT an approaching screener ->
    // OpenWindow causally interrupts the Hold!
    let control_asked = run_screen_arm(false, PlayStatus::Executing);
    assert!(
        control_asked > 1,
        "control arm without approaching screener must interrupt Hold on newly opened outlet (asked={control_asked})"
    );
}

/// Scenario 5: Pre-catch scan counterfactual (open vs tight defender + bobble arrival clearing)
/// AND end-to-end `SimulationEngine` high-IQ vs low-IQ reaction cadence differentiation.
#[test]
fn pre_catch_scan_counterfactual_and_individual_reaction_cadence() {
    fn run_catch_scenario(defender_dist_m: f64, will_bobble: bool) -> (bool, bool, bool, bool) {
        let (_spec, mut engine) = build_live_halfcourt_engine(505, None);
        let passer_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        let recv_r = usize::from(engine.state.team_states[0].active_lineup_slots[1]);
        let def1_r = usize::from(engine.state.team_states[1].active_lineup_slots[1]);

        engine.state.players[passer_r].x_m = 5.5;
        engine.state.players[passer_r].y_m = 0.0;
        engine.state.players[recv_r].x_m = 7.2;
        engine.state.players[recv_r].y_m = -5.0;
        engine.state.players[recv_r].vx_m_s = 0.0;
        engine.state.players[recv_r].vy_m_s = 0.0;
        engine.state.players[recv_r].facing_rad = libm::atan2(0.0_f64 - (-5.0), 12.7 - 7.2);

        engine.state.players[def1_r].x_m = 7.2 + defender_dist_m;
        engine.state.players[def1_r].y_m = -5.0;
        for slot in [0usize, 2, 3, 4] {
            let dr = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
            engine.state.players[dr].x_m = 11.5;
            engine.state.players[dr].y_m = 5.0;
        }

        engine.state.ball.owner_slot = None;
        engine.state.ball.ball_state = BallState::PassFlight;
        engine.state.ball.position_m = [6.3, -2.5, 1.4];
        engine.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: hoops_core::state::CourtSlot::try_from_raw(0).unwrap(),
            target_slot: hoops_core::state::CourtSlot::try_from_raw(1).unwrap(),
            start_pos_m: [5.5, 0.0, 1.3],
            target_pos_m: [7.2, -5.0, 1.2],
            pass_kind: hoops_core::physics::pass::CHEST,
            is_extra_pass: false,
            ticks_elapsed: 0,
            total_flight_ticks: 2,
            intercepted_by: None,
            will_bobble,
        });

        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 20,
            player_roster_idx: Some(recv_r as u8),
            max_candidates: 5,
        });

        // Step 1 tick mid-flight: pre-catch scan must be populated purely from observable court state
        // (even when `will_bobble` is pre-rolled true, no future-state leakage!).
        step_n(&mut engine, 1);
        let mid_flight_open = engine.intent.pre_catch_scan[0].is_some_and(|s| s.open_read);

        // Step remaining ticks through catch & first handler tick.
        step_n(&mut engine, 3);
        let records = engine.diagnostic_records();
        let first_rec = records
            .first()
            .expect("receiver must get ball and be diagnosed");
        let pre_catch_scanned = first_rec.perception.pre_catch_scanned;
        let opened_immediately = first_rec.decision.window_state == "evaluated"
            && first_rec.decision.feet_set_ticks <= 2;
        let pre_catch_interrupt =
            first_rec.intent.intent_interrupt_reason.as_deref() == Some("pre_catch_open_read");
        (
            mid_flight_open,
            pre_catch_scanned,
            opened_immediately,
            pre_catch_interrupt,
        )
    }

    let (open_mid, open_scanned, open_immediate, open_interrupt) = run_catch_scenario(3.2, false);
    let (tight_mid, tight_scanned, tight_immediate, tight_interrupt) =
        run_catch_scenario(0.95, false);
    let (bobble_mid, bobble_scanned, _bobble_imm, bobble_interrupt) = run_catch_scenario(3.2, true);

    assert!(open_mid && open_scanned && open_immediate && open_interrupt);
    assert!(!tight_mid && tight_scanned && !tight_immediate && !tight_interrupt);
    // Mid-flight scan must NOT leak `will_bobble`; bobble clears pre_catch_scan only upon catch arrival.
    assert!(
        bobble_mid && !bobble_scanned && !bobble_interrupt,
        "mid-flight scan must not peek at will_bobble; bobble must clear pre_catch_scan at arrival"
    );

    // Individual reaction cadence: unit check AND end-to-end SimulationEngine first-window divergence.
    let mut high_iq_attrs = [75u8; 38];
    high_iq_attrs[AttrIdx::PassVision as usize] = 96;
    high_iq_attrs[AttrIdx::ShotSelectionIq as usize] = 95;
    high_iq_attrs[AttrIdx::BallHandle as usize] = 94;
    high_iq_attrs[AttrIdx::OffBallMovement as usize] = 92;
    high_iq_attrs[AttrIdx::HelpDefenseIq as usize] = 92;
    high_iq_attrs[AttrIdx::ComposureClutch as usize] = 95;

    let mut low_iq_attrs = [75u8; 38];
    low_iq_attrs[AttrIdx::PassVision as usize] = 42;
    low_iq_attrs[AttrIdx::ShotSelectionIq as usize] = 45;
    low_iq_attrs[AttrIdx::BallHandle as usize] = 48;
    low_iq_attrs[AttrIdx::OffBallMovement as usize] = 45;
    low_iq_attrs[AttrIdx::HelpDefenseIq as usize] = 45;
    low_iq_attrs[AttrIdx::ComposureClutch as usize] = 45;

    let high_clock = PlayerDecisionClock::new(CognitiveBounds::from_attributes(&high_iq_attrs));
    let low_clock = PlayerDecisionClock::new(CognitiveBounds::from_attributes(&low_iq_attrs));
    let fast_cadence = high_clock.compute_cadence(
        &high_iq_attrs,
        DecisionRoleContext::OnBall,
        95.0,
        95.0,
        0,
        false,
        0.5,
    );
    let slow_cadence = low_clock.compute_cadence(
        &low_iq_attrs,
        DecisionRoleContext::OnBall,
        95.0,
        95.0,
        0,
        false,
        0.5,
    );
    assert!(fast_cadence < slow_cadence);

    fn first_regular_eval_feet_ticks(attrs: [u8; 38]) -> u16 {
        let mut spec = common::make_init_spec(515);
        spec.state_hash_mode = StateHashMode::PerTickRolling;
        spec.home_team.players[0].attributes.0 = attrs;
        let mut roster_bytes = hoops_core::CanonicalLeBytes::to_canonical_le_bytes(&spec.home_team);
        roster_bytes.extend_from_slice(&hoops_core::CanonicalLeBytes::to_canonical_le_bytes(
            &spec.away_team,
        ));
        spec.config_hashes.rosters_sha256 = hoops_core::sha256_bytes(&roster_bytes);
        let play_id = spec.playbooks[0].play_id;
        common::attach_play_graph(
            &mut spec,
            CompiledPlaybookGraphV2 {
                play_id,
                initial_node: 0,
                nodes: vec![common::make_graph_node(0, 60, None, &[])],
                edges: Vec::new(),
            },
        );
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        engine.state.quarter = 1;
        engine.state.q1_game_clock_ever_started = true;
        hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 6000, Some(180));
        engine.state.active_play_id[0] = play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.play_phase_elapsed_ds[0] = 0;
        engine.state.transition_window_ds[0] = 0;
        engine.intent.play_status[0] = PlayStatus::Executing;

        let off_pos = [
            (4.8, 0.0),
            (7.5, -5.2),
            (8.0, 5.2),
            (10.5, -6.2),
            (10.5, 6.2),
        ];
        let def_pos = [
            (6.4, 0.0),
            (8.2, -4.8),
            (8.6, 4.8),
            (10.7, -5.6),
            (10.7, 5.6),
        ];
        for (slot, (x, y)) in off_pos.into_iter().enumerate() {
            let r = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
            engine.state.players[r].x_m = x;
            engine.state.players[r].y_m = y;
        }
        for (slot, (x, y)) in def_pos.into_iter().enumerate() {
            let r = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
            engine.state.players[r].x_m = x;
            engine.state.players[r].y_m = y;
        }
        let handler_r = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [4.8, 0.0, 1.1];
        engine.state.players[usize::from(handler_r)]
            .footwork
            .dribble_status = DribbleStatus::Dribbling;
        engine.state.players[usize::from(handler_r)].action_state = PlayerActionState::Dribble;
        engine.state.players[usize::from(handler_r)].feet_set_ticks = 0;

        engine.enable_decision_diagnostic(DecisionDiagnosticConfig {
            from_tick: 0,
            to_tick: 25,
            player_roster_idx: Some(handler_r),
            max_candidates: 5,
        });
        step_n(&mut engine, 14);
        engine
            .diagnostic_records()
            .iter()
            .find(|r| r.decision.window_state == "evaluated")
            .expect("handler must hit first regular evaluation window without skipping")
            .decision
            .feet_set_ticks
    }

    let high_first_eval = first_regular_eval_feet_ticks(high_iq_attrs);
    let low_first_eval = first_regular_eval_feet_ticks(low_iq_attrs);
    assert!(
        high_first_eval < low_first_eval,
        "end-to-end SimulationEngine first eval must be strictly faster for high-IQ ({high_first_eval}) than low-IQ ({low_first_eval})"
    );
}

/// Scenario 5b: `PlayStatus::Broken` reachability on deflected/loose-pass offensive recovery
/// and on missing playbook definitions.
#[test]
fn play_status_broken_is_reachable_on_loose_pass_and_missing_playbook() {
    // Case A: Offense recovers a deflected/fumbled loose pass -> PlayStatus::Broken.
    let (_spec, mut engine) = build_live_halfcourt_engine(555, None);
    let handler_r = engine.state.team_states[0].active_lineup_slots[0];
    let recv_r = engine.state.team_states[0].active_lineup_slots[1];
    engine.state.game_phase = GamePhase::ReboundScramble;
    engine.state.ball.ball_state = BallState::Loose;
    engine.state.ball.owner_slot = None;
    // Place loose ball right at receiver's hands with defenders far away so offense recovers it immediately.
    let rx = engine.state.players[usize::from(recv_r)].x_m;
    let ry = engine.state.players[usize::from(recv_r)].y_m;
    engine.state.ball.position_m = [rx, ry, 0.9];
    engine.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
    for slot in 0..5 {
        let dr = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[dr].x_m = 12.0;
        engine.state.players[dr].y_m = 6.0;
    }
    engine.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
        prior_offense: CommandSide::Home,
        passer_roster_idx: handler_r,
    });
    engine.intent.loose_pass_target = Some(recv_r);
    engine.intent.play_status[0] = PlayStatus::Executing;

    step_n(&mut engine, 3);
    assert_eq!(
        engine.intent.play_status[0],
        PlayStatus::Broken,
        "offensive recovery of a deflected/loose pass must transition PlayStatus to Broken"
    );
    assert!(
        engine.intent.pre_catch_scan[0].is_none(),
        "broken play must leave pre_catch_scan cleared"
    );

    // Case B: Missing playbook definition -> update_play_status runs outside playbook guard -> Broken.
    let (_spec2, mut engine2) = build_live_halfcourt_engine(556, None);
    engine2.state.active_play_id[0] = hoops_core::PlayId::from_str_lossy("missing_playbook_id");
    engine2.intent.play_status[0] = PlayStatus::Executing;
    step_n(&mut engine2, 1);
    assert_eq!(
        engine2.intent.play_status[0],
        PlayStatus::Broken,
        "missing playbook definition must transition PlayStatus to Broken"
    );
}

/// Scenario 6: Determinism, mid-pass-flight & mid-hold checkpoint round-trips, probe ON vs OFF
/// zero RNG drift, and pre-Phase-1 `INT1` / `HSC3 v5` backward-compatibility regression tests.
#[test]
fn determinism_checkpoint_roundtrip_and_probe_zero_drift() {
    let mut spec = common::make_init_spec(606);
    spec.state_hash_mode = StateHashMode::PerTickRolling;

    // Run 1: baseline without probe, capture mid-game checkpoints at tick 220, continue to tick 440.
    let mut sink_a = VecSimSink::default();
    let mut eng_a = SimulationEngine::new(&spec, &mut sink_a).unwrap();
    let mut boundary = ReplayBoundary::opening(&eng_a.state).unwrap();
    let mut cmds = Vec::new();
    let mut wal_cp = None;
    let mut slice_cp = None;
    for t in 0..440 {
        let st = step_with_batch_ai(&mut eng_a, &mut sink_a, &mut cmds);
        if let Ok(Some((next_b, _))) = boundary.observe_step(st, &eng_a.state) {
            boundary = next_b;
        }
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
        if t == 220 {
            let snap = eng_a.capture_checkpoint_snapshot();
            let bytes = snap
                .try_to_canonical_le_bytes()
                .expect("encode WAL checkpoint");
            assert!(
                bytes.windows(4).any(|w| w == INTENT_STATE_TAG),
                "current WAL checkpoint must emit INT2 tag"
            );
            wal_cp = Some(bytes);
            if let Ok(sc) = eng_a.capture_slice_checkpoint(boundary) {
                let encoded = sc.encode().expect("encode slice checkpoint");
                assert_eq!(
                    u16::from_le_bytes([encoded[4], encoded[5]]),
                    6,
                    "current SliceCheckpointV3 must emit HSC3 version 6"
                );
                slice_cp = Some(encoded);
            }
        }
    }
    let hashes_a = eng_a.last_hashes;

    // Run 2: with diagnostic probe ON across the entire window.
    let mut sink_b = VecSimSink::default();
    let mut eng_b = SimulationEngine::new(&spec, &mut sink_b).unwrap();
    eng_b.enable_decision_diagnostic(DecisionDiagnosticConfig {
        from_tick: 0,
        to_tick: 500,
        player_roster_idx: None,
        max_candidates: 5,
    });
    for _ in 0..440 {
        let st = step_with_batch_ai(&mut eng_b, &mut sink_b, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    assert_eq!(
        eng_b.last_hashes, hashes_a,
        "diagnostic probe ON vs OFF must produce bit-for-bit identical rolling_hash"
    );
    assert_eq!(sink_b.hashes, sink_a.hashes);
    assert!(!eng_b.diagnostic_records().is_empty());

    // Run 3: restore from WAL checkpoint at tick 220 and step remaining 219 ticks.
    let decoded_wal = EngineCheckpointSnapshotV2::from_canonical_le_bytes(
        wal_cp.as_ref().expect("WAL checkpoint captured"),
    )
    .expect("decode WAL checkpoint");
    let mut sink_c = NullSimSink;
    let mut eng_c =
        SimulationEngine::from_checkpoint_snapshot(&spec, decoded_wal, &mut sink_c).unwrap();
    for _ in 221..440 {
        let st = step_with_batch_ai(&mut eng_c, &mut sink_c, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    assert_eq!(eng_c.last_hashes, hashes_a);

    // Run 4: restore from SliceCheckpointV3 (v6) captured at tick 220.
    let slice_bytes = slice_cp.expect("SliceCheckpointV3 must be captured at tick 220");
    let decoded_slice = SliceCheckpointV3::decode(&slice_bytes).expect("decode slice checkpoint");
    let mut eng_d =
        SimulationEngine::from_slice_checkpoint(&spec, &decoded_slice, MatchPolicies::default())
            .unwrap();
    let mut sink_d = NullSimSink;
    for _ in 221..440 {
        let st = step_with_batch_ai(&mut eng_d, &mut sink_d, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    assert_eq!(eng_d.last_hashes, hashes_a);

    // Run 5: Mid-pass-flight checkpoint round-trip (non-None PreCatchScan survives exact round-trip).
    let (pf_spec, mut pf_eng) = build_live_halfcourt_engine(607, None);
    pf_eng.state.ball.owner_slot = None;
    pf_eng.state.ball.ball_state = BallState::PassFlight;
    pf_eng.state.ball.position_m = [6.3, -2.5, 1.4];
    pf_eng.state.ball.pass_ctx = Some(PassFlightContext {
        passer_slot: hoops_core::state::CourtSlot::try_from_raw(0).unwrap(),
        target_slot: hoops_core::state::CourtSlot::try_from_raw(1).unwrap(),
        start_pos_m: [5.5, 0.0, 1.3],
        target_pos_m: [7.5, -5.2, 1.2],
        pass_kind: hoops_core::physics::pass::CHEST,
        is_extra_pass: false,
        ticks_elapsed: 0,
        total_flight_ticks: 3,
        intercepted_by: None,
        will_bobble: false,
    });
    step_n(&mut pf_eng, 1);
    assert!(
        pf_eng.intent.pre_catch_scan[0].is_some(),
        "mid-pass-flight tick must populate pre_catch_scan"
    );
    let pf_snap = pf_eng.capture_checkpoint_snapshot();
    let pf_bytes = pf_snap.try_to_canonical_le_bytes().unwrap();
    let pf_dec = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&pf_bytes).unwrap();
    assert_eq!(
        pf_dec.intent.as_ref().unwrap().pre_catch_scan,
        pf_eng.intent.pre_catch_scan
    );
    let mut pf_sink = NullSimSink;
    let mut pf_restored =
        SimulationEngine::from_checkpoint_snapshot(&pf_spec, pf_dec, &mut pf_sink).unwrap();
    step_n(&mut pf_eng, 10);
    step_n(&mut pf_restored, 10);
    assert_eq!(
        pf_restored.last_hashes, pf_eng.last_hashes,
        "mid-pass-flight checkpoint round-trip must match bit-for-bit"
    );

    // Run 6: Pre-Phase-1 legacy `INT1` (EngineCheckpointSnapshotV2) & `HSC3 v5` (SliceCheckpointV3)
    // backward-compatibility regression tests.
    let (_hold_spec, mut hold_eng) = build_live_halfcourt_engine(608, Some(hold_only_policies().1));
    step_n(&mut hold_eng, 1);
    assert!(hold_eng.intent.hold_commitments[0].is_some());
    hold_eng.intent.play_status[0] = PlayStatus::AdvantageCreated;
    hold_eng.intent.hold_accepted_min_def_cm[0] = 175;
    hold_eng.intent.hold_accepted_open_outlet[0] = true;

    // 6a: Build a pre-Phase-1 INT1 EngineCheckpointSnapshotV2 payload (no Phase 1 tail fields).
    let base_no_intent = EngineCheckpointSnapshotV2 {
        intent: None,
        ..hold_eng.capture_checkpoint_snapshot()
    };
    let mut legacy_int1_bytes = base_no_intent.try_to_canonical_le_bytes().unwrap();
    legacy_int1_bytes.extend_from_slice(INTENT_STATE_V1_TAG);
    hold_eng
        .intent
        .write_v1_canonical_le(&mut legacy_int1_bytes);
    let decoded_int1 = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&legacy_int1_bytes)
        .expect("legacy INT1 snapshot must decode cleanly");
    let int1_intent = decoded_int1.intent.expect("INT1 intent decoded");
    assert_eq!(
        int1_intent.hold_commitments,
        hold_eng.intent.hold_commitments
    );
    assert_eq!(int1_intent.play_status, [PlayStatus::Forming; 2]);
    assert_eq!(int1_intent.pre_catch_scan, [None; 2]);
    assert_eq!(int1_intent.hold_accepted_min_def_cm, [0; 2]);
    assert_eq!(int1_intent.hold_accepted_open_outlet, [false; 2]);

    // 6b: Encode captured live SliceCheckpointV3 as frozen HSC3 v5 and verify clean decode
    // (including trailing policies & Phase 1 default normalization).
    let v5_bytes = decoded_slice
        .encode_legacy_v5()
        .expect("encode legacy HSC3 v5");
    assert_eq!(u16::from_le_bytes([v5_bytes[4], v5_bytes[5]]), 5);
    let decoded_v5 = SliceCheckpointV3::decode(&v5_bytes).expect("decode legacy HSC3 v5");
    assert_eq!(
        decoded_v5.intent().hold_commitments,
        decoded_slice.intent().hold_commitments
    );
    assert_eq!(decoded_v5.intent().play_status, [PlayStatus::Forming; 2]);
    assert_eq!(decoded_v5.intent().pre_catch_scan, [None; 2]);
    assert_eq!(decoded_v5.intent().hold_accepted_min_def_cm, [0; 2]);
    assert_eq!(decoded_v5.intent().hold_accepted_open_outlet, [false; 2]);
}
