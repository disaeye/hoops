mod common;

use common::make_init_spec_with_ruleset;
use hoops_core::rules::{attack_direction, merge_same_tick_double_foul, set_clocks_exact_ds};
use hoops_core::*;

fn test_engine(rules: RuleSet) -> SimulationEngine {
    SimulationEngine::new(
        &make_init_spec_with_ruleset(29, rules, "home", "away", 12),
        &mut NullSimSink,
    )
    .unwrap()
}

fn ruling(engine: &mut SimulationEngine, call: RuleCallSnapshot) {
    let ruling_id = engine.state.next_ruling_id;
    engine.state.next_ruling_id += 1;
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: engine.state.sim_tick,
        ruling_id,
    };
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id,
        whistle_tick: engine.state.sim_tick,
        window_open_tick: engine.state.sim_tick,
        request_seq: 0,
        window_epoch: 0,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::ClosedCommitted,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: call,
        ground_truth: call,
        eligible_sides: EligibleSidesMask(0),
        period_expired_after_ruling: false,
    });
}

fn defensive_call(victim: u8, offender: u8) -> RuleCallSnapshot {
    RuleCallSnapshot {
        rule_code: RuleCode::FOUL_REACH_COMMON,
        offending_side: CommandSide::Away,
        offender_roster_idx: offender,
        victim_roster_idx: Some(victim),
        ..RuleCallSnapshot::default()
    }
}

fn advance_to_inbound(engine: &mut SimulationEngine, sink: &mut VecSimSink) -> InboundContext {
    let mut commands = Vec::new();
    for _ in 0..300 {
        step_with_batch_ai(engine, sink, &mut commands);
        if engine.state.game_phase == GamePhase::InboundSetup {
            return engine.state.inbound_context.unwrap();
        }
    }
    panic!(
        "free throws did not reach inbound: {:?}",
        engine.state.game_phase
    );
}

/// The engine's own intentional-foul whistle (a real `open_pending_ruling`
/// caller) on a transition ball handler past the backcourt circle tip with no
/// defender ahead is upgraded in place to a clear-path foul.
#[test]
fn transition_reach_foul_is_upgraded_in_place_to_clear_path_with_two_shots_and_possession() {
    let mut spec = make_init_spec_with_ruleset(123, RuleSet::nba_default(), "home", "away", 12);
    spec.intentional_foul_policy = IntentionalFoulPolicy::ForceEnabled;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = false;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
    engine.state.possession_tick = 5;
    engine.state.transition_window_ds[0] = 20;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [-3.0, 0.0, 1.0];
    engine.state.players[0].x_m = -3.0;
    engine.state.players[0].y_m = 0.0;
    engine.state.players[0].on_court_slot = Some(0);
    for roster in 15..20 {
        engine.state.players[roster].x_m = -9.0;
        engine.state.players[roster].y_m = (roster as f64 - 17.0) * 1.5;
    }
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::AwaitingPostWhistle { .. }),
        "{status:?}"
    );
    let ruling = engine
        .state
        .active_pending_ruling
        .as_ref()
        .expect("the take foul opens a ruling");
    assert_eq!(ruling.perceived_call.rule_code, RuleCode::FOUL_CLEAR_PATH);
    assert_eq!(ruling.perceived_call.ft_count, 2);
    assert_eq!(ruling.perceived_call.offending_side, CommandSide::Away);
    assert_eq!(ruling.perceived_call.victim_roster_idx, Some(0));
    assert!(sink.events.iter().any(|e| matches!(e.payload,
        GameRecordEventPayload::RefereeInitialCall { initial_rule_code, .. }
        if initial_rule_code == RuleCode::FOUL_CLEAR_PATH as u16)));

    // Without a transition window the same contact stays an ordinary reach foul.
    let mut plain_spec = spec.clone();
    plain_spec.intentional_foul_policy = IntentionalFoulPolicy::ForceEnabled;
    let mut plain_sink = VecSimSink::default();
    let mut plain = SimulationEngine::new(&plain_spec, &mut plain_sink).unwrap();
    plain.state.game_phase = GamePhase::LiveBall;
    plain.state.quarter = 2;
    plain.state.possession_side = Some(CommandSide::Home);
    plain.state.ball_in_frontcourt = false;
    plain.state.q1_game_clock_ever_started = true;
    plain.state.game_clock_running = true;
    plain.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut plain.state, 3000, Some(180));
    plain.state.possession_tick = 5;
    plain.state.ball.owner_slot = Some(0);
    plain.state.ball.last_team_control_side = Some(CommandSide::Home);
    plain.state.ball.ball_state = BallState::Dribble;
    plain.state.ball.position_m = [-3.0, 0.0, 1.0];
    plain.state.players[0].x_m = -3.0;
    plain.state.players[0].on_court_slot = Some(0);
    for roster in 15..20 {
        plain.state.players[roster].x_m = -9.0;
    }
    let status = plain.step(&mut plain_sink);
    assert!(
        matches!(status, StepStatus::AwaitingPostWhistle { .. }),
        "{status:?}"
    );
    assert_eq!(
        plain
            .state
            .active_pending_ruling
            .as_ref()
            .unwrap()
            .perceived_call
            .rule_code,
        RuleCode::FOUL_REACH_COMMON
    );

    let mut commands = Vec::new();
    // The Q2 5:00 fixture clock sits in an NBA mandatory-timeout slot, so the
    // committed clear-path penalty is administered after that dead ball.
    for _ in 0..40 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.game_phase == GamePhase::FreeThrows {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::FreeThrows);
    assert_eq!(engine.state.ft_series_queue.len, 1);
    let series = *engine.state.ft_series_queue.top_mut().unwrap();
    assert_eq!(series.total_shots, 2);
    assert!(matches!(
        series.on_complete,
        PostFtOutcome::RetainedInbound {
            side: CommandSide::Home,
            spot: InboundSpot::NearestToInterruption
        }
    ));
    let inbound = advance_to_inbound(&mut engine, &mut sink);
    assert_eq!(inbound.side, CommandSide::Home);
    assert_eq!(inbound.spot, InboundSpot::NearestToInterruption);
    assert_eq!(inbound.pending_shot_clock_ds, Some(240));
    let free_throws = sink
        .events
        .iter()
        .filter(|e| {
            matches!(
                e.payload,
                GameRecordEventPayload::FreeThrowResolved {
                    is_technical_or_flagrant: 1,
                    ..
                }
            )
        })
        .count();
    assert_eq!(free_throws, 2);
}

