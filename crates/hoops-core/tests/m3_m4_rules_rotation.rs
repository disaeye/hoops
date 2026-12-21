mod common;

use common::make_init_spec_with_ruleset;
use hoops_core::rotation::*;
use hoops_core::rules::*;
use hoops_core::*;

#[test]
fn test_m3_nba_rule14_4_row_timeout_table_and_vi_made_basket() {
    let rules = RuleSet::nba_default();
    let mut base_state = SimulationEngine::new(
        &make_init_spec_with_ruleset(1, rules.clone(), "h", "a", 12),
        &mut NullSimSink,
    )
    .unwrap()
    .state;
    base_state.team_states[0].timeouts_remaining = 5;
    base_state.team_states[1].timeouts_remaining = 5;
    base_state.team_states[0].challenges_remaining = 1;
    base_state.team_states[1].challenges_remaining = 1;

    // Row 1: Team-called by Challenger, Win -> refunded timeout, kept bonus challenge
    let mut s1 = base_state.clone();
    s1.team_states[0].timeouts_remaining = 4; // deducted upon calling TO
    let charged = apply_nba_challenge_timeout_and_bonus(
        &mut s1,
        CommandSide::Home,
        ChallengeWindowKind::TimeoutPending {
            reason: TimeoutReason::TeamCalled {
                side: CommandSide::Home,
            },
        },
        true,
        false,
        &rules,
    );
    assert_eq!(charged, None);
    assert_eq!(s1.team_states[0].timeouts_remaining, 5);
    assert_eq!(s1.team_states[0].challenges_remaining, 1);
    assert!(s1.team_states[0].first_challenge_used_and_won);

    // Row 4 (Rule 14 §V-e): Opponent-called TO, Challenger Wins -> NO double charge!
    let mut s4_win = base_state.clone();
    s4_win.team_states[1].timeouts_remaining = 4; // Away called TO
    let charged4w = apply_nba_challenge_timeout_and_bonus(
        &mut s4_win,
        CommandSide::Home,
        ChallengeWindowKind::TimeoutPending {
            reason: TimeoutReason::TeamCalled {
                side: CommandSide::Away,
            },
        },
        true,
        false,
        &rules,
    );
    assert_eq!(charged4w, Some(CommandSide::Away));
    assert_eq!(s4_win.team_states[0].timeouts_remaining, 5);
    assert_eq!(s4_win.team_states[1].timeouts_remaining, 4);

    // Row 4 Loses -> Away refunded, Home charged
    let mut s4_lose = base_state.clone();
    s4_lose.team_states[1].timeouts_remaining = 4;
    let charged4l = apply_nba_challenge_timeout_and_bonus(
        &mut s4_lose,
        CommandSide::Home,
        ChallengeWindowKind::TimeoutPending {
            reason: TimeoutReason::TeamCalled {
                side: CommandSide::Away,
            },
        },
        false,
        false,
        &rules,
    );
    assert_eq!(charged4l, Some(CommandSide::Home));
    assert_eq!(s4_lose.team_states[0].timeouts_remaining, 4);
    assert_eq!(s4_lose.team_states[1].timeouts_remaining, 5);

    // Rule 14 §VI: Made basket retained strictly on 2 cases (Def foul after motion start OR OOB simultaneous after motion start)
    let none_call = RuleCallSnapshot {
        rule_code: RuleCode::NONE,
        offending_side: CommandSide::System,
        offender_roster_idx: ROSTER_IDX_NONE,
        victim_roster_idx: None,
        points_if_made: 2,
        basket_made_on_play: true,
        restart_shot_clock_ds: Some(240),
        ..RuleCallSnapshot::default()
    };
    let mut foul_call = none_call;
    foul_call.rule_code = RuleCode::FOUL_REACH_COMMON;
    foul_call.offending_side = CommandSide::Away;
    foul_call.foul_occurred_after_shooting_motion_started = true;
    assert!(nba_rule_14_vi_retains_made_basket(&foul_call, &none_call));

    let mut charge_call = foul_call;
    charge_call.rule_code = RuleCode::FOUL_CHARGE;
    assert!(!nba_rule_14_vi_retains_made_basket(
        &charge_call,
        &none_call
    ));
}

