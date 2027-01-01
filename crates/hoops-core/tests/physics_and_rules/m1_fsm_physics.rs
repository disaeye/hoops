use crate::common;
use common::make_init_spec_with_ruleset;
use hoops_core::physics::*;
use hoops_core::rules::*;
use hoops_core::state::CourtSlot;
use hoops_core::*;

#[test]
fn test_m1_shot_clock_matrix_and_sub_ds_arith() {
    let nba = RuleSet::nba_default();
    let fiba = RuleSet::fiba_default();

    // NBA airball OFF rebound keeps clock; FIBA Art. 29/50 airball/block keeps clock too
    assert_eq!(
        compute_shot_clock_reset(
            ShotClockScenario::OffReboundNoRimAirballOrBlock,
            Some(63),
            1200,
            &nba
        ),
        Some(63)
    );
    assert_eq!(
        compute_shot_clock_reset(
            ShotClockScenario::OffReboundAfterRimOrFtMiss,
            Some(50),
            1200,
            &fiba
        ),
        Some(140)
    );
    assert_eq!(
        compute_shot_clock_reset(
            ShotClockScenario::TurnoverOpponentToOwnFrontcourt,
            Some(50),
            1200,
            &fiba
        ),
        Some(140)
    );
    assert_eq!(
        compute_shot_clock_reset(
            ShotClockScenario::TurnoverOpponentToOwnFrontcourt,
            Some(50),
            1200,
            &nba
        ),
        Some(240)
    );

    // 3 * 0.04s sub-ds crossing exact 0.1s boundary without rounding drift
    let spec = make_init_spec_with_ruleset(7, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = NullSimSink;
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
    eng.state.quarter = 4;
    set_clocks_exact_ds(&mut eng.state, 15, Some(15)); // 1.5s = 150_000 units
    eng.state.game_clock_running = true;
    eng.state.shot_clock_running = true;
    advance_clocks_sub_ds(&mut eng.state, 0.4); // -4_000 -> 146_000 (15 ds ceil)
    assert_eq!(eng.state.game_clock_ds, 15);
    assert!(!eng.state.game_clock_ticked_this_step);
    advance_clocks_sub_ds(&mut eng.state, 0.4); // -4_000 -> 142_000 (15 ds ceil)
    assert_eq!(eng.state.game_clock_ds, 15);
    advance_clocks_sub_ds(&mut eng.state, 0.4); // -4_000 -> 138_000 (14 ds ceil) -> crossed!
    assert_eq!(eng.state.game_clock_ds, 14);
    assert!(eng.state.game_clock_ticked_this_step);
    assert_eq!(eng.state.game_clock_rem_10us, 138_000);
}

#[test]
fn fiba_opening_tip_period_arrow_and_half_timeout_quotas() {
    let fiba = RuleSet::fiba_default();
    let spec = make_init_spec_with_ruleset(333, fiba.clone(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();

    // FIBA opens with a center-circle jump ball, not the NBA period-start arrow.
    assert_eq!(engine.state.game_phase, GamePhase::JumpBall);
    assert!(engine
        .state
        .jump_ball_context
        .is_some_and(|jump| jump.is_opening_tip && jump.spot == JumpBallSpot::CenterCircle));
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::PeriodStarted {
            quarter: 1,
            start_mode: 0,
            ..
        }
    )));

    // End Q2 into the half-time transition. Q3 starts from the alternating arrow,
    // while each team receives the configured H2 timeout quota.
    engine.state.quarter = 2;
    engine.state.game_phase = GamePhase::PeriodBreak;
    engine.state.jump_ball_context = None;
    engine.state.inbound_context = None;
    engine.state.possession_arrow = CommandSide::Away;
    engine.state.team_states[0].timeouts_remaining = 1;
    engine.state.team_states[1].timeouts_remaining = 0;
    let q3_transition = engine.step(&mut sink);
    assert!(
        matches!(q3_transition, StepStatus::TickCompleted { .. }),
        "unexpected Q3 transition status: {q3_transition:?}"
    );
    assert_eq!(engine.state.quarter, 3);
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        fiba.timeouts.h2_to
    );
    assert_eq!(
        engine.state.team_states[1].timeouts_remaining,
        fiba.timeouts.h2_to
    );
    let inbound = engine.state.inbound_context.expect("Q3 arrow inbound");
    assert!(inbound.is_period_start_arrow_inbound);
    assert_eq!(inbound.side, CommandSide::Away);
    assert_eq!(inbound.spot, InboundSpot::CenterLineExtendedOppositeTable);
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::PeriodStarted {
            quarter: 3,
            start_mode: 1,
            inbounding_side: 1,
            ..
        }
    )));

    // A five-second violation on an arrow inbound awards the throw-in and flips
    // the arrow before play resumes.
    engine
        .state
        .inbound_context
        .as_mut()
        .unwrap()
        .inbound_ball_at_disposal = true;
    engine
        .state
        .inbound_context
        .as_mut()
        .unwrap()
        .inbound_5s_timer_ds = 49;
    // Arrow inbounds use the frontcourt-side inbounder slot.
    let arrow_inbounder = engine.state.team_states[1].active_lineup_slots[3];
    let mut commands = Vec::new();
    let violation_status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
    assert!(
        matches!(violation_status, StepStatus::TickCompleted { .. }),
        "unexpected arrow violation status: {violation_status:?}"
    );
    assert_eq!(engine.state.possession_arrow, CommandSide::Home);
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered {
            offender_roster_idx,
            rule_code,
            ..
        } if offender_roster_idx == arrow_inbounder && rule_code == RuleCode::VIO_5S_INBOUND as u16
    )), "period-start arrow inbounder {arrow_inbounder} was not called for five seconds");
}

#[test]
fn nba_and_fiba_q4_timeout_caps_obey_exact_clock_and_completion_boundaries() {
    let nba = RuleSet::nba_default();
    let fiba = RuleSet::fiba_default();
    let mut sink = NullSimSink;

    let spec = make_init_spec_with_ruleset(44, fiba.clone(), "h", "a", 12);
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.quarter = 4;
    engine.state.team_states[0].timeouts_remaining = 5;
    engine.state.team_states[1].timeouts_remaining = 4;
    set_clocks_exact_ds(&mut engine.state, 1201, Some(240));
    apply_q4_timeout_caps(&mut engine.state, &fiba);
    assert_eq!(engine.state.team_states[0].timeouts_remaining, 5);
    assert_eq!(engine.state.team_states[1].timeouts_remaining, 4);
    set_clocks_exact_ds(&mut engine.state, 1200, Some(240));
    apply_q4_timeout_caps(&mut engine.state, &fiba);
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        fiba.timeouts.h2_l2m_cap
    );
    assert_eq!(
        engine.state.team_states[1].timeouts_remaining,
        fiba.timeouts.h2_l2m_cap
    );

    let spec = make_init_spec_with_ruleset(45, nba.clone(), "h", "a", 12);
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.quarter = 4;
    engine.state.team_states[0].timeouts_remaining = 6;
    engine.state.mandatory_timeout_state.slot_under_3m_taken = true;
    engine.state.mandatory_timeout_state.slot_under_3m_completed = true;
    set_clocks_exact_ds(&mut engine.state, 1801, Some(240));
    apply_q4_timeout_caps(&mut engine.state, &nba);
    assert_eq!(engine.state.team_states[0].timeouts_remaining, 6);
    set_clocks_exact_ds(&mut engine.state, 1800, Some(240));
    apply_q4_timeout_caps(&mut engine.state, &nba);
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        nba.timeouts.q4_l3m_cap
    );

    let spec = make_init_spec_with_ruleset(46, nba.clone(), "h", "a", 12);
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.quarter = 4;
    engine.state.game_phase = GamePhase::Timeout;
    engine.state.team_states[0].timeouts_remaining = 6;
    engine.state.mandatory_timeout_state.slot_under_3m_taken = true;
    engine.state.mandatory_timeout_state.slot_under_3m_completed = false;
    set_clocks_exact_ds(&mut engine.state, 1800, Some(240));
    apply_q4_timeout_caps(&mut engine.state, &nba);
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining, 6,
        "NBA Q4 cap applies only after the mandatory under-3m timeout completes"
    );
}

#[test]
fn test_m1_mandatory_timeout_comments_iil_and_between_ft_rules() {
    let mut nba = RuleSet::nba_default();
    let mut sink = NullSimSink;
    // CanonicalAlphaFirst vs HomeFirst on mandatory timeout
    nba.timeouts.mandatory_first_charge_policy = MandatoryFirstChargePolicy::CanonicalAlphaFirst;
    let spec_alpha = make_init_spec_with_ruleset(11, nba.clone(), "zeta", "alpha", 12);
    let mut eng_a = SimulationEngine::new(&spec_alpha, &mut sink).unwrap();
    eng_a.state.quarter = 4;
    set_clocks_exact_ds(&mut eng_a.state, 4190, Some(240));
    let cid_alpha = eng_a.canonical_team_ids;
    let charged_a = check_auto_mandatory_timeout(&mut eng_a.state, &nba, cid_alpha, false);
    assert_eq!(charged_a, Some(CommandSide::Away)); // "alpha" < "zeta"

    nba.timeouts.mandatory_first_charge_policy = MandatoryFirstChargePolicy::HomeFirst;
    let spec_home = make_init_spec_with_ruleset(11, nba.clone(), "zeta", "alpha", 12);
    let mut eng_h = SimulationEngine::new(&spec_home, &mut sink).unwrap();
    eng_h.state.quarter = 4;
    set_clocks_exact_ds(&mut eng_h.state, 4190, Some(240));
    let cid_home = eng_h.canonical_team_ids;
    let charged_h = check_auto_mandatory_timeout(&mut eng_h.state, &nba, cid_home, false);
    assert_eq!(charged_h, Some(CommandSide::Home));

    // Comments II-L minimum 0.3s (30_000) deduction & checkpoint roundtrip
    let mut eng = SimulationEngine::new(
        &make_init_spec_with_ruleset(3, nba.clone(), "h", "a", 12),
        &mut sink,
    )
    .unwrap();
    eng.state.quarter = 4;
    eng.state.q1_game_clock_ever_started = true;
    eng.state.inbound_context = Some(InboundContext {
        side: CommandSide::Home,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: true,
        stop_clock_until_touch: false,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 50,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(240),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    });
    set_clocks_exact_ds(&mut eng.state, 100, Some(100));
    eng.state.game_clock_running = true;
    // Instant deflection consuming 0.0s on clock triggers Comments II-L 0.3s minimum deduction
    eng.state.comments_iil_origin_clocks = Some(CommentsIILOrigin {
        kind: 0,
        start_gc_rem_10us: 1_000_000,
        start_sc_rem_10us: Some(1_000_000),
    });
    eng.trigger_comments_iil_if_needed();
    assert_eq!(eng.state.game_clock_rem_10us, 970_000);
    assert_eq!(eng.state.game_clock_ds, 97);
    assert!(eng.current_tick_events.as_slice().iter().any(|ev| matches!(
        ev.payload,
        GameRecordEventPayload::ClockAdjusted {
            delta_game_clock_ds_signed: -3,
            ..
        }
    )));

    // Checkpoint snapshot canonical roundtrip restores exact state & prev_rolling_hash
    let cp = eng
        .capture_checkpoint_snapshot()
        .try_to_canonical_le_bytes()
        .expect("encode");
    let cp_dec = EngineCheckpointSnapshotV2::decode_compat(&cp).unwrap();
    let eng_restored = SimulationEngine::from_checkpoint_snapshot(
        &make_init_spec_with_ruleset(3, nba, "h", "a", 12),
        cp_dec,
        &mut sink,
    )
    .unwrap();
    assert_eq!(eng_restored.state.game_clock_rem_10us, 970_000);

    // FIBA between-FT timeout (before last FT) & made-FG non-scorer inbound permissions
    let fiba = RuleSet::fiba_default();
    let mut eng_f = SimulationEngine::new(
        &make_init_spec_with_ruleset(5, fiba.clone(), "h", "a", 12),
        &mut sink,
    )
    .unwrap();
    eng_f.state.quarter = 4;
    eng_f.state.q1_game_clock_ever_started = true;
    eng_f.state.game_clock_ds = 600;
    let inb_fg = InboundContext {
        side: CommandSide::Away,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: true,
        stop_clock_until_touch: false,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 50,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(240),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: true,
        post_made_last_ft: false,
    };
    let perm = inbound_window_permissions(&eng_f.state, &inb_fg, &fiba);
    // FIBA non-scorer L2M can both timeout & sub after made FG; scorer cannot until unlocked
    assert!(perm.away_can_timeout && perm.away_can_sub);
    assert!(!perm.home_can_timeout && !perm.home_can_sub);
}

#[test]
fn timeout_called_during_open_whistle_is_consumed_once_after_ruling_commit() {
    let spec = make_init_spec_with_ruleset(96, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_phase = GamePhase::WhistlePendingCommit;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.shot_clock_ds = Some(137);
    engine.state.shot_clock_rem_10us = Some(137 * SUB_DS_UNITS);
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: 0,
        ruling_id: 96,
    };
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id: 96,
        whistle_tick: 0,
        window_open_tick: 0,
        request_seq: 0,
        window_epoch: 0,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::Open,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: RuleCallSnapshot {
            rule_code: RuleCode::FOUL_CHARGE,
            offending_side: CommandSide::Home,
            offender_roster_idx: 0,
            victim_roster_idx: Some(15),
            interruption_spot: InboundSpot::FrontcourtSideline28ft,
            stoppage_sideline_side: CourtSideLine::TableSide,
            restart_shot_clock_ds: Some(137),
            ball_in_frontcourt_at_call: true,
            ..RuleCallSnapshot::default()
        },
        ground_truth: RuleCallSnapshot::default(),
        eligible_sides: EligibleSidesMask(0b11),
        period_expired_after_ruling: false,
    });
    let timeouts_before = engine.state.team_states[0].timeouts_remaining;
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: None,
                phase: CommandPhase::PostWhistle,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::CallTimeout {
                    queue_if_live_disallowed: false,
                    advance: AdvanceOption::StayBackcourt,
                }),
            },
            &mut sink,
        )
        .unwrap();
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        timeouts_before
    );
    assert_eq!(
        engine.state.pending_deadball_timeouts[0],
        Some(AdvanceOption::StayBackcourt)
    );

    engine
        .state
        .active_pending_ruling
        .as_mut()
        .unwrap()
        .window_state = ChallengeWindowState::ClosedCommitted;
    let commit_status = engine.step(&mut sink);
    assert!(
        matches!(commit_status, StepStatus::TickCompleted { .. }),
        "{commit_status:?}"
    );
    assert_eq!(engine.state.game_phase, GamePhase::Timeout);
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        timeouts_before - 1
    );
    assert_eq!(engine.state.pending_deadball_timeouts, [None; 2]);
    assert_eq!(
        engine.state.pending_post_commit_timeout,
        Some((CommandSide::Home, AdvanceOption::StayBackcourt))
    );

    for _ in 0..40 {
        let resume_status = engine.step(&mut sink);
        assert!(
            matches!(resume_status, StepStatus::TickCompleted { .. }),
            "{resume_status:?}"
        );
        if engine.state.game_phase != GamePhase::Timeout {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        timeouts_before - 1
    );
    assert_eq!(
        engine.state.inbound_context.unwrap().side,
        CommandSide::Away
    );
}

