//! P1 争抢的固定职责判例。该文件只观察 `CrashAssignments`、`ReboundTarget` 与实际控球，
//! 不改碰框、反弹或落地物理；物理证据见 `physics::shot::tests`。

mod common;

use common::make_init_spec_with_ruleset;
use hoops_core::execution_hooks::{
    CrashAssignments, DecisionPoint, MatchPolicies, PolicyRegistry, ReboundTarget, TeamSide,
};
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::*;
use std::sync::{Arc, Mutex};

fn spec(seed: u64) -> MatchInitSpecV2 {
    make_init_spec_with_ruleset(seed, RuleSet::nba_default(), "h", "a", 12)
}

fn step(engine: &mut SimulationEngine, sink: &mut VecSimSink) {
    let status = step_with_batch_ai(engine, sink, &mut Vec::new());
    assert!(matches!(
        status,
        StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
    ));
}

fn scene(crash_count: u8, policies: MatchPolicies) -> (SimulationEngine, VecSimSink) {
    let spec = spec(321);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    engine.teams[0].tactics.orb_crash_count = crash_count;
    engine.tunables.resolution.rebound_tip_continue_prob = 0.0;
    engine.state.game_phase = GamePhase::ReboundScramble;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
        prior_offense: CommandSide::Home,
    });
    engine.state.scramble_ticks = 0;
    engine.state.ball.ball_state = BallState::Loose;
    engine.state.ball.owner_slot = None;
    set_clocks_exact_ds(&mut engine.state, 600, Some(100));
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    let rim = engine.geom.rim_xy(1.0);
    // Same fixed high descending loose-ball path in every duty branch.
    engine.state.ball.position_m = [rim.0 - 2.5, 0.0, 4.5];
    engine.state.ball.velocity_m_s = [0.0, 0.0, -0.5];
    let offense = [
        (rim.0 - 7.2, -2.8),
        (rim.0 - 7.2, 0.0),
        (rim.0 - 7.2, 2.8),
        (rim.0 - 7.2, 5.6),
        (rim.0 - 7.2, -5.6),
    ];
    let defense = [
        (rim.0 - 0.9, 0.0),
        (rim.0 - 6.5, 4.0),
        (rim.0 - 6.5, -4.0),
        (rim.0 - 6.5, 6.0),
        (rim.0 - 6.5, -6.0),
    ];
    for slot in 0..5 {
        for (roster, (x, y)) in [
            (
                engine.state.team_states[0].active_lineup_slots[slot],
                offense[slot],
            ),
            (
                engine.state.team_states[1].active_lineup_slots[slot],
                defense[slot],
            ),
        ] {
            let p = &mut engine.state.players[usize::from(roster)];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.z_m = 0.0;
            p.vz_m_s = 0.0;
            p.action_state = PlayerActionState::Idle;
            p.action_timer_ds = 0;
        }
    }
    (engine, sink)
}