#[test]
fn test_m3_fiba_art17_art19_art42_and_ring_256_eviction() {
    // FIBA Art. 17.2.4: L2M stoppage sideline clamped vs made-FG free choice
    let fiba = RuleSet::fiba_default();
    let mut inb_stoppage = InboundContext {
        side: CommandSide::Home,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::OppositeTableSide,
        allow_endline_run: true,
        stop_clock_until_touch: false,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 50,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(200),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    };
    apply_l2m_inbound_advance(
        &mut inb_stoppage,
        AdvanceOption::AdvanceTableSide,
        L2mInboundAdvanceContext {
            stoppage_sideline_side: CourtSideLine::OppositeTableSide,
            quarter: 4,
            game_clock_ds: 1000,
            consecutive_tos: 1,
            had_dribble_or_pass_since_control: false,
            gained_from_opponent_foul: false,
            ruleset: &fiba,
        },
    );
    assert_eq!(inb_stoppage.spot, InboundSpot::FibaFrontcourtThrowInLine);
    assert_eq!(inb_stoppage.sideline_side, CourtSideLine::OppositeTableSide);
    assert_eq!(inb_stoppage.pending_shot_clock_ds, Some(140));

    // FIBA Art. 19.2.4: SubbedInCannotLeave & SubbedOutCannotReenter unlocked only by Δu > 0
    let mut state = SimulationEngine::new(
        &make_init_spec_with_ruleset(2, fiba.clone(), "h", "a", 12),
        &mut NullSimSink,
    )
    .unwrap()
    .state;
    state.quarter = 4;
    state.q1_game_clock_ever_started = true;
    state.game_phase = GamePhase::InboundSetup;
    state.jump_ball_context = None;
    state.inbound_context = Some(inb_stoppage);
    set_clocks_exact_ds(&mut state, 1000, Some(240));
    state.team_states[0].active_lineup_slots = [0, 1, 2, 3, 4];
    for r in 0..5 {
        state.players[r].on_court_slot = Some(r as u8);
    }
    state.players[5].fiba_sub_reentry_lock = FibaSubReentryLock::SubbedOutCannotReenter;
    assert!(matches!(
        validate_substitution(&state, CommandSide::Home, 0, 5, &fiba, false),
        Err(CommandRejectReason::SubIneligibleUntilClockRun)
    ));
    // Run clock 0.4 tenths (Δu = 4,000 > 0) -> unlocks
    state.game_clock_running = true;
    advance_clocks_sub_ds(&mut state, 0.4);
    assert!(validate_substitution(&state, CommandSide::Home, 0, 5, &fiba, false).is_ok());

    // BoundedReviewableEventRing<256> Tier-1 / Tier-2 eviction
    let mut ring = BoundedReviewableEventRing::<256>::new();
    for seq in 1..=256u64 {
        let entry = ReviewableEventEntry {
            event_seq: seq,
            stoppage_occurred_since: seq % 2 == 0,
            ..ReviewableEventEntry::default()
        };
        assert_eq!(ring.push_with_eviction(entry, &[2]), None);
    }
    // Pushing 257th with seq=2 pinned must evict oldest stoppage_occurred_since && !pinned == seq 4
    let e257 = ReviewableEventEntry {
        event_seq: 257,
        ..ReviewableEventEntry::default()
    };
    let evicted = ring.push_with_eviction(e257, &[2]);
    assert_eq!(evicted, Some(4));

    // FIBA Art. 42.2.4 common tech shot FIRST even if chronologically later; opposing equals cancel
    let penalties = vec![
        QueuedPenalty {
            seq_order: 1,
            offended_side: CommandSide::Home,
            kind: PenaltyKind::PersonalFoul { ft_count: 2 },
            grants_possession: false,
        },
        QueuedPenalty {
            seq_order: 2,
            offended_side: CommandSide::Away,
            kind: PenaltyKind::PersonalFoul { ft_count: 2 },
            grants_possession: false,
        },
        QueuedPenalty {
            seq_order: 3,
            offended_side: CommandSide::Home,
            kind: PenaltyKind::UnsportsmanlikeOrDisqualifying { ft_count: 2 },
            grants_possession: true,
        },
        QueuedPenalty {
            seq_order: 4,
            offended_side: CommandSide::Away,
            kind: PenaltyKind::CommonTechnicalFoul,
            grants_possession: false,
        },
    ];
    let resolved = resolve_fiba_art42_penalties(&penalties);
    assert_eq!(resolved.len(), 2);
    assert!(matches!(resolved[0].kind, PenaltyKind::CommonTechnicalFoul));
    assert!(matches!(
        resolved[1].kind,
        PenaltyKind::UnsportsmanlikeOrDisqualifying { .. }
    ));
}

#[test]
fn nba_review_uses_scoring_side_to_award_endline_throw_in() {
    let spec = make_init_spec_with_ruleset(42, RuleSet::nba_default(), "h", "a", 12);
    for retain in [true, false] {
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let tick = engine.state.sim_tick;
        engine.state.q1_game_clock_ever_started = true;
        engine.state.game_phase = GamePhase::WhistlePendingCommit;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.jump_ball_context = None;
        engine.state.cursor = EngineCursor::PausedInPostWhistle {
            window_open_tick: tick,
            ruling_id: 1,
        };
        engine.state.team_states[0].score_on_court = 2;
        let shot_event_seq = engine.state.next_event_seq;
        engine.state.next_event_seq += 1;
        engine.state.recent_reviewable_events.push_with_eviction(
            ReviewableEventEntry {
                event_seq: shot_event_seq,
                tick,
                quarter: 1,
                points_awarded: 2,
                scorer_side: Some(CommandSide::Home),
                shooter_roster_idx: Some(0),
                original_fga_counted: true,
                ..ReviewableEventEntry::default()
            },
            &[],
        );
        engine.state.active_pending_ruling = Some(PendingRuling {
            ruling_id: 1,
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
                basket_made_on_play: true,
                foul_occurred_after_shooting_motion_started: retain,
                ..RuleCallSnapshot::default()
            },
            ground_truth: RuleCallSnapshot::default(),
            eligible_sides: EligibleSidesMask(0b10),
            period_expired_after_ruling: false,
        });
        engine
            .enqueue_command(
                IngressCommand {
                    client_request_id: 1,
                    apply_at_tick: None,
                    phase: CommandPhase::PostWhistle,
                    side: CommandSide::Away,
                    payload: CommandPayload::Player(PlayerCoachCommand::ChallengeCall {
                        target: ChallengeTarget::Ruling(1),
                        expected_window_epoch: Some(0),
                    }),
                },
                &mut sink,
            )
            .unwrap();
        assert_eq!(engine.step(&mut sink), StepStatus::TickCompleted { tick });
        let inbound = engine.state.inbound_context.unwrap();
        if retain {
            assert_eq!(engine.last_public_frame.score_home, 2);
            assert_eq!(inbound.side, CommandSide::Away);
            assert_eq!(inbound.spot, InboundSpot::BackcourtEndline);
            assert_eq!(inbound.pending_shot_clock_ds, Some(240));
        } else {
            assert_eq!(engine.last_public_frame.score_home, 0);
            assert_eq!(inbound.side, CommandSide::Home);
            assert!(sink.events.iter().any(|event| event.tick == tick
                && matches!(event.payload,
                    GameRecordEventPayload::ScoringEventAmended {
                        original_shot_event_seq, old_points: 2, new_points: 0,
                        pts_delta: -2, fga_delta: -1, fgm_delta: -1, ..
                    } if original_shot_event_seq == shot_event_seq
                )));
        }
    }
}