#[test]
fn flagrant_and_unsportsmanlike_penalties_resume_with_the_required_ball_and_clock() {
    for (rules, code, expected_spot, expected_clock) in [
        (
            RuleSet::nba_default(),
            RuleCode::FOUL_FLAGRANT_1,
            InboundSpot::FreeThrowLineExtended,
            Some(240),
        ),
        (
            RuleSet::nba_default(),
            RuleCode::FOUL_FLAGRANT_2,
            InboundSpot::FreeThrowLineExtended,
            Some(240),
        ),
        (
            RuleSet::fiba_default(),
            RuleCode::FOUL_UNSPORTSMANLIKE,
            InboundSpot::FibaFrontcourtThrowInLine,
            Some(140),
        ),
        (
            RuleSet::fiba_default(),
            RuleCode::FOUL_DISQUALIFYING,
            InboundSpot::FibaFrontcourtThrowInLine,
            Some(140),
        ),
    ] {
        let mut engine = test_engine(rules);
        let mut sink = VecSimSink::default();
        engine.state.q1_game_clock_ever_started = true;
        engine.state.possession_side = Some(CommandSide::Home);
        let mut call = defensive_call(0, 15);
        call.rule_code = code;
        call.ft_count = 2;
        ruling(&mut engine, call);
        let mut commands = Vec::new();
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        assert_eq!(
            engine.state.ft_series_queue.top_mut().unwrap().total_shots,
            2
        );
        if matches!(
            code,
            RuleCode::FOUL_FLAGRANT_2 | RuleCode::FOUL_DISQUALIFYING
        ) {
            assert!(engine.state.players[15].ejected);
            assert_ne!(engine.state.team_states[1].active_lineup_slots[0], 15);
        }
        let inbound = advance_to_inbound(&mut engine, &mut sink);
        assert_eq!(inbound.side, CommandSide::Home, "{code:?}");
        assert_eq!(inbound.spot, expected_spot, "{code:?}");
        assert_eq!(inbound.pending_shot_clock_ds, expected_clock, "{code:?}");
    }
}

#[test]
fn technical_foul_awards_one_shot_and_restores_the_original_possession() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let mut engine = test_engine(rules);
        let mut sink = VecSimSink::default();
        engine.state.q1_game_clock_ever_started = true;
        engine.state.possession_side = Some(CommandSide::Home);
        let mut call = defensive_call(0, 15);
        call.rule_code = RuleCode::FOUL_TECH_CONDUCT;
        call.ft_count = 1;
        ruling(&mut engine, call);
        let mut commands = Vec::new();
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        assert_eq!(
            engine.state.ft_series_queue.top_mut().unwrap().total_shots,
            1
        );
        let inbound = advance_to_inbound(&mut engine, &mut sink);
        assert_eq!(inbound.side, CommandSide::Home);
        assert_eq!(inbound.spot, InboundSpot::NearestToInterruption);
    }
}

#[test]
fn nba_retains_a_sixth_fouled_player_when_every_substitute_is_disqualified() {
    let mut engine = test_engine(RuleSet::nba_default());
    let mut sink = VecSimSink::default();
    engine.state.q1_game_clock_ever_started = true;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.players[15].personal_fouls = 5;
    for r in 20..27 {
        engine.state.players[r].foul_out_seq = Some(r as u8);
        engine.state.players[r].personal_fouls = 6;
    }
    let mut call = defensive_call(0, 15);
    call.ft_count = 2;
    ruling(&mut engine, call);
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert_eq!(engine.state.team_states[1].active_lineup_slots[0], 15);
    assert!(engine.state.players[15].fouled_out_staying_on_court);
    assert_eq!(engine.state.players[15].personal_fouls, 6);
    assert_eq!(
        engine.state.ft_series_queue.len, 2,
        "personal series plus the Rule 3 §I technical"
    );
    assert_eq!(
        engine.state.ft_series_queue.top_mut().unwrap().total_shots,
        1,
        "the technical free throw is administered first (Rule 12A §V-g)"
    );
    assert!(sink.events.iter().any(|e| matches!(e.payload,
        GameRecordEventPayload::FoulAssessedRecord { rule_code, offender_roster_idx: 15, .. }
        if rule_code == RuleCode::FOUL_TECH_CONDUCT as u16)));
}

#[test]
fn fiba_default_preserves_the_score_when_the_awarded_team_is_ahead() {
    // Home defaults. Art. 21.2.1: the standing score is kept only when the
    // awarded team (Away) is ahead; otherwise the official score becomes 0:2.
    for (home_score, away_score, official_home, official_away) in [(30, 20, 0, 2), (20, 30, 20, 30)]
    {
        let mut engine = test_engine(RuleSet::fiba_default());
        let mut sink = VecSimSink::default();
        engine.state.q1_game_clock_ever_started = true;
        engine.state.possession_side = Some(CommandSide::Away);
        engine.state.team_states[0].score_on_court = home_score;
        engine.state.team_states[1].score_on_court = away_score;
        for r in 0..15 {
            if r != 1 {
                engine.state.players[r].foul_out_seq = Some(r as u8);
                engine.state.players[r].personal_fouls = 5;
            }
        }
        engine.state.players[2].on_court_slot = None;
        engine.state.players[3].on_court_slot = None;
        engine.state.players[4].on_court_slot = None;
        engine.state.team_states[0].active_lineup_slots[2..].fill(ROSTER_IDX_NONE);
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: CommandSide::Away,
            offender_roster_idx: 15,
            victim_roster_idx: Some(0),
            ..RuleCallSnapshot::default()
        };
        ruling(&mut engine, call);
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        assert_eq!(engine.state.game_phase, GamePhase::GameOver);
        assert_eq!(
            engine.state.end_reason,
            Some(GameEndReason::FibaLossByDefault)
        );
        let ended = sink
            .events
            .iter()
            .find_map(|e| match e.payload {
                GameRecordEventPayload::GameEnded {
                    score_home_official,
                    score_away_official,
                    end_reason,
                    ..
                } if end_reason == GameEndReason::FibaLossByDefault as u8 => {
                    Some((score_home_official, score_away_official))
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(ended, (official_home, official_away));
    }
}

fn committed_call(engine: &mut SimulationEngine, tick: u32, call: RuleCallSnapshot) {
    let ruling_id = engine.state.next_ruling_id;
    engine.state.next_ruling_id += 1;
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id,
        whistle_tick: tick,
        window_open_tick: tick,
        request_seq: 0,
        window_epoch: 0,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::ClosedCommitted,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: call,
        ground_truth: call,
        eligible_sides: EligibleSidesMask(0),
        period_expired_after_ruling: false,
    });
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: tick,
        ruling_id,
    };
}

fn live_scene(rules: RuleSet) -> (SimulationEngine, VecSimSink) {
    let mut engine = test_engine(rules);
    let mut sink = VecSimSink::default();
    let mut commands = Vec::new();
    for _ in 0..400 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.game_phase == GamePhase::LiveBall && engine.state.ball.owner_slot.is_some()
        {
            return (engine, sink);
        }
    }
    panic!("no live possession: {:?}", engine.state.game_phase);
}