#[test]
fn nba_l2m_team_foul_accumulator_has_exact_1200_ds_boundary() {
    fn commit_defensive_foul(game_clock_ds: u16) -> (u8, u8) {
        let spec = make_init_spec_with_ruleset(93, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let tick = engine.state.sim_tick;
        let offender = engine.state.team_states[1].active_lineup_slots[0];
        let victim = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.quarter = 4;
        engine.state.q1_game_clock_ever_started = true;
        engine.state.game_phase = GamePhase::WhistlePendingCommit;
        engine.state.possession_side = Some(CommandSide::Home);
        set_clocks_exact_ds(&mut engine.state, game_clock_ds, Some(120));
        engine.state.cursor = EngineCursor::PausedInPostWhistle {
            window_open_tick: tick,
            ruling_id: 93,
        };
        engine.state.active_pending_ruling = Some(PendingRuling {
            ruling_id: 93,
            whistle_tick: tick,
            window_open_tick: tick,
            request_seq: 0,
            window_epoch: 0,
            challenge_attempts_in_window: 0,
            window_state: ChallengeWindowState::ClosedCommitted,
            window_kind: ChallengeWindowKind::LiveDeadball,
            perceived_call: RuleCallSnapshot {
                rule_code: RuleCode::FOUL_REACH_COMMON,
                offending_side: CommandSide::Away,
                offender_roster_idx: offender,
                victim_roster_idx: Some(victim),
                interruption_spot: InboundSpot::FrontcourtSideline28ft,
                ..RuleCallSnapshot::default()
            },
            ground_truth: RuleCallSnapshot::default(),
            eligible_sides: EligibleSidesMask(0),
            period_expired_after_ruling: false,
        });

        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        (
            engine.state.team_states[1].period_team_fouls,
            engine.state.team_states[1].l2m_period_fouls,
        )
    }

    assert_eq!(commit_defensive_foul(1201), (1, 0));
    assert_eq!(commit_defensive_foul(1200), (1, 1));
}

#[test]
fn mandatory_timeout_is_charged_once_and_resumes_the_ruling() {
    let spec = make_init_spec_with_ruleset(3, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.players[0].x_m = engine.geom.half_length_m + 0.25;
    engine.state.ball.position_m = [engine.state.players[0].x_m, 0.0, 1.3];
    set_clocks_exact_ds(&mut engine.state, 4190, Some(200));
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    let initial_timeouts = engine.state.team_states[0].timeouts_remaining;
    let mut commands = Vec::new();
    assert!(matches!(
        step_with_batch_ai(&mut engine, &mut sink, &mut commands),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(engine.state.game_phase, GamePhase::Timeout);
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        initial_timeouts - 1
    );
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::TimeoutGranted {
            reason_tag: 1,
            charged_side: 0,
            ..
        }
    )));
    let stopped_clock = engine.state.game_clock_ds;
    for _ in 0..40 {
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        if engine.state.game_phase != GamePhase::Timeout {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
    assert_eq!(
        engine.state.inbound_context.unwrap().side,
        CommandSide::Away
    );
    assert_eq!(
        engine.state.team_states[0].timeouts_remaining,
        initial_timeouts - 1
    );
    assert_eq!(engine.state.game_clock_ds, stopped_clock);
    assert_eq!(engine.last_public_frame.ball_flags & 0x20, 0);
}

#[test]
fn held_ball_commit_preserves_current_shot_clock_for_retained_control() {
    for ruleset in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let fiba = ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::FibaArt29;
        let spec = make_init_spec_with_ruleset(94, ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let tick = engine.state.sim_tick;
        engine.state.quarter = 2;
        engine.state.q1_game_clock_ever_started = true;
        engine.state.game_phase = GamePhase::WhistlePendingCommit;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.possession_arrow = CommandSide::Home;
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dead;
        engine.state.shot_clock_ds = Some(73);
        engine.state.shot_clock_rem_10us = Some(73 * SUB_DS_UNITS);
        engine.state.cursor = EngineCursor::PausedInPostWhistle {
            window_open_tick: tick,
            ruling_id: 94,
        };
        engine.state.active_pending_ruling = Some(PendingRuling {
            ruling_id: 94,
            whistle_tick: tick,
            window_open_tick: tick,
            request_seq: 0,
            window_epoch: 0,
            challenge_attempts_in_window: 0,
            window_state: ChallengeWindowState::ClosedCommitted,
            window_kind: ChallengeWindowKind::LiveDeadball,
            perceived_call: RuleCallSnapshot {
                rule_code: RuleCode::HELD_BALL,
                offending_side: CommandSide::Away,
                ball_in_frontcourt_at_call: true,
                ..RuleCallSnapshot::default()
            },
            ground_truth: RuleCallSnapshot::default(),
            eligible_sides: EligibleSidesMask(0),
            period_expired_after_ruling: false,
        });

        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        assert_eq!(engine.state.shot_clock_ds, Some(73));
        assert_eq!(engine.state.shot_clock_rem_10us, Some(73 * SUB_DS_UNITS));
        if fiba {
            assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
            assert_eq!(
                engine.state.inbound_context.unwrap().side,
                CommandSide::Home
            );
        } else {
            assert_eq!(engine.state.game_phase, GamePhase::JumpBall);
        }
    }
}

#[test]
fn nba_excessive_timeout_challenge_books_exactly_one_retained_technical_free_throw() {
    let spec = make_init_spec_with_ruleset(95, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let tick = engine.state.sim_tick;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_phase = GamePhase::WhistlePendingCommit;
    engine.state.possession_side = Some(CommandSide::Away);
    engine.state.jump_ball_context = None;
    engine.state.team_states[0].timeouts_remaining = 0;
    engine.state.team_states[0].challenges_remaining = 1;
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: tick,
        ruling_id: 95,
    };
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id: 95,
        whistle_tick: tick,
        window_open_tick: tick,
        request_seq: 0,
        window_epoch: 0,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::Open,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: RuleCallSnapshot {
            rule_code: RuleCode::FOUL_SHOOTING,
            offending_side: CommandSide::Away,
            offender_roster_idx: 15,
            victim_roster_idx: Some(0),
            ..RuleCallSnapshot::default()
        },
        ground_truth: RuleCallSnapshot::default(),
        eligible_sides: EligibleSidesMask(0b01),
        period_expired_after_ruling: false,
    });
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: None,
                phase: CommandPhase::PostWhistle,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::ChallengeCall {
                    target: ChallengeTarget::Ruling(95),
                    expected_window_epoch: Some(0),
                }),
            },
            &mut sink,
        )
        .unwrap();

    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::TickCompleted { .. }),
        "{status:?}"
    );
    let ft = engine
        .state
        .ft_series_queue
        .top_mut()
        .expect("one technical FT");
    assert_eq!(ft.total_shots, 1);
    assert_eq!(ft.shots_remaining, 1);
    assert!(ft.is_technical_or_flagrant);
    assert!(matches!(
        ft.on_complete,
        PostFtOutcome::RetainedInbound {
            side: CommandSide::Away,
            spot: InboundSpot::NearestToInterruption
        }
    ));
    assert!(sink.events.iter().any(|event| event.tick == tick
        && matches!(
            event.payload,
            GameRecordEventPayload::RulingFinalized {
                final_rule_code,
                ft_shots_enqueued: 1,
                ..
            } if final_rule_code == RuleCode::FOUL_TECH_EXCESSIVE_TIMEOUT as u16
        )));
}

#[test]
fn backcourt_clock_runs_during_pass_flight() {
    let spec = make_init_spec_with_ruleset(3, RuleSet::fiba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::PassFlight;
    engine.state.ball.owner_slot = None;
    engine.state.backcourt_8s_timer_ds = 79;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 4000, Some(160));
    engine.state.ball.position_m = [-5.0, -3.0, 1.35];
    engine.state.ball.pass_ctx = Some(PassFlightContext {
        passer_slot: CourtSlot::new_checked(0),
        target_slot: CourtSlot::new_checked(1),
        pass_kind: 0,
        is_extra_pass: false,
        ticks_elapsed: 0,
        total_flight_ticks: 4,
        start_pos_m: [-5.0, -3.0, 1.35],
        target_pos_m: [-3.0, -2.8, 1.35],
        intercepted_by: None,
        will_bobble: false,
    });
    let mut commands = Vec::new();
    assert!(matches!(
        step_with_batch_ai(&mut engine, &mut sink, &mut commands),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(
        engine.state.inbound_context.unwrap().side,
        CommandSide::Away
    );
    assert!(sink.events.iter().any(|event| matches!(event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. } if rule_code == RuleCode::VIO_8S as u16
    )));
}

#[test]
fn test_m1_goaltending_and_ft_interference_nba_vs_fiba() {
    let rim_xy = (12.725, 0.0);
    let rim_z = 3.048;

    // FIBA Art. 12.2.4: vz == 0.0 (not strictly downward) is legal block if above ring and has chance to score
    let fiba_vz0 = evaluate_flight_touch(
        1, // FIBA
        false,
        0,
        None,
        false,
        false,
        false,
        BackboardContact::None,
        [11.4, 0.0, 3.6],
        [4.0, 0.0, 0.0],
        rim_xy,
        rim_z,
        false,
        false,
        false,
    );
    assert_eq!(fiba_vz0, FlightTouchOutcome::Blocked);

    let fiba_vz_neg = evaluate_flight_touch(
        1,
        false,
        0,
        None,
        false,
        false,
        false,
        BackboardContact::None,
        [12.4, 0.0, 3.5],
        [1.0, 0.0, -0.5],
        rim_xy,
        rim_z,
        false,
        false,
        false,
    );
    assert_eq!(fiba_vz_neg, FlightTouchOutcome::Goaltending);

    // Paired FT flight defense touch: NBA Rule 9 §I(h) (+1 FT iff last & in-play) vs FIBA Art. 31.3.3 (+tech iff final/only)
    let nba_ft1_of_2 = evaluate_flight_touch(
        0,
        true,
        2,
        Some(PostFtOutcome::LiveReboundOnLastMiss),
        false,
        false,
        false,
        BackboardContact::None,
        [12.7, 0.0, 3.4],
        [0.5, 0.0, -1.0],
        rim_xy,
        rim_z,
        false,
        false,
        false,
    );
    assert_eq!(
        nba_ft1_of_2,
        FlightTouchOutcome::BasketInterferenceDefenseScore {
            add_extra_ft: false,
            add_tech_foul: false,
        }
    );

    let nba_ft_last_live = evaluate_flight_touch(
        0,
        true,
        1,
        Some(PostFtOutcome::LiveReboundOnLastMiss),
        false,
        false,
        false,
        BackboardContact::None,
        [12.7, 0.0, 3.4],
        [0.5, 0.0, -1.0],
        rim_xy,
        rim_z,
        false,
        false,
        false,
    );
    assert_eq!(
        nba_ft_last_live,
        FlightTouchOutcome::BasketInterferenceDefenseScore {
            add_extra_ft: true,
            add_tech_foul: false,
        }
    );

    let fiba_ft_last = evaluate_flight_touch(
        1,
        true,
        1,
        Some(PostFtOutcome::LiveReboundOnLastMiss),
        false,
        false,
        false,
        BackboardContact::None,
        [12.7, 0.0, 3.4],
        [0.5, 0.0, -1.0],
        rim_xy,
        rim_z,
        false,
        false,
        false,
    );
    assert_eq!(
        fiba_ft_last,
        FlightTouchOutcome::BasketInterferenceDefenseScore {
            add_extra_ft: false,
            add_tech_foul: true,
        }
    );
}

#[test]
fn test_m1_swept_ccd_9_scenarios_and_fallback() {
    let geom = CourtGeometry::from_rules(&RuleSet::nba_default().court);
    let r = 0.28;
    let bounds = geom.playable_bounds(r);

    // 1. High-speed opposite pairs (16.8 m/s relative): penetration <= 0.5 mm, zero fallback warnings
    let mut actors = Vec::new();
    for i in 0..5 {
        let y = (i as f64 - 2.0) * 1.5;
        actors.push(CcdActor {
            slot: i,
            canonical_actor_id: i as u8,
            x: -0.5,
            y,
            vx: 8.4,
            vy: 0.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 1.0 / 95.0,
            bounds,
        });
        actors.push(CcdActor {
            slot: i + 5,
            canonical_actor_id: (i + 5) as u8,
            x: 0.5,
            y,
            vx: -8.4,
            vy: 0.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 1.0 / 95.0,
            bounds,
        });
    }
    let mut audit = AuditGroundTruthRecord::default();
    let pairs = run_swept_ccd_step(
        &mut actors,
        0.1,
        1,
        CcdDebugHooks::default(),
        &mut audit,
        &mut [0.0; 10],
    );
    assert_eq!(pairs.len(), 5);
    assert!(pairs.as_slice().iter().all(|&(a, b)| a / 5 != b / 5));
    assert!(audit.warnings.is_empty());
    for i in 0..actors.len() {
        assert_eq!(bounds.violation(actors[i].x, actors[i].y), 0.0);
        for j in (i + 1)..actors.len() {
            let d = libm::hypot(actors[j].x - actors[i].x, actors[j].y - actors[i].y);
            assert!(
                d + 0.0005 >= actors[i].radius + actors[j].radius,
                "penetration > 0.5mm: {d}"
            );
        }
    }

    // 2. Ten-player same-wall chain: separate all 45 circle pairs without fallback.
    let mut wall_chain = [CcdActor::placeholder(bounds); 10];
    for (i, actor) in wall_chain.iter_mut().enumerate() {
        *actor = CcdActor {
            slot: i,
            canonical_actor_id: i as u8,
            x: bounds.max_x,
            y: -2.25 + i as f64 * 0.5,
            vx: 2.0,
            vy: 0.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 1.0 / 95.0,
            bounds,
        };
    }
    let mut wall_audit = AuditGroundTruthRecord::default();
    let _ = run_swept_ccd_step(
        &mut wall_chain,
        0.1,
        2,
        CcdDebugHooks::default(),
        &mut wall_audit,
        &mut [0.0; 10],
    );
    assert!(wall_audit.warnings.is_empty());
    for i in 0..wall_chain.len() {
        assert_eq!(bounds.violation(wall_chain[i].x, wall_chain[i].y), 0.0);
        for j in (i + 1)..wall_chain.len() {
            let d = libm::hypot(
                wall_chain[j].x - wall_chain[i].x,
                wall_chain[j].y - wall_chain[i].y,
            );
            assert!(d + 0.0005 >= wall_chain[i].radius + wall_chain[j].radius);
        }
    }

    // 3. Four-player corner lock < 0.001 mm with zero fallback
    let mut corner_actors = vec![
        CcdActor {
            slot: 0,
            canonical_actor_id: 0x00,
            x: bounds.max_x + 0.2,
            y: bounds.max_y + 0.2,
            vx: 2.0,
            vy: 2.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 0.01,
            bounds,
        },
        CcdActor {
            slot: 1,
            canonical_actor_id: 0x01,
            x: bounds.max_x,
            y: bounds.max_y,
            vx: 1.0,
            vy: 1.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 0.01,
            bounds,
        },
        CcdActor {
            slot: 2,
            canonical_actor_id: 0x10,
            x: bounds.max_x - 0.1,
            y: bounds.max_y - 0.1,
            vx: 1.0,
            vy: 1.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 0.01,
            bounds,
        },
        CcdActor {
            slot: 3,
            canonical_actor_id: 0x11,
            x: bounds.max_x - 0.2,
            y: bounds.max_y - 0.2,
            vx: 1.0,
            vy: 1.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 0.01,
            bounds,
        },
    ];
    let mut audit2 = AuditGroundTruthRecord::default();
    let _ = run_swept_ccd_step(
        &mut corner_actors,
        0.1,
        3,
        CcdDebugHooks::default(),
        &mut audit2,
        &mut [0.0; 10],
    );
    assert!(audit2.warnings.is_empty());
    for i in 0..corner_actors.len() {
        assert!(bounds.violation(corner_actors[i].x, corner_actors[i].y) < 1.0e-5);
        for j in (i + 1)..corner_actors.len() {
            let d = libm::hypot(
                corner_actors[j].x - corner_actors[i].x,
                corner_actors[j].y - corner_actors[i].y,
            );
            assert!(d + 1.0e-5 >= corner_actors[i].radius + corner_actors[j].radius);
        }
    }

    // 4. Forced Dykstra early exit triggers deterministic 4x3 grid fallback and emits AuditWarning::DepenetrationFallbackUsed
    let mut stuck = vec![
        CcdActor {
            slot: 0,
            canonical_actor_id: 0x00,
            x: bounds.max_x,
            y: bounds.max_y,
            vx: 0.0,
            vy: 0.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 0.01,
            bounds,
        },
        CcdActor {
            slot: 1,
            canonical_actor_id: 0x01,
            x: bounds.max_x,
            y: bounds.max_y,
            vx: 0.0,
            vy: 0.0,
            radius: r,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: r,
            side_half_m: r,
            inv_mass: 0.01,
            bounds,
        },
    ];
    let mut audit3 = AuditGroundTruthRecord::default();
    let _ = run_swept_ccd_step(
        &mut stuck,
        0.1,
        3,
        CcdDebugHooks {
            force_dykstra_early_exit: true,
            capture_sub_segments: true,
        },
        &mut audit3,
        &mut [0.0; 10],
    );
    assert!(audit3
        .warnings
        .iter()
        .any(|w| matches!(w, AuditWarning::DepenetrationFallbackUsed { tick: 3, .. })));
    assert!(
        !audit3.ccd_sub_segments.is_empty(),
        "explicit CCD diagnostics must retain the requested trajectory segments"
    );
    let d_stuck = libm::hypot(stuck[1].x - stuck[0].x, stuck[1].y - stuck[0].y);
    assert!(d_stuck + 1.0e-4 >= stuck[0].radius + stuck[1].radius);
}

#[test]
fn test_oob_and_backcourt_and_5s_inbound_rules() {
    let nba = RuleSet::nba_default();
    let geom = CourtGeometry::from_rules(&nba.court);

    // 1. Out-of-bounds live handler -> VIO_OOB and InboundSetup outside court lines
    let spec_oob = make_init_spec_with_ruleset(5, nba.clone(), "h", "a", 12);
    let mut sink_oob = VecSimSink::default();
    let mut eng_oob = SimulationEngine::new(&spec_oob, &mut sink_oob).unwrap();
    eng_oob.state.game_phase = GamePhase::LiveBall;
    eng_oob.state.possession_side = Some(CommandSide::Home);
    eng_oob.state.game_clock_running = true;
    eng_oob.state.shot_clock_running = true;
    eng_oob.state.shot_clock_ds = Some(200);
    eng_oob.state.ball.ball_state = BallState::Held;
    eng_oob.state.ball.owner_slot = Some(0);
    let hr = eng_oob.state.team_states[0].active_lineup_slots[0];
    eng_oob.state.players[hr as usize].x_m = geom.half_length_m + 0.25;
    eng_oob.state.players[hr as usize].y_m = 2.0;
    eng_oob.state.ball.position_m = [geom.half_length_m + 0.25, 2.0, 1.1];
    let _ = eng_oob.step(&mut sink_oob);
    assert!(sink_oob.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. } if rule_code == RuleCode::VIO_OOB as u16
    )));
    // Step through challenge window commit via batch AI to verify InboundSetup spots inbounder outside court lines
    let mut cmds_oob = Vec::new();
    for _ in 0..8 {
        let _ = step_with_batch_ai(&mut eng_oob, &mut sink_oob, &mut cmds_oob);
        if eng_oob.state.game_phase == GamePhase::InboundSetup {
            break;
        }
    }
    assert_eq!(eng_oob.state.game_phase, GamePhase::InboundSetup);
    for _ in 0..32 {
        let _ = step_with_batch_ai(&mut eng_oob, &mut sink_oob, &mut cmds_oob);
        if eng_oob.state.ball.owner_slot.is_some() {
            break;
        }
    }
    let inb_slot = eng_oob
        .state
        .ball
        .owner_slot
        .expect("inbounder should hold ball") as usize;
    let away_inb_r = eng_oob.state.team_states[inb_slot / 5].active_lineup_slots[inb_slot % 5];
    let p_inb = &eng_oob.state.players[away_inb_r as usize];
    assert!(
        p_inb.x_m.abs() > geom.half_length_m || p_inb.y_m.abs() > geom.half_width_m,
        "inbounder positioned inside court: ({}, {})",
        p_inb.x_m,
        p_inb.y_m
    );

    // 2. Backcourt violation after frontcourt established
    let spec_bc = make_init_spec_with_ruleset(6, nba.clone(), "h", "a", 12);
    let mut sink_bc = VecSimSink::default();
    let mut eng_bc = SimulationEngine::new(&spec_bc, &mut sink_bc).unwrap();
    eng_bc.state.game_phase = GamePhase::LiveBall;
    eng_bc.state.possession_side = Some(CommandSide::Home);
    eng_bc.state.ball_in_frontcourt = true;
    eng_bc.state.game_clock_running = true;
    eng_bc.state.shot_clock_running = true;
    eng_bc.state.shot_clock_ds = Some(200);
    eng_bc.state.ball.ball_state = BallState::Held;
    eng_bc.state.ball.owner_slot = Some(0);
    let hr_bc = eng_bc.state.team_states[0].active_lineup_slots[0];
    eng_bc.state.players[hr_bc as usize].x_m = -2.0;
    eng_bc.state.players[hr_bc as usize].y_m = 0.0;
    eng_bc.state.ball.position_m = [-2.0, 0.0, 1.1];
    let _ = eng_bc.step(&mut sink_bc);
    assert!(sink_bc.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. } if rule_code == RuleCode::VIO_BACKCOURT as u16
    )));

    // 3. 5-second inbound violation
    let spec_5s = make_init_spec_with_ruleset(9, nba, "h", "a", 12);
    let mut sink_5s = VecSimSink::default();
    let mut eng_5s = SimulationEngine::new(&spec_5s, &mut sink_5s).unwrap();
    eng_5s.state.game_phase = GamePhase::InboundSetup;
    eng_5s.state.game_clock_ds = 6000;
    eng_5s.state.game_clock_rem_10us = 60_000_000;
    eng_5s.state.inbound_context = Some(InboundContext {
        side: CommandSide::Home,
        spot: InboundSpot::FrontcourtSideline28ft,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: false,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: true,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 50,
        original_spot: InboundSpot::FrontcourtSideline28ft,
        pending_shot_clock_ds: Some(140),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    });
    let _ = eng_5s.step(&mut sink_5s);
    assert!(sink_5s.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. } if rule_code == RuleCode::VIO_5S_INBOUND as u16
    )));
}