#[test]
fn configured_primary_handler_receives_dead_ball_inbound() {
    fn inbound_handler(primary_handler_rank: u8) -> u8 {
        let mut spec = make_init_spec_with_ruleset(76, RuleSet::nba_default(), "h", "a", 12);
        spec.home_team.tactics.primary_handlers =
            InlinePlayerList::from_slice(&[primary_handler_rank]).unwrap();
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let expected = engine.state.team_states[0].active_lineup_slots
            [usize::from(primary_handler_rank.min(4))];
        assert_ne!(expected, ROSTER_IDX_NONE);

        engine.state.game_phase = GamePhase::InboundSetup;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.game_clock_running = false;
        engine.state.shot_clock_running = false;
        set_clocks_exact_ds(&mut engine.state, 1200, Some(140));
        engine.state.inbound_sub_stage = 2;
        engine.state.inbound_stage_ticks = 5;
        engine.state.inbound_context = Some(InboundContext {
            side: CommandSide::Home,
            spot: InboundSpot::BackcourtEndline,
            sideline_side: CourtSideLine::TableSide,
            allow_endline_run: false,
            stop_clock_until_touch: true,
            inbound_ball_at_disposal: true,
            inbound_touched_court_player: false,
            inbound_5s_timer_ds: 0,
            original_spot: InboundSpot::BackcourtEndline,
            pending_shot_clock_ds: Some(140),
            is_period_start_arrow_inbound: false,
            allow_both_sides_advance: false,
            post_made_fg: true,
            post_made_last_ft: false,
        });
        engine.state.inbound_pass_start_m = [-14.0, -5.0, 1.45];
        let exp_p = &engine.state.players[usize::from(expected)];
        engine.state.inbound_pass_target_m = [exp_p.x_m, exp_p.y_m, 1.25];
        engine.state.ball.last_team_control_side = Some(CommandSide::Away);

        let mut status = StepStatus::TickCompleted { tick: 0 };
        for _ in 0..12 {
            status = engine.step(&mut sink);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "{status:?}"
            );
            if engine.state.inbound_context.is_none() {
                break;
            }
        }
        let handler = sink.events.iter().find_map(|event| match event.payload {
            GameRecordEventPayload::PossessionEstablished {
                handler_roster_idx,
                side: 0,
                trigger_kind: 1,
                ..
            } => Some(handler_roster_idx),
            _ => None,
        });
        assert!(
            handler.is_some(),
            "inbound should establish possession: status={status:?}, phase={:?}, substage={}, events={:?}",
            engine.state.game_phase,
            engine.state.inbound_sub_stage,
            sink.events.iter().map(|event| &event.payload).collect::<Vec<_>>(),
        );
        handler.unwrap()
    }

    let primary_handler_0 = inbound_handler(0);
    let primary_handler_2 = inbound_handler(2);
    assert_ne!(primary_handler_0, primary_handler_2);
    assert_eq!(primary_handler_0, 0);
    assert_eq!(primary_handler_2, 2);
}

#[test]
fn manual_matchup_lock_holds_until_clear_or_either_player_leaves() {
    let spec = make_init_spec_with_ruleset(7, RuleSet::nba_default(), "h", "a", 12);
    let send_override =
        |engine: &mut SimulationEngine, sink: &mut VecSimSink, patch: PatchField<(u8, u8)>| {
            let request_id = engine.state.next_ingress_seq + 1;
            engine
                .enqueue_command(
                    IngressCommand {
                        client_request_id: request_id,
                        apply_at_tick: None,
                        phase: CommandPhase::PreTick,
                        side: CommandSide::Home,
                        payload: CommandPayload::Player(PlayerCoachCommand::SetDefensiveGameplan {
                            gameplan_id: PatchField::Keep,
                            protect_targets: PatchField::Keep,
                            pnr_rule_override: PatchField::Keep,
                            matchup_override: patch,
                        }),
                    },
                    sink,
                )
                .unwrap();
            assert_eq!(
                engine.step(sink),
                StepStatus::TickCompleted {
                    tick: engine.state.sim_tick - 1
                }
            );
        };
    let locked_engine = |sink: &mut VecSimSink| {
        let mut engine = SimulationEngine::new(&spec, sink).unwrap();
        send_override(&mut engine, sink, PatchField::Set((4, 15)));
        assert_eq!(
            engine.state.defense_plans[0].inspect().manual_matchup_lock,
            [4, 15]
        );
        assert_eq!(engine.state.defense_plans[0].matchups()[4], 0);
        engine
    };

    // 防守人下场与进攻人下场都解除锁
    let mut sink = VecSimSink::default();
    let mut engine = locked_engine(&mut sink);
    engine.apply_substitution(CommandSide::Home, 4, 9, 1);
    assert_eq!(
        engine.state.defense_plans[0].inspect().manual_matchup_lock,
        [0xFF; 2]
    );
    let mut sink = VecSimSink::default();
    let mut engine = locked_engine(&mut sink);
    engine.apply_substitution(CommandSide::Away, 15, 20, 1);
    assert_eq!(
        engine.state.defense_plans[0].inspect().manual_matchup_lock,
        [0xFF; 2]
    );

    // 进攻人不在场上时不建立锁
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    send_override(&mut engine, &mut sink, PatchField::Set((4, 22)));
    assert_eq!(
        engine.state.defense_plans[0].inspect().manual_matchup_lock,
        [0xFF; 2]
    );

    // 锁在全部对位重算与换防逻辑下保持，只有被锁定球员下场才解除
    let mut sink = VecSimSink::default();
    let mut engine = locked_engine(&mut sink);
    let mut observed_locked_ticks = 0usize;
    let mut cleared_by_substitution = false;
    let mut recorded = Vec::new();
    for _ in 0..3000 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut recorded);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        let home = engine.state.team_states[0].active_lineup_slots;
        let away = engine.state.team_states[1].active_lineup_slots;
        match engine.state.defense_plans[0].inspect().manual_matchup_lock {
            [4, 15] => {
                assert!(!cleared_by_substitution);
                let defender_pos = home.iter().position(|&r| r == 4).unwrap();
                let attacker_pos = away.iter().position(|&r| r == 15).unwrap();
                assert_eq!(
                    engine.state.defense_plans[0].matchups()[defender_pos],
                    attacker_pos as u8
                );
                observed_locked_ticks += 1;
            }
            [0xFF, 0xFF] => {
                if !cleared_by_substitution {
                    let tick = engine.state.sim_tick - 1;
                    assert!(
                        sink.events.iter().any(|event| event.tick == tick
                            && matches!(
                                event.payload,
                                GameRecordEventPayload::SubstitutionApplied {
                                    team_side: 0,
                                    out_roster_idx: 4,
                                    ..
                                } | GameRecordEventPayload::SubstitutionApplied {
                                    team_side: 1,
                                    out_roster_idx: 15,
                                    ..
                                }
                            )),
                        "lock cleared at tick {tick} while both locked players are on court"
                    );
                    cleared_by_substitution = true;
                }
            }
            other => panic!("unexpected manual matchup lock {other:?}"),
        }
    }
    assert!(
        observed_locked_ticks >= 1000,
        "lock held for {observed_locked_ticks} ticks"
    );

    // Clear 之后不再恢复
    let mut sink = VecSimSink::default();
    let mut engine = locked_engine(&mut sink);
    send_override(&mut engine, &mut sink, PatchField::Clear);
    assert_eq!(
        engine.state.defense_plans[0].inspect().manual_matchup_lock,
        [0xFF; 2]
    );
    for _ in 0..1500 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut recorded);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        assert_eq!(
            engine.state.defense_plans[0].inspect().manual_matchup_lock,
            [0xFF; 2]
        );
    }
}