#[test]
fn same_tick_opposing_personal_fouls_merge_into_one_double_foul_without_free_throws() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let (mut engine, mut sink) = live_scene(rules.clone());
        let tick = engine.state.sim_tick;
        let off_side = engine.state.possession_side.unwrap();
        let def_side = off_side.opponent();
        let off_idx = off_side.team_index().unwrap();
        let def_idx = 1 - off_idx;
        let attacker = engine.state.team_states[off_idx].active_lineup_slots[0];
        let defender = engine.state.team_states[def_idx].active_lineup_slots[0];
        engine.state.quarter = 2;
        engine.state.game_clock_ds = 4000;
        let home_pf_before = engine.state.players[usize::from(attacker)].personal_fouls
            + engine.state.players[usize::from(defender)].personal_fouls;
        let home_team_before = engine.state.team_states[0].period_team_fouls;
        let away_team_before = engine.state.team_states[1].period_team_fouls;
        let away_clock = engine.state.shot_clock_ds;
        let first = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: def_side,
            offender_roster_idx: defender,
            victim_roster_idx: Some(attacker),
            ball_in_frontcourt_at_call: engine.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            ..RuleCallSnapshot::default()
        };
        let second = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_CHARGE,
            offending_side: off_side,
            offender_roster_idx: attacker,
            victim_roster_idx: Some(defender),
            ball_in_frontcourt_at_call: engine.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            ..RuleCallSnapshot::default()
        };
        let call = merge_same_tick_double_foul(first, second, true, &engine.ruleset).unwrap();
        assert_eq!(call.rule_code, RuleCode::FOUL_DOUBLE, "{:?}", rules.rule_id);
        committed_call(&mut engine, tick, call);
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        assert!(
            engine.state.ft_series_queue.is_empty(),
            "{:?}",
            rules.rule_id
        );
        assert_eq!(
            engine.state.game_phase,
            GamePhase::InboundSetup,
            "{:?}",
            rules.rule_id
        );
        let inbound = engine.state.inbound_context.unwrap();
        assert_eq!(inbound.side, off_side, "possession team retains the ball");
        assert_eq!(
            inbound.pending_shot_clock_ds, away_clock,
            "frontcourt clock kept"
        );
        let fouls = sink
            .events
            .iter()
            .filter(|e| {
                matches!(e.payload,
            GameRecordEventPayload::FoulAssessedRecord { rule_code, .. }
            if rule_code == RuleCode::FOUL_DOUBLE as u16)
            })
            .count();
        assert_eq!(fouls, 2, "one record per offender");
        let pf_after = engine.state.players[usize::from(attacker)].personal_fouls
            + engine.state.players[usize::from(defender)].personal_fouls;
        assert_eq!(pf_after, home_pf_before + 2);
        let is_nba = rules.clocks.shot_clock_policy == ShotClockResetPolicy::NbaRule7;
        let team_delta = engine.state.team_states[0].period_team_fouls - home_team_before
            + engine.state.team_states[1]
                .period_team_fouls
                .saturating_sub(away_team_before);
        assert_eq!(
            team_delta,
            if is_nba { 0 } else { 2 },
            "{:?}",
            rules.rule_id
        );
        assert_eq!(engine.state.end_reason, None);
    }
}

#[test]
fn same_side_or_different_tick_fouls_do_not_merge() {
    let (engine, _sink) = live_scene(RuleSet::nba_default());
    let off_side = engine.state.possession_side.unwrap();
    let def_side = off_side.opponent();
    let def_idx = 1 - off_side.team_index().unwrap();
    let a = engine.state.team_states[def_idx].active_lineup_slots[0];
    let b = engine.state.team_states[def_idx].active_lineup_slots[1];
    let victim = engine.state.team_states[1 - def_idx].active_lineup_slots[0];
    let first = RuleCallSnapshot {
        rule_code: RuleCode::FOUL_REACH_COMMON,
        offending_side: def_side,
        offender_roster_idx: a,
        victim_roster_idx: Some(victim),
        ..RuleCallSnapshot::default()
    };
    let second = RuleCallSnapshot {
        rule_code: RuleCode::FOUL_REACH_COMMON,
        offending_side: def_side,
        offender_roster_idx: b,
        victim_roster_idx: Some(victim),
        ..RuleCallSnapshot::default()
    };
    assert_eq!(
        merge_same_tick_double_foul(first, second, true, &engine.ruleset)
            .map_or(first.rule_code, |_| RuleCode::FOUL_DOUBLE),
        RuleCode::FOUL_REACH_COMMON
    );
    let other = RuleCallSnapshot {
        rule_code: RuleCode::FOUL_CHARGE,
        offending_side: off_side,
        offender_roster_idx: victim,
        victim_roster_idx: Some(a),
        ..RuleCallSnapshot::default()
    };
    assert_eq!(
        merge_same_tick_double_foul(first, other, false, &engine.ruleset)
            .map_or(first.rule_code, |_| RuleCode::FOUL_DOUBLE),
        RuleCode::FOUL_REACH_COMMON
    );
}

#[test]
fn jump_ball_violation_and_inadvertent_whistle_resume_with_the_rulebook_restart() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        // Jump-ball violation: the non-offending team inboundes at the circle with a full clock.
        let (mut engine, mut sink) = live_scene(rules.clone());
        let tick = engine.state.sim_tick;
        engine.state.game_phase = GamePhase::JumpBall;
        engine.state.possession_side = None;
        engine.state.ball.owner_slot = None;
        let home_jumper = engine.state.team_states[0].active_lineup_slots[4];
        committed_call(
            &mut engine,
            tick,
            RuleCallSnapshot {
                rule_code: RuleCode::VIO_JUMP_BALL,
                offending_side: CommandSide::Home,
                offender_roster_idx: home_jumper,
                ..RuleCallSnapshot::default()
            },
        );
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        let inbound = engine
            .state
            .inbound_context
            .expect("violation leads to a throw-in");
        assert_eq!(inbound.side, CommandSide::Away, "{:?}", rules.rule_id);
        assert_eq!(
            inbound.pending_shot_clock_ds,
            Some(240),
            "{:?}",
            rules.rule_id
        );

        // Inadvertent whistle with a team in control: that team keeps the ball and clock.
        let (mut engine, mut sink) = live_scene(rules.clone());
        let tick = engine.state.sim_tick;
        let side = engine.state.possession_side.unwrap();
        let clock = engine.state.shot_clock_ds;
        committed_call(
            &mut engine,
            tick,
            RuleCallSnapshot {
                rule_code: RuleCode::WHISTLE_INADVERTENT,
                offending_side: CommandSide::System,
                interruption_spot: InboundSpot::NearestToInterruption,
                ..RuleCallSnapshot::default()
            },
        );
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        let inbound = engine
            .state
            .inbound_context
            .expect("whistle resumes with a throw-in");
        assert_eq!(inbound.side, side, "{:?}", rules.rule_id);
        assert_eq!(inbound.pending_shot_clock_ds, clock, "{:?}", rules.rule_id);
        assert!(sink.events.iter().any(|e| matches!(e.payload,
            GameRecordEventPayload::RulingFinalized { final_rule_code, ft_shots_enqueued: 0, .. }
            if final_rule_code == RuleCode::WHISTLE_INADVERTENT as u16)));
    }
}

#[test]
fn foul_before_the_throw_in_release_keeps_the_throw_in_team_and_restarts_the_count() {
    let (mut engine, mut sink) = live_scene(RuleSet::nba_default());
    let tick = engine.state.sim_tick;
    let side = engine.state.possession_side.unwrap();
    let offender = engine.state.team_states[1 - side.team_index().unwrap()].active_lineup_slots[0];
    let ball_in_frontcourt = engine.state.ball_in_frontcourt;
    engine.state.game_phase = GamePhase::InboundSetup;
    engine.state.inbound_context = Some(InboundContext {
        side,
        spot: InboundSpot::NearestToInterruption,
        sideline_side: CourtSideLine::OppositeTableSide,
        allow_endline_run: false,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: true,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 37,
        original_spot: InboundSpot::NearestToInterruption,
        pending_shot_clock_ds: Some(140),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    });
    committed_call(
        &mut engine,
        tick,
        RuleCallSnapshot {
            rule_code: RuleCode::FOUL_INBOUND_BEFORE_RELEASE,
            offending_side: side.opponent(),
            offender_roster_idx: offender,
            ball_in_frontcourt_at_call: ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            ..RuleCallSnapshot::default()
        },
    );
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    let inbound = engine
        .state
        .inbound_context
        .expect("the throw-in is re-administered");
    assert_eq!(inbound.side, side);
    assert_eq!(inbound.inbound_5s_timer_ds, 0);
    assert_eq!(inbound.inbound_ball_at_disposal, false);
    assert_eq!(inbound.pending_shot_clock_ds, Some(140));
    assert!(engine.state.ft_series_queue.is_empty());
}

