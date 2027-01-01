use crate::common;
use common::make_init_spec_with_ruleset;
use hoops_core::*;

#[test]
fn a_tip_into_empty_space_does_not_award_the_ball_to_a_distant_guard() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let spec = make_init_spec_with_ruleset(42, rules, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let opening_clock = engine.state.game_clock_rem_10us;
        let mut tap = None;
        for _ in 0..32 {
            let incoming_vz = engine.state.ball.velocity_m_s[2];
            assert!(matches!(
                engine.step(&mut sink),
                StepStatus::TickCompleted { .. }
            ));
            if let Some(event) = sink.events.iter().find(|e| {
                matches!(
                    e.payload,
                    GameRecordEventPayload::JumpBallTapped { ball_tapped: 1, .. }
                )
            }) {
                tap = Some(event.tick);
                assert!(
                    incoming_vz <= 0.0,
                    "tap cannot occur before the toss descends"
                );
                break;
            }
            assert!(!engine.state.game_clock_running);
            assert_eq!(engine.state.game_clock_rem_10us, opening_clock);
        }
        let tap = tap.expect("legal tap");
        assert!(engine.state.game_clock_running);
        assert!(!engine.state.shot_clock_running);
        assert_eq!(engine.state.ball.owner_slot, None);
        engine.state.ball.position_m = [0.0, 0.0, 1.35];
        engine.state.ball.velocity_m_s = [0.0, 0.0, -0.2];
        for (side, roster) in engine
            .state
            .team_states
            .iter()
            .map(|t| t.active_lineup_slots)
            .enumerate()
        {
            for (pos, r) in roster.into_iter().enumerate() {
                let p = &mut engine.state.players[usize::from(r)];
                p.x_m = if side == 0 { -9.0 } else { 9.0 };
                p.y_m = 2.0 * pos as f64 - 4.0;
                p.vx_m_s = 0.0;
                p.vy_m_s = 0.0;
            }
        }
        for _ in 0..6 {
            assert!(matches!(
                engine.step(&mut sink),
                StepStatus::TickCompleted { .. }
            ));
            assert_eq!(
                engine.state.ball.owner_slot, None,
                "assigned control without a reachable player after tap {tap}"
            );
            assert_eq!(engine.state.possession_side, None);
            assert!(!engine.state.shot_clock_running);
        }
        assert!(!sink.events.iter().any(|event| matches!(
            event.payload,
            GameRecordEventPayload::PossessionEstablished { .. }
        )));
    }
}