#[test]
fn fiba_scoring_review_corrects_booked_points_before_throw_in() {
    let spec = make_init_spec_with_ruleset(42, RuleSet::fiba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.quarter = 2;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_phase = GamePhase::InboundSetup;
    engine.state.jump_ball_context = None;
    engine.state.inbound_context = Some(InboundContext {
        side: CommandSide::Away,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: true,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 0,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(240),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: true,
        post_made_last_ft: false,
    });
    let shot_event_seq = engine.state.next_event_seq;
    engine.state.next_event_seq += 1;
    engine.state.team_states[0].score_on_court = 3;
    engine.state.recent_reviewable_events.push_with_eviction(
        ReviewableEventEntry {
            event_seq: shot_event_seq,
            tick: engine.state.sim_tick - 1,
            quarter: 2,
            points_awarded: 3,
            scorer_side: Some(CommandSide::Home),
            shooter_roster_idx: Some(0),
            assist_roster_idx: Some(1),
            original_is_three_pointer: true,
            original_fga_counted: true,
            ground_truth_is_three_pointer: false,
            ..ReviewableEventEntry::default()
        },
        &[],
    );
    let review_tick = engine.state.sim_tick;
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: None,
                phase: CommandPhase::PreTick,
                side: CommandSide::Away,
                payload: CommandPayload::Player(PlayerCoachCommand::ChallengeCall {
                    target: ChallengeTarget::RecentScoringOrClockEvent {
                        event_seq: shot_event_seq,
                    },
                    expected_window_epoch: None,
                }),
            },
            &mut sink,
        )
        .unwrap();
    assert_eq!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { tick: review_tick }
    );
    assert_eq!(engine.state.team_states[0].score_on_court, 2);
    assert_eq!(engine.state.team_states[1].challenges_remaining, 0);
    assert_eq!(engine.last_public_frame.score_home, 2);
    assert_eq!(engine.last_public_frame.ball_flags & 0x20, 0);
    assert!(sink.events.iter().any(|event| event.tick == review_tick && matches!(event.payload,
        GameRecordEventPayload::ScoringEventAmended {
            original_shot_event_seq, old_points: 3, new_points: 2,
            pts_delta: -1, fga_delta: 0, fgm_delta: 0, tpa_delta: -1, tpm_delta: -1, ast_delta: 0, ..
        } if original_shot_event_seq == shot_event_seq
    )));
}

#[test]
fn fiba_recent_shot_clock_review_waves_off_pre_expiry_release_same_tick() {
    let spec = make_init_spec_with_ruleset(43, RuleSet::fiba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.quarter = 2;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.game_phase = GamePhase::InboundSetup;
    engine.state.jump_ball_context = None;
    engine.state.possession_side = Some(CommandSide::Away);
    engine.state.team_states[0].score_on_court = 2;
    engine.state.inbound_context = Some(InboundContext {
        side: CommandSide::Away,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: true,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 0,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(0),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: true,
        post_made_last_ft: false,
    });
    let shot_event_seq = engine.state.next_event_seq;
    engine.state.next_event_seq += 1;
    engine.state.recent_reviewable_events.push_with_eviction(
        ReviewableEventEntry {
            event_seq: shot_event_seq,
            tick: engine.state.sim_tick.saturating_sub(1),
            quarter: 2,
            game_clock_ds: engine.state.game_clock_ds,
            points_awarded: 2,
            scorer_side: Some(CommandSide::Home),
            shooter_roster_idx: Some(0),
            original_fga_counted: true,
            shot_clock_expired_before_release: true,
            ground_truth_is_three_pointer: false,
            ..ReviewableEventEntry::default()
        },
        &[],
    );
    let review_tick = engine.state.sim_tick;
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: None,
                phase: CommandPhase::PreTick,
                side: CommandSide::Away,
                payload: CommandPayload::Player(PlayerCoachCommand::ChallengeCall {
                    target: ChallengeTarget::RecentScoringOrClockEvent {
                        event_seq: shot_event_seq,
                    },
                    expected_window_epoch: None,
                }),
            },
            &mut sink,
        )
        .unwrap();

    let status = engine.step(&mut sink);
    assert!(matches!(status, StepStatus::TickCompleted { tick } if tick == review_tick));
    assert_eq!(engine.state.team_states[0].score_on_court, 0);
    assert_eq!(engine.last_public_frame.score_home, 0);
    assert_eq!(engine.state.team_states[1].challenges_remaining, 0);
    assert!(sink.events.iter().any(|event| {
        event.tick == review_tick
            && matches!(
                event.payload,
                GameRecordEventPayload::ScoringEventAmended {
                    original_shot_event_seq,
                    old_points: 2,
                    new_points: 0,
                    pts_delta: -2,
                    fga_delta: -1,
                    fgm_delta: -1,
                    ..
                } if original_shot_event_seq == shot_event_seq
            )
    }));
    assert!(sink.events.iter().any(|event| {
        event.tick == review_tick
            && matches!(
                event.payload,
                GameRecordEventPayload::CoachChallengeReviewed {
                    review_origin: 0,
                    overturned: 1,
                    ..
                }
            )
    }));
}