#[test]
fn offensive_foul_before_the_throw_in_release_turns_the_ball_over() {
    let (mut engine, mut sink) = live_scene(RuleSet::nba_default());
    let tick = engine.state.sim_tick;
    let side = engine.state.possession_side.unwrap();
    let inbounder = engine.state.team_states[side.team_index().unwrap()].active_lineup_slots[3];
    engine.state.game_phase = GamePhase::InboundSetup;
    engine.state.inbound_context = Some(InboundContext {
        side,
        spot: InboundSpot::NearestToInterruption,
        sideline_side: CourtSideLine::OppositeTableSide,
        allow_endline_run: false,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: true,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 12,
        original_spot: InboundSpot::NearestToInterruption,
        pending_shot_clock_ds: Some(140),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    });
    let ball_in_frontcourt = engine.state.ball_in_frontcourt;
    committed_call(
        &mut engine,
        tick,
        RuleCallSnapshot {
            rule_code: RuleCode::FOUL_INBOUND_BEFORE_RELEASE,
            offending_side: side,
            offender_roster_idx: inbounder,
            ball_in_frontcourt_at_call: ball_in_frontcourt,
            interruption_spot: InboundSpot::NearestToInterruption,
            ..RuleCallSnapshot::default()
        },
    );
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    let inbound = engine
        .state
        .inbound_context
        .expect("opponent throw-in after the turnover");
    assert_eq!(inbound.side, side.opponent());
    assert_eq!(inbound.pending_shot_clock_ds, Some(240));
}

#[test]
fn clear_path_predicate_requires_transition_control_and_no_defender_ahead() {
    let mut engine = test_engine(RuleSet::nba_default());
    let mut sink = VecSimSink::default();
    let mut commands = Vec::new();
    for _ in 0..400 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.game_phase == GamePhase::LiveBall && engine.state.ball.owner_slot.is_some()
        {
            break;
        }
    }
    let off_side = engine.state.possession_side.unwrap();
    let off_idx = off_side.team_index().unwrap();
    let def_idx = 1 - off_idx;
    let handler = engine.state.team_states[off_idx].active_lineup_slots[0];
    let defender = engine.state.team_states[def_idx].active_lineup_slots[0];
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 4;
    // Read the authoritative direction for the quarter the scene is placed in.
    let attack_dir = attack_direction(engine.state.quarter, off_idx);
    engine.state.game_clock_ds = 90;
    engine.state.transition_window_ds[off_idx] = 20;
    engine.state.team_states[def_idx].intentional_foul_mode = true;
    engine.state.ball.owner_slot = Some((off_idx * 5) as u8);
    engine.state.players[usize::from(handler)].on_court_slot = Some((off_idx * 5) as u8);
    engine.state.players[usize::from(handler)].x_m = -attack_dir * 3.0;
    engine.state.ball.position_m = [-attack_dir * 3.0, 0.0, 1.2];
    for slot in (def_idx * 5..def_idx * 5 + 5).map(|s| s as u8) {
        let r = engine.state.team_states[def_idx].active_lineup_slots[usize::from(slot) % 5];
        if r != ROSTER_IDX_NONE {
            engine.state.players[usize::from(r)].x_m = -attack_dir * 6.0;
        }
    }
    let call = RuleCallSnapshot {
        rule_code: RuleCode::FOUL_REACH_COMMON,
        offending_side: off_side.opponent(),
        offender_roster_idx: defender,
        victim_roster_idx: Some(handler),
        ..RuleCallSnapshot::default()
    };
    let qualifying = SimulationEngine::clear_path_qualifies(&engine.state, &engine.ruleset, &call);
    assert!(
        qualifying,
        "L2M does not exclude clear path; ball past the circle tip with no defender ahead"
    );

    engine.state.transition_window_ds[off_idx] = 0;
    assert!(!SimulationEngine::clear_path_qualifies(
        &engine.state,
        &engine.ruleset,
        &call
    ));
    engine.state.transition_window_ds[off_idx] = 20;
    engine.state.team_states[def_idx].intentional_foul_mode = false;
    assert!(
        !SimulationEngine::clear_path_qualifies(&engine.state, &engine.ruleset, &call),
        "a natural steal attempt stays a common foul"
    );
    engine.state.team_states[def_idx].intentional_foul_mode = true;
    engine.state.ball.position_m = [-attack_dir * 12.0, 0.0, 1.2];
    engine.state.players[usize::from(handler)].x_m = -attack_dir * 12.0;
    assert!(
        !SimulationEngine::clear_path_qualifies(&engine.state, &engine.ruleset, &call),
        "ball behind its own circle tip"
    );
    engine.state.ball.position_m = [-attack_dir * 3.0, 0.0, 1.2];
    engine.state.players[usize::from(handler)].x_m = -attack_dir * 3.0;
    engine.state.players[usize::from(defender)].x_m = attack_dir * 1.0;
    assert!(
        !SimulationEngine::clear_path_qualifies(&engine.state, &engine.ruleset, &call),
        "a defender ahead of the handler blocks clear path"
    );
    engine.state.players[usize::from(defender)].x_m = -attack_dir * 6.0;
    let mut shooting = call;
    shooting.is_shooting_foul = true;
    assert!(
        !SimulationEngine::clear_path_qualifies(&engine.state, &engine.ruleset, &shooting),
        "act of shooting is excluded"
    );
    let mut fiba_engine = test_engine(RuleSet::fiba_default());
    let fiba_state = std::mem::replace(&mut fiba_engine.state, engine.state.clone());
    assert!(
        !SimulationEngine::clear_path_qualifies(&fiba_state, &fiba_engine.ruleset, &call),
        "FIBA has no clear path"
    );
    engine.state = fiba_state;
}

fn transition_take_scene(quarter: u8, game_clock_ds: u16) -> (SimulationEngine, VecSimSink) {
    let mut spec = make_init_spec_with_ruleset(123, RuleSet::nba_default(), "home", "away", 12);
    spec.intentional_foul_policy = IntentionalFoulPolicy::ForceEnabled;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = quarter;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = false;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, game_clock_ds, Some(180));
    engine.state.possession_tick = 5;
    engine.state.transition_window_ds[0] = 20;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [-3.0, 0.0, 1.0];
    engine.state.players[0].x_m = -3.0;
    engine.state.players[0].on_court_slot = Some(0);
    let guard = (0..5)
        .position(|dp| usize::from(engine.state.defense_plans[1].matchups()[dp]) == 0)
        .unwrap();
    let guard_roster = engine.state.team_states[1].active_lineup_slots[guard];
    for roster in 15..20 {
        // the guarding take-fouler and the rest of the defense trail the handler
        engine.state.players[roster].x_m = -9.0;
    }
    engine.state.players[usize::from(guard_roster)].x_m = -6.0;
    let ahead = engine.state.team_states[1]
        .active_lineup_slots
        .iter()
        .copied()
        .find(|&r| r != ROSTER_IDX_NONE && r != guard_roster)
        .unwrap();
    // one on-court defender ahead of the handler rules out a clear path
    engine.state.players[usize::from(ahead)].x_m = 2.0;
    (engine, sink)
}

