use crate::common;
use common::make_init_spec_with_ruleset;
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::state::CourtSlot;
use hoops_core::*;

const RECEIVER: usize = 1;

fn pass_fixture(
    seed: u64,
    rules: RuleSet,
    lateral_speed: f64,
    covered: bool,
    bobble: bool,
) -> (SimulationEngine, VecSimSink) {
    let mut spec = make_init_spec_with_ruleset(seed, rules, "h", "a", 12);
    let receiver = &mut spec.home_team.players[RECEIVER];
    receiver.attributes[AttrIdx::HandsCatch] = 99;
    receiver.attributes[AttrIdx::ThreePoint] = 99;
    receiver.tendencies.pass_vs_shoot = 0.0;
    receiver.tendencies.drive_vs_pullup = 0.0;
    let mut sink = VecSimSink::default();
    let mut e = SimulationEngine::new(&spec, &mut sink).unwrap();
    e.state.sim_tick = 80;
    e.state.game_phase = GamePhase::LiveBall;
    e.state.possession_side = Some(CommandSide::Home);
    e.state.ball_in_frontcourt = true;
    e.state.ball.last_team_control_side = Some(CommandSide::Home);
    e.state.game_clock_running = true;
    e.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut e.state, 4800, Some(120));
    let points = [
        (3.0, -1.2),
        (6.1, -2.5),
        (8.4, 5.9),
        (11.4, 6.6),
        (10.1, -6.0),
        (0.2, -0.3),
        (-2.4, 1.0),
        (3.4, 4.2),
        (5.2, 6.4),
        (8.7, 6.7),
    ];
    for (slot, (x, y)) in points.into_iter().enumerate() {
        let r = e.state.team_states[slot / 5].active_lineup_slots[slot % 5] as usize;
        let p = &mut e.state.players[r];
        p.x_m = x;
        p.y_m = y;
    }
    let rim = e.geom.rim_xy(1.0);
    let p = &mut e.state.players[RECEIVER];
    p.vy_m_s = lateral_speed;
    p.facing_rad = libm::atan2(rim.1 - p.y_m, rim.0 - p.x_m);
    if covered {
        e.state.players[15].x_m = 7.1;
        e.state.players[15].y_m = -2.3;
    }
    let start = [5.8, -2.48, 1.30];
    let target = [6.1, -2.5, 1.30];
    e.state.ball.position_m = start;
    e.state.ball.ball_state = BallState::PassFlight;
    e.state.ball.pass_ctx = Some(PassFlightContext {
        passer_slot: CourtSlot::new_checked(0),
        target_slot: CourtSlot::new_checked(1),
        pass_kind: PassKind::Chest as u8,
        is_extra_pass: false,
        ticks_elapsed: 0,
        total_flight_ticks: 1,
        start_pos_m: start,
        target_pos_m: target,
        intercepted_by: None,
        will_bobble: bobble,
    });
    (e, sink)
}

fn receive(e: &mut SimulationEngine, sink: &mut VecSimSink) -> Option<u32> {
    for _ in 0..5 {
        assert!(matches!(e.step(sink), StepStatus::TickCompleted { .. }));
        if let Some(event) = sink.events.iter().rev().find(|e| {
            matches!(
                e.payload,
                GameRecordEventPayload::PassCompleted {
                    catcher_roster_idx: 1,
                    ..
                }
            )
        }) {
            return Some(event.tick);
        }
        if e.state.ball.ball_state != BallState::PassFlight {
            break;
        }
    }
    None
}

#[test]
fn residual_movement_does_not_start_dribbling() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let (mut e, mut sink) = pass_fixture(42, rules, 2.3, false, false);
        let catch = receive(&mut e, &mut sink).expect("controlled catch");
        assert_eq!(e.state.ball.ball_state, BallState::Held);
        assert!(matches!(
            e.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let p = &e.state.players[RECEIVER];
        assert_ne!(p.action_state, PlayerActionState::Drive);
        assert_eq!(
            e.state.ball.ball_state,
            BallState::Held,
            "uncommanded change after clean moving catch at {catch}: {:?}",
            p.footwork
        );
        assert_eq!(p.footwork.dribble_status, DribbleStatus::LiveTripleThreat);
        assert!(
            libm::hypot(p.vx_m_s, p.vy_m_s) > 0.75,
            "catch should retain movement without tripping the old speed-to-dribble threshold"
        );
    }
}