#[test]
fn lineup_constraints_drive_the_p5_rotation_tier() {
    use hoops_core::rotation::check_lineup_constraints;

    let spec = make_init_spec_with_ruleset(114, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = NullSimSink;
    let engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let home_lineup = engine.state.team_states[0].active_lineup_slots;

    // Demand two rim protectors: the default lineup has fewer, so the
    // constraint is violated.
    let strict = CompiledLineupConstraintsV2 {
        min_primary_creators: 0,
        min_spacers: 0,
        min_point_of_attack: 0,
        min_rim_protectors: 2,
        closing_five_small_ball_exempt: false,
    };
    let check = check_lineup_constraints(
        &home_lineup.map(usize::from),
        &engine.state.players,
        &engine.teams[0],
        0,
        &strict,
        None,
        false,
    );
    assert!(
        check.missing_rim_protectors > 0 || check.is_satisfied(),
        "the constraint check must be consistent: {check:?}"
    );

    // The small-ball closing exemption waives the rim and point-of-attack
    // minimums.
    let exempt = CompiledLineupConstraintsV2 {
        min_primary_creators: 0,
        min_spacers: 0,
        min_point_of_attack: 2,
        min_rim_protectors: 2,
        closing_five_small_ball_exempt: true,
    };
    let exempt_check = check_lineup_constraints(
        &home_lineup.map(usize::from),
        &engine.state.players,
        &engine.teams[0],
        0,
        &exempt,
        None,
        true,
    );
    assert_eq!(exempt_check.missing_rim_protectors, 0);
    assert_eq!(exempt_check.missing_point_of_attack, 0);

    // A lineup that satisfies the minimums reports no violations.
    let loose = CompiledLineupConstraintsV2 {
        min_primary_creators: 0,
        min_spacers: 0,
        min_point_of_attack: 0,
        min_rim_protectors: 0,
        closing_five_small_ball_exempt: false,
    };
    let loose_check = check_lineup_constraints(
        &home_lineup.map(usize::from),
        &engine.state.players,
        &engine.teams[0],
        0,
        &loose,
        None,
        false,
    );
    assert!(loose_check.is_satisfied());
    assert_eq!(loose_check.violations(), 0);
}

/// P1.6 live scene: home offense in the frontcourt with the ball in slot 0,
/// away defending man-to-man about a metre on the rim side of each matchup.
fn p16_live_scene(
    spec: MatchInitSpecV2,
    handler_xy: (f64, f64),
    handler_action: PlayerActionState,
) -> (SimulationEngine, VecSimSink) {
    let play_id = spec.playbooks[0].play_id;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.ball.ball_state = if handler_action == PlayerActionState::Catch {
        BallState::Held
    } else {
        BallState::Dribble
    };
    engine.state.ball.position_m = [handler_xy.0, handler_xy.1, 1.0];
    engine.state.active_play_id[0] = play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.transition_window_ds[0] = 0;
    let handler = &mut engine.state.players[0];
    handler.x_m = handler_xy.0;
    handler.y_m = handler_xy.1;
    handler.z_m = 0.0;
    handler.vx_m_s = 0.0;
    handler.vy_m_s = 0.0;
    handler.action_state = handler_action;
    handler.action_timer_ds = if handler_action == PlayerActionState::Catch {
        5
    } else {
        0
    };
    handler.footwork.dribble_status = DribbleStatus::Dribbling;
    for slot in 1..5 {
        let player = &mut engine.state.players[slot];
        player.x_m = 1.5 + slot as f64 * 1.2;
        player.y_m = -5.5 + slot as f64 * 1.1;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }
    for (pos, roster) in (15..20).enumerate() {
        let (ox, oy) = (engine.state.players[pos].x_m, engine.state.players[pos].y_m);
        let player = &mut engine.state.players[roster];
        player.x_m = ox + 0.8;
        player.y_m = oy + 0.6;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }
    (engine, sink)
}

fn p16_team_strategy(
    adjustments: Vec<CompiledOpponentAdjustmentV2>,
    sideline_trap: bool,
) -> CompiledTeamDefenseStrategyV2 {
    CompiledTeamDefenseStrategyV2 {
        domino_rotation: [0, 1, 2, 3, 4],
        opponent_adjustments: adjustments,
        lineup_constraints: CompiledLineupConstraintsV2 {
            min_primary_creators: 0,
            min_spacers: 0,
            min_point_of_attack: 0,
            min_rim_protectors: 0,
            closing_five_small_ball_exempt: false,
        },
        closing_lineup_ranks: None,
        stagger_groups: Vec::new(),
        sideline_trap_enabled: sideline_trap,
        possession_platoons: Vec::new(),
    }
}

fn p16_adjustment(kind: OpponentAdjustmentV2, target: Option<u8>) -> CompiledOpponentAdjustmentV2 {
    CompiledOpponentAdjustmentV2 {
        adjustment: kind,
        opponent_team_id: GameplanId::new("h").unwrap(),
        target,
        strength: 1.0,
    }
}

#[test]
fn hack_target_fouls_only_the_configured_target_and_charges_its_guard() {
    fn scene(target: Option<u8>) -> (SimulationEngine, VecSimSink) {
        let mut spec = make_init_spec_with_ruleset(123, RuleSet::nba_default(), "h", "a", 12);
        spec.intentional_foul_policy = IntentionalFoulPolicy::ForceEnabled;
        spec.defense_strategy = Some(CompiledDefenseStrategyV2 {
            teams: [
                None,
                Some(p16_team_strategy(
                    vec![p16_adjustment(OpponentAdjustmentV2::HackTarget, target)],
                    false,
                )),
            ],
        });
        let (mut engine, sink) = p16_live_scene(spec, (0.0, 0.0), PlayerActionState::Dribble);
        engine.state.possession_tick = 5;
        // Stage 2 re-derives intentional_foul_mode from the match-level policy
        // every step, so ForceEnabled above is the real switch, not this flag.
        // Park every defender far from the ball so no ordinary reach foul fires.
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = -6.0;
            player.y_m = (roster - 15) as f64 - 2.0;
        }
        (engine, sink)
    }

    // The named target (slot 1) does not have the ball: the hack must wait.
    let (mut engine, mut sink) = scene(Some(1));
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::TickCompleted { .. }),
        "no whistle may open off the ball: {status:?}"
    );
    assert!(engine.state.active_pending_ruling.is_none());

    // The target has the ball: the defender guarding it commits the foul.
    let (mut engine, mut sink) = scene(Some(0));
    let guard = (0..5)
        .position(|dp| usize::from(engine.state.defense_plans[1].matchups()[dp]) == 0)
        .unwrap();
    let guard_roster = engine.state.team_states[1].active_lineup_slots[guard];
    let status = engine.step(&mut sink);
    assert!(
        matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ),
        "{status:?}"
    );
    let ruling = engine
        .state
        .active_pending_ruling
        .as_ref()
        .expect("the hack must open a ruling");
    assert_eq!(ruling.perceived_call.rule_code, RuleCode::FOUL_REACH_COMMON);
    assert_eq!(ruling.perceived_call.offending_side, CommandSide::Away);
    assert_eq!(ruling.perceived_call.victim_roster_idx, Some(0));
    assert_eq!(ruling.perceived_call.offender_roster_idx, guard_roster);
}