#[test]
fn transition_take_foul_from_behind_the_handler_awards_one_shot_and_the_ball() {
    let (mut engine, mut sink) = transition_take_scene(2, 3000);
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::AwaitingPostWhistle { .. }),
        "{status:?}"
    );
    let ruling = engine.state.active_pending_ruling.as_ref().unwrap();
    assert_eq!(
        ruling.perceived_call.rule_code,
        RuleCode::FOUL_TRANSITION_TAKE
    );
    assert_eq!(ruling.perceived_call.ft_count, 1);
    let mut commands = Vec::new();
    for _ in 0..40 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.game_phase == GamePhase::FreeThrows {
            break;
        }
    }
    let series = *engine
        .state
        .ft_series_queue
        .top_mut()
        .expect("one free throw");
    assert_eq!(series.total_shots, 1);
    assert!(series.is_technical_or_flagrant);
    assert!(matches!(
        series.on_complete,
        PostFtOutcome::RetainedInbound {
            side: CommandSide::Home,
            spot: InboundSpot::NearestToInterruption
        }
    ));
    let inbound = advance_to_inbound(&mut engine, &mut sink);
    assert_eq!(inbound.side, CommandSide::Home);
    assert_eq!(
        inbound.pending_shot_clock_ds,
        Some(240),
        "Rule 7 §IV: a backcourt retained possession resets to 24"
    );

    // Q4 last two minutes: the transition take is switched off.
    let (mut engine, mut sink) = transition_take_scene(4, 90);
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::AwaitingPostWhistle { .. }),
        "{status:?}"
    );
    assert_eq!(
        engine
            .state
            .active_pending_ruling
            .as_ref()
            .unwrap()
            .perceived_call
            .rule_code,
        RuleCode::FOUL_REACH_COMMON
    );
}

#[test]
fn nba_restores_the_last_fouled_out_substitute_after_an_ejection_with_a_technical() {
    let mut engine = test_engine(RuleSet::nba_default());
    let mut sink = VecSimSink::default();
    engine.state.q1_game_clock_ever_started = true;
    engine.state.possession_side = Some(CommandSide::Home);
    // every away substitute is disqualified; #26 fouled out most recently
    for r in 20..27 {
        engine.state.players[r].foul_out_seq = Some(r as u8);
        engine.state.players[r].personal_fouls = 6;
    }
    let mut call = defensive_call(0, 15);
    call.rule_code = RuleCode::FOUL_FLAGRANT_2;
    call.ft_count = 2;
    ruling(&mut engine, call);
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert!(engine.state.players[15].ejected);
    assert!(engine.state.players[15].on_court_slot.is_none());
    assert_eq!(
        engine.state.team_states[1].active_lineup_slots[0], 26,
        "Rule 3 §I-b inverse order"
    );
    assert!(engine.state.players[26].fouled_out_staying_on_court);
    assert!(sink.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::SubstitutionApplied {
            out_roster_idx: 15,
            in_roster_idx: 26,
            ..
        }
    )));
    assert!(
        sink.events.iter().any(|e| matches!(e.payload,
        GameRecordEventPayload::FoulAssessedRecord { rule_code, offender_roster_idx: 26, .. }
        if rule_code == RuleCode::FOUL_TECH_CONDUCT as u16)),
        "re-entry technical"
    );
    assert_eq!(engine.state.ft_series_queue.len, 2);
    let first = *engine.state.ft_series_queue.top_mut().unwrap();
    assert_eq!(first.total_shots, 1, "the technical is administered first");
    assert!(first.is_technical_or_flagrant);
    let inbound = advance_to_inbound(&mut engine, &mut sink);
    assert_eq!(inbound.side, CommandSide::Home);
    assert_eq!(
        inbound.spot,
        InboundSpot::FreeThrowLineExtended,
        "the flagrant possession follows"
    );
    assert_eq!(inbound.pending_shot_clock_ds, Some(240));
    assert_eq!(engine.state.end_reason, None);
}

#[test]
fn a_retained_players_next_foul_is_also_a_technical() {
    let mut engine = test_engine(RuleSet::nba_default());
    let mut sink = VecSimSink::default();
    engine.state.q1_game_clock_ever_started = true;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.players[15].personal_fouls = 5;
    for r in 20..27 {
        engine.state.players[r].foul_out_seq = Some(r as u8);
    }
    let mut first = defensive_call(0, 15);
    first.ft_count = 2;
    ruling(&mut engine, first);
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert!(engine.state.players[15].fouled_out_staying_on_court);
    // Rule 12A §V-g: the technical is shot first; the two personal shots then
    // stay live on the last miss, so no throw-in is forced here.
    let mut commands = Vec::new();
    for _ in 0..60 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.ft_series_queue.is_empty()
            && !matches!(engine.state.game_phase, GamePhase::FreeThrows)
        {
            break;
        }
    }
    let order: Vec<u8> = sink
        .events
        .iter()
        .filter_map(|e| match e.payload {
            GameRecordEventPayload::FreeThrowResolved {
                is_technical_or_flagrant,
                ..
            } => Some(is_technical_or_flagrant),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        vec![1, 0, 0],
        "technical, then the two personal shots"
    );
    assert!(engine.state.ft_series_queue.is_empty());

    // Rule 3 §I-a: all subsequent personal fouls are treated similarly.
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.inbound_context = None;
    engine.state.cursor = EngineCursor::ReadyForPreTick;
    let team_before = engine.state.team_states[1].period_team_fouls;
    let mut second = defensive_call(0, 15);
    second.ft_count = 2;
    ruling(&mut engine, second);
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    assert_eq!(engine.state.players[15].personal_fouls, 7);
    assert_eq!(
        engine.state.team_states[1].period_team_fouls,
        team_before + 1,
        "the personal foul counts; the technical does not count toward the bonus"
    );
    assert_eq!(engine.state.ft_series_queue.len, 2);
    assert_eq!(
        engine.state.ft_series_queue.top_mut().unwrap().total_shots,
        1
    );
}

/// Drives the engine's own period expiration: a live possession with 0.1 s left.
fn run_out_the_period_clock(engine: &mut SimulationEngine, sink: &mut VecSimSink) {
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.game_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 1, Some(24));
    let mut commands = Vec::new();
    for _ in 0..6 {
        step_with_batch_ai(engine, sink, &mut commands);
        if matches!(
            engine.state.game_phase,
            GamePhase::GameOver | GamePhase::PeriodBreak
        ) {
            return;
        }
    }
    panic!("period did not expire: {:?}", engine.state.game_phase);
}