#[test]
fn backcourt_violation_is_symmetric_for_home_and_away_attack_directions() {
    for (side, owner_slot, attack_dir) in [
        (CommandSide::Home, 0u8, 1.0f64),
        (CommandSide::Away, 5u8, -1.0f64),
    ] {
        let spec = make_init_spec_with_ruleset(101, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let team_idx = side.team_index().unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(side);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(owner_slot);
        engine.state.ball.last_team_control_side = Some(side);
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 600, Some(180));

        for roster in 0..30usize {
            let player = &mut engine.state.players[roster];
            if roster == usize::from(engine.state.team_states[team_idx].active_lineup_slots[0]) {
                player.x_m = -attack_dir * 2.0;
                player.y_m = 0.0;
                player.facing_rad = if attack_dir > 0.0 {
                    0.0
                } else {
                    core::f64::consts::PI
                };
            } else {
                player.x_m = -8.0 + (roster as f64 % 8.0) * 2.0;
                player.y_m = 6.5;
            }
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.vz_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        let offender = engine.state.team_states[team_idx].active_lineup_slots[0];
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        assert!(
            sink.events.iter().any(|event| matches!(
                event.payload,
                GameRecordEventPayload::ViolationTriggered {
                    offender_roster_idx,
                    rule_code,
                    ..
                } if offender_roster_idx == offender && rule_code == RuleCode::VIO_BACKCOURT as u16
            )),
            "wrong-way backcourt transition not called for {side:?}"
        );
    }
}

#[test]
fn mandatory_free_throw_shooter_is_replaced_and_kept_as_shooter() {
    let spec = make_init_spec_with_ruleset(90, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::FreeThrows;
    engine.state.q1_game_clock_ever_started = true;
    let shooter = engine.state.team_states[0].active_lineup_slots[0];
    engine.state.players[usize::from(shooter)].foul_out_seq = Some(1);
    engine.state.ft_series_queue.clear();
    engine.state.ft_series_queue.push(FtSeriesSpec {
        shooter_roster_idx: shooter,
        total_shots: 2,
        shots_remaining: 2,
        is_technical_or_flagrant: false,
        on_complete: PostFtOutcome::LiveReboundOnLastMiss,
    });

    let status = engine.step(&mut sink);
    assert!(matches!(status, StepStatus::TickCompleted { .. }));
    let replacement = engine
        .state
        .ft_series_queue
        .top_mut()
        .unwrap()
        .shooter_roster_idx;
    assert_ne!(replacement, shooter);
    assert_eq!(usize::from(replacement) / 15, 0);
    assert!(engine.state.team_states[0]
        .active_lineup_slots
        .contains(&replacement));
    assert!(engine.state.players[usize::from(replacement)]
        .on_court_slot
        .is_some());
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::SubstitutionApplied { out_roster_idx, in_roster_idx, .. }
            if out_roster_idx == shooter && in_roster_idx == replacement
    )));
}

#[test]
fn foul_commit_substitutes_sixth_fouled_player_before_enqueuing_free_throws() {
    let spec = make_init_spec_with_ruleset(97, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_phase = GamePhase::WhistlePendingCommit;
    engine.state.game_clock_running = false;
    engine.state.shot_clock_running = false;
    engine.state.jump_ball_context = None;
    engine.state.possession_side = Some(CommandSide::Home);
    let tick = engine.state.sim_tick;
    set_clocks_exact_ds(&mut engine.state, 5000, Some(120));
    let offender = engine.state.team_states[1].active_lineup_slots[0];
    let shooter = engine.state.team_states[0].active_lineup_slots[0];
    engine.state.players[usize::from(offender)].personal_fouls = 5;
    let ruling_id = engine.state.next_ruling_id;
    engine.state.next_ruling_id += 1;
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id,
        whistle_tick: tick,
        window_open_tick: tick,
        request_seq: 0,
        window_epoch: 1,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::ClosedCommitted,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: RuleCallSnapshot {
            rule_code: RuleCode::FOUL_REACH_COMMON,
            offending_side: CommandSide::Away,
            offender_roster_idx: offender,
            victim_roster_idx: Some(shooter),
            ft_count: 2,
            interruption_spot: InboundSpot::FrontcourtSideline28ft,
            restart_shot_clock_ds: Some(120),
            ..RuleCallSnapshot::default()
        },
        ground_truth: RuleCallSnapshot::default(),
        eligible_sides: EligibleSidesMask(0),
        period_expired_after_ruling: false,
    });
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: tick,
        ruling_id,
    };

    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::TickCompleted { .. }),
        "{status:?}"
    );
    let replacement = engine.state.team_states[1].active_lineup_slots[0];
    assert_ne!(
        replacement, offender,
        "sixth-fouled defender must be replaced at commit"
    );
    assert!(engine.state.players[usize::from(offender)]
        .on_court_slot
        .is_none());
    assert_eq!(
        engine.state.players[usize::from(replacement)].on_court_slot,
        Some(5)
    );
    let series = engine
        .state
        .ft_series_queue
        .top_mut()
        .expect("bonus FT series");
    assert_eq!(series.shooter_roster_idx, shooter);
    assert_eq!(series.total_shots, 2);
    assert!(!engine.state.ft_series_queue.is_empty());

    let foul_seq = sink.events.iter().find_map(|event| matches!(
        event.payload,
        GameRecordEventPayload::FoulAssessedRecord { offender_roster_idx, ejected_or_fouled_out_flags, .. }
            if offender_roster_idx == offender && ejected_or_fouled_out_flags & 1 != 0
    ).then_some(event.event_seq)).expect("sixth foul event");
    let sub_seq = sink
        .events
        .iter()
        .find_map(|event| {
            matches!(
        event.payload,
        GameRecordEventPayload::SubstitutionApplied { out_roster_idx, sub_priority_tier: 0, .. }
            if out_roster_idx == offender
    ).then_some(event.event_seq)
        })
        .expect("mandatory substitution event");
    assert!(
        foul_seq < sub_seq,
        "foul must be assessed before mandatory substitution"
    );
}

#[test]
fn defensive_three_seconds_awards_one_free_throw_with_frontcourt_reset_clock() {
    let spec = make_init_spec_with_ruleset(98, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let tick = engine.state.sim_tick;
    let shooter = engine.state.team_states[0].active_lineup_slots[0];
    let defender = engine.state.team_states[1].active_lineup_slots[0];
    engine.state.quarter = 3;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_phase = GamePhase::WhistlePendingCommit;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.shot_clock_ds = Some(23);
    engine.state.shot_clock_rem_10us = Some(23 * SUB_DS_UNITS);
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: tick,
        ruling_id: 98,
    };
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id: 98,
        whistle_tick: tick,
        window_open_tick: tick,
        request_seq: 0,
        window_epoch: 0,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::ClosedCommitted,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: RuleCallSnapshot {
            rule_code: RuleCode::VIO_DEF_3S,
            offending_side: CommandSide::Away,
            offender_roster_idx: defender,
            victim_roster_idx: Some(shooter),
            ft_count: 1,
            ball_in_frontcourt_at_call: true,
            interruption_spot: InboundSpot::FrontcourtSideline28ft,
            ..RuleCallSnapshot::default()
        },
        ground_truth: RuleCallSnapshot::default(),
        eligible_sides: EligibleSidesMask(0),
        period_expired_after_ruling: false,
    });

    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::TickCompleted { .. }),
        "{status:?}"
    );
    assert_eq!(engine.state.game_phase, GamePhase::FreeThrows);
    let ft = engine
        .state
        .ft_series_queue
        .top_mut()
        .expect("defensive 3s FT");
    assert_eq!(ft.shooter_roster_idx, shooter);
    assert_eq!(ft.total_shots, 1);
    assert_eq!(ft.shots_remaining, 1);
    assert_eq!(engine.state.shot_clock_ds, Some(140));
    assert_eq!(engine.state.shot_clock_rem_10us, Some(140 * SUB_DS_UNITS));
    assert!(sink.events.iter().any(|event| event.tick == tick
        && matches!(
            event.payload,
            GameRecordEventPayload::RulingFinalized {
                final_rule_code,
                ft_shots_enqueued: 1,
                new_shot_clock_ds,
                ..
            } if final_rule_code == RuleCode::VIO_DEF_3S as u16
                && new_shot_clock_ds == 140
        )));
}

