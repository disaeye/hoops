mod common;

use common::make_init_spec;
use hoops_core::execution_hooks::{
    DecisionError, DecisionPoint, MatchPolicies, OnBallAction, OnBallCadence, PassStyle,
    PolicyRegistry, TeamSide,
};
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::tactics::CandidateAction;
use hoops_core::*;

fn scene(policies: MatchPolicies, immediate_release_only: bool) -> SimulationEngine {
    let mut engine =
        SimulationEngine::new_with_policies(&make_init_spec(42), &mut NullSimSink, policies)
            .unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 4800, Some(120));
    let positions = [
        (5.5, 0.0),
        (6.3, -3.8),
        (8.0, 4.9),
        (10.0, 6.0),
        (10.4, -6.0),
        (3.0, 0.5),
        (3.2, -2.0),
        (5.5, 4.8),
        (7.0, 6.4),
        (7.5, -5.6),
    ];
    for (slot, (x, y)) in positions.into_iter().enumerate() {
        let p = &mut engine.state.players[(slot / 5) * 15 + slot % 5];
        p.x_m = x;
        p.y_m = y;
    }
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.position_m = [5.5, 0.0, 1.22];
    engine.state.ball.live_ball_03s_restricted = immediate_release_only;
    engine.state.players[0].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    engine.state.players[0].feet_set_ticks = 6;
    engine
}