#[test]
fn flight_phase_observes_crash_duties_and_matchup_box_outs() {
    for max_crashers in [0u8, 3] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&seen);
        let mut registry = PolicyRegistry::default();
        registry
            .register::<ReboundTarget, _>("observe", move |req, _| {
                if req.observation.player.side == TeamSide::Home {
                    capture
                        .lock()
                        .unwrap()
                        .push(req.observation.assigned_to_crash);
                }
                Ok(None)
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, ReboundTarget::ID, "observe")
            .unwrap();
        let (mut engine, mut sink) = scene(max_crashers, policies);
        let rim = engine.geom.rim_xy(1.0);
        let shooter = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.game_phase = GamePhase::ShotInFlight;
        engine.state.ball.ball_state = BallState::ShotFlight;
        engine.state.ball.position_m = [rim.0 - 8.0, 0.0, 4.2];
        engine.state.ball.velocity_m_s = [0.0, 0.0, 0.5];
        engine.state.ball.shot_ctx = Some(ShotContext {
            shot_id: 1,
            shooter_roster_idx: shooter,
            assist_roster_idx: None,
            blocker_roster_idx: None,
            shot_value: 3,
            ground_truth_is_three_pointer: true,
            release_zone: 3,
            release_x_mm: 0,
            release_y_mm: 0,
            intended_outcome: IntendedOutcomeClass::Airball,
            release_tick: 0,
            release_game_clock_ds: 600,
            whistle_tick: None,
            whistle_game_clock_ds: None,
            deferred_foul_call: None,
            flight_resolved_tick: None,
            basket_scored_tick: None,
            rim_touched: false,
            backboard_contact: BackboardContact::None,
            released_before_shot_clock_zero: true,
        });
        let def_before = engine.state.team_states[1].active_lineup_slots.map(|r| {
            let p = &engine.state.players[usize::from(r)];
            libm::hypot(p.x_m - rim.0, p.y_m)
        });
        step(&mut engine, &mut sink);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 5);
        assert_eq!(
            seen.iter().filter(|&&assigned| assigned).count(),
            max_crashers as usize
        );
        let def_after = engine.state.team_states[1].active_lineup_slots.map(|r| {
            let p = &engine.state.players[usize::from(r)];
            libm::hypot(p.x_m - rim.0, p.y_m)
        });
        assert!(
            def_after.iter().sum::<f64>() < def_before.iter().sum::<f64>(),
            "defenders must move from the arc toward matchup-based box-out positions"
        );
    }
}

#[test]
fn crash_count_changes_actor_duties_not_the_free_ball_path_or_control_rule() {
    let mut first_tick_positions = Vec::new();
    for count in [0u8, 1] {
        let crash_policy =
            move |_: hoops_core::execution_hooks::DecisionRequest<'_, CrashAssignments>,
                  _: &mut hoops_core::execution_hooks::DecisionRng<'_>| {
                Ok(Some(if count == 0 {
                    [false; 5]
                } else {
                    [true, false, false, false, false]
                }))
            };
        let mut registry = PolicyRegistry::default();
        registry
            .register::<CrashAssignments, _>("fixed", crash_policy)
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, CrashAssignments::ID, "fixed")
            .unwrap();
        let (mut engine, mut sink) = scene(count, policies);
        let start = engine.state.ball.position_m;
        step(&mut engine, &mut sink);
        first_tick_positions.push((start, engine.state.ball.position_m));
    }
    assert_eq!(
        first_tick_positions[0], first_tick_positions[1],
        "duty assignments must not alter authoritative ball physics"
    );

    // On the same high-ball path, one assigned actor can reach the first drop.
    // A control-only fixture verifies that whichever player actually recovers the
    // ball is the one named by the authoritative owner slot and ReboundSecured event.
    let mut outcomes = Vec::new();
    for count in [0u8, 1] {
        let (mut engine, mut sink) = scene(count, MatchPolicies::default());
        let rim = engine.geom.rim_xy(1.0);
        engine.state.ball.position_m = [rim.0 - 2.5, 0.0, 4.5];
        engine.state.ball.velocity_m_s = [0.0, 0.0, -0.5];
        let offense = [
            (rim.0 - 4.5, 0.0),
            (rim.0 - 8.0, 4.0),
            (rim.0 - 8.0, -4.0),
            (rim.0 - 8.0, 6.0),
            (rim.0 - 8.0, -6.0),
        ];
        let defense = [
            (rim.0 - 8.0, 0.0),
            (rim.0 - 9.0, 4.0),
            (rim.0 - 9.0, -4.0),
            (rim.0 - 10.0, 6.0),
            (rim.0 - 10.0, -6.0),
        ];
        for slot in 0..5 {
            for (r, (x, y)) in [
                (
                    engine.state.team_states[0].active_lineup_slots[slot],
                    offense[slot],
                ),
                (
                    engine.state.team_states[1].active_lineup_slots[slot],
                    defense[slot],
                ),
            ] {
                let p = &mut engine.state.players[usize::from(r)];
                p.x_m = x;
                p.y_m = y;
                p.vx_m_s = 0.0;
                p.vy_m_s = 0.0;
                p.z_m = 0.0;
                p.vz_m_s = 0.0;
                p.action_state = PlayerActionState::Idle;
                p.action_timer_ds = 0;
            }
        }
        step(&mut engine, &mut sink);
        assert_eq!(engine.state.game_phase, GamePhase::ReboundScramble);
        assert!(!sink
            .events
            .iter()
            .any(|ev| matches!(ev.payload, GameRecordEventPayload::ReboundSecured { .. })));
        for _ in 0..120 {
            step(&mut engine, &mut sink);
            if engine.state.game_phase != GamePhase::ReboundScramble {
                break;
            }
        }
        let event = sink.events.iter().find_map(|ev| match ev.payload {
            GameRecordEventPayload::ReboundSecured {
                rebounder_roster_idx,
                rebound_team,
                ..
            } => Some((rebounder_roster_idx, rebound_team)),
            _ => None,
        });
        outcomes.push((count, engine.state.ball.owner_slot, event));
    }
    for (_, owner, event) in outcomes {
        let (roster, team) = event.expect("actual ball control must emit ReboundSecured");
        assert_eq!(usize::from(roster) / 15, usize::from(team));
        assert_eq!(owner, Some(team * 5 + roster % 5));
    }
}