/// Advance the real prep phase, stopping one tick before the 12-tick release
/// so each case can position its lane occupants at the instant being tested.
fn prepare_free_throw_release(engine: &mut SimulationEngine, sink: &mut VecSimSink) {
    let prep_stage = engine.state.ft_sub_stage;
    assert!(matches!(prep_stage, 0 | 3));
    assert_eq!(engine.state.ft_stage_ticks, 0);
    for _ in 0..11 {
        assert!(matches!(
            engine.step(sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(engine.state.ft_sub_stage, prep_stage);
    }
}

#[test]
fn free_throw_lane_violation_outcomes_follow_league_rules() {
    fn resolve_live_last_free_throw(
        ruleset: RuleSet,
        offense_lane_violation: u8,
        defense_lane_violation: bool,
        made: bool,
        total_shots: u8,
        shots_remaining: u8,
    ) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(91, ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::FreeThrows;
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = false;
        engine.state.ft_sub_stage = 0;
        engine.state.ft_stage_ticks = 0;
        engine.state.ft_series_queue.clear();
        let shooter = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.ft_series_queue.push(FtSeriesSpec {
            shooter_roster_idx: shooter,
            total_shots,
            shots_remaining,
            is_technical_or_flagrant: false,
            on_complete: PostFtOutcome::LiveReboundOnLastMiss,
        });
        prepare_free_throw_release(&mut engine, &mut sink);

        let home_lineup = engine.state.team_states[0].active_lineup_slots;
        let away_lineup = engine.state.team_states[1].active_lineup_slots;
        engine.state.players[usize::from(shooter)].x_m =
            engine.geom.half_length_m - engine.geom.paint_length_m - 0.15;
        engine.state.players[usize::from(shooter)].y_m = 0.0;
        for (team_idx, lineup) in [(0, home_lineup), (1, away_lineup)] {
            for &roster in &lineup {
                if roster == ROSTER_IDX_NONE || roster == shooter {
                    continue;
                }
                let player = &mut engine.state.players[usize::from(roster)];
                player.x_m = 0.0;
                player.y_m = if team_idx == 0 { 6.8 } else { -6.8 };
                player.action_state = PlayerActionState::Idle;
            }
        }
        let shooter_ft_x = engine.geom.half_length_m - engine.geom.paint_length_m - 0.15;
        engine.state.players[usize::from(shooter)].x_m = if offense_lane_violation == 2 {
            engine.geom.half_length_m - engine.geom.paint_length_m + 0.02
        } else {
            shooter_ft_x
        };
        engine.state.players[usize::from(shooter)].y_m = 0.0;
        if offense_lane_violation == 1 {
            let offender = home_lineup
                .iter()
                .copied()
                .filter(|&roster| roster != shooter)
                .nth(2)
                .unwrap();
            let player = &mut engine.state.players[usize::from(offender)];
            player.x_m = engine.geom.half_length_m - 2.0;
            player.y_m = 0.4;
            player.action_state = PlayerActionState::Idle;
        }
        if defense_lane_violation {
            let offender = away_lineup[0];
            let player = &mut engine.state.players[usize::from(offender)];
            player.x_m = engine.geom.half_length_m - 2.0;
            player.y_m = -0.4;
            player.action_state = PlayerActionState::Idle;
        }

        let status = engine.step(&mut sink);
        assert!(matches!(status, StepStatus::TickCompleted { .. }));
        let offense_mask = match offense_lane_violation {
            1 => 2, // teammate lane-space violation
            2 => 1, // shooter crossed the line at release
            _ => 0,
        };
        let expected_stage = 4 + offense_mask + 4 * u8::from(defense_lane_violation);
        assert_eq!(
            engine.state.ft_sub_stage, expected_stage,
            "release phase={:?}, stage_ticks={}, queue_len={}",
            engine.state.game_phase, engine.state.ft_stage_ticks, engine.state.ft_series_queue.len,
        );
        if offense_lane_violation == 3 {
            // Simulate the shooter stepping across only after release, before the ball
            // touches the rim/backboard; this must be latched as a live-ball FT violation.
            engine.state.players[usize::from(shooter)].x_m =
                engine.geom.half_length_m - engine.geom.paint_length_m + 0.02;
        }
        engine.state.ft_pending_made = made;
        for _ in 0..7 {
            let status = engine.step(&mut sink);
            assert!(matches!(status, StepStatus::TickCompleted { .. }));
        }
        (engine, sink)
    }

    let (mut nba_defensive_miss, mut nba_miss_sink) =
        resolve_live_last_free_throw(RuleSet::nba_default(), 0, true, false, 1, 1);
    assert_eq!(
        nba_defensive_miss.state.ft_sub_stage,
        3,
        "phase={:?}, stage_ticks={}, queue_len={}",
        nba_defensive_miss.state.game_phase,
        nba_defensive_miss.state.ft_stage_ticks,
        nba_defensive_miss.state.ft_series_queue.len,
    );
    let nba_queue_len = usize::from(nba_defensive_miss.state.ft_series_queue.len);
    assert_eq!(
        nba_defensive_miss.state.ft_series_queue.items[nba_queue_len - 1]
            .unwrap()
            .shots_remaining,
        1
    );
    assert!(nba_miss_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FreeThrowResolved {
            made: 0,
            ft_flags: 0,
            ..
        }
    )));
    // The replacement attempt is itself an official FTA and carries bit1, even though
    // the defense no longer violates on the retry; the cancelled miss above stays excluded.
    prepare_free_throw_release(&mut nba_defensive_miss, &mut nba_miss_sink);
    let retry_shooter = nba_defensive_miss.state.ft_series_queue.items
        [usize::from(nba_defensive_miss.state.ft_series_queue.len) - 1]
        .unwrap()
        .shooter_roster_idx;
    for (team_idx, lineup) in [
        (
            0,
            nba_defensive_miss.state.team_states[0].active_lineup_slots,
        ),
        (
            1,
            nba_defensive_miss.state.team_states[1].active_lineup_slots,
        ),
    ] {
        for roster in lineup {
            if roster == ROSTER_IDX_NONE || roster == retry_shooter {
                continue;
            }
            let player = &mut nba_defensive_miss.state.players[usize::from(roster)];
            player.x_m = 0.0;
            player.y_m = if team_idx == 0 { 6.8 } else { -6.8 };
            player.action_state = PlayerActionState::Idle;
        }
    }
    assert!(matches!(
        nba_defensive_miss.step(&mut nba_miss_sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(nba_defensive_miss.state.ft_sub_stage, 12); // stage 4 + substitute_retry bit
    nba_defensive_miss.state.ft_pending_made = true;
    for _ in 0..7 {
        assert!(matches!(
            nba_defensive_miss.step(&mut nba_miss_sink),
            StepStatus::TickCompleted { .. }
        ));
    }
    assert!(nba_miss_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FreeThrowResolved {
            made: 1,
            ft_flags: 0x03,
            ..
        }
    )));

    let (nba_defensive_make, _) =
        resolve_live_last_free_throw(RuleSet::nba_default(), 0, true, true, 1, 1);
    assert_eq!(nba_defensive_make.state.team_states[0].score_on_court, 1);
    assert_eq!(nba_defensive_make.state.game_phase, GamePhase::InboundSetup);

    let (nba_double_lane, nba_double_sink) =
        resolve_live_last_free_throw(RuleSet::nba_default(), 1, true, true, 1, 1);
    assert_eq!(nba_double_lane.state.team_states[0].score_on_court, 0);
    assert_eq!(nba_double_lane.state.game_phase, GamePhase::JumpBall);
    assert_eq!(
        nba_double_lane.state.jump_ball_context.unwrap().spot,
        JumpBallSpot::CenterCircle,
    );
    assert!(nba_double_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FreeThrowResolved {
            made: 0,
            ft_flags: 0,
            ..
        }
    )));

    let (fiba_nonlast_double_miss, fiba_nonlast_double_sink) =
        resolve_live_last_free_throw(RuleSet::fiba_default(), 1, true, false, 2, 2);
    assert_eq!(
        fiba_nonlast_double_miss.state.ft_sub_stage, 3,
        "a defensive violation on a missed non-last FIBA FT still earns a substitute attempt",
    );
    let queue_len = usize::from(fiba_nonlast_double_miss.state.ft_series_queue.len);
    assert_eq!(
        fiba_nonlast_double_miss.state.ft_series_queue.items[queue_len - 1]
            .unwrap()
            .shots_remaining,
        2,
    );
    assert!(fiba_nonlast_double_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FreeThrowResolved {
            made: 0,
            ft_flags: 0,
            ..
        }
    )));

    let (fiba_defensive_miss, _) =
        resolve_live_last_free_throw(RuleSet::fiba_default(), 0, true, false, 1, 1);
    assert_eq!(fiba_defensive_miss.state.ft_sub_stage, 3);
    let fiba_queue_len = usize::from(fiba_defensive_miss.state.ft_series_queue.len);
    assert_eq!(
        fiba_defensive_miss.state.ft_series_queue.items[fiba_queue_len - 1]
            .unwrap()
            .shots_remaining,
        1
    );

    let (fiba_double_lane_made, fiba_double_made_sink) =
        resolve_live_last_free_throw(RuleSet::fiba_default(), 1, true, true, 1, 1);
    assert_eq!(fiba_double_lane_made.state.team_states[0].score_on_court, 1);
    assert_eq!(
        fiba_double_lane_made.state.game_phase,
        GamePhase::InboundSetup
    );
    assert!(fiba_double_made_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FreeThrowResolved {
            made: 1,
            ft_flags: 1,
            ..
        }
    )));

    let (fiba_double_lane_miss, fiba_double_miss_sink) =
        resolve_live_last_free_throw(RuleSet::fiba_default(), 1, true, false, 1, 1);
    assert_eq!(fiba_double_lane_miss.state.team_states[0].score_on_court, 0);
    assert_eq!(
        fiba_double_lane_miss.state.game_phase,
        GamePhase::InboundSetup
    );
    let inbound = fiba_double_lane_miss.state.inbound_context.unwrap();
    assert!(inbound.is_period_start_arrow_inbound);
    assert_eq!(inbound.side, CommandSide::Home);
    assert!(fiba_double_miss_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FreeThrowResolved {
            made: 0,
            ft_flags: 0,
            ..
        }
    )));

    let (nba_shooter_violation_on_first, nba_shooter_violation_sink) =
        resolve_live_last_free_throw(RuleSet::nba_default(), 2, false, true, 2, 2);
    assert_eq!(
        nba_shooter_violation_on_first.state.team_states[0].score_on_court,
        0
    );
    assert_eq!(
        nba_shooter_violation_on_first.state.ft_series_queue.items[0]
            .unwrap()
            .shots_remaining,
        1
    );
    assert!(nba_shooter_violation_sink
        .events
        .iter()
        .any(|event| matches!(
            event.payload,
            GameRecordEventPayload::FreeThrowResolved {
                made: 0,
                shot_number: 1,
                ft_flags: 1,
                ..
            }
        )));

    let (nba_shooter_violation_last, _) =
        resolve_live_last_free_throw(RuleSet::nba_default(), 2, false, false, 1, 1);
    assert_eq!(
        nba_shooter_violation_last.state.game_phase,
        GamePhase::InboundSetup
    );
    assert_eq!(
        nba_shooter_violation_last
            .state
            .inbound_context
            .unwrap()
            .side,
        CommandSide::Away
    );

    let (fiba_shooter_violation_last, _) =
        resolve_live_last_free_throw(RuleSet::fiba_default(), 2, false, false, 1, 1);
    assert_eq!(
        fiba_shooter_violation_last.state.game_phase,
        GamePhase::InboundSetup
    );
    assert_eq!(
        fiba_shooter_violation_last
            .state
            .inbound_context
            .unwrap()
            .side,
        CommandSide::Away
    );

    let (late_nba_shooter_violation, late_nba_sink) =
        resolve_live_last_free_throw(RuleSet::nba_default(), 3, false, true, 1, 1);
    assert_eq!(
        late_nba_shooter_violation.state.team_states[0].score_on_court,
        0
    );
    assert_eq!(
        late_nba_shooter_violation.state.game_phase,
        GamePhase::InboundSetup
    );
    assert!(late_nba_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FreeThrowResolved {
            made: 0,
            ft_flags: 1,
            ..
        }
    )));

    let (late_fiba_shooter_violation, _) =
        resolve_live_last_free_throw(RuleSet::fiba_default(), 3, false, true, 1, 1);
    assert_eq!(
        late_fiba_shooter_violation.state.team_states[0].score_on_court,
        0
    );
    assert_eq!(
        late_fiba_shooter_violation.state.game_phase,
        GamePhase::InboundSetup
    );
}

#[test]
fn light_players_in_free_throw_lane_slots_are_not_violators() {
    // ISS-011：卡位槽位在限制区内，占位合法性只看站位几何，不看身体半径。
    fn set_up_last_free_throw() -> (SimulationEngine, VecSimSink, u8) {
        let spec = make_init_spec_with_ruleset(91, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::FreeThrows;
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = false;
        engine.state.ft_sub_stage = 0;
        engine.state.ft_stage_ticks = 0;
        engine.state.ft_series_queue.clear();
        let shooter = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.ft_series_queue.push(FtSeriesSpec {
            shooter_roster_idx: shooter,
            total_shots: 2,
            shots_remaining: 1,
            is_technical_or_flagrant: false,
            on_complete: PostFtOutcome::LiveReboundOnLastMiss,
        });
        prepare_free_throw_release(&mut engine, &mut sink);
        // 所有非罚球人都变成 79 kg（碰撞半径 0.246 m）：旧的足迹判定会把他们当成离开槽位。
        for team_idx in 0..2 {
            for &roster in &engine.state.team_states[team_idx].active_lineup_slots {
                if roster == ROSTER_IDX_NONE || roster == shooter {
                    continue;
                }
                engine.teams[team_idx].players[usize::from(roster) % 15]
                    .physical
                    .weight_kg = 79.0;
            }
        }
        let shooter_x = engine.geom.half_length_m - engine.geom.paint_length_m - 0.15;
        engine.state.players[usize::from(shooter)].x_m = shooter_x;
        engine.state.players[usize::from(shooter)].y_m = 0.0;
        (engine, sink, shooter)
    }

    // 槽位本身必须落在限制区内侧（|y| < 限制区半宽）。
    let geom = CourtGeometry::from_rules(&RuleSet::nba_default().court);
    assert!(geom.free_throw_lane_slot_y() < geom.paint_width_m * 0.5);
    assert!(geom.free_throw_lane_slot_y() > geom.paint_width_m * 0.5 - 0.9);
    assert!(geom.lane_space_contains(
        geom.half_length_m - 1.575 - 2.15,
        geom.free_throw_lane_slot_y(),
        1.0
    ));
    assert!(!geom.lane_space_contains(
        geom.half_length_m - geom.paint_length_m - 0.6,
        geom.free_throw_lane_slot_y(),
        1.0
    ));
    assert!(!geom.lane_space_contains(
        geom.half_length_m - 3.0,
        geom.paint_width_m * 0.5 + 0.8,
        1.0
    ));

    // 两队都有轻体重球员站在槽位：无违例；命中照常计分并由对方发球，不再变成争球。
    let (mut engine, mut sink, shooter) = set_up_last_free_throw();
    let box_outs: Vec<(usize, u8)> = (0..2)
        .flat_map(|team_idx| {
            engine.state.team_states[team_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .filter(move |&roster| {
                    roster != ROSTER_IDX_NONE
                        && roster != shooter
                        && engine.state.players[usize::from(roster)].action_state
                            == PlayerActionState::BoxOut
                })
                .map(move |roster| (team_idx, roster))
        })
        .collect();
    assert_eq!(
        box_outs.len(),
        5,
        "two offensive and three defensive lane occupants"
    );
    for (team_idx, roster) in &box_outs {
        let radius = engine.teams[*team_idx].players[usize::from(*roster) % 15]
            .physical
            .collision_radius_m();
        assert!(
            radius < 0.2616,
            "fixture must keep every occupant under the old threshold"
        );
        let player = &engine.state.players[usize::from(*roster)];
        assert!(
            engine.geom.lane_space_contains(player.x_m, player.y_m, 1.0),
            "occupant {roster} at ({}, {}) must stand in the lane space band",
            player.x_m,
            player.y_m
        );
    }
    let status = engine.step(&mut sink);
    assert!(matches!(status, StepStatus::TickCompleted { .. }));
    assert_eq!(
        engine.state.ft_sub_stage, 4,
        "light occupants must not be flagged"
    );
    engine.state.ft_pending_made = true;
    for _ in 0..7 {
        let status = engine.step(&mut sink);
        assert!(matches!(status, StepStatus::TickCompleted { .. }));
    }
    assert_eq!(engine.state.team_states[0].score_on_court, 1);
    assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);

    // 反例：轻体重防守占位者真的退到罚球线之后 → 防守方进线违例，命中不再直接计分。
    let (mut engine, mut sink, shooter) = set_up_last_free_throw();
    let offender = engine.state.team_states[1]
        .active_lineup_slots
        .iter()
        .copied()
        .find(|&roster| {
            roster != ROSTER_IDX_NONE
                && roster != shooter
                && engine.state.players[usize::from(roster)].action_state
                    == PlayerActionState::BoxOut
        })
        .unwrap();
    engine.state.players[usize::from(offender)].x_m =
        engine.geom.half_length_m - engine.geom.paint_length_m - 0.6;
    let status = engine.step(&mut sink);
    assert!(matches!(status, StepStatus::TickCompleted { .. }));
    assert_eq!(engine.state.ft_sub_stage, 8, "defensive lane violation bit");
}

#[test]
fn live_dribbler_carrying_ball_above_bounce_arc_is_whistled() {
    let spec = make_init_spec_with_ruleset(95, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.position_m = [0.25, 0.0, 1.20];
    set_clocks_exact_ds(&mut engine.state, 600, Some(180));
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    let handler = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
    engine.state.players[handler].x_m = 0.0;
    engine.state.players[handler].y_m = 0.0;
    engine.state.players[handler].z_m = 0.0;
    engine.state.players[handler].vz_m_s = 0.0;
    engine.state.players[handler].footwork.dribble_status = DribbleStatus::Dribbling;

    let status = engine.step(&mut sink);
    assert!(matches!(
        status,
        StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
    ));
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { offender_roster_idx, rule_code, .. }
            if usize::from(offender_roster_idx) == handler && rule_code == RuleCode::VIO_TRAVEL as u16
    )));
}

#[test]
fn gathered_live_handler_cannot_resume_a_dribble() {
    let spec = make_init_spec_with_ruleset(433, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.position_m = [6.0, 0.0, 1.25];
    engine.state.ball.velocity_m_s = [0.0; 3];
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 6_000, Some(180));

    for team_idx in 0..2 {
        for (position, roster) in engine.state.team_states[team_idx]
            .active_lineup_slots
            .iter()
            .copied()
            .enumerate()
        {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let player = &mut engine.state.players[usize::from(roster)];
            player.x_m = if team_idx == 0 {
                if position == 0 {
                    6.0
                } else {
                    -7.0 - position as f64
                }
            } else {
                8.0 + position as f64
            };
            player.y_m = if position == 0 {
                0.0
            } else {
                (position as f64 - 2.0) * 2.0
            };
            player.z_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.vz_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
    }
    let handler = engine.state.team_states[0].active_lineup_slots[0];
    let player = &mut engine.state.players[usize::from(handler)];
    player.footwork = FootworkRecord {
        dribble_status: DribbleStatus::Gathered,
        gather_tick: Some(engine.state.sim_tick),
        gather_game_clock_ds: Some(engine.state.game_clock_ds),
        pivot_foot: PivotFoot::Left,
        pivot_pos_mm: Some((6000, 0)),
        ..FootworkRecord::default()
    };

    let status = engine.step(&mut sink);
    assert!(matches!(
        status,
        StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
    ));
    assert_ne!(
        engine.state.game_phase,
        GamePhase::WhistlePendingCommit,
        "unexpected ruling: {:?}; events: {:?}",
        engine
            .state
            .active_pending_ruling
            .as_ref()
            .map(|r| r.perceived_call.rule_code),
        sink.events
            .iter()
            .map(|event| &event.payload)
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        engine.state.players[usize::from(handler)]
            .footwork
            .dribble_status,
        DribbleStatus::Gathered,
        "the integrated legal-action mask must not restart a dribble after gather",
    );
    assert_ne!(
        engine.state.players[usize::from(handler)].action_state,
        PlayerActionState::Drive,
    );
    assert!(!sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { offender_roster_idx, rule_code, .. }
            if offender_roster_idx == handler && rule_code == RuleCode::VIO_DOUBLE_DRIBBLE as u16
    )));
    assert!(!sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::TurnoverCommitted { offender_roster_idx, turnover_rule_code, .. }
            if offender_roster_idx == handler && turnover_rule_code == RuleCode::VIO_DOUBLE_DRIBBLE as u16
    )));
}