fn reach_fixture(
    quarter: u8,
    prior: Option<CommandSide>,
    elapsed: u32,
    rules: RuleSet,
) -> (SimulationEngine, VecSimSink) {
    let spec = make_init_spec_with_ruleset(7, rules, "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut e = SimulationEngine::new(&spec, &mut sink).unwrap();
    e.state.quarter = quarter;
    e.state.game_phase = GamePhase::LiveBall;
    e.state.game_clock_running = true;
    e.state.shot_clock_running = false;
    e.state.possession_side = None;
    e.state.ball.last_team_control_side = prior;
    e.state.ball.last_touched_by_slot = Some(4);
    e.state.ball.ball_state = BallState::Loose;
    e.state.ball.position_m = [0.0, 0.0, 1.5];
    e.state.ball.velocity_m_s = [0.0, 0.0, -0.2];
    e.state.tip_flight_ticks = 1;
    e.state.jump_ball_context = Some(JumpBallContext {
        spot: JumpBallSpot::CenterCircle,
        jumpers: [4, 19],
        toss_timer_ds: 0,
        ball_tossed: true,
        ball_tapped: true,
        is_opening_tip: quarter == 1,
    });
    hoops_core::rules::set_clocks_exact_ds(&mut e.state, 1320, prior.map(|_| 73));
    if prior.is_some() {
        e.state.shot_clock_rem_10us = Some(73 * SUB_DS_UNITS - elapsed);
    }
    for s in 0..2 {
        for (pos, r) in e.state.team_states[s]
            .active_lineup_slots
            .into_iter()
            .enumerate()
        {
            let p = &mut e.state.players[usize::from(r)];
            p.x_m = if s == 0 { -6.0 } else { 6.0 };
            p.y_m = 2.0 * pos as f64 - 4.0;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
    }
    (e, sink)
}

#[test]
fn opposite_side_can_secure_the_opening_tap_and_sets_the_arrow() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let (mut e, mut sink) = reach_fixture(1, None, 0, rules);
        // Home tipped. Put only a non-jumper from Away within the swept control window.
        e.state.players[17].x_m = 0.12;
        e.state.players[17].y_m = 0.08;
        assert!(matches!(
            e.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(e.state.ball.owner_slot, Some(7));
        assert_eq!(e.state.possession_side, Some(CommandSide::Away));
        assert_eq!(e.state.opening_tip_winner, Some(CommandSide::Away));
        assert_eq!(e.state.possession_arrow, CommandSide::Home);
        assert_eq!(e.state.shot_clock_ds, Some(240));
        assert!(e.state.shot_clock_running);
        assert_eq!(e.state.game_clock_ds, 1319);
        assert!(sink.events.iter().any(|x| matches!(
            x.payload,
            GameRecordEventPayload::PossessionEstablished {
                handler_roster_idx: 17,
                trigger_kind: 0,
                ..
            }
        )));
        assert!(!sink
            .events
            .iter()
            .any(|x| matches!(x.payload, GameRecordEventPayload::ReboundSecured { .. })));
    }
}

#[test]
fn a_jumper_needs_another_touch_or_floor_and_retained_clock_is_exact() {
    let (mut e, mut sink) = reach_fixture(2, Some(CommandSide::Home), 2310, RuleSet::nba_default());
    e.state.players[4].x_m = 0.12;
    e.state.players[4].y_m = 0.08;
    e.state.possession_arrow = CommandSide::Away;
    assert!(matches!(
        e.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(e.state.ball.owner_slot, None);
    assert_eq!(e.state.possession_side, None);
    assert_eq!(e.state.shot_clock_rem_10us, Some(73 * SUB_DS_UNITS - 2310));
    e.state.ball.position_m = [e.state.players[4].x_m, e.state.players[4].y_m, 0.15];
    e.state.ball.velocity_m_s = [0.0, 0.0, -0.6];
    assert!(matches!(
        e.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(e.state.ball.owner_slot, Some(4));
    assert_eq!(e.state.shot_clock_rem_10us, Some(73 * SUB_DS_UNITS - 2310));
    assert_eq!(e.state.possession_arrow, CommandSide::Away);
}

#[test]
fn nba_overtime_toss_and_fiba_overtime_arrow_are_distinct() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let nba = rules.clocks.shot_clock_policy == ShotClockResetPolicy::NbaRule7;
        let spec = make_init_spec_with_ruleset(7, rules, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut e = SimulationEngine::new(&spec, &mut sink).unwrap();
        e.state.game_phase = GamePhase::PeriodBreak;
        e.state.jump_ball_context = None;
        e.state.quarter = 4;
        e.state.possession_arrow = CommandSide::Away;
        e.state.opening_tip_winner = Some(CommandSide::Home);
        assert!(matches!(
            e.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(e.state.quarter, 5);
        assert!(!e.state.game_clock_running);
        if nba {
            assert_eq!(e.state.game_phase, GamePhase::JumpBall);
            let mut next = Vec::new();
            for _ in 0..70 {
                let _ = step_with_batch_ai(&mut e, &mut sink, &mut next);
                if e.state.ball.owner_slot.is_some() {
                    break;
                }
            }
            assert!(sink.events.iter().any(|x| x.quarter == 5
                && matches!(x.payload, GameRecordEventPayload::JumpBallTapped { .. })));
            assert!(sink.events.iter().any(|x| x.quarter == 5
                && matches!(
                    x.payload,
                    GameRecordEventPayload::PossessionEstablished {
                        trigger_kind: 0,
                        ..
                    }
                )));
            assert_eq!(e.state.opening_tip_winner, Some(CommandSide::Home));
        } else {
            assert_eq!(e.state.game_phase, GamePhase::InboundSetup);
            assert_eq!(e.state.inbound_context.unwrap().side, CommandSide::Away);
            assert!(
                e.state
                    .inbound_context
                    .unwrap()
                    .is_period_start_arrow_inbound
            );
        }
    }
}