#[test]
fn fiba_team_with_one_ready_player_loses_by_default_at_the_period_break() {
    let (mut engine, mut sink) = live_scene(RuleSet::fiba_default());
    engine.state.quarter = 1;
    engine.state.team_states[1].score_on_court = 18;
    for r in 0..15 {
        if r != 1 {
            engine.state.players[r].foul_out_seq = Some(r as u8);
        }
    }
    engine.state.team_states[0].active_lineup_slots[2..].fill(ROSTER_IDX_NONE);
    engine.state.players[2].on_court_slot = None;
    engine.state.players[3].on_court_slot = None;
    engine.state.players[4].on_court_slot = None;
    run_out_the_period_clock(&mut engine, &mut sink);
    assert_eq!(engine.state.game_phase, GamePhase::GameOver);
    assert_eq!(
        engine.state.end_reason,
        Some(GameEndReason::FibaLossByDefault)
    );
    // Art. 21.2.1: the awarded team (Away, 18) is ahead, so the standing score
    // is kept and no override is written.
    assert_eq!(engine.state.team_states[1].score_official_override, None);
    assert_eq!(engine.state.team_states[0].score_official_override, None);
    assert_eq!(engine.state.team_states[1].score_on_court, 18);
    assert!(sink.events.iter().any(|e| matches!(e.payload,
        GameRecordEventPayload::GameEnded { score_away_official: 18, score_home_official: 0, end_reason, .. }
        if end_reason == GameEndReason::FibaLossByDefault as u8)));

    // Negative: one eligible substitute is enough to avoid the default.
    let (mut engine, mut sink) = live_scene(RuleSet::fiba_default());
    engine.state.quarter = 1;
    for r in 0..15 {
        if r != 1 && r != 7 {
            engine.state.players[r].foul_out_seq = Some(r as u8);
        }
    }
    run_out_the_period_clock(&mut engine, &mut sink);
    assert_eq!(engine.state.game_phase, GamePhase::PeriodBreak);
    assert_eq!(engine.state.end_reason, None);
}

fn off_ball_take_scene(quarter: u8, game_clock_ds: u16) -> (SimulationEngine, VecSimSink, u8, u8) {
    let mut spec = make_init_spec_with_ruleset(123, RuleSet::nba_default(), "home", "away", 12);
    spec.intentional_foul_policy = IntentionalFoulPolicy::ForceEnabled;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = quarter;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, game_clock_ds, Some(180));
    engine.state.possession_tick = 5;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::Dribble;
    // The scene is stated in the offense's own direction: quarters differ.
    let dir = attack_direction(quarter, 0);
    engine.state.ball.position_m = [dir * 8.0, 0.0, 1.0];
    engine.state.players[0].x_m = dir * 8.0;
    engine.state.players[0].y_m = 0.0;
    engine.state.players[0].on_court_slot = Some(0);
    // every defender trails the handler by more than 3 m ...
    for roster in 15..20 {
        engine.state.players[roster].x_m = -dir * 2.0;
        engine.state.players[roster].y_m = (roster as f64 - 17.0) * 1.5;
    }
    // ... except that the away small forward is draped over the home shooting guard off the ball
    let team_mate = engine.state.team_states[0].active_lineup_slots[1];
    let defender = engine.state.team_states[1].active_lineup_slots[2];
    engine.state.players[usize::from(team_mate)].x_m = dir * 3.0;
    engine.state.players[usize::from(team_mate)].y_m = 1.0;
    engine.state.players[usize::from(defender)].x_m = dir * 3.6;
    engine.state.players[usize::from(defender)].y_m = 1.0;
    (engine, sink, team_mate, defender)
}

#[test]
fn off_ball_take_foul_in_the_last_two_minutes_is_an_away_from_the_play_foul() {
    let (mut engine, mut sink, team_mate, defender) = off_ball_take_scene(4, 90);
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::AwaitingPostWhistle { .. }),
        "{status:?}"
    );
    let clock_at_whistle = engine.state.shot_clock_ds;
    let ruling = engine.state.active_pending_ruling.as_ref().unwrap();
    assert_eq!(
        ruling.perceived_call.rule_code,
        RuleCode::FOUL_AWAY_FROM_PLAY
    );
    assert_eq!(ruling.perceived_call.ft_count, 1);
    assert_eq!(ruling.perceived_call.victim_roster_idx, Some(team_mate));
    assert_eq!(ruling.perceived_call.offender_roster_idx, defender);
    let mut commands = Vec::new();
    for _ in 0..40 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.game_phase == GamePhase::FreeThrows {
            break;
        }
    }
    let series = *engine
        .state
        .ft_series_queue
        .top_mut()
        .expect("one free throw");
    assert_eq!(series.total_shots, 1);
    assert!(series.is_technical_or_flagrant);
    assert!(matches!(
        series.on_complete,
        PostFtOutcome::RetainedInbound {
            side: CommandSide::Home,
            spot: InboundSpot::NearestToInterruption
        }
    ));
    let inbound = advance_to_inbound(&mut engine, &mut sink);
    assert_eq!(inbound.side, CommandSide::Home);
    assert_eq!(
        inbound.pending_shot_clock_ds, clock_at_whistle,
        "the shot clock at the whistle is kept"
    );

    // Outside L2M the same off-ball take foul stays a common personal foul on the same pair.
    let (mut engine, mut sink, team_mate, defender) = off_ball_take_scene(2, 3000);
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::AwaitingPostWhistle { .. }),
        "{status:?}"
    );
    let call = engine
        .state
        .active_pending_ruling
        .as_ref()
        .unwrap()
        .perceived_call;
    assert_eq!(call.rule_code, RuleCode::FOUL_REACH_COMMON);
    assert_eq!(call.victim_roster_idx, Some(team_mate));
    assert_eq!(call.offender_roster_idx, defender);
    assert_eq!(call.ft_count, 0);
}

fn hard_closeout_scene(
    rules: RuleSet,
    victim_airborne: bool,
    guard_established: bool,
) -> (SimulationEngine, VecSimSink, u8, u8) {
    let mut spec = make_init_spec_with_ruleset(123, rules, "home", "away", 12);
    spec.intentional_foul_policy = IntentionalFoulPolicy::ForceEnabled;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
    engine.state.possession_tick = 5;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [6.0, 0.0, 1.0];
    engine.state.players[0].x_m = 6.0;
    engine.state.players[0].y_m = 0.0;
    engine.state.players[0].vx_m_s = 0.0;
    engine.state.players[0].vy_m_s = 0.0;
    engine.state.players[0].on_court_slot = Some(0);
    if victim_airborne {
        // Airborne players keep horizontal momentum (no steering): the leaper
        // is flying toward the closing defender.
        engine.state.players[0].z_m = 0.45;
        engine.state.players[0].vz_m_s = 1.5;
        engine.state.players[0].vx_m_s = 3.5;
    }
    let guard = (0..5)
        .position(|dp| usize::from(engine.state.defense_plans[1].matchups()[dp]) == 0)
        .unwrap();
    let guard_roster = engine.state.team_states[1].active_lineup_slots[guard];
    for roster in 15..20 {
        engine.state.players[roster].x_m = -4.0;
        engine.state.players[roster].y_m = (roster as f64 - 17.0) * 1.5;
    }
    // the guarding defender closes out at full speed from the side
    engine.state.players[usize::from(guard_roster)].x_m = 6.6;
    engine.state.players[usize::from(guard_roster)].y_m = 0.0;
    engine.state.players[usize::from(guard_roster)].vx_m_s = -7.5;
    engine.state.players[usize::from(guard_roster)].vy_m_s = 0.0;
    engine.state.players[usize::from(guard_roster)].lgp_established_tick =
        guard_established.then_some(engine.state.sim_tick.saturating_sub(5));
    (engine, sink, 0, guard_roster)
}