#[test]
fn fiba_closely_guarded_five_second_timer_requires_a_live_hold_and_active_guard() {
    fn run_close_guarded_attempt(
        dribble_status: DribbleStatus,
        airborne_guard: Option<(PlayerActionState, f64)>,
    ) -> (SimulationEngine, VecSimSink, u8) {
        let spec = make_init_spec_with_ruleset(99, RuleSet::fiba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.position_m = [10.0, 0.0, 1.25];
        engine.state.ball.velocity_m_s = [0.0; 3];
        engine.state.closely_guarded_timer_ds = 49;
        set_clocks_exact_ds(&mut engine.state, 600, Some(180));
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;

        for team_idx in 0..2 {
            for (position, roster) in engine.state.team_states[team_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .enumerate()
            {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let player = &mut engine.state.players[usize::from(roster)];
                player.x_m = if team_idx == 0 {
                    if position == 0 {
                        10.0
                    } else {
                        2.0
                    }
                } else if position == 0 {
                    10.95
                } else {
                    -2.0
                };
                player.y_m = if position == 0 {
                    0.0
                } else {
                    (position as f64 - 2.0) * 3.0
                };
                player.z_m = 0.0;
                player.vz_m_s = 0.0;
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
                player.action_state = PlayerActionState::Idle;
                player.lgp_established_tick = None;
            }
        }
        let handler = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        engine.state.players[handler].footwork.dribble_status = dribble_status;
        if dribble_status == DribbleStatus::AirborneWithBall {
            engine.state.players[handler].z_m = 0.5;
            engine.state.players[handler].vz_m_s = 2.4;
            engine.state.players[handler].action_state = PlayerActionState::ShootJumper;
        }
        let defender = usize::from(engine.state.team_states[1].active_lineup_slots[0]);
        engine.state.players[defender].facing_rad = core::f64::consts::PI;
        engine.state.players[defender].lgp_established_tick =
            Some(engine.state.sim_tick.saturating_sub(2));
        if let Some((action, horizontal_speed)) = airborne_guard {
            engine.state.players[defender].z_m = 0.4;
            engine.state.players[defender].vz_m_s = -0.3;
            engine.state.players[defender].vx_m_s = horizontal_speed;
            engine.state.players[defender].action_state = action;
        }

        let status = engine.step(&mut sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        (engine, sink, handler as u8)
    }

    let (held, held_sink, handler) = run_close_guarded_attempt(DribbleStatus::Gathered, None);
    assert_eq!(held.state.game_phase, GamePhase::WhistlePendingCommit);
    assert_eq!(held.state.closely_guarded_timer_ds, 50);
    assert!(held_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { offender_roster_idx, rule_code, .. }
            if offender_roster_idx == handler && rule_code == RuleCode::VIO_5S_CLOSELY_GUARDED as u16
    )));

    let (airborne_guard, airborne_guard_sink, airborne_guard_handler) = run_close_guarded_attempt(
        DribbleStatus::Gathered,
        Some((PlayerActionState::ContestJump, 0.0)),
    );
    assert_eq!(
        airborne_guard.state.game_phase,
        GamePhase::WhistlePendingCommit
    );
    assert_eq!(airborne_guard.state.closely_guarded_timer_ds, 50);
    assert!(airborne_guard_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { offender_roster_idx, rule_code, .. }
            if offender_roster_idx == airborne_guard_handler && rule_code == RuleCode::VIO_5S_CLOSELY_GUARDED as u16
    )));

    let (mut airborne_holder, mut airborne_holder_sink, airborne_holder_handler) =
        run_close_guarded_attempt(DribbleStatus::AirborneWithBall, None);
    assert_eq!(airborne_holder.state.game_phase, GamePhase::LiveBall);
    assert_eq!(airborne_holder.state.closely_guarded_timer_ds, 0);
    assert!(airborne_holder.state.ball.pending_release.is_some());
    assert_eq!(airborne_holder.state.game_clock_ds, 599);
    assert!(!airborne_holder_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_5S_CLOSELY_GUARDED as u16
    )));
    let mut release_completed = false;
    for _ in 0..8 {
        if airborne_holder.state.ball.pending_release.is_none() {
            break;
        }
        let status = airborne_holder.step(&mut airborne_holder_sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        if airborne_holder.state.game_phase == GamePhase::ShotInFlight {
            release_completed = true;
            break;
        }
    }
    assert!(
        release_completed,
        "the initiated shooting motion should finish without a closely-guarded whistle; handler={airborne_holder_handler}"
    );
    assert!(airborne_holder_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
            if shooter_roster_idx == airborne_holder_handler
    )));
    assert!(!airborne_holder_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_5S_CLOSELY_GUARDED as u16
    )));

    let (lateral_airborne, lateral_sink, _) = run_close_guarded_attempt(
        DribbleStatus::Gathered,
        Some((PlayerActionState::ContestJump, 0.76)),
    );
    assert_eq!(lateral_airborne.state.closely_guarded_timer_ds, 0);
    assert!(!lateral_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_5S_CLOSELY_GUARDED as u16
    )));

    let (non_contest_airborne, non_contest_sink, _) = run_close_guarded_attempt(
        DribbleStatus::Gathered,
        Some((PlayerActionState::Idle, 0.0)),
    );
    assert_eq!(non_contest_airborne.state.closely_guarded_timer_ds, 0);
    assert!(!non_contest_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_5S_CLOSELY_GUARDED as u16
    )));

    let (dribbling, dribbling_sink, _) = run_close_guarded_attempt(DribbleStatus::Dribbling, None);
    assert_eq!(dribbling.state.closely_guarded_timer_ds, 0);
    assert!(!dribbling_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_5S_CLOSELY_GUARDED as u16
    )));
}

#[test]
fn free_throw_rebound_starts_game_clock_and_three_tenths_at_first_control() {
    fn recover_free_throw_miss(
        ruleset: RuleSet,
        residual_ds: u16,
    ) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(100 + u64::from(residual_ds), ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::ReboundScramble;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.scramble_origin = Some(ScrambleOrigin::FromFreeThrowMiss {
            prior_offense: CommandSide::Home,
        });
        engine.state.scramble_ticks = 0;
        engine.state.ball.ball_state = BallState::Loose;
        engine.state.ball.owner_slot = None;
        engine.state.ball.position_m = [0.0, 0.0, 1.4];
        engine.state.ball.velocity_m_s = [0.0, 0.0, -1.0];
        set_clocks_exact_ds(&mut engine.state, 600, None);
        engine.state.game_clock_ds = residual_ds;
        engine.state.game_clock_rem_10us = u32::from(residual_ds) * SUB_DS_UNITS;
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = false;
        engine.tunables.resolution.rebound_tip_continue_prob = 0.0;

        for team_idx in 0..2 {
            for (position, roster) in engine.state.team_states[team_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .enumerate()
            {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let player = &mut engine.state.players[usize::from(roster)];
                player.x_m = if team_idx == 1 && position == 0 {
                    0.0
                } else {
                    8.0 + position as f64
                };
                player.y_m = if team_idx == 1 && position == 0 {
                    0.0
                } else {
                    7.0
                };
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
                player.z_m = 0.0;
                player.vz_m_s = 0.0;
                player.action_state = PlayerActionState::Idle;
            }
        }

        for _ in 0..24 {
            assert!(matches!(
                engine.step(&mut sink),
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ));
            if engine.state.game_phase == GamePhase::LiveBall {
                break;
            }
        }
        assert_eq!(
            engine.state.game_phase,
            GamePhase::LiveBall,
            "FT rebound should resolve from origin {:?} at tick {} with ball {:?}",
            engine.state.scramble_origin,
            engine.state.scramble_ticks,
            engine.state.ball.position_m,
        );
        assert_eq!(engine.state.possession_side, Some(CommandSide::Away));
        assert!(engine.state.game_clock_running);
        (engine, sink)
    }

    for ruleset in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let (under_threshold, _) = recover_free_throw_miss(ruleset.clone(), 2);
        assert!(under_threshold.state.ball.live_ball_03s_restricted);
        let (at_threshold, _) = recover_free_throw_miss(ruleset, 3);
        assert!(!at_threshold.state.ball.live_ball_03s_restricted);
    }

    fn first_ft_tip_opens_game_clock(ruleset: RuleSet, residual_ds: u16) -> SimulationEngine {
        let spec = make_init_spec_with_ruleset(105 + u64::from(residual_ds), ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::ReboundScramble;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.scramble_origin = Some(ScrambleOrigin::FromFreeThrowMiss {
            prior_offense: CommandSide::Home,
        });
        engine.state.scramble_ticks = 2;
        engine.state.ball.ball_state = BallState::Loose;
        engine.state.ball.position_m = [0.0, 0.0, 1.7];
        engine.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
        set_clocks_exact_ds(&mut engine.state, 600, None);
        engine.state.game_clock_ds = residual_ds;
        engine.state.game_clock_rem_10us = u32::from(residual_ds) * SUB_DS_UNITS;
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = false;
        engine.tunables.resolution.rebound_tip_continue_prob = 1.0;

        for team_idx in 0..2 {
            for (position, roster) in engine.state.team_states[team_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .enumerate()
            {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let player = &mut engine.state.players[usize::from(roster)];
                player.x_m = if team_idx == 1 && position == 0 {
                    0.0
                } else {
                    8.0 + position as f64
                };
                player.y_m = if team_idx == 1 && position == 0 {
                    0.0
                } else {
                    7.0
                };
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
                player.z_m = 0.0;
                player.vz_m_s = 0.0;
                player.action_state = PlayerActionState::Idle;
            }
        }
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        assert_eq!(engine.state.game_phase, GamePhase::ReboundScramble);
        assert!(engine.state.game_clock_running);
        assert_eq!(engine.state.shot_clock_ds, None);
        engine
    }

    for ruleset in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let under_threshold_tip = first_ft_tip_opens_game_clock(ruleset.clone(), 2);
        assert!(under_threshold_tip.state.game_clock_running);
        assert!(
            !under_threshold_tip.state.ball.live_ball_03s_restricted,
            "the first tip starts game time, but does not establish player control"
        );
        let at_threshold_tip = first_ft_tip_opens_game_clock(ruleset, 3);
        assert!(!at_threshold_tip.state.ball.live_ball_03s_restricted);
    }
}

fn step_perimeter_scramble(
    ball_offset_m: f64,
    ball_z_m: f64,
    ball_vx_m_s: f64,
    loose_pass: bool,
    scramble_ticks: u8,
) -> (SimulationEngine, VecSimSink, u8) {
    let spec = make_init_spec_with_ruleset(312, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.teams[0].tactics.orb_crash_count = 0;
    engine.state.game_phase = GamePhase::ReboundScramble;
    engine.state.possession_side = Some(CommandSide::Home);
    let rebounder = engine.state.team_states[0].active_lineup_slots[2];
    engine.state.scramble_origin = Some(if loose_pass {
        ScrambleOrigin::FromLoosePass {
            prior_offense: CommandSide::Home,
            passer_roster_idx: engine.state.team_states[0].active_lineup_slots[0],
        }
    } else {
        ScrambleOrigin::FromRimContact {
            prior_offense: CommandSide::Home,
        }
    });
    engine.state.scramble_ticks = scramble_ticks;
    engine.state.ball.ball_state = BallState::Loose;
    engine.state.ball.owner_slot = None;
    engine.tunables.resolution.rebound_tip_continue_prob = 0.0;
    set_clocks_exact_ds(&mut engine.state, 600, Some(100));
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;

    // Slot 2 is already exactly at its non-crasher balance point.
    let balance_x = engine.geom.rim_xy(1.0).0 - 6.5;
    let balance_y = 1.3;
    engine.state.ball.position_m = [balance_x + ball_offset_m, balance_y, ball_z_m];
    engine.state.ball.velocity_m_s = [ball_vx_m_s, 0.0, -0.4];
    for (team, state) in engine.state.team_states.iter().enumerate() {
        for (slot, &id) in state.active_lineup_slots.iter().enumerate() {
            let p = &mut engine.state.players[usize::from(id)];
            (p.x_m, p.y_m) = if id == rebounder {
                (balance_x, balance_y)
            } else {
                (
                    -10.0 + slot as f64 * 2.0,
                    if team == 0 { -5.0 } else { 5.0 },
                )
            };
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.z_m = 0.0;
            p.vz_m_s = 0.0;
            p.action_state = PlayerActionState::Idle;
            p.action_timer_ds = 0;
        }
    }
    assert!(matches!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    (engine, sink, rebounder)
}

#[test]
fn rebound_jump_depends_on_ball_reach_not_perimeter_balance_point() {
    for (offset, z, vx, loose_pass, should_jump) in [
        (6.5, 2.85, 0.0, false, false), // stationary at balance; ball by the rim
        (0.5, 2.85, 0.0, false, true),  // near descending ball
        (2.6, 2.85, -4.0, false, true), // long carom reaches the perimeter
        (0.5, 5.0, 0.0, false, false),  // overhead but out of reach
        (0.5, 2.85, 0.0, true, false),  // loose pass, not a rebound jump
    ] {
        let (engine, _, id) = step_perimeter_scramble(offset, z, vx, loose_pass, 0);
        let player = &engine.state.players[usize::from(id)];
        assert_eq!(
            player.vz_m_s > 0.0,
            should_jump,
            "offset={offset} z={z} vx={vx} loose_pass={loose_pass}"
        );
        assert_eq!(
            player.action_state == PlayerActionState::ReboundJump,
            should_jump
        );
    }
}

#[test]
fn perimeter_player_recovers_low_carom_without_jumping() {
    let (engine, sink, id) = step_perimeter_scramble(0.25, 0.35, 0.0, false, 3);
    assert_eq!(engine.state.ball.owner_slot, Some(2));
    let p = &engine.state.players[usize::from(id)];
    assert_eq!(p.vz_m_s, 0.0);
    assert_ne!(p.action_state, PlayerActionState::ReboundJump);
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ReboundSecured { rebounder_roster_idx, .. }
            if rebounder_roster_idx == id
    )));
}

#[test]
fn missed_shot_oob_after_long_scramble_is_team_rebound_not_turnover() {
    let spec = make_init_spec_with_ruleset(311, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let half_width = engine.geom.half_width_m;
    engine.state.game_phase = GamePhase::ReboundScramble;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
        prior_offense: CommandSide::Home,
    });
    // No player has established control at any point in a scramble, even after many
    // ball/player movement ticks. A miss going OOB before control remains a team rebound.
    engine.state.scramble_ticks = 25;
    engine.state.ball.ball_state = BallState::Loose;
    engine.state.ball.owner_slot = None;
    engine.state.ball.last_touched_by_slot = None;
    engine.state.ball.position_m = [0.0, half_width + 0.30, 0.10];
    engine.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
    set_clocks_exact_ds(&mut engine.state, 300, Some(120));
    engine.state.game_clock_running = false;
    engine.state.shot_clock_running = false;

    assert!(matches!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
    ));
    assert_eq!(engine.state.game_phase, GamePhase::WhistlePendingCommit);
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ReboundSecured {
            rebounder_roster_idx: 0xFF,
            rebound_team: 1,
            is_offensive: 0,
            is_deadball_team_reb: 1,
            scramble_origin: 3,
            ..
        }
    )));
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_OOB as u16
    )));
    assert!(!sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::TurnoverCommitted { turnover_rule_code, .. }
            if turnover_rule_code == RuleCode::VIO_OOB as u16
    )));
}

#[test]
fn shot_clock_expiry_during_airball_applies_league_specific_control_rule() {
    fn run_to_airball_resolution(ruleset: RuleSet) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(93, ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let shooter = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.game_phase = GamePhase::ShotInFlight;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::ShotFlight;
        engine.state.ball.owner_slot = None;
        engine.state.ball.position_m = [0.0, 0.0, 2.2];
        engine.state.ball.velocity_m_s = [6.0, 0.0, -1.0];
        engine.state.ball.shot_ctx = Some(ShotContext {
            shot_id: 1,
            shooter_roster_idx: shooter,
            assist_roster_idx: None,
            blocker_roster_idx: None,
            shot_value: 2,
            ground_truth_is_three_pointer: false,
            release_zone: 2,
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
        set_clocks_exact_ds(&mut engine.state, 600, Some(1));
        engine.state.shot_clock_rem_10us = Some(1_000);
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = true;

        let mut resolved = false;
        for _ in 0..48 {
            let status = engine.step(&mut sink);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "unexpected status while resolving airball: {status:?}",
            );
            if engine.state.game_phase != GamePhase::ShotInFlight
                && engine.state.game_phase != GamePhase::ReboundScramble
            {
                resolved = true;
                break;
            }
        }
        assert!(
            resolved,
            "airball and its clock-expiry decision should resolve"
        );
        (engine, sink)
    }

    let (nba, nba_sink) = run_to_airball_resolution(RuleSet::nba_default());
    assert_eq!(nba.state.game_phase, GamePhase::WhistlePendingCommit);
    assert!(nba_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_SHOT_CLOCK as u16
    )));

    // This fixed seed produces immediate defensive control, which FIBA Art. 29.1.2 permits.
    let (fiba, fiba_sink) = run_to_airball_resolution(RuleSet::fiba_default());
    assert_eq!(fiba.state.game_phase, GamePhase::LiveBall);
    assert_eq!(fiba.state.possession_side, Some(CommandSide::Away));
    assert!(fiba.state.shot_clock_rem_10us.unwrap() > 0);
    assert!(!fiba_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_SHOT_CLOCK as u16
    )));

    fn resolve_swish_after_shot_clock_expiry(ruleset: RuleSet) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(94, ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let shooter = engine.state.team_states[0].active_lineup_slots[0];
        let rim = engine.geom.rim_xy(1.0);
        engine.state.game_phase = GamePhase::ShotInFlight;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::ShotFlight;
        engine.state.ball.position_m = [rim.0, rim.1, 3.8];
        engine.state.ball.velocity_m_s = [0.0, 0.0, -1.0];
        engine.state.ball.shot_ctx = Some(ShotContext {
            shot_id: 1,
            shooter_roster_idx: shooter,
            assist_roster_idx: None,
            blocker_roster_idx: None,
            shot_value: 2,
            ground_truth_is_three_pointer: false,
            release_zone: 0,
            release_x_mm: 12000,
            release_y_mm: 0,
            intended_outcome: IntendedOutcomeClass::Swish,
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
        set_clocks_exact_ds(&mut engine.state, 600, Some(1));
        engine.state.shot_clock_rem_10us = Some(500);
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = true;
        let mut resolved = false;
        for _ in 0..12 {
            let status = engine.step(&mut sink);
            assert!(matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ));
            if engine.state.game_phase != GamePhase::ShotInFlight {
                resolved = true;
                break;
            }
        }
        assert!(resolved, "swish flight should resolve");
        (engine, sink)
    }

    // A successful goal counts under either rulebook even when it is a clean swish after
    // the signal; the NBA ring-contact requirement controls missed attempts, not a made goal.
    let (nba_swish, _) = resolve_swish_after_shot_clock_expiry(RuleSet::nba_default());
    assert_eq!(nba_swish.state.team_states[0].score_on_court, 2);
    assert_eq!(nba_swish.state.game_phase, GamePhase::InboundSetup);

    let (fiba_swish, _) = resolve_swish_after_shot_clock_expiry(RuleSet::fiba_default());
    assert_eq!(fiba_swish.state.team_states[0].score_on_court, 2);
    assert_eq!(fiba_swish.state.game_phase, GamePhase::InboundSetup);
}