#[test]
fn assigned_crasher_targets_the_analytic_first_landing_point() {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<CrashAssignments, _>("slot-zero", |_, _| {
            Ok(Some([true, false, false, false, false]))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, CrashAssignments::ID, "slot-zero")
        .unwrap();
    let (mut engine, mut sink) = scene(1, policies);
    let rim = engine.geom.rim_xy(1.0);
    engine.state.ball.position_m = [rim.0 - 2.0, 0.0, 1.8];
    engine.state.ball.velocity_m_s = [1.0, 2.0, -0.5];
    let crasher = engine.state.team_states[0].active_lineup_slots[0];
    let p = &mut engine.state.players[usize::from(crasher)];
    p.x_m = rim.0 - 6.0;
    p.y_m = 0.0;
    p.vx_m_s = 0.0;
    p.vy_m_s = 0.0;
    p.facing_rad = core::f64::consts::FRAC_PI_2;
    for slot in 1..5 {
        let r = engine.state.team_states[0].active_lineup_slots[slot];
        let p = &mut engine.state.players[usize::from(r)];
        p.x_m = rim.0 - 8.0;
        p.y_m = [-4.0, -2.0, 0.0, 2.0, 4.0][slot];
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
    }
    step(&mut engine, &mut sink);
    let p = &engine.state.players[usize::from(crasher)];
    assert!(
        p.vy_m_s > 0.05,
        "the first landing is on positive-y, crasher velocity is {}",
        p.vy_m_s
    );
}

#[test]
fn rebound_target_policy_cannot_move_an_actor_out_of_bounds() {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<ReboundTarget, _>("bad", |_req, _| {
            Ok(Some(hoops_core::execution_hooks::MovementChoice {
                target_m: [1.0e6, -1.0e6],
                tempo: 2.0,
                action: None,
                cut: None,
            }))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, ReboundTarget::ID, "bad")
        .unwrap();
    let (mut engine, mut sink) = scene(1, policies);
    step(&mut engine, &mut sink);
    let nav = engine.geom.inbounds_nav_bounds(0.45);
    for roster in engine.state.team_states[0].active_lineup_slots {
        let p = &engine.state.players[usize::from(roster)];
        assert_eq!(nav.clamp(p.x_m, p.y_m), (p.x_m, p.y_m));
    }
}

#[test]
fn crash_assignment_cannot_exceed_configured_count() {
    let proposed = Arc::new(Mutex::new(Vec::new()));
    let capture = Arc::clone(&proposed);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<CrashAssignments, _>("all", move |req, _| {
            capture.lock().unwrap().push(req.observation.max_crashers);
            Ok(Some([true; 5]))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, CrashAssignments::ID, "all")
        .unwrap();
    let (mut engine, mut sink) = scene(1, policies);
    step(&mut engine, &mut sink);
    assert_eq!(proposed.lock().unwrap().as_slice(), &[1]);
    assert_eq!(
        engine.first_policy_rejection().map(|e| e.error),
        Some(hoops_core::execution_hooks::DecisionError::RejectedByEngine)
    );
}

#[test]
fn boundary_save_deflects_reachable_loose_ball_inbounds_with_symmetry_and_no_invisible_wall() {
    let mut saved_vels = [[0.0_f64; 3]; 2];
    for (idx, sign) in [1.0_f64, -1.0].into_iter().enumerate() {
        let (mut engine, mut sink) = scene(1, MatchPolicies::default());
        let half_w = engine.geom.half_width_m;
        // Place all players away except one legally in-bounds defender near the sideline.
        for side in 0..2 {
            for slot in 0..5 {
                let r = engine.state.team_states[side].active_lineup_slots[slot];
                let p = &mut engine.state.players[usize::from(r)];
                p.x_m = 0.0;
                p.y_m = 0.0;
                p.vx_m_s = 0.0;
                p.vy_m_s = 0.0;
            }
        }
        let saver_r = engine.state.team_states[1].active_lineup_slots[0];
        {
            let sp = &mut engine.state.players[usize::from(saver_r)];
            sp.x_m = 6.0 * sign;
            sp.y_m = (half_w - 0.70) * sign;
            sp.vx_m_s = 0.0;
            sp.vy_m_s = 1.5 * sign;
        }
        // Loose ball airborne just past the sideline within physical lunging reach (~0.95 m).
        engine.state.ball.position_m = [6.0 * sign, (half_w + 0.20) * sign, 1.45];
        engine.state.ball.velocity_m_s = [0.2 * sign, 1.8 * sign, -0.4];
        engine.state.ball.last_touched_by_slot = Some(5); // saver's team

        step(&mut engine, &mut sink);
        assert_eq!(
            engine.state.game_phase,
            GamePhase::ReboundScramble,
            "reachable airborne boundary ball must be saved live back in-bounds"
        );
        assert!(
            engine.state.ball.velocity_m_s[1] * sign < -1.0,
            "saved ball must deflect back toward court interior (vel={:?})",
            engine.state.ball.velocity_m_s
        );
        saved_vels[idx] = engine.state.ball.velocity_m_s;
    }
    // Verify 180-deg Home/Away symmetry of the boundary save.
    assert!((saved_vels[0][0] + saved_vels[1][0]).abs() < 1.0e-6);
    assert!((saved_vels[0][1] + saved_vels[1][1]).abs() < 1.0e-6);
    assert!((saved_vels[0][2] - saved_vels[1][2]).abs() < 1.0e-6);

    // Control case: with NO player within physical reach, the ball MUST go OOB (no invisible wall).
    let (mut engine, mut sink) = scene(1, MatchPolicies::default());
    let half_w = engine.geom.half_width_m;
    for side in 0..2 {
        for slot in 0..5 {
            let r = engine.state.team_states[side].active_lineup_slots[slot];
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = 0.0;
            p.y_m = 0.0;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
    }
    engine.state.ball.position_m = [6.0, half_w - 0.15, 0.90];
    engine.state.ball.velocity_m_s = [0.0, 3.5, -0.5];
    for _ in 0..8 {
        let _ = engine.step(&mut sink);
        if engine.state.game_phase != GamePhase::ReboundScramble {
            break;
        }
    }
    assert_eq!(
        engine.state.game_phase,
        GamePhase::WhistlePendingCommit,
        "uncontested ball heading out of bounds must trigger OOB with no invisible wall"
    );
    assert!(sink.events.iter().any(|ev| matches!(
        ev.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_OOB as u16
    )));
}

#[test]
fn seed_42_rebound_oob_rate_is_physically_realistic() {
    let spec = make_init_spec_with_ruleset(
        42,
        RuleSet::nba_default(),
        "boston_five_out",
        "mile_high_hub",
        12,
    );
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).expect("init");
    let mut cmds = Vec::new();
    for _ in 0..7_200 {
        let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    let mut live_reb = 0u32;
    let mut deadball_reb_oob = 0u32;
    for ev in &sink.events {
        if let GameRecordEventPayload::ReboundSecured {
            is_deadball_team_reb,
            ..
        } = ev.payload
        {
            if is_deadball_team_reb != 0 {
                deadball_reb_oob += 1;
            } else {
                live_reb += 1;
            }
        }
    }
    assert!(
        live_reb >= 15,
        "expected plentiful live rebounds in 1Q, got {live_reb}"
    );
    assert!(
        deadball_reb_oob <= 3,
        "dead-ball rebound OOBs should be rare (got {deadball_reb_oob} vs {live_reb} live rebounds)"
    );
}

#[test]
fn airborne_player_with_oob_reentry_pending_triggers_oob_on_rebound_touch() {
    let (mut engine, mut sink) = scene(1, MatchPolicies::default());
    let half_w = engine.geom.half_width_m;
    for side in 0..2 {
        for slot in 0..5 {
            let r = engine.state.team_states[side].active_lineup_slots[slot];
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = 0.0;
            p.y_m = 0.0;
            p.z_m = 0.0;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.vz_m_s = 0.0;
            p.oob_reentry_pending = false;
        }
    }
    // Defender jumped from out of bounds (`oob_reentry_pending == true`) and is now airborne
    // inside the sideline within reach of the loose ball.
    let def_r = engine.state.team_states[1].active_lineup_slots[0];
    {
        let dp = &mut engine.state.players[usize::from(def_r)];
        dp.x_m = 6.0;
        dp.y_m = half_w - 0.35;
        dp.z_m = 0.45;
        dp.vz_m_s = 1.2;
        dp.oob_reentry_pending = true;
    }
    engine.state.scramble_ticks = 6;
    engine.state.ball.position_m = [6.0, half_w - 0.25, 1.55];
    engine.state.ball.velocity_m_s = [0.0, 0.8, -0.5];
    engine.state.ball.last_touched_by_slot = Some(5);

    let _ = engine.step(&mut sink);
    assert_eq!(
        engine.state.game_phase,
        GamePhase::WhistlePendingCommit,
        "airborne player with oob_reentry_pending must trigger VIO_OOB on touch"
    );
    assert!(sink.events.iter().any(|ev| matches!(
        ev.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_OOB as u16
    )));
}

#[test]
fn mid_tick_oob_floor_bounce_triggers_oob_before_any_save() {
    let (mut engine, mut sink) = scene(1, MatchPolicies::default());
    let half_w = engine.geom.half_width_m;
    for side in 0..2 {
        for slot in 0..5 {
            let r = engine.state.team_states[side].active_lineup_slots[slot];
            let p = &mut engine.state.players[usize::from(r)];
            p.x_m = 0.0;
            p.y_m = 0.0;
            p.z_m = 0.0;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.oob_reentry_pending = false;
        }
    }
    // Legally in-bounds defender right next to the sideline ready to save.
    let def_r = engine.state.team_states[1].active_lineup_slots[0];
    {
        let dp = &mut engine.state.players[usize::from(def_r)];
        dp.x_m = 6.0;
        dp.y_m = half_w - 0.45;
    }
    // Ball starts just outside the sideline at z=0.24 falling at -5.0 m/s:
    // it hits the OOB floor at t ~ 0.023 s and bounces back up to z ~ 0.34 m (> 0.14 m) by tick end.
    engine.state.scramble_ticks = 6;
    engine.state.ball.position_m = [6.0, half_w + 0.12, 0.24];
    engine.state.ball.velocity_m_s = [0.0, 0.5, -5.0];
    engine.state.ball.last_touched_by_slot = Some(5);

    let _ = engine.step(&mut sink);
    assert_eq!(
        engine.state.game_phase,
        GamePhase::WhistlePendingCommit,
        "mid-tick OOB floor bounce must immediately trigger VIO_OOB even when end-of-tick z > 0.14"
    );
    assert!(
        engine.state.oob_spot_xy[1] > half_w,
        "OOB spot must record the exact mid-tick OOB floor contact point (got {:?})",
        engine.state.oob_spot_xy
    );
    assert!(sink.events.iter().any(|ev| matches!(
        ev.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_OOB as u16
    )));
}

#[test]
fn saved_inward_ball_does_not_retrigger_save_and_opp_past_line_is_left_alone() {
    // Part A (Issue 5): An already-saved ball flying fast inward near the boundary with
    // scramble_ticks >= 14 must NOT re-trigger `execute_boundary_save_inbounds`.
    {
        let (mut engine, mut sink) = scene(1, MatchPolicies::default());
        let half_w = engine.geom.half_width_m;
        for side in 0..2 {
            for slot in 0..5 {
                let r = engine.state.team_states[side].active_lineup_slots[slot];
                let p = &mut engine.state.players[usize::from(r)];
                p.x_m = 0.0;
                p.y_m = 0.0;
                p.z_m = 0.0;
                p.vx_m_s = 0.0;
                p.vy_m_s = 0.0;
                p.oob_reentry_pending = false;
            }
        }
        let def_r = engine.state.team_states[1].active_lineup_slots[0];
        {
            let dp = &mut engine.state.players[usize::from(def_r)];
            dp.x_m = 6.0;
            dp.y_m = half_w - 0.55;
            // High outward speed would trigger `must_save_tip` if `near_boundary_threat` were true.
            dp.vy_m_s = 2.8;
        }
        engine.state.scramble_ticks = 16;
        engine.state.ball.position_m = [6.0, half_w - 0.25, 1.55];
        engine.state.ball.velocity_m_s = [0.0, -4.2, -0.4];
        engine.state.ball.last_touched_by_slot = Some(5);

        step(&mut engine, &mut sink);
        assert_eq!(
            engine.state.game_phase,
            GamePhase::LiveBall,
            "already-saved ball flying fast inward must be cleanly secured rather than re-triggering boundary save"
        );
    }

    // Part B (Issue 6): When a loose ball has already crossed the boundary line
    // (`min_boundary_clearance < 0.0`) and was last touched by the opponent, an in-bounds
    // defender within reach must NOT touch it via either Path 1 or Path 2.
    {
        let (mut engine, mut sink) = scene(1, MatchPolicies::default());
        let half_w = engine.geom.half_width_m;
        for side in 0..2 {
            for slot in 0..5 {
                let r = engine.state.team_states[side].active_lineup_slots[slot];
                let p = &mut engine.state.players[usize::from(r)];
                p.x_m = 0.0;
                p.y_m = 0.0;
                p.z_m = 0.0;
                p.vx_m_s = 0.0;
                p.vy_m_s = 0.0;
                p.oob_reentry_pending = false;
            }
        }
        let def_r = engine.state.team_states[1].active_lineup_slots[0];
        {
            let dp = &mut engine.state.players[usize::from(def_r)];
            dp.x_m = 6.0;
            dp.y_m = half_w - 0.55;
        }
        engine.state.scramble_ticks = 6;
        engine.state.ball.position_m = [6.0, half_w + 0.18, 1.40];
        engine.state.ball.velocity_m_s = [0.0, 1.2, -0.4];
        // Opponent (Home, slot 0) touched it last.
        engine.state.ball.last_touched_by_slot = Some(0);

        step(&mut engine, &mut sink);
        assert_eq!(
            engine.state.game_phase,
            GamePhase::ReboundScramble,
            "in-bounds defender must not secure or save an already-past-line ball last touched by opponent"
        );
        assert_eq!(
            engine.state.ball.last_touched_by_slot,
            Some(0),
            "last_touched_by_slot must remain opponent so defender's team receives OOB possession"
        );
        assert!(
            engine.state.ball.velocity_m_s[1] > 0.5,
            "ball must continue moving OOB untouched (vel={:?})",
            engine.state.ball.velocity_m_s
        );
    }
}