#[test]
fn hard_closeout_contact_is_classified_flagrant_or_unsportsmanlike_from_observable_physics() {
    for (rules, grounded_code, airborne_code) in [
        (
            RuleSet::nba_default(),
            RuleCode::FOUL_FLAGRANT_1,
            RuleCode::FOUL_FLAGRANT_2,
        ),
        (
            RuleSet::fiba_default(),
            RuleCode::FOUL_UNSPORTSMANLIKE,
            RuleCode::FOUL_DISQUALIFYING,
        ),
    ] {
        for (airborne, expected) in [(false, grounded_code), (true, airborne_code)] {
            let (mut engine, mut sink, victim, offender) =
                hard_closeout_scene(rules.clone(), airborne, false);
            let status = engine.step(&mut sink);
            assert!(
                matches!(status, StepStatus::AwaitingPostWhistle { .. }),
                "{status:?}"
            );
            let ruling = engine.state.active_pending_ruling.as_ref().unwrap();
            assert_eq!(
                ruling.perceived_call.rule_code, expected,
                "{:?} airborne={airborne}",
                rules.rule_id
            );
            assert_eq!(ruling.perceived_call.ft_count, 2);
            assert_eq!(ruling.perceived_call.victim_roster_idx, Some(victim));
            assert_eq!(ruling.perceived_call.offender_roster_idx, offender);
            assert!(sink.events.iter().any(|e| matches!(e.payload,
                GameRecordEventPayload::RefereeInitialCall { initial_rule_code, .. }
                if initial_rule_code == expected as u16)));
            let mut commands = Vec::new();
            step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            assert!(
                engine.state.players[usize::from(offender)].ejected == airborne,
                "only the dangerous class ejects"
            );
        }
        // A sprinting closer can never hold a legal guarding position in this
        // engine (LGP is recomputed from speed every tick), so the "basketball
        // play" negative is the slow-contact case below.
    }
    // Slow contact is never excessive, airborne victim or not.
    let (mut engine, mut sink, _, guard) = hard_closeout_scene(RuleSet::nba_default(), true, false);
    engine.state.players[usize::from(guard)].vx_m_s = -1.5;
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::AwaitingPostWhistle { .. }),
        "{status:?}"
    );
    assert_eq!(
        engine
            .state
            .active_pending_ruling
            .as_ref()
            .unwrap()
            .perceived_call
            .rule_code,
        RuleCode::FOUL_REACH_COMMON
    );
}

#[test]
fn inadvertent_whistle_and_flopping_fire_through_the_live_ball_referee_path() {
    // Inadvertent whistle: the engine itself opens the ruling in live play and the
    // team in control keeps the ball and its clock.
    let (mut engine, mut sink) = live_scene(RuleSet::nba_default());
    let side = engine.state.possession_side.unwrap();
    let clock_at_whistle;
    engine.debug_referee_override = Some(RefereeOverride::InadvertentWhistle);
    // The referee path runs on ticks where the handler keeps the ball, so step
    // until the forced whistle opens (the override persists until it fires).
    let mut fired = false;
    for _ in 0..60 {
        let status = engine.step(&mut sink);
        if matches!(status, StepStatus::AwaitingPostWhistle { .. }) {
            fired = true;
            break;
        }
    }
    assert!(fired, "the inadvertent whistle must open a ruling");
    clock_at_whistle = engine.state.shot_clock_ds;
    let ruling = engine.state.active_pending_ruling.as_ref().unwrap();
    assert_eq!(
        ruling.perceived_call.rule_code,
        RuleCode::WHISTLE_INADVERTENT
    );
    assert_eq!(ruling.perceived_call.offender_roster_idx, ROSTER_IDX_NONE);
    let mut commands = Vec::new();
    step_with_batch_ai(&mut engine, &mut sink, &mut commands);
    let inbound = engine
        .state
        .inbound_context
        .expect("play resumes with a throw-in");
    assert_eq!(inbound.side, side);
    assert_eq!(inbound.pending_shot_clock_ds, clock_at_whistle);
    assert!(engine.state.ft_series_queue.is_empty());
    assert!(sink.events.iter().any(|e| matches!(e.payload,
        GameRecordEventPayload::RulingFinalized { final_rule_code, ft_shots_enqueued: 0, .. }
        if final_rule_code == RuleCode::WHISTLE_INADVERTENT as u16)));

    // Flopping: a soft contact on the handler that draws no call is judged a flop;
    // one technical free throw for the defense, the offense keeps the ball.
    let (mut engine, mut sink) = live_scene(RuleSet::nba_default());
    let side = engine.state.possession_side.unwrap();
    let handler_slot = engine.state.ball.owner_slot.unwrap();
    let handler_team = usize::from(handler_slot) / 5;
    let defender_team = 1 - handler_team;
    let defender = engine.state.team_states[defender_team].active_lineup_slots[0];
    let (hx, hy) = (
        engine.state.players[usize::from(
            engine.state.team_states[handler_team].active_lineup_slots
                [usize::from(handler_slot) % 5],
        )]
        .x_m,
        engine.state.players[usize::from(
            engine.state.team_states[handler_team].active_lineup_slots
                [usize::from(handler_slot) % 5],
        )]
        .y_m,
    );
    // park the other defenders far away and drape one softly on the handler
    for p_pos in 1..5 {
        let r = engine.state.team_states[defender_team].active_lineup_slots[p_pos];
        if r != ROSTER_IDX_NONE {
            engine.state.players[usize::from(r)].x_m = -12.0;
            engine.state.players[usize::from(r)].y_m = 0.0;
        }
    }
    let rad = 0.45;
    engine.state.players[usize::from(defender)].x_m = hx + rad;
    engine.state.players[usize::from(defender)].y_m = hy;
    engine.state.players[usize::from(defender)].vx_m_s = -0.8;
    engine.state.players[usize::from(defender)].vy_m_s = 0.0;
    engine.debug_referee_override = Some(RefereeOverride::Flopping);
    let mut fired = false;
    for _ in 0..60 {
        // re-drape the defender every tick so a soft contact is always available
        let h = engine.state.team_states[handler_team].active_lineup_slots
            [usize::from(handler_slot) % 5];
        let (hx, hy) = (
            engine.state.players[usize::from(h)].x_m,
            engine.state.players[usize::from(h)].y_m,
        );
        engine.state.players[usize::from(defender)].x_m = hx + rad;
        engine.state.players[usize::from(defender)].y_m = hy;
        engine.state.players[usize::from(defender)].vx_m_s = -0.8;
        engine.state.players[usize::from(defender)].vy_m_s = 0.0;
        let status = engine.step(&mut sink);
        if matches!(status, StepStatus::AwaitingPostWhistle { .. }) {
            fired = true;
            break;
        }
    }
    assert!(fired, "the soft contact must be judged a flop");
    let ruling = engine.state.active_pending_ruling.as_ref().unwrap();
    assert_eq!(
        ruling.perceived_call.rule_code,
        RuleCode::FOUL_TECH_FLOPPING,
        "soft contact"
    );
    assert_eq!(ruling.perceived_call.ft_count, 1);
    let offender = ruling.perceived_call.offender_roster_idx;
    assert_eq!(
        usize::from(offender) / 15,
        handler_team,
        "the handler sold the contact"
    );
    step_with_batch_ai(&mut engine, &mut sink, &mut commands);
    let series = *engine
        .state
        .ft_series_queue
        .top_mut()
        .expect("one technical free throw");
    assert_eq!(series.total_shots, 1);
    assert!(series.is_technical_or_flagrant);
    assert_eq!(
        usize::from(series.shooter_roster_idx) / 15,
        defender_team,
        "the defense shoots"
    );
    assert_eq!(
        engine.state.players[usize::from(offender)].personal_fouls,
        0,
        "no personal foul"
    );
    let inbound = advance_to_inbound(&mut engine, &mut sink);
    assert_eq!(inbound.side, side, "the offense keeps possession");
}