#[test]
fn registered_action_and_pass_style_change_only_legal_choices() {
    for style in [PassKind::Bounce, PassKind::Reserved] {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<OnBallAction, _>("pass", |req, _| {
                assert_eq!(req.observation.player.roster, 0);
                Ok(req
                    .candidates
                    .iter()
                    .find(|a| matches!(a, CandidateAction::Pass { target_slot: 1, .. }))
                    .copied())
            })
            .unwrap();
        registry
            .register::<PassStyle, _>("style", move |req, _| {
                assert_eq!(req.observation.target_slot, 1);
                assert!(req.candidates.contains(&PassKind::Bounce));
                assert!(!req.candidates.contains(&PassKind::Reserved));
                Ok(Some(style))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, OnBallAction::ID, "pass")
            .unwrap();
        policies
            .bind(TeamSide::Home, PassStyle::ID, "style")
            .unwrap();
        let mut e = scene(policies, false);
        let mut sink = VecSimSink::default();
        step_with_batch_ai(&mut e, &mut sink, &mut Vec::new());
        let passes: Vec<_> = sink
            .events
            .iter()
            .filter_map(|event| match event.payload {
                GameRecordEventPayload::PassReleased { pass_kind, .. } => Some(pass_kind),
                _ => None,
            })
            .collect();
        if style == PassKind::Bounce {
            assert_eq!(passes, [PassKind::Bounce as u8]);
            assert_eq!(e.first_policy_rejection(), None);
        } else {
            assert!(passes.is_empty());
            let rejected = e
                .first_policy_rejection()
                .expect("expected reserved kind rejection");
            assert_eq!(rejected.point, PassStyle::ID);
            assert_eq!(rejected.error, DecisionError::RejectedByEngine);
        }
    }
}

#[test]
fn cadence_can_open_an_ordinary_read_but_candidate_validation_still_holds() {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallCadence, _>("sooner", |req, _| {
            assert_eq!(req.observation.feet_set_ticks, 2);
            Ok(Some(true))
        })
        .unwrap();
    registry
        .register::<OnBallAction, _>("bad_pivot", |req, _| {
            let illegal = CandidateAction::Pivot { dir_idx: 9 };
            assert!(!req.candidates.contains(&illegal));
            Ok(Some(illegal))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallCadence::ID, "sooner")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "bad_pivot")
        .unwrap();
    let mut e = scene(policies, false);
    e.state.players[0].feet_set_ticks = 1;
    step_with_batch_ai(&mut e, &mut NullSimSink, &mut Vec::new());
    let rejected = e
        .first_policy_rejection()
        .expect("expected illegal pivot rejection");
    assert_eq!(rejected.point, OnBallAction::ID);
    assert_eq!(rejected.error, DecisionError::RejectedByEngine);
    assert_eq!(e.state.players[0].footwork.pivot_foot, PivotFoot::Unset);
}

/// ISS-039: a registered on-ball policy must receive the facts needed to explain
/// a late-game choice — quarter, score, both clocks, attack direction, the
/// holder's own footwork and control state, the visible outlets, and the action
/// the engine has already committed to.
/// `scene` is written in first-half coordinates. From the third period on the
/// basket authority mirrors the floor, so a second-half scene must be mirrored
/// with it rather than the fixture assuming a fixed attacking side.
fn second_half_scene(policies: MatchPolicies, quarter: u8) -> SimulationEngine {
    let mut engine = scene(policies, false);
    engine.state.quarter = quarter;
    engine.state.q1_game_clock_ever_started = true;
    for player in engine.state.players.iter_mut() {
        player.x_m = -player.x_m;
        player.facing_rad = core::f64::consts::PI - player.facing_rad;
    }
    engine.state.ball.position_m[0] = -engine.state.ball.position_m[0];
    engine
}

#[test]
fn on_ball_policy_observes_the_facts_needed_to_explain_its_choice() {
    use std::sync::{Arc, Mutex};
    let seen: Arc<Mutex<Option<hoops_core::execution_hooks::OnBallObservation>>> =
        Arc::new(Mutex::new(None));
    let recorder = seen.clone();
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallAction, _>("observe", move |req, _| {
            *recorder.lock().unwrap() = Some(*req.observation);
            Ok(req.candidates.first().copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "observe")
        .unwrap();
    let mut engine = scene(policies, false);
    // Distinctive team scores: the observation must carry the committed scoreboard.
    engine.state.team_states[0].score_on_court = 101;
    engine.state.team_states[1].score_on_court = 99;
    engine.state.players[0].paint_timer_ds = 0;
    let mut sink = VecSimSink::default();
    let mut commands = Vec::new();
    for _ in 0..24 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if seen.lock().unwrap().is_some() {
            break;
        }
    }
    let observation = seen.lock().unwrap().expect("the on-ball policy was asked");

    assert_eq!(observation.player.roster, 0);
    assert_eq!(observation.quarter, engine.state.quarter);
    assert_eq!(observation.score, [101, 99]);
    assert_eq!(observation.player.game_clock_ds, engine.state.game_clock_ds);
    assert_eq!(observation.player.shot_clock_ds, engine.state.shot_clock_ds);
    // The authority, not a team-index guess.
    assert_eq!(
        observation.attack_direction,
        hoops_core::rules::attack_direction(observation.quarter, 0)
    );
    // The holder's own footwork and control: it must know whether it still owns a
    // live dribble, because that gate decides which actions are physically open.
    assert!(
        matches!(
            observation.holder.dribble_status,
            DribbleStatus::LiveTripleThreat | DribbleStatus::Dribbling
        ),
        "the holder must observe a live dribble state, got {:?}",
        observation.holder.dribble_status
    );
    assert!(!observation.holder.both_feet_locked);
    assert!(!observation.holder.airborne);
    assert!(observation.holder.steps_since_gather <= 2);
    // Visible teammates, own team only, with distances.
    let outlets: Vec<_> = observation.outlets.iter().flatten().collect();
    assert!(
        outlets.iter().any(|o| o.slot == 1),
        "the visible outlets must include the other four teammates"
    );
    assert!(outlets.iter().all(|o| o.distance_m >= 0.0));
    assert!(
        outlets.iter().all(|o| o.slot < 5),
        "only own-team slots are visible"
    );
}

/// Perturbing information the holder cannot see must not change its input.
#[test]
fn hidden_opponent_information_does_not_change_the_on_ball_observation() {
    use std::sync::{Arc, Mutex};
    let capture = |perturb: bool| {
        let seen: Arc<Mutex<Option<hoops_core::execution_hooks::OnBallObservation>>> =
            Arc::new(Mutex::new(None));
        let recorder = seen.clone();
        let mut registry = PolicyRegistry::default();
        registry
            .register::<OnBallAction, _>("observe", move |req, _| {
                *recorder.lock().unwrap() = Some(*req.observation);
                Ok(req.candidates.first().copied())
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, OnBallAction::ID, "observe")
            .unwrap();
        let mut engine = scene(policies, false);
        if perturb {
            // Hidden scouting data and the opponent's private plan only.
            for player in engine.teams[1].players.iter_mut() {
                player.tendencies.pass_vs_shoot = 1.0 - player.tendencies.pass_vs_shoot;
                player.tendencies.gamble_steal = 1.0 - player.tendencies.gamble_steal;
                player.tendencies.pnr_roll_vs_pop = 1.0 - player.tendencies.pnr_roll_vs_pop;
            }
            for roster in 15..20 {
                engine.state.players[roster].paint_timer_ds =
                    engine.state.players[roster].paint_timer_ds.wrapping_add(7);
            }
        }
        let mut sink = VecSimSink::default();
        let mut commands = Vec::new();
        for _ in 0..24 {
            step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            if seen.lock().unwrap().is_some() {
                break;
            }
        }
        let observation = seen.lock().unwrap().expect("the on-ball policy was asked");
        observation
    };
    let baseline = capture(false);
    let perturbed = capture(true);
    assert_eq!(
        baseline, perturbed,
        "hidden opponent information must not reach the holder's input"
    );
}

/// ISS-041 window contract: the on-ball window is one gate. Win-probability play
/// may ask more often, but it must not skip the gate, so a registered cadence
/// policy that declines now closes the window in the endgame too.
#[test]
fn win_probability_mode_still_honours_a_closed_on_ball_window() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let cadence = Arc::new(AtomicUsize::new(0));
    let (asked_c, cadence_c) = (asked.clone(), cadence.clone());
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallCadence, _>("never", move |_, _| {
            cadence_c.fetch_add(1, Ordering::Relaxed);
            Ok(Some(false))
        })
        .unwrap();
    registry
        .register::<OnBallAction, _>("hold", move |req, _| {
            asked_c.fetch_add(1, Ordering::Relaxed);
            Ok(req.candidates.first().copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallCadence::ID, "never")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "hold")
        .unwrap();
    // Fourth quarter, level score, one minute left: win-probability play.
    let mut engine = second_half_scene(policies, 4);
    set_clocks_exact_ds(&mut engine.state, 600, Some(120));
    let mut sink = VecSimSink::default();
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert!(
        cadence.load(Ordering::Relaxed) > 0,
        "the endgame must still consult the on-ball window"
    );
    assert_eq!(
        asked.load(Ordering::Relaxed),
        0,
        "a closed window must not reach the action policy"
    );
}

/// An objective urgency — a real shooting chance or an expiring clock — must
/// re-open the window at once, even when the window policy said "not now". This
/// keeps the unified gate from turning into a hard lockout.
#[test]
fn objective_urgency_reopens_a_closed_on_ball_window() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    for (label, clock_ds, shot_ds, move_to_rim) in [
        ("expiring game clock", 30, 120, false),
        ("expiring shot clock", 600, 40, false),
        ("rim look", 600, 120, true),
    ] {
        let asked = Arc::new(AtomicUsize::new(0));
        let asked_c = asked.clone();
        let mut registry = PolicyRegistry::default();
        registry
            .register::<OnBallCadence, _>("never", |_, _| Ok(Some(false)))
            .unwrap();
        registry
            .register::<OnBallAction, _>("hold", move |req, _| {
                asked_c.fetch_add(1, Ordering::Relaxed);
                Ok(req.candidates.first().copied())
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, OnBallCadence::ID, "never")
            .unwrap();
        policies
            .bind(TeamSide::Home, OnBallAction::ID, "hold")
            .unwrap();
        let mut engine = second_half_scene(policies, 4);
        set_clocks_exact_ds(&mut engine.state, clock_ds, Some(shot_ds));
        if move_to_rim {
            let rim = engine
                .geom
                .rim_xy(hoops_core::rules::attack_direction(4, 0));
            let handler = &mut engine.state.players[0];
            handler.x_m = rim.0 + 1.8;
            handler.y_m = 0.0;
            engine.state.ball.position_m = [handler.x_m, handler.y_m, 1.22];
        }
        let mut sink = VecSimSink::default();
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        assert!(
            asked.load(Ordering::Relaxed) > 0,
            "{label}: urgency must re-open the window despite a closed cadence"
        );
    }
}

/// A unified window must not become a hard ban on quick play: an open window is
/// asked again on the next opportunity and a second quick pass is still allowed.
#[test]
fn an_open_window_allows_repeated_quick_passes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_c = asked.clone();
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallCadence, _>("open", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<OnBallAction, _>("pass", move |req, _| {
            asked_c.fetch_add(1, Ordering::Relaxed);
            Ok(req
                .candidates
                .iter()
                .find(|a| matches!(a, CandidateAction::Pass { .. }))
                .copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallCadence::ID, "open")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "pass")
        .unwrap();
    let mut engine = second_half_scene(policies, 4);
    set_clocks_exact_ds(&mut engine.state, 600, Some(120));
    let mut sink = VecSimSink::default();
    for _ in 0..40 {
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    }
    let passes = sink
        .events
        .iter()
        .filter(|e| matches!(e.payload, GameRecordEventPayload::PassReleased { .. }))
        .count();
    assert!(
        asked.load(Ordering::Relaxed) > 1,
        "an open window must be asked again, not throttled to one read"
    );
    assert!(
        passes >= 2,
        "repeated quick passes must remain allowed, saw {passes}"
    );
}

/// A closed window and an engine rejection are different facts and must stay
/// distinguishable: only the latter is a policy rejection.
#[test]
fn a_closed_window_is_not_reported_as_a_rejection() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let asked_c = asked.clone();
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallCadence, _>("never", |_, _| Ok(Some(false)))
        .unwrap();
    registry
        .register::<OnBallAction, _>("illegal", move |_, _| {
            asked_c.fetch_add(1, Ordering::Relaxed);
            // Not in the candidate list: the engine must reject this if it is asked.
            Ok(Some(CandidateAction::Pass {
                target_slot: 3,
                receiver_cid: 0xEE,
            }))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallCadence::ID, "never")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "illegal")
        .unwrap();
    let mut engine = second_half_scene(policies, 4);
    set_clocks_exact_ds(&mut engine.state, 600, Some(120));
    let mut sink = VecSimSink::default();
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert_eq!(asked.load(Ordering::Relaxed), 0);
    assert!(
        engine.first_policy_rejection().is_none(),
        "a window that never opened is not a rejected proposal"
    );

    // Now open the window: the same illegal proposal must be recorded as a rejection.
    let mut rejected_registry = PolicyRegistry::default();
    rejected_registry
        .register::<OnBallAction, _>("illegal", |_, _| {
            // A pass to a receiver that is not offered: the engine must reject it.
            Ok(Some(CandidateAction::Pass {
                target_slot: 3,
                receiver_cid: 0xEE,
            }))
        })
        .unwrap();
    let mut policies_reject = MatchPolicies::new(rejected_registry);
    policies_reject
        .bind(TeamSide::Home, OnBallAction::ID, "illegal")
        .unwrap();
    let mut engine = second_half_scene(policies_reject, 4);
    set_clocks_exact_ds(&mut engine.state, 600, Some(120));
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    let rejection = engine
        .first_policy_rejection()
        .expect("an out-of-list proposal is a rejection");
    assert_eq!(rejection.point, OnBallAction::ID);
}

/// A defended holding scene: nobody is open, so an accepted Hold should persist
/// instead of re-reading the floor on every tick.
fn holding_scene(policies: MatchPolicies) -> SimulationEngine {
    let mut engine = second_half_scene(policies, 4);
    set_clocks_exact_ds(&mut engine.state, 600, Some(120));
    // Keep all teammates outside the holder's outlet range and defenders away
    // from the holder; this is a safe, but intentionally unattractive, Hold.
    for slot in 1..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        engine.state.players[roster].x_m = 12.0;
        engine.state.players[roster].y_m = (slot as f64 - 3.0) * 0.8;
    }
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[roster].x_m = 0.0;
        engine.state.players[roster].y_m = (slot as f64 - 2.0) * 1.2;
    }
    engine
}

fn hold_first_policy(asked: std::sync::Arc<std::sync::atomic::AtomicUsize>) -> MatchPolicies {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallCadence, _>("open", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<OnBallAction, _>("hold", move |req, _| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(req
                .candidates
                .iter()
                .find(|&&action| action == CandidateAction::Hold)
                .copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OnBallCadence::ID, "open")
        .unwrap();
    policies
        .bind(TeamSide::Home, OnBallAction::ID, "hold")
        .unwrap();
    policies
}

/// ISS-040: an accepted Hold is a commitment with a lifetime, not a one-tick no-op.
#[test]
fn an_accepted_hold_persists_without_re_deciding_every_tick() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let mut engine = holding_scene(hold_first_policy(asked.clone()));
    let mut sink = VecSimSink::default();
    let start = engine.state.sim_tick;
    let start_xy = (engine.state.players[0].x_m, engine.state.players[0].y_m);
    let mut seen_ticks = Vec::new();
    for _ in 0..12 {
        let before = asked.load(Ordering::Relaxed);
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        if asked.load(Ordering::Relaxed) > before {
            seen_ticks.push(engine.state.ball.owner_slot);
        }
        if engine.state.ball.owner_slot != Some(0) {
            break;
        }
    }
    assert!(
        asked.load(Ordering::Relaxed) < 12,
        "the commitment must suppress some of the 12 re-reads, got {}",
        asked.load(Ordering::Relaxed)
    );
    assert!(engine.state.sim_tick > start);
    // Persisting is not standing still: the holder keeps moving under its own
    // ordinary movement rather than being frozen by the commitment.
    let moved = libm::hypot(
        engine.state.players[0].x_m - start_xy.0,
        engine.state.players[0].y_m - start_xy.1,
    );
    assert!(
        moved > 1.0e-3,
        "the holding player must still move, displacement {moved}"
    );
}

#[test]
fn a_hold_rechecks_at_its_acceptance_interval() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let mut engine = holding_scene(hold_first_policy(asked.clone()));
    let mut sink = VecSimSink::default();
    let start = engine.state.sim_tick;
    for _ in 0..12 {
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    }
    assert!(
        asked.load(Ordering::Relaxed) >= 2,
        "the accepted Hold must be re-evaluated after its interval; asks={}",
        asked.load(Ordering::Relaxed)
    );
    assert!(asked.load(Ordering::Relaxed) <= 4);
    assert!(engine.state.sim_tick - start >= 12);
}

#[test]
fn a_double_team_interrupts_a_live_hold() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let mut engine = holding_scene(hold_first_policy(asked.clone()));
    let mut sink = VecSimSink::default();
    for _ in 0..4 {
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        if asked.load(Ordering::Relaxed) > 0 {
            break;
        }
    }
    let after_first = asked.load(Ordering::Relaxed);
    assert!(after_first > 0, "fixture must first accept a Hold");
    // Isolate exactly two defenders on the holder; the other three stay away.
    for slot in 0..5 {
        let defender = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[defender].x_m = engine.state.players[0].x_m + 20.0;
        engine.state.players[defender].y_m = engine.state.players[0].y_m + f64::from(slot as u8);
    }
    for slot in 0..2 {
        let defender = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[defender].x_m = engine.state.players[0].x_m + 0.2;
        engine.state.players[defender].y_m = engine.state.players[0].y_m;
    }
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert!(
        asked.load(Ordering::Relaxed) > after_first,
        "a real double-team interrupts the Hold immediately"
    );
}