#[test]
fn fiba_expired_airball_waits_for_reachable_clear_defensive_control() {
    fn start_pending_airball(
        seed: u64,
        ball_position: [f64; 3],
        ball_velocity: [f64; 3],
    ) -> (SimulationEngine, VecSimSink) {
        let spec = make_init_spec_with_ruleset(seed, RuleSet::fiba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::ReboundScramble;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.scramble_origin = Some(ScrambleOrigin::FromNoRimMissOrBlock {
            prior_offense: CommandSide::Home,
        });
        engine.state.scramble_ticks = 0;
        engine.state.ball.ball_state = BallState::Loose;
        engine.state.ball.owner_slot = None;
        engine.state.ball.position_m = ball_position;
        engine.state.ball.velocity_m_s = ball_velocity;
        set_clocks_exact_ds(&mut engine.state, 600, Some(0));
        engine.state.shot_clock_rem_10us = Some(0);
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = true;
        engine.tunables.resolution.rebound_tip_continue_prob = 0.0;
        (engine, sink)
    }

    // A high airball is not yet a reachable control opportunity. Even with an empty
    // rebound-candidate set, the expired-clock decision remains pending while it descends.
    let (mut high_ball, mut high_sink) =
        start_pending_airball(96, [0.0, 0.0, 4.4], [0.0, 0.0, 4.0]);
    for team_idx in 0..2 {
        let lineup = high_ball.state.team_states[team_idx].active_lineup_slots;
        for (pos, roster) in lineup.into_iter().enumerate() {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let player = &mut high_ball.state.players[usize::from(roster)];
            player.x_m = if team_idx == 1 && pos == 0 {
                0.0
            } else {
                8.0 + pos as f64
            };
            player.y_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.z_m = 0.0;
            player.vz_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
    }
    assert!(matches!(
        high_ball.step(&mut high_sink),
        StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
    ));
    assert_eq!(high_ball.state.game_phase, GamePhase::ReboundScramble);
    assert_eq!(high_ball.state.shot_clock_rem_10us, Some(0));
    assert!(!high_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_SHOT_CLOCK as u16
    )));
    // The defense is positioned beneath the high ball but cannot yet reach it. Once the
    // ball descends into the candidate envelope, its clear control allows play to continue.
    let mut recovered = false;
    for _ in 0..24 {
        let status = high_ball.step(&mut high_sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        if high_ball.state.game_phase == GamePhase::LiveBall
            && high_ball.state.possession_side == Some(CommandSide::Away)
        {
            recovered = true;
            break;
        }
        assert!(
            !high_sink.events.iter().any(|event| matches!(
                event.payload,
                GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                    if rule_code == RuleCode::VIO_SHOT_CLOCK as u16
            )),
            "shot clock expired before the ball became reachable"
        );
    }
    assert!(
        recovered,
        "defense should gain clear control when the high ball descends"
    );
    assert!(high_ball.state.shot_clock_rem_10us.unwrap() > 0);

    // At a reachable loose-ball position with every defender too far away, there is no
    // immediate, clear defensive recovery, so FIBA must call the expired shot clock.
    let (mut no_defense, mut no_defense_sink) =
        start_pending_airball(97, [0.0, 0.0, 2.45], [0.0, 0.0, -1.0]);
    for team_idx in 0..2 {
        let lineup = no_defense.state.team_states[team_idx].active_lineup_slots;
        for (pos, roster) in lineup.into_iter().enumerate() {
            if roster == ROSTER_IDX_NONE {
                continue;
            }
            let player = &mut no_defense.state.players[usize::from(roster)];
            player.x_m = 8.0 + pos as f64;
            player.y_m = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
    }
    for _ in 0..4 {
        assert!(matches!(
            no_defense.step(&mut no_defense_sink),
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        if no_defense.state.game_phase == GamePhase::WhistlePendingCommit {
            break;
        }
    }
    assert_eq!(no_defense.state.game_phase, GamePhase::WhistlePendingCommit);
    assert!(no_defense_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_SHOT_CLOCK as u16
    )));

    // If the loose no-rim ball goes out before defensive control, FIBA does not
    // disregard the signal; the shot-clock violation takes precedence over OOB.
    let half_width = high_ball.geom.half_width_m;
    let (mut out_ball, mut out_sink) =
        start_pending_airball(98, [0.0, half_width + 0.69, 2.0], [0.0, 0.2, -1.0]);
    let status = out_ball.step(&mut out_sink);
    assert!(matches!(
        status,
        StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
    ));
    assert_eq!(out_ball.state.game_phase, GamePhase::WhistlePendingCommit);
    assert!(out_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_SHOT_CLOCK as u16
    )));
}

#[test]
fn free_throw_timeout_window_tracks_release_and_league_rules() {
    fn attempt_timeout(
        ruleset: RuleSet,
        ft_stage: u8,
    ) -> Result<AnchoredCommand, CommandRejectReason> {
        let spec = make_init_spec_with_ruleset(92, ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::FreeThrows;
        engine.state.q1_game_clock_ever_started = true;
        engine.state.ft_sub_stage = ft_stage;
        engine.enqueue_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: None,
                phase: CommandPhase::PreTick,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::CallTimeout {
                    queue_if_live_disallowed: false,
                    advance: AdvanceOption::StayBackcourt,
                }),
            },
            &mut sink,
        )
    }

    assert!(attempt_timeout(RuleSet::nba_default(), 2).is_ok());
    assert_eq!(
        attempt_timeout(RuleSet::nba_default(), 4),
        Err(CommandRejectReason::InvalidPhase)
    );
    assert_eq!(
        attempt_timeout(RuleSet::nba_default(), 19),
        Err(CommandRejectReason::InvalidPhase)
    );
    assert_eq!(
        attempt_timeout(RuleSet::fiba_default(), 2),
        Err(CommandRejectReason::InvalidPhase)
    );
}

#[test]
fn nba_l2m_frontcourt_inbound_backcourt_exception_is_limited_to_eligible_cases() {
    let nba = RuleSet::nba_default();
    let fiba = RuleSet::fiba_default();
    let spot = InboundSpot::FrontcourtSideline28ft;
    assert!(nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(
        &nba, 4, 1200, true
    ));
    assert!(nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(
        &nba, 5, 1200, true
    ));
    assert!(!nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(&nba, 3, 1200, true));
    assert!(!nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(&nba, 4, 1201, true));
    assert!(!nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(&fiba, 4, 1200, true));
    assert!(!nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(&nba, 4, 1200, false));

    fn inbound_backcourt_catch(
        ruleset: RuleSet,
        quarter: u8,
        clock_ds: u16,
        inbound_spot: InboundSpot,
    ) -> (bool, bool, u8, u8) {
        let spot = inbound_spot;
        // Home attacks -x in the second half; the fixture is written in first-half
        // coordinates and mirrored by the authoritative direction.
        let sign = attack_direction(quarter, 0);
        let spec = make_init_spec_with_ruleset(53, ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::InboundSetup;
        engine.state.quarter = quarter;
        set_clocks_exact_ds(&mut engine.state, clock_ds, Some(140));
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = false;
        engine.state.inbound_sub_stage = 2;
        engine.state.inbound_stage_ticks = 0;
        engine.state.backcourt_8s_timer_ds = 75;
        engine.state.inbound_context = Some(InboundContext {
            side: CommandSide::Home,
            spot,
            sideline_side: CourtSideLine::TableSide,
            allow_endline_run: false,
            stop_clock_until_touch: true,
            inbound_ball_at_disposal: true,
            inbound_touched_court_player: false,
            inbound_5s_timer_ds: 0,
            original_spot: spot,
            pending_shot_clock_ds: Some(140),
            is_period_start_arrow_inbound: false,
            allow_both_sides_advance: false,
            post_made_fg: true,
            post_made_last_ft: false,
        });
        engine.state.inbound_pass_start_m = [sign * 5.0, -4.0, 1.45];
        engine.state.inbound_pass_target_m = [sign * -6.0, 0.0, 1.25];
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        for (idx, player) in engine.state.players.iter_mut().enumerate() {
            if idx < 15 {
                player.x_m = sign * -5.0;
                player.y_m = 0.0;
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
            }
        }
        let first_status = engine.step(&mut sink);
        assert!(matches!(
            first_status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        let lineup = engine.state.team_states[0].active_lineup_slots;
        let receiver_pos = engine.teams[0]
            .tactics
            .primary_handlers
            .as_slice()
            .iter()
            .find_map(|rank| {
                lineup
                    .iter()
                    .enumerate()
                    .find_map(|(slot, &roster)| (slot != 3 && roster == *rank).then_some(slot))
            })
            .or_else(|| (0..5).find(|&slot| slot != 3 && lineup[slot] != ROSTER_IDX_NONE))
            .unwrap();
        let receiver = usize::from(lineup[receiver_pos]);
        engine.state.players[receiver].x_m = sign * -6.0;
        engine.state.players[receiver].y_m = 0.0;
        engine.state.players[receiver].vx_m_s = 0.0;
        engine.state.players[receiver].vy_m_s = 0.0;
        engine.state.inbound_pass_target_m = [sign * -6.0, 0.0, 1.25];
        engine.state.inbound_stage_ticks = 11;
        let status = engine.step(&mut sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        let violation = sink.events.iter().any(|event| {
            matches!(
                event.payload,
                GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                    if rule_code == RuleCode::VIO_BACKCOURT as u16
            )
        });
        let count_at_catch = engine.state.backcourt_8s_timer_ds;
        if !violation && engine.state.game_phase == GamePhase::LiveBall {
            let status = engine.step(&mut sink);
            assert!(matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ));
        }
        (
            violation,
            engine.state.ball_in_frontcourt,
            count_at_catch,
            engine.state.backcourt_8s_timer_ds,
        )
    }

    let (l2m_violation, l2m_frontcourt, l2m_count_at_catch, l2m_count_after_live_tick) =
        inbound_backcourt_catch(nba.clone(), 4, 1200, spot);
    assert!(!l2m_violation);
    assert!(!l2m_frontcourt);
    assert_eq!(l2m_count_at_catch, 0);
    assert_eq!(l2m_count_after_live_tick, 1);
    let (outside_l2m_violation, _, _, _) = inbound_backcourt_catch(nba.clone(), 4, 1201, spot);
    assert!(outside_l2m_violation);
    let (fiba_violation, _, _, _) = inbound_backcourt_catch(fiba, 4, 1200, spot);
    assert!(fiba_violation);
    let (midcourt_l2m_violation, _, midcourt_count, _) = inbound_backcourt_catch(
        nba.clone(),
        4,
        1200,
        InboundSpot::CenterLineExtendedOppositeTable,
    );
    assert!(!midcourt_l2m_violation);
    assert_eq!(midcourt_count, 0);
    let (free_throw_line_l2m_violation, _, _, _) =
        inbound_backcourt_catch(nba.clone(), 4, 1200, InboundSpot::FreeThrowLineExtended);
    assert!(!free_throw_line_l2m_violation);
    let (free_throw_line_outside_violation, _, _, _) =
        inbound_backcourt_catch(nba.clone(), 4, 1201, InboundSpot::FreeThrowLineExtended);
    assert!(free_throw_line_outside_violation);
    let (backcourt_endline_violation, _, _, _) =
        inbound_backcourt_catch(nba, 4, 1200, InboundSpot::BackcourtEndline);
    assert!(!backcourt_endline_violation);
}

#[test]
fn nba_l2m_inbound_pass_target_respects_quarter_clock_and_inbound_half() {
    fn inbound_target_x(ruleset: RuleSet, quarter: u8, clock_ds: u16, spot: InboundSpot) -> f64 {
        // Expectations are expressed in Home's first-half frame; the engine now
        // mirrors them for the second half, so undo that here.
        let sign = attack_direction(quarter, 0);
        let spec = make_init_spec_with_ruleset(54, ruleset, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::InboundSetup;
        engine.state.quarter = quarter;
        set_clocks_exact_ds(&mut engine.state, clock_ds, Some(140));
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = false;
        engine.state.inbound_context = Some(InboundContext {
            side: CommandSide::Home,
            spot,
            sideline_side: CourtSideLine::TableSide,
            allow_endline_run: false,
            stop_clock_until_touch: true,
            inbound_ball_at_disposal: false,
            inbound_touched_court_player: false,
            inbound_5s_timer_ds: 0,
            original_spot: spot,
            pending_shot_clock_ds: Some(140),
            is_period_start_arrow_inbound: false,
            allow_both_sides_advance: false,
            post_made_fg: true,
            post_made_last_ft: false,
        });
        engine.state.ball.last_team_control_side = Some(CommandSide::Away);

        let is_frontcourt_or_midcourt_inbound = matches!(
            spot,
            InboundSpot::CenterLineExtendedOppositeTable
                | InboundSpot::FrontcourtSideline28ft
                | InboundSpot::FreeThrowLineExtended
                | InboundSpot::FibaFrontcourtThrowInLine
        );
        let l2m = nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(
            &engine.ruleset,
            quarter,
            clock_ds,
            is_frontcourt_or_midcourt_inbound,
        );
        // A backcourt endline inbound is already in the backcourt; the L2M
        // exception matters only for frontcourt/midcourt spots.
        let wanted_x = sign
            * if l2m || spot == InboundSpot::BackcourtEndline {
                -1.4
            } else {
                1.4
            };
        let lineup = engine.state.team_states[0].active_lineup_slots;
        let receiver_pos = engine.teams[0]
            .tactics
            .primary_handlers
            .as_slice()
            .iter()
            .find_map(|rank| {
                lineup
                    .iter()
                    .enumerate()
                    .find_map(|(slot, &roster)| (slot != 3 && roster == *rank).then_some(slot))
            })
            .or_else(|| (0..5).find(|&slot| slot != 3 && lineup[slot] != ROSTER_IDX_NONE))
            .unwrap();
        let receiver = usize::from(lineup[receiver_pos]);
        engine.state.players[receiver].x_m = wanted_x;
        engine.state.players[receiver].y_m = 0.0;
        engine.state.players[receiver].vx_m_s = 0.0;
        engine.state.players[receiver].vy_m_s = 0.0;

        for _ in 0..64 {
            if engine.state.inbound_sub_stage == 2 {
                return sign * engine.state.inbound_pass_target_m[0];
            }
            let status = engine.step(&mut sink);
            assert!(matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ));
        }
        panic!("inbound pass did not start for {spot:?}, Q{quarter}, {clock_ds} ds");
    }

    let nba = RuleSet::nba_default();
    let fiba = RuleSet::fiba_default();
    assert!(inbound_target_x(nba.clone(), 4, 1200, InboundSpot::FrontcourtSideline28ft) < 0.0);
    assert!(
        inbound_target_x(
            nba.clone(),
            5,
            1200,
            InboundSpot::CenterLineExtendedOppositeTable
        ) < 0.0
    );
    assert!(inbound_target_x(nba.clone(), 4, 1200, InboundSpot::FreeThrowLineExtended) < 0.0);
    assert!(inbound_target_x(nba.clone(), 4, 1201, InboundSpot::FrontcourtSideline28ft) > 0.0);
    assert!(inbound_target_x(nba.clone(), 3, 1200, InboundSpot::FrontcourtSideline28ft) > 0.0);
    let backcourt_endline_target = inbound_target_x(nba, 4, 1200, InboundSpot::BackcourtEndline);
    assert!(
        backcourt_endline_target < 0.0,
        "backcourt endline inbound should keep receiver in frontcourt (target x={backcourt_endline_target})"
    );
    assert!(inbound_target_x(fiba, 4, 1200, InboundSpot::FibaFrontcourtThrowInLine) > 0.0);
}

#[test]
fn airborne_holder_crosses_endline_and_is_called_out_at_touchdown() {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.game_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 6_000, Some(200));
    let r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
    let p = &mut engine.state.players[r];
    p.x_m = engine.geom.half_length_m + 0.5;
    p.y_m = 0.0;
    p.z_m = 0.23;
    p.footwork.dribble_status = DribbleStatus::AirborneWithBall;

    engine.step(&mut sink);
    let frame = sink.public_frames.last().unwrap();
    assert_eq!(frame.game_phase, GamePhase::LiveBall as u8);
    assert_eq!(frame.ball_owner_slot, 0);
    assert_eq!(frame.players[0].public_flags & 0x04, 0x04);
    assert!(engine.state.players[r].x_m > engine.geom.half_length_m);

    let mut commands = Vec::new();
    for _ in 0..3 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
    }
    assert!(sink.events.iter().any(|event| matches!(event.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_OOB as u16)));
    assert_eq!(engine.state.players[r].z_m, 0.0);
}

#[test]
fn airborne_holder_landing_before_release_triggers_travel() {
    let spec = common::make_init_spec(43);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.position_m = [0.0, 0.0, 1.25];
    engine.state.game_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 6_000, Some(200));
    let roster = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
    let player = &mut engine.state.players[roster];
    player.x_m = 4.0;
    player.y_m = 0.0;
    player.z_m = 0.1;
    player.vz_m_s = -1.0;
    player.footwork.dribble_status = DribbleStatus::AirborneWithBall;
    player.footwork.pivot_foot = PivotFoot::Left;
    player.footwork.pivot_lifted_for_shot_or_pass = true;
    player.footwork.release_tick = None;

    let status = engine.step(&mut sink);
    assert!(matches!(
        status,
        StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
    ));
    assert_eq!(engine.state.players[roster].z_m, 0.0);
    assert!(
        engine.state.players[roster]
            .footwork
            .foot_touched_down_while_lifted
    );
    assert!(sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ViolationTriggered { offender_roster_idx, rule_code, .. }
            if usize::from(offender_roster_idx) == roster && rule_code == RuleCode::VIO_TRAVEL as u16
    )));
}