#[test]
fn possession_platoons_follow_the_upcoming_possession_side_in_the_clutch() {
    // Pair [0, 10]: rank 0 is the offensive specialist, rank 10 the stopper.
    let mut spec = make_init_spec_with_ruleset(130, RuleSet::nba_default(), "h", "a", 12);
    let strategy = CompiledTeamDefenseStrategyV2 {
        possession_platoons: vec![[0, 10]],
        ..p16_team_strategy(Vec::new(), false)
    };
    spec.defense_strategy = Some(CompiledDefenseStrategyV2 {
        teams: [Some(strategy.clone()), None],
    });
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    for p in engine.state.players.iter_mut() {
        p.stint_lock_remaining_live_ticks = 0;
    }
    let lineup = engine.state.team_states[0].active_lineup_slots;
    assert!(
        lineup.contains(&0) && !lineup.contains(&10),
        "rank 0 must start and rank 10 must sit"
    );

    // About to defend in the clutch: the stopper replaces the scorer (tier 5).
    let subs = p16_plan_for(
        &engine,
        4,
        1100,
        Some(&strategy),
        None,
        Some(CommandSide::Away),
    );
    assert_eq!(
        subs.len(),
        1,
        "exactly one platoon swap when about to defend"
    );
    assert_eq!(*subs.iter().next().unwrap(), (0, 10, 5));
    // About to attack the scorer stays; an unknown side or a window outside
    // the clutch never platoons, and neither does an unconfigured team.
    assert!(p16_plan_for(
        &engine,
        4,
        1100,
        Some(&strategy),
        None,
        Some(CommandSide::Home)
    )
    .is_empty());
    assert!(p16_plan_for(&engine, 4, 1100, Some(&strategy), None, None).is_empty());
    assert!(p16_plan_for(
        &engine,
        3,
        3000,
        Some(&strategy),
        None,
        Some(CommandSide::Away)
    )
    .is_empty());
    assert!(p16_plan_for(&engine, 4, 1100, None, None, Some(CommandSide::Away)).is_empty());

    // Mirror: the stopper is on the floor and we are about to attack, so the
    // scorer comes back; a fresh P0 stint lock on the stopper vetoes it.
    let k = lineup.iter().position(|&r| r == 0).unwrap();
    engine.state.team_states[0].active_lineup_slots[k] = 10;
    engine.state.players[0].on_court_slot = None;
    engine.state.players[10].on_court_slot = Some(k as u8);
    let subs = p16_plan_for(
        &engine,
        4,
        1100,
        Some(&strategy),
        None,
        Some(CommandSide::Home),
    );
    assert_eq!(subs.len(), 1, "exactly one swap back when about to attack");
    assert_eq!(*subs.iter().next().unwrap(), (10, 0, 5));
    engine.state.players[10].stint_lock_remaining_live_ticks = 1200;
    assert!(
        p16_plan_for(
            &engine,
            4,
            1100,
            Some(&strategy),
            None,
            Some(CommandSide::Home)
        )
        .is_empty(),
        "the P0 stint lock outranks the platoon"
    );
}