#[test]
fn a_newly_open_outlet_interrupts_a_live_hold() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let asked = Arc::new(AtomicUsize::new(0));
    let mut engine = holding_scene(hold_first_policy(asked.clone()));
    let mut sink = VecSimSink::default();
    for _ in 0..4 {
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        if asked.load(Ordering::Relaxed) > 0 {
            break;
        }
    }
    let after_first = asked.load(Ordering::Relaxed);
    assert!(after_first > 0, "fixture must first accept a Hold");
    // Open a pass outlet; all defenders stay well outside the cover radius.
    let teammate = usize::from(engine.state.team_states[0].active_lineup_slots[1]);
    engine.state.players[teammate].x_m = engine.state.players[0].x_m + 4.0;
    engine.state.players[teammate].y_m = engine.state.players[0].y_m;
    for slot in 0..5 {
        let defender = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[defender].x_m = engine.state.players[teammate].x_m + 20.0;
        engine.state.players[defender].y_m = engine.state.players[teammate].y_m;
    }
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert!(
        asked.load(Ordering::Relaxed) > after_first,
        "a newly open teammate interrupts the Hold"
    );
}

#[test]
fn custom_on_ball_movement_keeps_legacy_target_and_play_handoff_lazy() {
    use hoops_core::execution_hooks::{MovementChoice, OnBallMovement, PlayHandoff};
    use hoops_core::model::PlayHandoffMode;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let setup = |custom_movement: bool| -> usize {
        let handoff_calls = Arc::new(AtomicUsize::new(0));
        let mut spec = make_init_spec(42);
        // Second phase lets `plan_play_handoff` leave the entry-phase guard and
        // consult `PlayHandoff` when the handler is in frontcourt on `spread_pnr`.
        let mut p1 = spec.playbooks[0].phases[0];
        p1.actions[0] = (0, 1, 2, 0, 0.0, 0.0, 0.82);
        spec.playbooks[0].phases.push(p1);

        let mut registry = PolicyRegistry::default();
        let handoff_counter = Arc::clone(&handoff_calls);
        registry
            .register::<PlayHandoff, _>("count_handoff", move |_, _| {
                handoff_counter.fetch_add(1, Ordering::Relaxed);
                Ok(Some(PlayHandoffMode::Release))
            })
            .unwrap();
        // Keep Stage 4 cadence closed so only Stage 5 `compute_kinematic_plans`
        // can invoke `compute_offense_kinematic_target`.
        registry
            .register::<OnBallCadence, _>("closed_cadence", |_, _| Ok(Some(false)))
            .unwrap();
        registry
            .register::<OnBallMovement, _>("custom_hold_move", |req, _| {
                Ok(Some(MovementChoice {
                    target_m: req.observation.position_m,
                    action: Some(PlayerActionState::Jog),
                    tempo: 0.4,
                    cut: None,
                }))
            })
            .unwrap();

        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, PlayHandoff::ID, "count_handoff")
            .unwrap();
        policies
            .bind(TeamSide::Home, OnBallCadence::ID, "closed_cadence")
            .unwrap();
        if custom_movement {
            policies
                .bind(TeamSide::Home, OnBallMovement::ID, "custom_hold_move")
                .unwrap();
        }

        let mut engine =
            SimulationEngine::new_with_policies(&spec, &mut NullSimSink, policies).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 1;
        engine.state.slot_bindings[0] = hoops_core::state::RoleBindings::identity();
        set_clocks_exact_ds(&mut engine.state, 4800, Some(180));
        for slot in 0..10 {
            let p = &mut engine.state.players[(slot / 5) * 15 + slot % 5];
            p.x_m = if slot < 5 { 6.0 } else { -2.0 };
            p.y_m = -4.0 + f64::from((slot % 5) as u8) * 2.0;
        }
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.position_m = [6.0, -4.0, 1.22];
        engine.state.players[0].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
        engine.state.players[0].feet_set_ticks = 0;

        let mut sink = VecSimSink::default();
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        assert_eq!(engine.first_policy_rejection(), None);
        handoff_calls.load(Ordering::Relaxed)
    };

    assert!(
        setup(false) >= 1,
        "legacy OnBallMovement fixture must invoke PlayHandoff through compute_offense_kinematic_target"
    );
    assert_eq!(
        setup(true),
        0,
        "custom OnBallMovement must keep legacy_target lazy and never trigger PlayHandoff"
    );
}