#[test]
fn shooting_motion_contact_is_called_as_a_shooting_foul_and_continues_the_shot() {
    /// 投篮动作已启动（`pending_release`）时，防守人接触投篮人应判投篮犯规，
    /// 且该次投篮延续到飞行结算（NBA Rule 4 §XI / Case Book 51、54；
    /// FIBA Art. 15.1.2–15.1.5、OBRI 15-4/15-7）：命中则 1 罚，未中则 2/3 罚。
    fn run_fouled_shooting_motion(seed: u64) -> Option<(SimulationEngine, VecSimSink, u8)> {
        let spec = make_init_spec_with_ruleset(seed, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 600, Some(180));

        let shooter = engine.state.team_states[0].active_lineup_slots[0];
        let defender = engine.state.team_states[1].active_lineup_slots[0];
        assert_ne!(shooter, defender);
        let shooter_rank = usize::from(shooter) % 15;
        let defender_rank = usize::from(defender) % 15;
        let shooter_radius = engine.teams[0].players[shooter_rank]
            .physical
            .collision_radius_m();
        let defender_radius = engine.teams[1].players[defender_rank]
            .physical
            .collision_radius_m();

        // 投篮人位于篮下并已进入出手动作（`pending_release` 已挂起）。
        let rim = engine.geom.rim_xy(1.0);
        {
            let player = &mut engine.state.players[usize::from(shooter)];
            player.x_m = rim.0 - 1.1;
            player.y_m = 0.0;
            player.z_m = 0.0;
            player.vz_m_s = 0.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::ShootJumper;
            player.shot_windup_ticks = 1;
            player.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        }
        // 防守人贴住投篮人并向其推进，制造真实 CCD 接触。
        {
            let player = &mut engine.state.players[usize::from(defender)];
            player.x_m = rim.0 - 1.1 - (shooter_radius + defender_radius) * 0.8;
            player.y_m = 0.0;
            player.z_m = 0.0;
            player.vz_m_s = 0.0;
            player.vx_m_s = 1.5;
            player.vy_m_s = 0.0;
            player.facing_rad = core::f64::consts::PI;
            player.action_state = PlayerActionState::ContestJump;
            player.lgp_established_tick = None;
        }
        engine.state.ball.position_m = [rim.0 - 1.1, 0.0, 1.9];
        engine.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: shooter,
            is_catch_and_shoot: true,
            deferred_foul: None,
        });

        let status = engine.step(&mut sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        let foul = engine
            .state
            .ball
            .pending_release
            .and_then(|pending| pending.deferred_foul)
            .or_else(|| {
                engine
                    .state
                    .ball
                    .shot_ctx
                    .as_ref()
                    .and_then(|shot| shot.deferred_foul_call)
            });
        let deferred = foul?;
        assert_eq!(
            deferred.call.rule_code,
            RuleCode::FOUL_SHOOTING,
            "a defender foul on an initiated shooting motion must be a shooting foul"
        );
        assert!(deferred.call.is_shooting_foul);
        assert!(deferred.call.foul_occurred_after_shooting_motion_started);
        assert_eq!(deferred.call.victim_roster_idx, Some(shooter));
        assert!(
            !engine.state.game_clock_running,
            "the whistle stops the game clock"
        );
        Some((engine, sink, shooter))
    }

    let mut fouled = None;
    for seed in 0..400u64 {
        if let Some((engine, sink, shooter)) = run_fouled_shooting_motion(seed) {
            fouled = Some((engine, sink, shooter));
            break;
        }
    }
    let (mut engine, mut sink, shooter) =
        fouled.expect("a defender foul on an initiated shooting motion must be callable");

    // 该次投篮继续到飞行结算：先释放，再出结果。
    let mut commands = Vec::new();
    let mut released = false;
    for _ in 0..12 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if sink.events.iter().any(|event| {
            matches!(
                event.payload,
                GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
                    if shooter_roster_idx == shooter
            )
        }) {
            released = true;
            break;
        }
    }
    assert!(
        released,
        "the fouled shooting motion must still release the ball"
    );

    // 飞行结算后开出投篮犯规：命中 1 罚，未中 2/3 罚（若触发官方暂停则含多拍走向替补席动画）。
    let mut ruled = false;
    for _ in 0..72 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.game_phase == GamePhase::FreeThrows {
            ruled = true;
            break;
        }
    }
    assert!(
        ruled,
        "a shooting foul must award free throws; phase={:?}",
        engine.state.game_phase
    );
    let spec = engine.state.ft_series_queue.top_mut().unwrap();
    assert!(spec.total_shots >= 1);
    assert!(!spec.is_technical_or_flagrant);
    assert!(
        sink.events.iter().any(|event| matches!(
            event.payload,
            GameRecordEventPayload::RefereeInitialCall {
                initial_rule_code, ..
            } if initial_rule_code == RuleCode::FOUL_SHOOTING as u16
        )),
        "the shooting foul must be recorded as an initial call"
    );
}

#[test]
fn live_charge_requires_preexisting_legal_guarding_position() {
    fn run_drive_contact(
        has_legal_guarding_position: bool,
    ) -> (SimulationEngine, VecSimSink, u8, u8) {
        let spec = make_init_spec_with_ruleset(431, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.position_m = [0.0, 0.0, 1.0];
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 6_000, Some(180));
        // Provide the two-tick legal-guarding-position tenure required by the charge rule.
        engine.state.sim_tick = 2;
        // Drive charge probability is made certain without changing the geometric
        // requirements under test; production default remains probabilistic.
        engine.tunables.referee.charge_block_contact_scale = 10.0;

        let attacker = engine.state.team_states[0].active_lineup_slots[0];
        let defender = engine.state.team_states[1].active_lineup_slots[0];
        for team_idx in 0..2 {
            for (position, roster) in engine.state.team_states[team_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .enumerate()
            {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let player = &mut engine.state.players[usize::from(roster)];
                player.x_m = if team_idx == 0 {
                    if position == 0 {
                        0.0
                    } else {
                        -7.0 - position as f64
                    }
                } else if position == 0 {
                    0.62
                } else {
                    8.0 + position as f64
                };
                player.y_m = if position == 0 {
                    0.0
                } else {
                    (position as f64 - 2.0) * 2.0
                };
                player.z_m = 0.0;
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
                player.vz_m_s = 0.0;
                player.action_state = PlayerActionState::Idle;
                player.lgp_established_tick = None;
            }
        }
        let attacker_state = &mut engine.state.players[usize::from(attacker)];
        attacker_state.x_m = 0.0;
        attacker_state.y_m = 0.0;
        attacker_state.vx_m_s = 7.0;
        attacker_state.footwork.dribble_status = DribbleStatus::Dribbling;
        attacker_state.action_state = PlayerActionState::Drive;
        attacker_state.action_timer_ds = 10;
        let defender_state = &mut engine.state.players[usize::from(defender)];
        defender_state.x_m = 0.62;
        defender_state.y_m = 0.0;
        defender_state.facing_rad = core::f64::consts::PI;
        defender_state.lgp_established_tick =
            has_legal_guarding_position.then_some(engine.state.sim_tick.saturating_sub(2));

        let status = engine.step(&mut sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        (engine, sink, attacker, defender)
    }

    let (charge, charge_sink, attacker, defender) = run_drive_contact(true);
    assert_eq!(
        charge.state.game_phase,
        GamePhase::WhistlePendingCommit,
        "expected live charge ruling, got {:?}",
        charge
            .state
            .active_pending_ruling
            .as_ref()
            .map(|r| r.perceived_call.rule_code),
    );
    let ruling = match charge.state.active_pending_ruling.as_ref() {
        Some(ruling) => ruling,
        None => panic!("charge ruling must be present after whistle"),
    };
    assert_eq!(ruling.perceived_call.rule_code, RuleCode::FOUL_CHARGE);
    assert_eq!(ruling.perceived_call.offender_roster_idx, attacker);
    assert_eq!(ruling.perceived_call.victim_roster_idx, Some(defender));
    assert!(charge_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx,
            turnover_rule_code,
            ..
        } if offender_roster_idx == attacker && turnover_rule_code == RuleCode::FOUL_CHARGE as u16
    )));

    let (no_lgp, no_lgp_sink, _, defender) = run_drive_contact(false);
    assert_ne!(no_lgp.state.game_phase, GamePhase::WhistlePendingCommit);
    assert!(!no_lgp_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::RefereeInitialCall {
            offender_roster_idx,
            initial_rule_code,
            ..
        } if offender_roster_idx == defender && initial_rule_code == RuleCode::FOUL_CHARGE as u16
    )));
}

#[test]
fn live_shot_windup_calls_grounded_landing_zone_intrusion() {
    fn run_windup(
        intruder_is_grounded: bool,
        shooter_vx_m_s: f64,
    ) -> (SimulationEngine, VecSimSink, u8, u8) {
        let spec = make_init_spec_with_ruleset(4321, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 6_000, Some(100));

        let shooter = engine.state.team_states[0].active_lineup_slots[0];
        let defender = engine.state.team_states[1].active_lineup_slots[0];
        for team_idx in 0..2 {
            for (position, roster) in engine.state.team_states[team_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .enumerate()
            {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let player = &mut engine.state.players[usize::from(roster)];
                player.x_m = if team_idx == 0 {
                    if position == 0 {
                        0.0
                    } else {
                        -8.0 - position as f64
                    }
                } else if position == 0 {
                    1.0
                } else {
                    8.0 + position as f64
                };
                player.y_m = if position == 0 {
                    0.0
                } else {
                    (position as f64 - 2.0) * 2.0
                };
                player.z_m = 0.0;
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
                player.vz_m_s = 0.0;
                player.action_state = PlayerActionState::Idle;
                player.lgp_established_tick = None;
            }
        }
        {
            let player = &mut engine.state.players[usize::from(shooter)];
            player.x_m = 0.0;
            player.y_m = 0.0;
            player.z_m = 0.8;
            player.vz_m_s = 0.0;
            player.vx_m_s = shooter_vx_m_s;
            player.action_state = PlayerActionState::ShootJumper;
            player.shot_windup_ticks = 5;
            player.footwork.dribble_status = DribbleStatus::AirborneWithBall;
        }
        {
            let player = &mut engine.state.players[usize::from(defender)];
            let shooter_radius = engine.teams[0].players[usize::from(shooter) % 15]
                .physical
                .collision_radius_m();
            let defender_radius = engine.teams[1].players[usize::from(defender) % 15]
                .physical
                .collision_radius_m();
            player.x_m = shooter_radius + defender_radius + 0.03;
            player.y_m = 0.0;
            if !intruder_is_grounded {
                player.z_m = 0.5;
                player.vz_m_s = -0.2;
            }
        }
        engine.state.ball.position_m = [0.0, 0.0, 1.9];
        engine.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: shooter,
            is_catch_and_shoot: true,
            deferred_foul: None,
        });

        let status = engine.step(&mut sink);
        assert!(matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        (engine, sink, shooter, defender)
    }

    // The shooter moves slowly enough that the defender is not classified as being
    // jumped into. The projected landing spot advances past the defender's grounded
    // cylinder during the live windup, which must stop play as a blocking foul.
    let (mut intrusion, mut intrusion_sink, shooter, defender) = run_windup(true, 0.4);
    assert_eq!(intrusion.state.game_phase, GamePhase::WhistlePendingCommit);
    let ruling = intrusion
        .state
        .active_pending_ruling
        .as_ref()
        .expect("landing-zone ruling");
    assert_eq!(ruling.perceived_call.rule_code, RuleCode::FOUL_BLOCKING);
    assert_eq!(ruling.perceived_call.offender_roster_idx, defender);
    assert_eq!(ruling.perceived_call.victim_roster_idx, Some(shooter));
    assert_eq!(ruling.perceived_call.offending_side, CommandSide::Away);
    assert_eq!(
        ruling.perceived_call.interruption_spot,
        InboundSpot::NearestToInterruption
    );
    assert_eq!(ruling.perceived_call.restart_shot_clock_ds, Some(140));
    intrusion
        .state
        .active_pending_ruling
        .as_mut()
        .unwrap()
        .window_state = ChallengeWindowState::ClosedCommitted;
    assert!(matches!(
        intrusion.step(&mut intrusion_sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(intrusion.state.game_phase, GamePhase::InboundSetup);
    assert_eq!(
        intrusion.state.inbound_context.unwrap().side,
        CommandSide::Home
    );
    assert_eq!(
        intrusion
            .state
            .inbound_context
            .unwrap()
            .pending_shot_clock_ds,
        Some(140),
        "the non-shooting defensive foul reset is carried into the next inbound",
    );
    assert!(intrusion_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::FoulAssessedRecord {
            offender_roster_idx,
            rule_code,
            ..
        } if offender_roster_idx == defender && rule_code == RuleCode::FOUL_BLOCKING as u16
    )));
    assert!(!intrusion_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. }
            if shooter_roster_idx == shooter
    )));

    // Airborne defenders are not landing-zone intruders; a faster shooter moving
    // horizontally into the defender is also explicitly exempt.
    let (airborne_intruder, _, _, _) = run_windup(false, 0.4);
    assert_ne!(
        airborne_intruder
            .state
            .active_pending_ruling
            .as_ref()
            .map(|r| r.perceived_call.rule_code),
        Some(RuleCode::FOUL_BLOCKING)
    );
    let (shooter_jumps_into, _, _, _) = run_windup(true, 1.0);
    assert_ne!(
        shooter_jumps_into
            .state
            .active_pending_ruling
            .as_ref()
            .map(|r| r.perceived_call.rule_code),
        Some(RuleCode::FOUL_BLOCKING)
    );
}

#[test]
fn routine_passes_do_not_turn_into_out_of_bounds_turnovers() {
    // 回归：传球在出手瞬间锁定落点，若接球人不迎球移动，传球会不可达；不可达的球若保留
    // 传球速度，会在两拍内飞出边线并被误记为 `VIO_OOB`（实测每场 132 次）。
    // 依 NBA Rule 8 §II-3 / FIBA Art. 23.2.1，常规传球应绝大多数完成。
    let spec = make_init_spec_with_ruleset(42, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut commands: Vec<AnchoredCommand> = Vec::new();
    for _ in 0..50_000 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            break;
        }
    }

    let mut passes = 0u32;
    let mut oob_turnovers = 0u32;
    for event in &sink.events {
        match &event.payload {
            GameRecordEventPayload::PassReleased { .. } => passes += 1,
            GameRecordEventPayload::TurnoverCommitted {
                turnover_rule_code, ..
            } if *turnover_rule_code == RuleCode::VIO_OOB as u16 => {
                oob_turnovers += 1;
            }
            _ => {}
        }
    }
    assert!(
        passes > 100,
        "the fixture must exercise routine passing: {passes}"
    );
    assert!(
        oob_turnovers * 4 < passes.max(1),
        "out-of-bounds turnovers ({oob_turnovers}) must stay far below the number of \
         passes ({passes}); unreachable passes must not keep the pass velocity"
    );
}