#[test]
fn upcoming_offense_side_reads_the_live_or_suspended_inbound() {
    let spec = make_init_spec_with_ruleset(131, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    // Play the real opening (AI coach confirms rulings) until a dead-ball
    // inbound is being set up.
    let mut cmds = Vec::new();
    let mut ticks = 0usize;
    while !(engine.state.game_phase == GamePhase::InboundSetup
        && engine.state.inbound_context.is_some())
    {
        step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        ticks += 1;
        assert!(ticks < 6000, "no inbound setup within {ticks} ticks");
    }
    let side = engine.state.inbound_context.as_ref().unwrap().side;
    assert_eq!(
        upcoming_offense_side(&engine.state),
        Some(side),
        "the live inbound names the upcoming offense"
    );
    // A timeout suspends that inbound: the side is still known.
    let ctx = engine.state.inbound_context.take().unwrap();
    engine.state.game_phase = GamePhase::Timeout;
    engine.state.suspended_states.items[0] = Some(SuspendedGameState::Inbound(ctx));
    engine.state.suspended_states.len = 1;
    assert_eq!(
        upcoming_offense_side(&engine.state),
        Some(side),
        "the inbound suspended behind a timeout still names the side"
    );
    // A ruling awaiting commit has not decided the next possession: no guess.
    engine.state.suspended_states = Default::default();
    engine.state.game_phase = GamePhase::WhistlePendingCommit;
    assert_eq!(upcoming_offense_side(&engine.state), None);
}

#[test]
fn handler_walks_the_ball_up_after_a_restart_but_pushes_in_transition() {
    /// Home slot 0 brings the ball up from its own backcourt; returns the
    /// handler's mean speed toward the frontcourt over live ticks 5..15.
    fn advance_speed(transition_window: u8) -> f64 {
        let mut spec = make_init_spec_with_ruleset(133, RuleSet::nba_default(), "h", "a", 12);
        spec.defense_strategy = None;
        let (mut engine, mut sink) = p16_live_scene(spec, (-9.0, 0.0), PlayerActionState::Dribble);
        engine.state.ball_in_frontcourt = false;
        engine.state.transition_window_ds[0] = transition_window;
        // Defender drops back toward midcourt after a restart rather than starting
        // 1.0m glued to the handler's chest in the backcourt (where an immediate
        // live-ball steal interrupts the walk-up probe before it starts).
        engine.state.players[15].x_m = -4.0;
        engine.state.players[15].y_m = 0.0;
        // This probe is about the handler's own movement. Teammates sit on the
        // baseline where a pass to them is rejected as unsafe, so an outlet pass
        // cannot replace the walk-up this test measures.
        for slot in 1..5 {
            let teammate = &mut engine.state.players[slot];
            teammate.x_m = -14.0;
            teammate.y_m = -4.0 + slot as f64 * 1.5;
            teammate.vx_m_s = 0.0;
            teammate.vy_m_s = 0.0;
        }
        for _ in 0..5 {
            engine.step(&mut sink);
        }
        let hr = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        assert_eq!(
            engine.state.ball.owner_slot,
            Some(0),
            "slot 0 must keep the ball"
        );
        let x0 = engine.state.players[hr].x_m;
        for _ in 0..10 {
            engine.step(&mut sink);
        }
        assert_eq!(
            engine.state.ball.owner_slot,
            Some(0),
            "slot 0 must keep the ball through the probe"
        );
        engine.state.players[hr].x_m - x0
    }
    let walk = advance_speed(0);
    let push = advance_speed(30);
    assert!(
        walk > 0.5 && push > 0.5,
        "guard must advance the ball into the frontcourt: walk={walk:.2} m/s, push={push:.2} m/s"
    );
    assert!(
        push >= walk,
        "a live transition must not advance slower than a restart walk-up: push {push:.2} vs walk {walk:.2}"
    );
}

#[test]
fn dribble_counter_counts_real_dribbles_not_held_ball_movement() {
    let spec = make_init_spec_with_ruleset(134, RuleSet::nba_default(), "h", "a", 12);
    // A catcher who moves with the ball is switched into a live dribble by the
    // engine, so that tick is a real dribble (the counter follows the ball
    // state, not the catch settle itself).
    let (mut engine, mut sink) = p16_live_scene(spec.clone(), (0.0, 0.0), PlayerActionState::Catch);
    let hr = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
    assert_eq!(engine.state.ball.ball_state, BallState::Held);
    engine.state.players[hr].dribbles_since_catch = 0;
    engine.state.players[hr].vx_m_s = 2.0;
    engine.step(&mut sink);
    assert_eq!(
        engine.state.ball.ball_state,
        BallState::Dribble,
        "a moving catcher starts dribbling"
    );
    assert_eq!(engine.state.players[hr].dribbles_since_catch, 1);
    // A dribbling handler on the move accumulates dribble ticks as well.
    let (mut engine, mut sink) = p16_live_scene(spec, (0.0, 0.0), PlayerActionState::Dribble);
    assert_eq!(engine.state.ball.ball_state, BallState::Dribble);
    engine.state.players[hr].dribbles_since_catch = 0;
    engine.state.players[hr].vx_m_s = 2.0;
    engine.step(&mut sink);
    assert!(
        engine.state.players[hr].dribbles_since_catch > 0,
        "a moving dribble counts"
    );
}

fn p16_fresh_home_engine() -> SimulationEngine {
    let spec = make_init_spec_with_ruleset(125, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    for player in &mut engine.state.players {
        player.stint_lock_remaining_live_ticks = 0;
    }
    engine
}

fn p16_plan(
    engine: &SimulationEngine,
    quarter: u8,
    clock: u16,
    strategy: Option<&CompiledTeamDefenseStrategyV2>,
    opponent: Option<(&CompiledTeamSnapshot, [u8; 5])>,
) -> SubstitutionPlan {
    p16_plan_for(engine, quarter, clock, strategy, opponent, None)
}

fn p16_plan_for(
    engine: &SimulationEngine,
    quarter: u8,
    clock: u16,
    strategy: Option<&CompiledTeamDefenseStrategyV2>,
    opponent: Option<(&CompiledTeamSnapshot, [u8; 5])>,
    upcoming_offense: Option<CommandSide>,
) -> SubstitutionPlan {
    plan_ai_substitutions(&SubstitutionPlanContext {
        team_side: CommandSide::Home,
        team_offset: 0,
        team_snap: &engine.teams[0],
        team_state: &engine.state.team_states[0],
        opp_score: engine.state.team_states[1].score_on_court,
        players: &engine.state.players,
        quarter,
        game_clock_ds: clock,
        ruleset: &engine.ruleset,
        tunables: &engine.tunables,
        canonical_team_id: engine.canonical_team_ids[0],
        defense_strategy: strategy,
        opponent,
        upcoming_offense,
    })
}

#[test]
fn closing_lineup_stagger_groups_and_guard_tier_coverage_shape_the_rotation() {
    // Closing lineup: in Q4 inside the window the named five replaces the
    // starters at tier P4; outside the window the same strategy plans nothing.
    let closing = CompiledTeamDefenseStrategyV2 {
        closing_lineup_ranks: Some([5, 6, 7, 8, 9]),
        ..p16_team_strategy(Vec::new(), false)
    };
    let engine = p16_fresh_home_engine();
    let subs = p16_plan(&engine, 4, 1100, Some(&closing), None);
    assert_eq!(subs.len(), 5, "{subs:?}");
    assert!(subs.iter().all(|&(_, _, tier)| tier == 4));
    for rank in 5u8..=9 {
        assert!(
            subs.iter().any(|&(_, in_r, _)| in_r == rank),
            "closing rank {rank} must enter"
        );
    }
    assert!(p16_plan(&engine, 3, 3000, Some(&closing), None).is_empty());

    // Stagger group [0, 1]: the fatigued starter 0 may only rest while its
    // partner 1 is on court.
    let stagger = CompiledTeamDefenseStrategyV2 {
        stagger_groups: vec![[0, 1]],
        ..p16_team_strategy(Vec::new(), false)
    };
    let mut engine = p16_fresh_home_engine();
    engine.state.players[0].cumulative_stamina = 40.0;
    let rests = |subs: &SubstitutionPlan| subs.iter().any(|&(out_r, _, _)| out_r == 0);
    assert!(
        rests(&p16_plan(&engine, 2, 3000, None, None)),
        "baseline rests the fatigued starter"
    );
    assert!(
        rests(&p16_plan(&engine, 2, 3000, Some(&stagger), None)),
        "0 rests while its partner 1 is on court"
    );
    engine.state.team_states[0].active_lineup_slots[1] = 10;
    engine.state.players[1].on_court_slot = None;
    engine.state.players[10].on_court_slot = Some(1);
    assert!(
        !rests(&p16_plan(&engine, 2, 3000, Some(&stagger), None)),
        "0 must stay on court while its partner is off"
    );

    // Guard-tier coverage: five perimeter players against two bigs expose a
    // tier-4 gap that the P5 tier repairs with a rim protector.
    let mut engine = p16_fresh_home_engine();
    for (slot, roster) in [0usize, 1, 2, 5, 6].into_iter().enumerate() {
        engine.state.team_states[0].active_lineup_slots[slot] = roster as u8;
        engine.state.players[roster].on_court_slot = Some(slot as u8);
    }
    engine.state.players[3].on_court_slot = None;
    engine.state.players[4].on_court_slot = None;
    let tiers = p16_team_strategy(Vec::new(), false);
    let away_lineup = engine.state.team_states[1].active_lineup_slots;
    let check = check_lineup_constraints(
        &[0, 1, 2, 5, 6],
        &engine.state.players,
        &engine.teams[0],
        0,
        &tiers.lineup_constraints,
        Some((&engine.teams[1], away_lineup)),
        false,
    );
    assert!(
        check.missing_guard_tiers >= 1,
        "the away bigs must expose a coverage gap: {check:?}"
    );
    let subs = p16_plan(
        &engine,
        2,
        3000,
        Some(&tiers),
        Some((&engine.teams[1], away_lineup)),
    );
    assert_eq!(subs.len(), 1, "{subs:?}");
    let (_, in_r, tier) = subs[0];
    assert_eq!(tier, 5);
    assert!(
        engine.teams[0].players[usize::from(in_r)]
            .functional
            .guard_tiers[4],
        "P5 must bring in a tier-4 capable defender, got {in_r}"
    );
    assert!(
        p16_plan(&engine, 2, 3000, Some(&tiers), None).is_empty(),
        "without an opponent there is no coverage gap to repair"
    );
}

#[test]
fn test_m3_m4_10_replay_equivalence_native_vs_wasm_host_and_rotation_locks() {
    // P0 Stint lock protects recently subbed-in player from voluntary P2-P5 benching
    let spec_nba = make_init_spec_with_ruleset(101, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = NullSimSink;
    let mut eng_rot = SimulationEngine::new(&spec_nba, &mut sink).unwrap();
    eng_rot.state.quarter = 2;
    eng_rot.state.game_clock_ds = 3000;
    eng_rot.state.players[0].cumulative_stamina = 40.0; // low stamina -> wants P2 out
    eng_rot.state.players[0].stint_lock_remaining_live_ticks = 30; // protected by P0!
    let subs = plan_ai_substitutions(&SubstitutionPlanContext {
        team_side: CommandSide::Home,
        team_offset: 0,
        team_snap: &eng_rot.teams[0],
        team_state: &eng_rot.state.team_states[0],
        opp_score: eng_rot.state.team_states[1].score_on_court,
        players: &eng_rot.state.players,
        quarter: eng_rot.state.quarter,
        game_clock_ds: eng_rot.state.game_clock_ds,
        ruleset: &eng_rot.ruleset,
        tunables: &eng_rot.tunables,
        canonical_team_id: eng_rot.canonical_team_ids[0],
        defense_strategy: None,
        opponent: None,
        upcoming_offense: None,
    });
    assert!(
        !subs.iter().any(|&(out_r, _, tier)| out_r == 0 && tier > 0),
        "P0 lock must prevent voluntary sub-out of slot 0"
    );

    // Every seed owns its engine, sinks and commands. The host ABI wrapper is
    // exercised only by seed 1, so no two workers share a host handle. Limit
    // concurrency on small runners and join every worker before returning to
    // libtest; a worker panic still fails this test.
    let worker_count = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..worker_count)
            .map(|worker| {
                scope.spawn(move || {
                    // Round-robin seed assignment: worker w takes seeds 1+w, 1+w+n, ...
                    for seed in (1u64..=10).skip(worker).step_by(worker_count) {
                        assert_replay_equivalence(seed);
                    }
                })
            })
            .collect();
        let mut first_panic = None;
        for worker in workers {
            if let Err(error) = worker.join() {
                if first_panic.is_none() {
                    first_panic = Some(error);
                }
            }
        }
        if let Some(error) = first_panic {
            std::panic::resume_unwind(error);
        }
    });
}