#[test]
fn a_pass_catcher_with_an_expiring_paint_count_can_exit() {
    // 1. Clean planted catch in the paint with expiring 3s: must either immediately finish/pass
    // (releasing the ball with zero 3s violation risk) or actively exit the paint.
    let (mut e, mut sink) = pass_fixture(42, RuleSet::nba_default(), 0.0, false, false);
    receive(&mut e, &mut sink).expect("controlled catch");
    let p = &mut e.state.players[RECEIVER];
    p.x_m = 10.8;
    p.y_m = 1.5;
    p.vx_m_s = 0.0;
    p.vy_m_s = 0.0;
    p.paint_timer_ds = 18;
    e.state.ball.position_m = [10.8, 1.5, 1.22];
    assert!(matches!(
        e.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    let t = e.last_debug_frame.player_debug[1];
    let immediate_release = matches!(
        e.state.players[RECEIVER].action_state,
        PlayerActionState::ShootJumper
            | PlayerActionState::Layup
            | PlayerActionState::Dunk
            | PlayerActionState::Pass
    ) || matches!(
        e.state.ball.ball_state,
        BallState::ShotFlight | BallState::PassFlight
    );
    let exits_paint = !e.geom.is_in_paint(
        f64::from(t.target_x_cm) / 100.0,
        f64::from(t.target_y_cm) / 100.0,
        1.0,
        0.0,
    );
    assert!(
        immediate_release || exits_paint,
        "planted catcher with expiring paint timer must either finish/pass immediately or exit paint: {t:?}, state={:?}",
        e.state.players[RECEIVER].action_state
    );

    // 2. Unplanted catch stabilization (bobble=true, immediate shot illegal): Hold must exit paint.
    let (mut e2, mut sink2) = pass_fixture(42, RuleSet::nba_default(), 2.3, false, false);
    receive(&mut e2, &mut sink2).expect("controlled catch");
    let p2 = &mut e2.state.players[RECEIVER];
    p2.x_m = 10.8;
    p2.y_m = 1.5;
    p2.vx_m_s = 0.0;
    p2.vy_m_s = 0.0;
    p2.paint_timer_ds = 18;
    e2.state.ball.position_m = [10.8, 1.5, 1.22];
    assert!(matches!(
        e2.step(&mut sink2),
        StepStatus::TickCompleted { .. }
    ));
    let t2 = e2.last_debug_frame.player_debug[1];
    assert!(
        !e2.geom.is_in_paint(
            f64::from(t2.target_x_cm) / 100.0,
            f64::from(t2.target_y_cm) / 100.0,
            1.0,
            0.0
        ),
        "paint exit must outrank catch stabilization: {t2:?}"
    );
}

#[test]
fn moving_bobbled_and_pressured_catches_do_not_take_the_planted_read() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        for (speed, covered, bobble) in
            [(2.3, false, false), (0.0, true, false), (0.0, false, true)]
        {
            let mut qualified = 0;
            for seed in [7, 18, 31, 42, 77, 91] {
                let (mut e, mut sink) = pass_fixture(seed, rules.clone(), speed, covered, bobble);
                if receive(&mut e, &mut sink).is_none() || e.state.ball.owner_slot != Some(1) {
                    continue;
                }
                let setup = e.state.players[RECEIVER].action_timer_ds;
                if bobble || speed > 0.0 {
                    assert_eq!(setup, 2);
                }
                assert!(matches!(
                    e.step(&mut sink),
                    StepStatus::TickCompleted { .. }
                ));
                assert!(e.state.ball.pending_release.is_none());
                assert!(!sink.events.iter().any(|ev| matches!(
                    ev.payload,
                    GameRecordEventPayload::ShotReleased {
                        shooter_roster_idx: 1,
                        ..
                    }
                )));
                qualified += 1;
            }
            assert!(qualified >= 2, "test needs controlled catches at speed={speed}, covered={covered}, bobble={bobble}");
        }
    }
}

#[test]
fn planted_open_catch_can_release_before_legacy_ten_ticks() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let mut attempts = Vec::new();
        // The regular action sampler is unchanged: keep searching for actual
        // chosen shots without forcing Shoot or shortening an emergency release.
        for seed in 1..=64 {
            let (mut e, mut sink) = pass_fixture(seed, rules.clone(), 0.0, false, false);
            let Some(catch) = receive(&mut e, &mut sink) else {
                continue;
            };
            let mut dribble = false;
            for _ in 0..13 {
                assert!(matches!(
                    e.step(&mut sink),
                    StepStatus::TickCompleted { .. }
                ));
                dribble |= e.state.ball.ball_state == BallState::Dribble;
                if let Some(r) = sink.events.iter().rev().find(|event| {
                    matches!(
                        event.payload,
                        GameRecordEventPayload::ShotReleased {
                            shooter_roster_idx: 1,
                            ..
                        }
                    )
                }) {
                    attempts.push((seed, r.tick - catch, dribble));
                    break;
                }
                if e.state.ball.owner_slot != Some(1) || e.state.game_phase != GamePhase::LiveBall {
                    break;
                }
            }
            if attempts.iter().any(|&(_, dt, dribble)| dt < 10 && !dribble) {
                break;
            }
        }
        eprintln!("planted catch releases (seed, ticks, any dribble): {attempts:?}");
        assert!(
            attempts
                .iter()
                .any(|&(_, ticks, dribble)| ticks < 10 && !dribble),
            "no legal quick catch-and-shoot: {attempts:?}"
        );
    }
}