#[test]
fn loose_pass_recovery_is_not_a_rebound_and_only_defensive_control_is_a_turnover() {
    fn recover_loose_pass(winner: CommandSide) -> (SimulationEngine, VecSimSink, u8) {
        let spec = make_init_spec_with_ruleset(314, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let passer = engine.state.team_states[0].active_lineup_slots[0];
        engine.state.game_phase = GamePhase::ReboundScramble;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
            prior_offense: CommandSide::Home,
            passer_roster_idx: passer,
        });
        engine.state.scramble_ticks = 26;
        engine.state.ball.ball_state = BallState::Loose;
        engine.state.ball.owner_slot = None;
        engine.state.ball.last_touched_by_slot = Some(0);
        engine.state.ball.last_passer_roster_idx = Some(passer);
        engine.state.ball.position_m = [0.0, 0.0, 1.4];
        engine.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
        set_clocks_exact_ds(&mut engine.state, 600, Some(18));
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        engine.tunables.resolution.rebound_tip_continue_prob = 0.0;

        for team_idx in 0..2 {
            let near_ball = (team_idx == 0 && winner == CommandSide::Home)
                || (team_idx == 1 && winner == CommandSide::Away);
            for (pos, roster) in engine.state.team_states[team_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .enumerate()
            {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let player = &mut engine.state.players[usize::from(roster)];
                player.x_m = if near_ball {
                    0.0
                } else {
                    8.0 + pos as f64 * 0.2
                };
                player.y_m = 0.0;
                player.vx_m_s = 0.0;
                player.vy_m_s = 0.0;
                player.vz_m_s = 0.0;
                player.z_m = 0.0;
                player.action_state = PlayerActionState::Idle;
            }
        }

        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ));
        assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
        (engine, sink, passer)
    }

    let (off_recovery, off_sink, _) = recover_loose_pass(CommandSide::Home);
    assert_eq!(off_recovery.state.possession_side, Some(CommandSide::Home));
    assert_eq!(off_recovery.state.shot_clock_ds, Some(17));
    assert_eq!(off_recovery.state.ball.last_passer_roster_idx, None);
    assert!(!off_sink
        .events
        .iter()
        .any(|event| matches!(event.payload, GameRecordEventPayload::ReboundSecured { .. })));
    // ISS-013：同一回合内救回散球不是新的回合，不再发射 PossessionEstablished；
    // 本场景的救回者不是传球的接球目标，所以也不记为险些失手的传球完成。
    assert!(!off_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::PossessionEstablished { .. }
    )));
    assert!(!off_sink
        .events
        .iter()
        .any(|event| matches!(event.payload, GameRecordEventPayload::PassCompleted { .. })));
    assert!(!off_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::TurnoverCommitted { .. }
    )));

    let (def_recovery, def_sink, passer) = recover_loose_pass(CommandSide::Away);
    assert_eq!(def_recovery.state.possession_side, Some(CommandSide::Away));
    assert_eq!(def_recovery.state.shot_clock_ds, Some(240));
    assert_eq!(def_recovery.state.ball.last_passer_roster_idx, None);
    assert!(!def_sink
        .events
        .iter()
        .any(|event| matches!(event.payload, GameRecordEventPayload::ReboundSecured { .. })));
    assert!(def_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx,
            team_side: 0,
            turnover_rule_code,
            is_live_steal: 0,
            ..
        } if offender_roster_idx == passer && turnover_rule_code == RuleCode::NONE as u16
    )));
    assert!(def_sink.events.iter().any(|event| matches!(
        event.payload,
        GameRecordEventPayload::PossessionEstablished {
            trigger_kind: 3,
            side: 1,
            ..
        }
    )));
}

#[test]
fn field_goal_windup_keeps_ball_held_and_honors_both_horns() {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut commands = Vec::new();
    let mut released = false;
    for _ in 0..3_000 {
        let event_count = sink.events.len();
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        assert!(!matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ));
        let Some(pending) = engine.state.ball.pending_release else {
            continue;
        };
        let shooter = usize::from(pending.shooter_roster_idx);
        assert_eq!(engine.state.ball.ball_state, BallState::Held);
        assert!(engine.state.ball.owner_slot.is_some());
        assert!(engine.state.players[shooter].shot_windup_ticks > 0);
        assert!(!sink.events[event_count..]
            .iter()
            .any(|e| matches!(e.payload, GameRecordEventPayload::ShotReleased { .. })));

        let snapshot = engine.capture_checkpoint_snapshot();
        for shot_clock in [true, false] {
            let mut branch_sink = VecSimSink::default();
            let mut branch = SimulationEngine::from_checkpoint_snapshot(
                &spec,
                snapshot.clone(),
                &mut branch_sink,
            )
            .unwrap();
            if shot_clock {
                branch.state.shot_clock_ds = Some(1);
                branch.state.shot_clock_rem_10us = Some(1);
                branch.state.shot_clock_running = true;
            } else {
                branch.state.game_clock_ds = 1;
                branch.state.game_clock_rem_10us = 1;
            }
            step_with_batch_ai(&mut branch, &mut branch_sink, &mut Vec::new());
            assert!(branch.state.ball.pending_release.is_none());
            assert_eq!(branch.state.players[shooter].shot_windup_ticks, 0);
            assert!(!branch_sink
                .events
                .iter()
                .any(|e| matches!(e.payload, GameRecordEventPayload::ShotReleased { .. })));
        }
        let start = sink.events.len();
        for _ in 0..engine.state.players[shooter].shot_windup_ticks {
            step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        }
        let count = sink.events[start..].iter().filter(|e| matches!(e.payload,
            GameRecordEventPayload::ShotReleased { shooter_roster_idx, .. } if shooter_roster_idx == pending.shooter_roster_idx)).count();
        assert!(count <= 1);
        if count == 1 {
            assert!(engine.state.ball.pending_release.is_none());
            assert!(engine.state.players[shooter]
                .footwork
                .release_tick
                .is_some());
            released = true;
            break;
        }
    }
    assert!(released, "固定种子的比赛必须产生一次完成前摇的出手");
}

#[test]
fn backcourt_to_frontcourt_pass_grazing_midcourt_does_not_flip_frontcourt_before_catch() {
    let spec = make_init_spec_with_ruleset(120, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = false;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 6000, Some(220));
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = BallState::PassFlight;
    engine.state.ball.owner_slot = None;

    let passer_r = engine.state.team_states[0].active_lineup_slots[0];
    let recv_r = engine.state.team_states[0].active_lineup_slots[1];
    for r in 0..30usize {
        let p = &mut engine.state.players[r];
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.z_m = 0.0;
        p.vz_m_s = 0.0;
        if r == usize::from(passer_r) {
            p.x_m = -2.0;
            p.y_m = 0.0;
            p.facing_rad = 0.0;
        } else if r == usize::from(recv_r) {
            p.x_m = 0.45;
            p.y_m = 0.0;
            p.facing_rad = 0.0;
        } else {
            p.x_m = if r < 15 { -8.0 } else { 10.0 };
            p.y_m = ((r % 5) as f64 - 2.0) * 2.5;
        }
    }
    engine.state.ball.position_m = [-0.53, 0.0, 1.25];
    engine.state.ball.pass_ctx = Some(PassFlightContext {
        passer_slot: CourtSlot::new_checked(0),
        target_slot: CourtSlot::new_checked(1),
        pass_kind: 0,
        is_extra_pass: false,
        will_bobble: false,
        intercepted_by: None,
        start_pos_m: [-2.0, 0.0, 1.25],
        target_pos_m: [0.45, 0.0, 1.25],
        ticks_elapsed: 3,
        total_flight_ticks: 5,
    });

    // Tick while airborne grazing midcourt (-0.04 m): ball_in_frontcourt must stay false until catch
    let status = engine.step(&mut sink);
    assert!(matches!(status, StepStatus::TickCompleted { .. }));
    assert!(
        !engine.state.ball_in_frontcourt,
        "airborne pass must not prematurely establish frontcourt control"
    );

    // Tick to catch in frontcourt: establishes frontcourt cleanly with zero VIO_BACKCOURT
    let status2 = engine.step(&mut sink);
    assert!(matches!(status2, StepStatus::TickCompleted { .. }));
    assert!(
        engine.state.ball_in_frontcourt,
        "expected catch in frontcourt; recv=({:.2},{:.2}), ball={:?}, events={:?}",
        engine.state.players[usize::from(recv_r)].x_m,
        engine.state.players[usize::from(recv_r)].y_m,
        engine.state.ball,
        sink.events
    );
    assert!(!sink.events.iter().any(|e| matches!(
        e.payload,
        GameRecordEventPayload::ViolationTriggered { rule_code, .. }
            if rule_code == RuleCode::VIO_BACKCOURT as u16
    )));
}

#[test]
fn ball_handler_in_paint_early_in_shot_clock_clears_before_three_seconds() {
    let spec = make_init_spec_with_ruleset(119, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 6000, Some(220));
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);

    let hr = engine.state.team_states[0].active_lineup_slots[0];
    for pos in 0..5 {
        let r = engine.state.team_states[0].active_lineup_slots[pos];
        let p = &mut engine.state.players[usize::from(r)];
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.z_m = 0.0;
        p.vz_m_s = 0.0;
        if r == hr {
            p.x_m = 9.8;
            p.y_m = 1.0;
            p.paint_timer_ds = 17;
            p.facing_rad = 0.0;
            p.footwork = FootworkRecord::default();
            p.footwork.dribble_status = DribbleStatus::Dribbling;
            p.feet_set_ticks = 10;
        } else {
            p.x_m = 5.5;
            p.y_m = ((pos as f64) - 2.0) * 3.0;
        }
        let dr = engine.state.team_states[1].active_lineup_slots[pos];
        let dp = &mut engine.state.players[usize::from(dr)];
        dp.x_m = 12.2;
        dp.y_m = ((pos as f64) - 2.0) * 2.2;
        dp.vx_m_s = 0.0;
        dp.vy_m_s = 0.0;
    }
    engine.state.ball.position_m = [10.0, 1.0, 1.1];

    let mut cmds = Vec::new();
    for _ in 0..20 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        assert!(
            !sink.events.iter().any(|e| matches!(
                e.payload,
                GameRecordEventPayload::ViolationTriggered { rule_code, .. }
                    if rule_code == RuleCode::VIO_OFF_3S as u16
            )),
            "handler should shoot, pass, or exit the paint before VIO_OFF_3S"
        );
    }
}

#[test]
fn ccd_sub_segment_captures_start_positions_and_analytic_min_distance() {
    use hoops_core::model::{AuditGroundTruthRecord, CcdSubSegment};
    use hoops_core::physics::{run_swept_ccd_step, CcdActor, CcdDebugHooks, PlayableBounds};

    // Two teammates crossing paths orthogonally so closest approach occurs strictly mid-step (tau* = 0.5)
    let bounds = PlayableBounds {
        min_x: -14.0,
        max_x: 14.0,
        min_y: -7.5,
        max_y: 7.5,
    };
    let mut actors = [
        CcdActor {
            slot: 0,
            canonical_actor_id: 0,
            x: -1.0,
            y: 0.0,
            vx: 20.0,
            vy: 0.0,
            radius: 0.30,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: 0.30,
            side_half_m: 0.30,
            inv_mass: 1.0 / 90.0,
            bounds,
        },
        CcdActor {
            slot: 1,
            canonical_actor_id: 1,
            x: 0.0,
            y: -1.0,
            vx: 0.0,
            vy: 20.0,
            radius: 0.30,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: 0.30,
            side_half_m: 0.30,
            inv_mass: 1.0 / 90.0,
            bounds,
        },
    ];
    let mut audit = AuditGroundTruthRecord::default();
    let mut closing = [0.0; 10];
    let hooks = CcdDebugHooks {
        force_dykstra_early_exit: false,
        capture_sub_segments: true,
    };
    let _ = run_swept_ccd_step(&mut actors, 0.1, 1, hooks, &mut audit, &mut closing);
    assert!(!audit.ccd_sub_segments.is_empty());
    let seg: &CcdSubSegment = &audit.ccd_sub_segments[0];
    assert_eq!(seg.start_positions[0], (-1.0, 0.0));
    assert_eq!(seg.start_positions[1], (0.0, -1.0));
    let d_min = seg
        .analytic_pair_min_distance(0, 1)
        .expect("both slots active");
    let d_start = libm::hypot(1.0, -1.0);
    assert!(
        d_min < d_start,
        "analytic mid-segment minimum distance ({d_min:.4}) must be strictly smaller than start distance ({d_start:.4})"
    );
}

#[test]
fn timeout_and_deadball_transitions_walk_without_teleport() {
    let spec = make_init_spec_with_ruleset(77, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let mut cmds = Vec::new();
    for _ in 0..80 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        if engine.state.q1_game_clock_ever_started
            && engine.state.game_phase == GamePhase::LiveBall
            && engine.state.possession_side.is_some()
            && matches!(
                engine.state.ball.ball_state,
                BallState::Held | BallState::Dribble
            )
        {
            break;
        }
    }
    assert_eq!(engine.state.game_phase, GamePhase::LiveBall);

    // 叫一次暂停，验证多拍走向替补席 -> 替补席聚集 -> 平滑走回发球落位，全程无瞬移
    let pos_side = engine.state.possession_side.unwrap_or(CommandSide::Home);
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 9001,
                apply_at_tick: None,
                phase: CommandPhase::PreTick,
                side: pos_side,
                payload: CommandPayload::Player(PlayerCoachCommand::CallTimeout {
                    queue_if_live_disallowed: true,
                    advance: AdvanceOption::StayBackcourt,
                }),
            },
            &mut sink,
        )
        .unwrap();

    let mut timeout_ticks = 0usize;
    let mut max_step_jump_m = 0.0_f64;
    let mut reached_bench = false;
    let mut checkpoint_verified = false;
    let mut prev_pos = [None; 30];
    for (slot, player) in prev_pos.iter_mut().zip(engine.state.players.iter()) {
        if player.on_court_slot.is_some() {
            *slot = Some((player.x_m, player.y_m));
        }
    }

    for _ in 0..80 {
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        for (slot, player) in prev_pos.iter_mut().zip(engine.state.players.iter()) {
            if player.on_court_slot.is_some() {
                let cur = (player.x_m, player.y_m);
                if let Some((px, py)) = *slot {
                    let jump = (cur.0 - px).hypot(cur.1 - py);
                    if jump > max_step_jump_m {
                        max_step_jump_m = jump;
                    }
                }
                *slot = Some(cur);
            } else {
                *slot = None;
            }
        }
        if engine.state.game_phase == GamePhase::Timeout {
            timeout_ticks += 1;
            if engine.state.timeout_sub_stage == 1 && !checkpoint_verified {
                // 暂停中途做 Checkpoint 往返，验证 TMA1 扩展 100% 保真
                let snap = engine.capture_checkpoint_snapshot();
                let bytes = snap.try_to_canonical_le_bytes().unwrap();
                let decoded = EngineCheckpointSnapshotV2::from_canonical_le_bytes(&bytes).unwrap();
                assert_eq!(
                    decoded.state.timeout_sub_stage,
                    engine.state.timeout_sub_stage
                );
                assert_eq!(
                    decoded.state.timeout_stage_ticks,
                    engine.state.timeout_stage_ticks
                );
                checkpoint_verified = true;
            }
            let all_near_bench = (0..2).all(|t| {
                engine.state.team_states[t]
                    .active_lineup_slots
                    .iter()
                    .filter(|&&r| r != ROSTER_IDX_NONE)
                    .all(|&r| {
                        engine.state.players[usize::from(r)].y_m < -engine.geom.half_width_m + 1.2
                    })
            });
            if all_near_bench {
                reached_bench = true;
            }
        } else if timeout_ticks > 0 && engine.state.game_phase == GamePhase::LiveBall {
            break;
        }
    }

    assert!(
        timeout_ticks >= 7,
        "expected multi-tick timeout animation, got {timeout_ticks} ticks"
    );
    assert!(
        reached_bench,
        "players should walk toward their benches during timeout"
    );
    assert!(
        checkpoint_verified,
        "should hit timeout huddle stage and verify TMA1 checkpoint"
    );
    assert!(
        max_step_jump_m < 1.2,
        "expected smooth walking without teleport across timeout & deadball inbound, worst jump = {max_step_jump_m:.3}m"
    );
}