#[test]
fn receiver_contact_before_the_throw_in_release_re_administers_the_throw_in() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let (mut engine, mut sink) = live_scene(rules.clone());
        let tick = engine.state.sim_tick;
        let side = engine.state.possession_side.unwrap();
        let off_idx = side.team_index().unwrap();
        let def_idx = 1 - off_idx;
        engine.state.game_phase = GamePhase::InboundSetup;
        engine.state.inbound_context = Some(InboundContext {
            side,
            spot: InboundSpot::NearestToInterruption,
            sideline_side: CourtSideLine::OppositeTableSide,
            allow_endline_run: false,
            stop_clock_until_touch: true,
            inbound_ball_at_disposal: false,
            inbound_touched_court_player: false,
            inbound_5s_timer_ds: 0,
            original_spot: InboundSpot::NearestToInterruption,
            pending_shot_clock_ds: Some(140),
            is_period_start_arrow_inbound: false,
            allow_both_sides_advance: false,
            post_made_fg: false,
            post_made_last_ft: false,
        });
        // Drive one inbound tick so the formation (inbounder/receiver spots) is laid out.
        let mut commands = Vec::new();
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        assert_eq!(
            engine.state.game_phase,
            GamePhase::InboundSetup,
            "{:?}",
            rules.rule_id
        );
        let inb = engine.state.inbound_context.clone().unwrap();
        assert_eq!(inb.side, side);
        // Drape a defender on every non-inbounding offensive player, so whichever
        // slot the engine picked as the receiver has a real contact pair.
        let inbounder_pos = 3usize;
        let pairs: Vec<(u8, u8)> = (0..5)
            .filter(|&p| p != inbounder_pos)
            .map(|p| {
                (
                    engine.state.team_states[off_idx].active_lineup_slots[p],
                    engine.state.team_states[def_idx].active_lineup_slots[p],
                )
            })
            .collect();
        // Airborne players keep their momentum (no steering), so the defender's
        // real closing speed reaches the CCD unchanged (no override needed).
        let drape = |engine: &mut SimulationEngine| {
            for &(recv, def) in &pairs {
                let (rx, ry) = (
                    engine.state.players[usize::from(recv)].x_m,
                    engine.state.players[usize::from(recv)].y_m,
                );
                let d = &mut engine.state.players[usize::from(def)];
                d.x_m = rx + 0.25;
                d.y_m = ry;
                d.vx_m_s = -2.5;
                d.vy_m_s = 0.0;
                d.z_m = 0.3;
                d.vz_m_s = 0.5;
                let r = &mut engine.state.players[usize::from(recv)];
                r.vx_m_s = 0.0;
                r.vy_m_s = 0.0;
                r.z_m = 0.3;
                r.vz_m_s = 0.5;
            }
        };
        engine.debug_referee_override = Some(RefereeOverride::InboundBump);
        let mut opened = false;
        for _ in 0..8 {
            drape(&mut engine);
            let status = engine.step(&mut sink);
            if matches!(status, StepStatus::AwaitingPostWhistle { .. }) {
                opened = true;
                break;
            }
        }
        assert!(
            opened,
            "{:?}: the receiver contact must be whistled",
            rules.rule_id
        );
        let ruling = engine.state.active_pending_ruling.as_ref().unwrap();
        assert_eq!(
            ruling.perceived_call.rule_code,
            RuleCode::FOUL_INBOUND_BEFORE_RELEASE
        );
        assert!(
            pairs.iter().any(|&(recv, def)| {
                ruling.perceived_call.offender_roster_idx == def
                    && ruling.perceived_call.victim_roster_idx == Some(recv)
            }),
            "the whistled pair must be a draped receiver/defender pair: {:?}",
            ruling.perceived_call
        );
        assert_ne!(ruling.perceived_call.offending_side, side);
        let _ = tick;
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        assert_eq!(
            engine.state.game_phase,
            GamePhase::InboundSetup,
            "{:?}",
            rules.rule_id
        );
        let again = engine
            .state
            .inbound_context
            .expect("re-administered throw-in");
        assert_eq!(again.side, side);
        assert_eq!(again.spot, InboundSpot::NearestToInterruption);
        assert_eq!(again.inbound_5s_timer_ds, 0);
        assert!(
            engine.state.ft_series_queue.is_empty(),
            "no bonus in this scene"
        );
        assert!(sink.events.iter().any(|e| matches!(e.payload,
            GameRecordEventPayload::RefereeInitialCall { initial_rule_code, .. }
            if initial_rule_code == RuleCode::FOUL_INBOUND_BEFORE_RELEASE as u16)));
    }
}

#[test]
fn jump_ball_taps_only_after_the_apex_so_the_violation_cannot_occur() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let mut engine = test_engine(rules.clone());
        let mut sink = VecSimSink::default();
        assert_eq!(
            engine.state.game_phase,
            GamePhase::JumpBall,
            "{:?}",
            rules.rule_id
        );
        let mut toss_samples = Vec::new();
        let mut tap = None;
        for _ in 0..60 {
            let pre_toss = engine.state.jump_ball_context.as_ref().unwrap().ball_tossed;
            if pre_toss {
                toss_samples.push((
                    engine.state.ball.position_m[2],
                    engine.state.ball.velocity_m_s[2],
                ));
            }
            let status = engine.step(&mut sink);
            assert!(
                matches!(status, StepStatus::TickCompleted { .. }),
                "{status:?}"
            );
            assert!(
                engine.state.active_pending_ruling.is_none(),
                "{:?}: a jump-ball violation must never open by construction",
                rules.rule_id
            );
            if sink
                .events
                .iter()
                .any(|e| matches!(e.payload, GameRecordEventPayload::JumpBallTapped { .. }))
            {
                assert!(pre_toss, "a tap cannot occur before the toss");
                tap = Some((engine.state.sim_tick, engine.state.ball.position_m[2]));
                break;
            }
        }
        let (tap_tick, tap_z) = tap.expect("the opening tip is tapped");
        let &(launch_z, launch_vz) = toss_samples.first().expect("physical toss");
        let &(pre_tap_z, pre_tap_vz) = toss_samples.last().unwrap();
        assert!(launch_vz > 0.0);
        let g = hoops_core::model::GRAVITY_M_S2;
        let apex_z = launch_z + launch_vz * launch_vz / (2.0 * g);
        // The new toss stages the jumpers first, and physical reach can delay
        // the tap. Verify the uninterrupted toss and that the actual tap was
        // made on its descent, not necessarily at the first apex-crossing tick.
        for (n, &(z, vz)) in toss_samples.iter().enumerate() {
            let t = n as f64 * 0.1;
            assert!((vz - (launch_vz - g * t)).abs() < 1e-9);
            assert!((z - (launch_z + launch_vz * t - 0.5 * g * t * t)).abs() < 1e-9);
        }
        assert!(
            pre_tap_vz - g * 0.1 < 0.0 && tap_z < apex_z,
            "{:?}: tap {tap_tick} did not follow the apex: pre_z={pre_tap_z}, pre_vz={pre_tap_vz}, tap_z={tap_z}",
            rules.rule_id
        );
    }
}