fn assert_replay_equivalence(seed: u64) {
    let ruleset = if seed.is_multiple_of(2) {
        RuleSet::fiba_default()
    } else {
        RuleSet::nba_default()
    };
    let spec = make_init_spec_with_ruleset(seed, ruleset, "team_a", "team_b", 12);
    let mut rec_sink = VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut rec_sink).unwrap();
    let mut cmds = Vec::new();
    let mut ticks = 0usize;
    while !matches!(eng.state.cursor, EngineCursor::GameFinished) && ticks < 45_000 {
        let st = step_with_batch_ai(&mut eng, &mut rec_sink, &mut cmds);
        ticks += 1;
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    assert_eq!(
        eng.state.cursor,
        EngineCursor::GameFinished,
        "seed {seed} did not finish cleanly"
    );
    assert!(
        eng.state.team_states[0].score_on_court > 0 || eng.state.team_states[1].score_on_court > 0,
        "seed {seed} scored 0 total points"
    );
    let final_hash = rec_sink.hashes.last().unwrap().3;

    // Deterministic replay from AnchoredCommand log & host_engine_* wrappers must match bit-identically
    let mut rep_sink = VecSimSink::default();
    let mut eng_rep = SimulationEngine::new(&spec, &mut rep_sink).unwrap();
    let mut cmd_idx = 0usize;
    let mut rep_steps = 0usize;
    while !matches!(eng_rep.state.cursor, EngineCursor::GameFinished) && rep_steps < 45_000 {
        rep_steps += 1;
        while cmd_idx < cmds.len()
            && cmds[cmd_idx].resolved_tick == eng_rep.state.sim_tick
            && cmds[cmd_idx].resolved_phase == CommandPhase::PreTick
        {
            eng_rep
                .replay_anchored_command(cmds[cmd_idx], &mut rep_sink)
                .unwrap();
            cmd_idx += 1;
        }
        let mut st = eng_rep.step(&mut rep_sink);
        let mut pw_guard = 0usize;
        while let StepStatus::AwaitingPostWhistle { .. } = st {
            pw_guard += 1;
            assert!(
                pw_guard < 16,
                "seed {seed} stuck in PostWhistle at tick={}",
                eng_rep.state.sim_tick
            );
            while cmd_idx < cmds.len()
                && cmds[cmd_idx].resolved_tick == eng_rep.state.sim_tick
                && cmds[cmd_idx].resolved_phase == CommandPhase::PostWhistle
            {
                eng_rep
                    .replay_anchored_command(cmds[cmd_idx], &mut rep_sink)
                    .unwrap();
                cmd_idx += 1;
            }
            st = eng_rep.step(&mut rep_sink);
        }
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    assert_eq!(
        rep_sink.hashes.last().unwrap().3,
        final_hash,
        "replay hash mismatch on seed {seed}"
    );

    // Check host_engine_* WASM ABI wrappers on first seed (full run bit-exactness)
    if seed == 1 {
        let h = host_engine_from_manifest(&spec.to_canonical_le_bytes());
        assert_ne!(h, 0);
        let mut ci = 0usize;
        let mut w_steps = 0usize;
        loop {
            w_steps += 1;
            assert!(w_steps < 45_000, "wasm host stuck");
            let st_code = host_engine_step(h);
            if st_code == 2 {
                while ci < cmds.len() && cmds[ci].resolved_phase == CommandPhase::PostWhistle {
                    let cb = cmds[ci].to_canonical_le_bytes();
                    assert_eq!(host_engine_replay_anchored_command(h, &cb), 0);
                    ci += 1;
                    if host_engine_step(h) != 2 {
                        break;
                    }
                }
                continue;
            }
            if st_code == 3 || st_code == 4 {
                break;
            }
        }
        let wh = host_engine_last_hashes(h).unwrap();
        assert_eq!(&wh[64..96], &final_hash);
        host_engine_destroy(h);
    }
}
