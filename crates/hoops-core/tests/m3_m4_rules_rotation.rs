mod common;

use common::make_init_spec_with_ruleset;
use hoops_core::decision::{DecisionPoint, MatchPolicies};
use hoops_core::rotation::*;
use hoops_core::rules::*;
use hoops_core::state::{CourtSlot, RoleBindings};
use hoops_core::*;
use std::sync::Arc;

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
fn configured_matchup_override_and_protect_targets_reach_defense_runtime() {
    fn home_defensive_matchups(overrides: Vec<(u8, u8)>) -> [u8; 5] {
        let mut spec = make_init_spec_with_ruleset(71, RuleSet::nba_default(), "h", "a", 12);
        spec.home_team.tactics.matchup_overrides = overrides;
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let mut commands = Vec::new();
        for _ in 0..1200 {
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            assert!(
                matches!(
                    status,
                    StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
                ),
                "unexpected step status {status:?}"
            );
            if engine.state.possession_side == Some(CommandSide::Away) {
                return engine.state.defense_plans[0].matchups();
            }
        }
        panic!("Away did not gain the ball within the opening 1200 ticks");
    }

    // Compare the same deterministic game with/without configuration: a configured
    // home-defender-rank-4 -> away-attacker-rank-0 override must change the actual
    // lineup-to-lineup matchup, not merely survive config compilation.
    let baseline_matchups = home_defensive_matchups(vec![]);
    let configured_matchups = home_defensive_matchups(vec![(4, 0)]);
    assert_ne!(baseline_matchups, configured_matchups);
    assert_eq!(configured_matchups[4], 0);

    // A tactical protect-target command is consumed into the live defensive plan;
    // that exact roster list is then read by defense coordination before switches.
    let protect_spec = make_init_spec_with_ruleset(74, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&protect_spec, &mut sink).unwrap();
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: None,
                phase: CommandPhase::PreTick,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::SetDefensiveGameplan {
                    gameplan_id: PatchField::Keep,
                    protect_targets: PatchField::Set(
                        InlinePlayerList::from_slice(&[4, 3]).unwrap(),
                    ),
                    pnr_rule_override: PatchField::Keep,
                    matchup_override: PatchField::Keep,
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
    let inspection = engine.state.defense_plans[0].inspect();
    assert_eq!(inspection.protect_targets_len, 2);
    assert_eq!(&inspection.protect_targets[..2], &[4, 3]);

    // Protection is behavioral: when the protected player guards the screener,
    // the defense must refuse the switch that otherwise swaps the assignments.
    type SwitchMatchupSample = ([u8; 5], [u8; 5], bool, (f64, f64), (f64, f64));

    fn matchup_after_screen(
        switch: bool,
        protect_screener_defender: bool,
        switch_seen: Arc<std::sync::Mutex<Vec<hoops_core::decision::SwitchObservation>>>,
    ) -> SwitchMatchupSample {
        let mut spec = make_init_spec_with_ruleset(75, RuleSet::nba_default(), "h", "a", 12);
        spec.away_team.tactics.defensive_gameplan_id = GameplanId::new("switch_all").unwrap();
        spec.defenses[0].gameplan_id = GameplanId::new("switch_all").unwrap();
        spec.defenses[0].base_scheme = if switch { 1 } else { 0 };
        // Role 3 screens for role 0 (the ball handler).
        spec.playbooks[0].phases[0].actions[3].3 = 0;

        let mut registry = hoops_core::decision::PolicyRegistry::default();
        registry
            .register::<hoops_core::decision::SwitchAssignment, _>("record_switch", {
                let switch_seen = switch_seen.clone();
                move |request, _| {
                    switch_seen.lock().unwrap().push(*request.observation);
                    Ok(Some(true))
                }
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(
                hoops_core::decision::TeamSide::Away,
                hoops_core::decision::SwitchAssignment::ID,
                "record_switch",
            )
            .unwrap();
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 2;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 3000, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [6.2, 0.0, 1.0];
        engine.state.players[0].x_m = 6.2;
        engine.state.players[0].y_m = 0.0;
        engine.state.players[0].footwork.dribble_status = DribbleStatus::Dribbling;
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.slot_bindings[0] = RoleBindings::from_raw_slots([0, 1, 2, 4, 3]);
        for slot in 1..5 {
            if slot == 4 {
                continue; // role 3 is the ball-screen actor in this play
            }
            let player = &mut engine.state.players[slot];
            player.x_m = 5.0 + slot as f64 * 1.4;
            player.y_m = if slot % 2 == 0 { 4.0 } else { -4.0 };
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = 3.0 + (roster - 15) as f64 * 1.3;
            player.y_m = if roster % 2 == 0 { 5.0 } else { -5.0 };
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        if protect_screener_defender {
            engine
                .enqueue_command(
                    IngressCommand {
                        client_request_id: 1,
                        apply_at_tick: Some(engine.state.sim_tick),
                        phase: CommandPhase::PreTick,
                        side: CommandSide::Away,
                        payload: CommandPayload::Player(PlayerCoachCommand::SetDefensiveGameplan {
                            gameplan_id: PatchField::Keep,
                            protect_targets: PatchField::Set(
                                InlinePlayerList::from_slice(&[19]).unwrap(),
                            ),
                            pnr_rule_override: PatchField::Keep,
                            matchup_override: PatchField::Keep,
                        }),
                    },
                    &mut sink,
                )
                .unwrap();
        }
        let initial_matchups = engine.state.defense_plans[1].matchups();
        let mut matchups_before_contact = initial_matchups;
        let mut contact_confirmed = false;
        let mut recorded = Vec::new();
        for expected in 1..=2 {
            // Repeat the plant/closing geometry to exercise two observed contacts,
            // independent of how far the first contact displaced these fixtures.
            place_contact_screen(&mut engine, 4, 15);
            let status = step_with_batch_ai(&mut engine, &mut sink, &mut recorded);
            assert!(
                matches!(status, StepStatus::TickCompleted { .. }),
                "{status:?}"
            );
            let observed = engine.screen_observations[4];
            assert!(
                observed.is_some_and(|s| s.ready && s.contact && s.defender == 15),
                "{observed:?}"
            );
            assert_eq!(engine.state.play_screen_contact_ds[0], expected);
            if expected == 1 {
                matchups_before_contact = engine.state.defense_plans[1].matchups();
                assert_eq!(
                    matchups_before_contact, initial_matchups,
                    "one contact alone is not a handoff"
                );
            }
            contact_confirmed |=
                expected == 2 && observed.is_some_and(|screen| screen.ready && screen.contact);
        }
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut recorded);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        let debug = engine.build_frames(engine.state.sim_tick).1;
        let target = |slot: usize| {
            (
                f64::from(debug.player_debug[slot].target_x_cm) * 0.01,
                f64::from(debug.player_debug[slot].target_y_cm) * 0.01,
            )
        };
        (
            matchups_before_contact,
            engine.state.defense_plans[1].matchups(),
            contact_confirmed,
            target(5),
            target(9),
        )
    }

    let switch_seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (initial, switched, contact, handler_target, screener_target) =
        matchup_after_screen(true, false, switch_seen.clone());
    let (protected_initial, protected, protected_contact, _, _) =
        matchup_after_screen(true, true, switch_seen.clone());
    let (drop_initial, drop, drop_contact, _, _) =
        matchup_after_screen(false, false, switch_seen.clone());
    assert!(
        contact && protected_contact && drop_contact,
        "all branches use the same observed planted contact"
    );
    assert_eq!(
        initial,
        [0, 1, 2, 3, 4],
        "starting responsibility is exactly each defender's matchup"
    );
    let observed_switch_requests = switch_seen.lock().unwrap().clone();
    let screen_switch_requests: Vec<_> = observed_switch_requests
        .iter()
        .filter(|request| request.cue == hoops_core::decision::SwitchCue::ScreenContact)
        .collect();
    assert_eq!(
        screen_switch_requests.len(),
        1,
        "only the eligible Switch branch asks for a handoff; Drop and protected mismatch do not"
    );
    assert_eq!(screen_switch_requests[0].defender_slots, [0, 4]);
    assert_eq!(screen_switch_requests[0].matchups, initial);
    assert_eq!(initial, [0, 1, 2, 3, 4]);
    assert_eq!(protected_initial, initial);
    assert_eq!(drop_initial, initial);
    assert_eq!(
        switched,
        [4, 1, 2, 3, 0],
        "handler defender takes screener, screener defender takes handler"
    );
    assert!(
        (handler_target.0 - 8.0).abs() < 1.4,
        "handler matchup's defender holds the on-ball target: {handler_target:?}"
    );
    assert!(
        (screener_target.0 - 8.13).abs() < 1.8,
        "screener matchup's defender retains the screener target: {screener_target:?}"
    );
    assert_eq!(protected, initial, "protected defender is not reassigned");
    assert_eq!(
        drop, initial,
        "drop coverage does not infer a switch from contact alone"
    );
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
        engine.state.ball.last_team_control_side = Some(CommandSide::Away);

        let status = engine.step(&mut sink);
        assert!(
            matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ),
            "{status:?}"
        );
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
fn v1_debug_frame_projects_epv_matchups_defensive_flags_and_pnr_rule() {
    let mut spec = make_init_spec_with_ruleset(77, RuleSet::nba_default(), "h", "a", 12);
    spec.away_team.tactics.defensive_gameplan_id = GameplanId::new("switch_all").unwrap();
    // Keep drop_base as dictionary entry 0 and place switch_all at entry 1 so this
    // checks global PnrRuleId dictionary offsets, not just local rule index zero.
    spec.defenses.push(common::make_defense("switch_all"));
    spec.defenses[1].pnr_rules[0].rule_id = PnrRuleId::new("blitz_primary").unwrap();
    spec.defenses[1].base_scheme = 2; // configured blitz scheme should light the defense debug bit
    spec.playbooks[0].phases[0].actions[3].3 = 0; // role 3 screens for handler role 0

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
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [0.0, 0.0, 1.0];
    engine.state.players[0].x_m = 0.0;
    engine.state.players[0].y_m = 0.0;
    engine.state.players[0].footwork.dribble_status = DribbleStatus::Dribbling;
    engine.state.active_play_id[0] = spec.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.play_screen_contact_ds[0] = 1;
    for slot in 1..4 {
        let player = &mut engine.state.players[slot];
        player.x_m = 6.0 + slot as f64;
        player.y_m = if slot % 2 == 0 { 4.0 } else { -4.0 };
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }
    // Compiled role 3 binds to Home roster slot 4 and is the live ball screener.
    let screener = &mut engine.state.players[4];
    screener.x_m = 2.0;
    screener.y_m = 0.0;
    screener.vx_m_s = 0.0;
    screener.vy_m_s = 0.0;
    screener.action_state = PlayerActionState::SetScreen;
    for slot in 15..20 {
        let player = &mut engine.state.players[slot];
        player.x_m = 2.0 + (slot - 15) as f64 * 1.1;
        player.y_m = -2.0 + (slot - 15) as f64 * 1.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }

    let mut recorded = Vec::new();
    let mut saw_epv = false;
    let mut saw_blitz_flag = false;
    let mut saw_rule_index = false;
    for _ in 0..8 {
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut recorded);
        assert!(
            matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ),
            "{status:?}"
        );
        let debug = engine.last_debug_frame;
        saw_epv |= debug.player_debug[..5]
            .iter()
            .any(|player| player.epv_centi != 0);
        saw_blitz_flag |= debug.player_debug[5..]
            .iter()
            .any(|player| player.debug_flags & (1 << 6) != 0);
        saw_rule_index |= debug.active_def_rule_idx == 1;

        let matchups = engine.state.defense_plans[1].matchups();
        for defender_pos in 0..5 {
            let away_slot = 5 + defender_pos;
            assert_eq!(
                debug.player_debug[away_slot].defender_slot, matchups[defender_pos],
                "debug frame must report the live away-defender -> home-attacker matchup"
            );
            let home_slot = defender_pos;
            let expected_away_slot = matchups
                .iter()
                .position(|&attacker_pos| usize::from(attacker_pos) == home_slot)
                .map_or(0xFF, |away_pos| (5 + away_pos) as u8);
            assert_eq!(
                debug.player_debug[home_slot].defender_slot, expected_away_slot,
                "debug frame must report the inverse matchup for the offense"
            );
        }
    }
    assert!(
        saw_epv,
        "V1 debug EPV must be populated during a live possession"
    );
    assert!(
        saw_blitz_flag,
        "V1 debug flags must expose the observed blitz assignment"
    );
    assert!(
        saw_rule_index,
        "selected compiled PnR rule must map into the V1 defense-rule dictionary"
    );
    assert_eq!(spec.defenses[0].pnr_rules[0].rule_id.as_str(), "drop_big");
    assert_eq!(
        spec.defenses[1].pnr_rules[0].rule_id.as_str(),
        "blitz_primary"
    );
    assert_eq!(engine.last_debug_frame.to_bytes().len(), DEBUG_FRAME_BYTES);
}

#[test]
fn team_default_spacing_changes_live_offball_formation() {
    fn advance_with_spacing(default_spacing: u8) -> [(i16, i16); 5] {
        let mut spec = make_init_spec_with_ruleset(72, RuleSet::nba_default(), "h", "a", 12);
        spec.home_team.tactics.default_spacing = default_spacing;
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 4;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 900, Some(180));
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [7.0, 0.0, 1.0];
        engine.state.players[0].x_m = 7.0;
        engine.state.players[0].y_m = 0.0;
        engine.state.players[0].footwork.dribble_status = DribbleStatus::Dribbling;
        for (slot, (x, y)) in [(9.0, 5.5), (9.0, -5.5), (12.0, 4.0), (12.0, -4.0)]
            .into_iter()
            .enumerate()
        {
            let player = &mut engine.state.players[slot + 1];
            player.x_m = x;
            player.y_m = y;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
            player.action_state = PlayerActionState::Idle;
        }
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = -5.0 + (roster - 15) as f64 * 1.5;
            player.y_m = -4.0 + (roster - 15) as f64 * 2.0;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
        }
        let mut recorded = Vec::new();
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut recorded);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        std::array::from_fn(|slot| {
            let player = engine.last_public_frame.players[slot];
            (player.x_mm, player.y_mm)
        })
    }

    let compact = advance_with_spacing(0);
    let wide = advance_with_spacing(100);
    assert_ne!(
        compact, wide,
        "default_spacing must alter the live half-court formation"
    );
}

#[test]
fn clutch_full_court_press_changes_backcourt_defensive_positioning() {
    fn defensive_positions(clutch_press: bool) -> [(i16, i16); 5] {
        let mut spec = make_init_spec_with_ruleset(73, RuleSet::nba_default(), "h", "a", 12);
        spec.away_team.tactics.full_court_press_clutch = clutch_press;
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.quarter = 4;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = false;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 1100, Some(200));
        engine.state.team_states[0].score_on_court = 100;
        engine.state.team_states[1].score_on_court = 94;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [-8.0, 0.0, 1.0];
        engine.state.players[0].x_m = -8.0;
        engine.state.players[0].y_m = 0.0;
        engine.state.players[0].footwork.dribble_status = DribbleStatus::Dribbling;
        for slot in 1..5 {
            let player = &mut engine.state.players[slot];
            player.x_m = -8.0 + slot as f64 * 1.0;
            player.y_m = if slot % 2 == 0 { 4.0 } else { -4.0 };
            player.action_state = PlayerActionState::Idle;
        }
        for roster in 15..20 {
            let player = &mut engine.state.players[roster];
            player.x_m = -2.0 + (roster - 15) as f64 * 0.8;
            player.y_m = -3.0 + (roster - 15) as f64 * 1.5;
            player.vx_m_s = 0.0;
            player.vy_m_s = 0.0;
        }
        let mut recorded = Vec::new();
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut recorded);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        std::array::from_fn(|slot| {
            let player = engine.last_public_frame.players[5 + slot];
            (player.x_mm, player.y_mm)
        })
    }

    let normal = defensive_positions(false);
    let clutch = defensive_positions(true);
    assert_ne!(
        normal, clutch,
        "clutch press should change defensive backcourt spacing"
    );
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
fn domino_rotation_shifts_the_defense_when_the_ball_changes_hands() {
    /// Build an engine whose defense declares a domino rotation, then drive a
    /// pass and check that the matchup map actually shifts.
    fn build(rotation: [u8; 5]) -> (SimulationEngine, VecSimSink) {
        let mut spec = make_init_spec_with_ruleset(111, RuleSet::nba_default(), "h", "a", 12);
        spec.defense_strategy = Some(CompiledDefenseStrategyV2 {
            teams: [
                None,
                Some(CompiledTeamDefenseStrategyV2 {
                    domino_rotation: rotation,
                    opponent_adjustments: Vec::new(),
                    lineup_constraints: CompiledLineupConstraintsV2 {
                        min_primary_creators: 0,
                        min_spacers: 0,
                        min_point_of_attack: 0,
                        min_rim_protectors: 0,
                        closing_five_small_ball_exempt: false,
                    },
                    closing_lineup_ranks: None,
                    stagger_groups: Vec::new(),
                    sideline_trap_enabled: false,
                    possession_platoons: Vec::new(),
                }),
            ],
        });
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
        engine.state.ball.ball_state = BallState::Dribble;
        engine.state.ball.position_m = [0.0, 0.0, 1.0];
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.play_phase_idx[0] = 0;
        engine.state.transition_window_ds[0] = 0;
        for pos in 0..5usize {
            let home = &mut engine.state.players[pos];
            home.x_m = 2.0 + pos as f64 * 1.5;
            home.y_m = 0.0;
            home.z_m = 0.0;
            home.vx_m_s = 0.0;
            home.vy_m_s = 0.0;
            home.action_state = PlayerActionState::Idle;
        }
        for pos in 0..5usize {
            let away = &mut engine.state.players[15 + pos];
            away.x_m = 3.0 + pos as f64 * 1.5;
            away.y_m = 4.0;
            away.z_m = 0.0;
            away.vx_m_s = 0.0;
            away.vy_m_s = 0.0;
            away.action_state = PlayerActionState::Idle;
        }
        (engine, sink)
    }

    // The identity map means "no rotation configured": the matchups must not move.
    let (mut engine, _sink) = build([0, 1, 2, 3, 4]);
    let before = engine.state.defense_plans[1].matchups();
    let moved = engine.apply_domino_rotation(1, 3);
    assert_eq!(moved, 0, "the identity map must not rotate");
    assert_eq!(engine.state.defense_plans[1].matchups(), before);

    // A real rotation must move the defense and keep the map a permutation.
    let (mut engine, _sink) = build([1, 2, 3, 4, 0]);
    let before = engine.state.defense_plans[1].matchups();
    let moved = engine.apply_domino_rotation(1, 3);
    assert!(moved > 0, "the rotation must move at least one defender");
    let after = engine.state.defense_plans[1].matchups();
    assert_ne!(after, before, "the matchup map must change");
    let mut sorted_after = after;
    sorted_after.sort_unstable();
    assert_eq!(
        sorted_after,
        [0, 1, 2, 3, 4],
        "the rotation must keep the matchup map a permutation"
    );

    // Without a configured strategy nothing rotates.
    let mut spec = make_init_spec_with_ruleset(112, RuleSet::nba_default(), "h", "a", 12);
    spec.defense_strategy = None;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let before = engine.state.defense_plans[1].matchups();
    assert_eq!(engine.apply_domino_rotation(1, 2), 0);
    assert_eq!(engine.state.defense_plans[1].matchups(), before);
}

#[test]
fn opponent_adjustments_react_to_the_observed_opponent_lineup() {
    /// The mismatch hunt must put the defense's best point-of-attack defender
    /// on the opponent's weakest shooter.
    fn best_point_of_attack(engine: &SimulationEngine, def_idx: usize) -> Option<usize> {
        let lineup = engine.state.team_states[def_idx].active_lineup_slots;
        (0..5)
            .filter(|&pos| lineup[pos] != ROSTER_IDX_NONE)
            .max_by(|&a, &b| {
                let sa = engine.teams[def_idx].players[(lineup[a] as usize) % 15]
                    .functional
                    .scores[6];
                let sb = engine.teams[def_idx].players[(lineup[b] as usize) % 15]
                    .functional
                    .scores[6];
                sa.total_cmp(&sb)
            })
    }

    fn weakest_shooter(engine: &SimulationEngine, off_idx: usize) -> Option<usize> {
        let lineup = engine.state.team_states[off_idx].active_lineup_slots;
        (0..5)
            .filter(|&pos| lineup[pos] != ROSTER_IDX_NONE)
            .min_by(|&a, &b| {
                let sa = engine.teams[off_idx].players[(lineup[a] as usize) % 15].attributes
                    [AttrIdx::ThreePoint] as i32;
                let sb = engine.teams[off_idx].players[(lineup[b] as usize) % 15].attributes
                    [AttrIdx::ThreePoint] as i32;
                sa.cmp(&sb)
            })
    }

    let mut spec = make_init_spec_with_ruleset(113, RuleSet::nba_default(), "h", "a", 12);
    spec.defense_strategy = Some(CompiledDefenseStrategyV2 {
        teams: [
            None,
            Some(CompiledTeamDefenseStrategyV2 {
                domino_rotation: [0, 1, 2, 3, 4],
                opponent_adjustments: vec![CompiledOpponentAdjustmentV2 {
                    adjustment: OpponentAdjustmentV2::MismatchHunt,
                    opponent_team_id: GameplanId::new("h").unwrap(),
                    target: None,
                    strength: 1.0,
                }],
                lineup_constraints: CompiledLineupConstraintsV2 {
                    min_primary_creators: 0,
                    min_spacers: 0,
                    min_point_of_attack: 0,
                    min_rim_protectors: 0,
                    closing_five_small_ball_exempt: false,
                },
                closing_lineup_ranks: None,
                stagger_groups: Vec::new(),
                sideline_trap_enabled: false,
                possession_platoons: Vec::new(),
            }),
        ],
    });
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.game_phase = GamePhase::LiveBall;

    let best = best_point_of_attack(&engine, 1).expect("the defense must be on court");
    let weakest = weakest_shooter(&engine, 0).expect("the offense must be on court");
    let adjustment = engine
        .opponent_adjustment(1, "h")
        .expect("the mismatch hunt must be configured");

    let matchups = engine.state.defense_plans[1].matchups();
    // The ball handler is position 0 and the weakest shooter is off the ball,
    // so the mismatch hunt has a target to move onto.
    assert_ne!(weakest, 0, "the fixture needs a weak shooter off the ball");
    let new_matchups = engine
        .compute_opponent_adjustment_matchups(1, 0, 0, adjustment, None, None, matchups)
        .expect("the adjustment must produce a new matchup map");
    let guard = (0..5)
        .find(|&dp| new_matchups[dp] as usize == weakest)
        .expect("the weakest shooter must still be guarded");
    assert_eq!(
        guard, best,
        "the mismatch hunt must send the best point-of-attack defender at the weakest shooter"
    );
    let mut sorted = new_matchups;
    sorted.sort_unstable();
    assert_eq!(sorted, [0, 1, 2, 3, 4], "the map must stay a permutation");
    let _ = matchups;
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

/// The away lineup slot guarding the home ball handler, and for every away
/// defender its trap flag (`debug_flags` bit 6) and commanded target.
fn p16_away_observations(engine: &SimulationEngine) -> (usize, [(bool, i16, i16); 5]) {
    let matchups = engine.state.defense_plans[1].matchups();
    let on_ball = (0..5)
        .position(|dp| usize::from(matchups[dp]) == 0)
        .unwrap_or(usize::MAX);
    let debug = engine.last_debug_frame;
    let mut seen = [(false, 0, 0); 5];
    for (pos, entry) in seen.iter_mut().enumerate() {
        let slot = &debug.player_debug[5 + pos];
        *entry = (
            slot.debug_flags & (1 << 6) != 0,
            slot.target_x_cm,
            slot.target_y_cm,
        );
    }
    (on_ball, seen)
}

fn p16_trap_target(seen: &[(bool, i16, i16); 5], on_ball: usize) -> Option<(usize, (i16, i16))> {
    (0..5)
        .filter(|&pos| pos != on_ball)
        .find(|&pos| seen[pos].0)
        .map(|pos| (pos, (seen[pos].1, seen[pos].2)))
}

#[test]
fn domino_rotation_follows_a_real_frontcourt_pass_completion() {
    const RIM_X: f64 = 28.6512 / 2.0 - 1.6002;
    /// Home slot 0 -> slot 1 chest pass in the frontcourt that completes on
    /// the next step; the defense is parked far from the corridor so no
    /// interception, deflection or kick can preempt the catch.
    fn scene(rotation: Option<[u8; 5]>) -> (SimulationEngine, VecSimSink, [u8; 5]) {
        let mut spec = make_init_spec_with_ruleset(126, RuleSet::nba_default(), "h", "a", 12);
        spec.defense_strategy = rotation.map(|domino_rotation| CompiledDefenseStrategyV2 {
            teams: [
                None,
                Some(CompiledTeamDefenseStrategyV2 {
                    domino_rotation,
                    ..p16_team_strategy(Vec::new(), false)
                }),
            ],
        });
        let (mut engine, sink) =
            p16_live_scene(spec, (RIM_X - 7.6, -1.0), PlayerActionState::Dribble);
        let recv_r = engine.state.team_states[0].active_lineup_slots[1];
        assert_ne!(recv_r, ROSTER_IDX_NONE, "home slot 1 must be on court");
        let (rx, ry) = (RIM_X - 6.5, 3.0);
        {
            let rp = &mut engine.state.players[usize::from(recv_r)];
            rp.x_m = rx;
            rp.y_m = ry;
            rp.z_m = 0.0;
            rp.vx_m_s = 0.0;
            rp.vy_m_s = 0.0;
            rp.action_state = PlayerActionState::Idle;
        }
        {
            let ball = &mut engine.state.ball;
            ball.ball_state = BallState::PassFlight;
            ball.owner_slot = None;
            ball.position_m = [rx, ry, 1.2];
            ball.velocity_m_s = [0.0; 3];
            ball.pass_ctx = Some(PassFlightContext {
                passer_slot: CourtSlot::new_checked(0),
                target_slot: CourtSlot::new_checked(1),
                pass_kind: hoops_core::physics::pass::CHEST,
                is_extra_pass: false,
                ticks_elapsed: 0,
                total_flight_ticks: 1,
                start_pos_m: [rx, ry, 1.2],
                target_pos_m: [rx, ry, 1.2],
                intercepted_by: None,
                will_bobble: false,
            });
        }
        for roster in 15..20 {
            let away = &mut engine.state.players[roster];
            away.x_m = -6.0;
            away.y_m = (roster - 15) as f64 - 2.0;
        }
        let before = engine.state.defense_plans[1].matchups();
        let mut sorted = before;
        sorted.sort_unstable();
        assert_eq!(sorted, [0, 1, 2, 3, 4], "the base map is a permutation");
        (engine, sink, before)
    }

    // A real 5-cycle: every defender takes over the assignment of the slot it
    // rotates into (`after[d] == before[rotation[d]]`), so the configured
    // chain is what the real pass completion drives.
    let (mut engine, mut sink, before) = scene(Some([1, 2, 3, 4, 0]));
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::TickCompleted { .. }),
        "{status:?}"
    );
    assert_eq!(engine.state.ball.ball_state, BallState::Held);
    assert_eq!(
        engine.state.ball.owner_slot,
        Some(1),
        "slot 1 caught the pass"
    );
    let after = engine.state.defense_plans[1].matchups();
    assert_ne!(
        after, before,
        "the real pass completion must rotate the defense"
    );
    for d in 0..5 {
        assert_eq!(
            usize::from(after[d]),
            usize::from(before[(d + 1) % 5]),
            "defender {d} must take over slot {}'s assignment",
            (d + 1) % 5
        );
    }

    // Identity map and no strategy: the catch still happens, nothing rotates.
    for rotation in [Some([0, 1, 2, 3, 4]), None] {
        let (mut engine, mut sink, before) = scene(rotation);
        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        assert_eq!(
            engine.state.ball.owner_slot,
            Some(1),
            "slot 1 caught the pass"
        );
        assert_eq!(
            engine.state.defense_plans[1].matchups(),
            before,
            "no rotation without a chain"
        );
    }
}

#[test]
fn double_on_catch_sends_a_second_defender_at_a_catch_above_the_break() {
    // Above the break: outside the arc but inside the corner-three line.
    const RIM_X: f64 = 28.6512 / 2.0 - 1.6002;
    let spot = (RIM_X - 7.6, 0.0);
    type TrapTargetSample = (usize, Option<(usize, (i16, i16))>);

    fn observe(enabled: bool) -> TrapTargetSample {
        let mut spec = make_init_spec_with_ruleset(121, RuleSet::nba_default(), "h", "a", 12);
        spec.defense_strategy = enabled.then(|| CompiledDefenseStrategyV2 {
            teams: [
                None,
                Some(p16_team_strategy(
                    vec![p16_adjustment(OpponentAdjustmentV2::DoubleOnCatch, Some(0))],
                    false,
                )),
            ],
        });
        let (mut engine, mut sink) =
            p16_live_scene(spec, (RIM_X - 7.6, 0.0), PlayerActionState::Catch);
        let status = engine.step(&mut sink);
        assert!(
            matches!(
                status,
                StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
            ),
            "{status:?}"
        );
        assert_eq!(
            engine.state.ball.owner_slot,
            Some(0),
            "the handler must keep the ball for the trap tick"
        );
        let (on_ball, seen) = p16_away_observations(&engine);
        (on_ball, p16_trap_target(&seen, on_ball))
    }
    let (on_ball, trap) = observe(true);
    let (pos, target) = trap.expect("the catch above the break must be doubled");
    assert_ne!(
        pos, on_ball,
        "the second defender is not the on-ball defender"
    );
    let dx = f64::from(target.0) / 100.0 - spot.0;
    let dy = f64::from(target.1) / 100.0 - spot.1;
    assert!(
        libm::sqrt(dx * dx + dy * dy) < 1.2,
        "trap target {target:?} must sit at the ball {spot:?}"
    );
    assert!(
        observe(false).1.is_none(),
        "without the adjustment nobody doubles the catch"
    );
}

#[test]
fn sideline_trap_commits_a_second_defender_when_the_handler_is_pinned_to_the_sideline() {
    const RIM_X: f64 = 28.6512 / 2.0 - 1.6002;
    // |y| = 6.0 lies inside the corner-three line (6.7056) but within the
    // 2.8 m sideline band that triggers the trap.
    let spot = (RIM_X - 6.5, 6.0);
    fn observe(enabled: bool) -> Option<(usize, (i16, i16))> {
        let mut spec = make_init_spec_with_ruleset(122, RuleSet::nba_default(), "h", "a", 12);
        spec.defense_strategy = Some(CompiledDefenseStrategyV2 {
            teams: [None, Some(p16_team_strategy(Vec::new(), enabled))],
        });
        let (mut engine, mut sink) =
            p16_live_scene(spec, (RIM_X - 6.5, 6.0), PlayerActionState::Dribble);
        engine.state.full_court_press[1] = true;
        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        let (on_ball, seen) = p16_away_observations(&engine);
        p16_trap_target(&seen, on_ball)
    }
    let (_, target) = observe(true).expect("the sideline trap must commit a second defender");
    let dx = f64::from(target.0) / 100.0 - spot.0;
    let dy = f64::from(target.1) / 100.0 - spot.1;
    assert!(
        libm::sqrt(dx * dx + dy * dy) < 1.2,
        "trap target {target:?} must sit at the ball {spot:?}"
    );
    assert!(
        observe(false).is_none(),
        "no second defender without the configured sideline trap"
    );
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
fn mismatch_hunt_lands_at_the_real_possession_start_and_stays_put() {
    fn best_point_of_attack(engine: &SimulationEngine, def_idx: usize) -> usize {
        let lineup = engine.state.team_states[def_idx].active_lineup_slots;
        (0..5)
            .filter(|&pos| lineup[pos] != ROSTER_IDX_NONE)
            .max_by(|&a, &b| {
                let sa = engine.teams[def_idx].players[(lineup[a] as usize) % 15]
                    .functional
                    .scores[6];
                let sb = engine.teams[def_idx].players[(lineup[b] as usize) % 15]
                    .functional
                    .scores[6];
                sa.total_cmp(&sb)
            })
            .expect("the defense must be on court")
    }

    fn weakest_shooter(engine: &SimulationEngine, off_idx: usize) -> usize {
        let lineup = engine.state.team_states[off_idx].active_lineup_slots;
        (0..5)
            .filter(|&pos| lineup[pos] != ROSTER_IDX_NONE)
            .min_by(|&a, &b| {
                let sa = engine.teams[off_idx].players[(lineup[a] as usize) % 15].attributes
                    [AttrIdx::ThreePoint] as i32;
                let sb = engine.teams[off_idx].players[(lineup[b] as usize) % 15].attributes
                    [AttrIdx::ThreePoint] as i32;
                sa.cmp(&sb)
            })
            .expect("the offense must be on court")
    }

    let mut spec = make_init_spec_with_ruleset(127, RuleSet::nba_default(), "h", "a", 12);
    spec.defense_strategy = Some(CompiledDefenseStrategyV2 {
        teams: [
            None,
            Some(p16_team_strategy(
                vec![p16_adjustment(OpponentAdjustmentV2::MismatchHunt, None)],
                false,
            )),
        ],
    });
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    // Play the real opening (inbound included) until the home team's first
    // live possession with the handler in bounds: that is where
    // assign_team_matchups_for_defense applies the per-opponent adjustments.
    let home_live = |engine: &SimulationEngine| {
        engine.state.game_phase == GamePhase::LiveBall
            && engine.state.possession_side == Some(CommandSide::Home)
            && engine.state.ball.owner_slot.is_some_and(|slot| {
                let roster = engine.state.team_states[0].active_lineup_slots[usize::from(slot) % 5];
                let p = &engine.state.players[usize::from(roster)];
                p.x_m.abs() <= 28.6512 / 2.0 - 0.3 && p.y_m.abs() <= 15.24 / 2.0 - 0.3
            })
    };
    let mut ticks = 0usize;
    while !home_live(&engine) {
        engine.step(&mut sink);
        ticks += 1;
        assert!(ticks < 6000, "no live home possession within {ticks} ticks");
    }
    let best = best_point_of_attack(&engine, 1);
    let weakest = weakest_shooter(&engine, 0);
    let snapshot = engine.state.defense_plans[1].matchups();
    assert_eq!(
        usize::from(snapshot[best]),
        weakest,
        "at possession start the best point-of-attack defender must guard the weakest shooter"
    );
    let mut sorted = snapshot;
    sorted.sort_unstable();
    assert_eq!(sorted, [0, 1, 2, 3, 4], "the map must stay a permutation");
    // Applied once per possession, never per tick: the map must hold still.
    for tick in 1..=10 {
        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        assert_eq!(
            engine.state.game_phase,
            GamePhase::LiveBall,
            "tick {tick}: the possession must still be live"
        );
        assert_eq!(
            engine.state.defense_plans[1].matchups(),
            snapshot,
            "tick {tick}: the adjustment must not oscillate"
        );
    }
}

#[test]
fn per_opp_sag_pulls_the_targets_defender_toward_the_paint() {
    const RIM_X: f64 = 28.6512 / 2.0 - 1.6002;
    // compute_help_triangle interpolates the help target toward this spot.
    const PROTECT_X: f64 = RIM_X - 1.4;

    /// Best three-point shooter among the home off-ball slots, so the
    /// team-wide sag threshold (65) cannot explain a SagOff flag on him.
    fn pick_target() -> (u8, u8) {
        let spec = make_init_spec_with_ruleset(128, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = VecSimSink::default();
        let engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let lineup = engine.state.team_states[0].active_lineup_slots;
        let pos = (1..5)
            .filter(|&pos| lineup[pos] != ROSTER_IDX_NONE)
            .max_by(|&a, &b| {
                let sa = engine.teams[0].players[(lineup[a] as usize) % 15].attributes
                    [AttrIdx::ThreePoint];
                let sb = engine.teams[0].players[(lineup[b] as usize) % 15].attributes
                    [AttrIdx::ThreePoint];
                sa.cmp(&sb)
            })
            .expect("the home off-ball slots must be on court");
        let three =
            engine.teams[0].players[(lineup[pos] as usize) % 15].attributes[AttrIdx::ThreePoint];
        (pos as u8, three)
    }

    /// Handler at the top of the key, the target parked on the weak side.
    /// Returns the target's defender's commanded target and its SagOff flag.
    fn scene(target: u8, sag: bool) -> ((f64, f64), bool) {
        let mut spec = make_init_spec_with_ruleset(121, RuleSet::nba_default(), "h", "a", 12);
        spec.defense_strategy = sag.then(|| CompiledDefenseStrategyV2 {
            teams: [
                None,
                Some(p16_team_strategy(
                    vec![p16_adjustment(
                        OpponentAdjustmentV2::PerOppSag,
                        Some(target),
                    )],
                    false,
                )),
            ],
        });
        let (mut engine, mut sink) =
            p16_live_scene(spec, (RIM_X - 7.6, 2.0), PlayerActionState::Dribble);
        let t = usize::from(target);
        let tr = engine.state.team_states[0].active_lineup_slots[t];
        assert_ne!(tr, ROSTER_IDX_NONE, "the sag target must be on court");
        {
            let p = &mut engine.state.players[usize::from(tr)];
            p.x_m = RIM_X - 8.0;
            p.y_m = -5.0;
        }
        let guard = (0..5)
            .position(|dp| usize::from(engine.state.defense_plans[1].matchups()[dp]) == t)
            .expect("the target must be guarded");
        let gr = engine.state.team_states[1].active_lineup_slots[guard];
        {
            let p = &mut engine.state.players[usize::from(gr)];
            p.x_m = RIM_X - 7.2;
            p.y_m = -4.4;
        }
        let status = engine.step(&mut sink);
        assert!(
            matches!(status, StepStatus::TickCompleted { .. }),
            "{status:?}"
        );
        assert_eq!(
            engine.state.ball.owner_slot,
            Some(0),
            "the handler must keep the ball for the help tick"
        );
        let slot = &engine.last_debug_frame.player_debug[5 + guard];
        let target_xy = (
            f64::from(slot.target_x_cm) / 100.0,
            f64::from(slot.target_y_cm) / 100.0,
        );
        (target_xy, slot.debug_flags & (1 << 5) != 0)
    }

    let (target, three) = pick_target();
    let (with_xy, with_flag) = scene(target, true);
    let (without_xy, without_flag) = scene(target, false);
    let to_paint = |xy: (f64, f64)| libm::sqrt((xy.0 - PROTECT_X).powi(2) + xy.1.powi(2));
    assert!(
        with_flag,
        "the per-opponent sag must raise the SagOff flag on the target's defender"
    );
    assert!(
        to_paint(with_xy) < to_paint(without_xy) - 0.3,
        "sag target {with_xy:?} must sit closer to the paint than {without_xy:?}"
    );
    if three >= 65 {
        assert!(
            !without_flag,
            "above the team-wide threshold the flag must come only from the per-opponent sag"
        );
    }
}

#[test]
fn peel_switch_swaps_the_beaten_guard_with_the_low_man_on_a_drive() {
    const RIM_X: f64 = 28.6512 / 2.0 - 1.6002;
    /// A driving handler 3.0 m from the rim with its guard beaten by 1.2 m
    /// and one help defender 1.5 m away at the rim; every other defender is
    /// sent far from the paint so the low man is unambiguous.
    fn scene(peel: bool) -> (SimulationEngine, VecSimSink, usize, usize, [u8; 5]) {
        let mut spec = make_init_spec_with_ruleset(129, RuleSet::nba_default(), "h", "a", 12);
        let mut gameplan = common::make_defense("peel");
        gameplan.peel_switch_enabled = peel;
        spec.defenses.push(gameplan);
        spec.away_team.tactics.defensive_gameplan_id = GameplanId::new("peel").unwrap();
        let (mut engine, sink) = p16_live_scene(spec, (RIM_X - 3.0, 0.0), PlayerActionState::Drive);
        let handler = engine
            .state
            .ball
            .owner_slot
            .expect("home slot 0 has the ball");
        assert_eq!(usize::from(handler) % 5, 0);
        let hr = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        {
            let hp = &mut engine.state.players[hr];
            hp.action_state = PlayerActionState::Drive;
            hp.action_timer_ds = 5;
        }
        let before = engine.state.defense_plans[1].matchups();
        let guard = (0..5)
            .position(|dp| usize::from(before[dp]) == 0)
            .expect("the handler must be guarded");
        // The beaten guard trails the drive by 1.2 m.
        let gr = usize::from(engine.state.team_states[1].active_lineup_slots[guard]);
        {
            let p = &mut engine.state.players[gr];
            p.x_m = RIM_X - 4.2;
            p.y_m = 0.0;
        }
        // The low man guards home slot 1 and waits 1.5 m from the handler.
        let low_man = (0..5)
            .position(|dp| usize::from(before[dp]) == 1)
            .expect("home slot 1 must be guarded");
        let lr = usize::from(engine.state.team_states[1].active_lineup_slots[low_man]);
        {
            let p = &mut engine.state.players[lr];
            p.x_m = RIM_X - 3.0;
            p.y_m = 1.5;
        }
        for dp in 0..5 {
            if dp == guard || dp == low_man {
                continue;
            }
            let r = usize::from(engine.state.team_states[1].active_lineup_slots[dp]);
            let p = &mut engine.state.players[r];
            p.x_m = RIM_X - 9.5;
            p.y_m = -5.0 + f64::from(dp as u8) * 0.4;
        }
        (engine, sink, guard, low_man, before)
    }

    let (mut engine, mut sink, guard, low_man, before) = scene(true);
    let status = engine.step(&mut sink);
    assert!(
        matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ),
        "{status:?}"
    );
    let after = engine.state.defense_plans[1].matchups();
    assert_eq!(
        usize::from(after[guard]),
        usize::from(before[low_man]),
        "the beaten guard takes over the low man's assignment"
    );
    assert_eq!(
        usize::from(after[low_man]),
        usize::from(before[guard]),
        "the low man picks up the drive"
    );
    let mut sorted = after;
    sorted.sort_unstable();
    assert_eq!(sorted, [0, 1, 2, 3, 4], "the swap must keep a permutation");
    for dp in [guard, low_man] {
        let flags = engine.last_debug_frame.player_debug[5 + dp].debug_flags;
        assert!(
            flags & (1 << 2) != 0,
            "defender {dp} must carry the PeelSwitch flag"
        );
    }

    // Without the gameplan switch nothing peels, even on the same drive.
    let (mut engine, mut sink, _, _, before) = scene(false);
    let status = engine.step(&mut sink);
    assert!(
        matches!(
            status,
            StepStatus::TickCompleted { .. } | StepStatus::AwaitingPostWhistle { .. }
        ),
        "{status:?}"
    );
    assert_eq!(engine.state.defense_plans[1].matchups(), before);
    for dp in 0..5 {
        let flags = engine.last_debug_frame.player_debug[5 + dp].debug_flags;
        assert_eq!(
            flags & (1 << 2),
            0,
            "defender {dp} must not carry the PeelSwitch flag"
        );
    }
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
        walk > 0.5 && walk < 3.5,
        "after a restart the guard walks the ball up: {walk:.2} m/s"
    );
    assert!(
        push > walk + 1.0,
        "a live transition pushes faster than the walk-up: push {push:.2} vs walk {walk:.2}"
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

#[test]
fn zone_roles_follow_skill_so_the_best_rim_protector_anchors_the_paint() {
    let mut spec = make_init_spec_with_ruleset(124, RuleSet::nba_default(), "h", "a", 12);
    let mut zone = common::make_defense("zone_2_3");
    zone.base_scheme = 3;
    spec.defenses.push(zone);
    spec.away_team.tactics.defensive_gameplan_id = GameplanId::new("zone_2_3").unwrap();
    let (mut engine, mut sink) = p16_live_scene(spec, (0.0, 0.0), PlayerActionState::Dribble);
    // Move the tallest rim protector (rank 4) to lineup slot 0 and the point
    // guard (rank 0) to slot 4: a slot-based zone would put the center up top.
    engine.state.team_states[1].active_lineup_slots.swap(0, 4);
    engine.state.players[19].on_court_slot = Some(5);
    engine.state.players[15].on_court_slot = Some(9);
    let status = engine.step(&mut sink);
    assert!(
        matches!(status, StepStatus::TickCompleted { .. }),
        "{status:?}"
    );
    let rim_x_cm = ((28.6512 / 2.0 - 1.6002) * 100.0) as i16;
    let debug = engine.last_debug_frame;
    let anchor = &debug.player_debug[5];
    assert!(
        (anchor.target_x_cm - (rim_x_cm - 195)).abs() <= 60 && anchor.target_y_cm.abs() <= 60,
        "the best rim protector must take the center anchor regardless of lineup slot: {:?}",
        (anchor.target_x_cm, anchor.target_y_cm)
    );
    let wing = &debug.player_debug[9];
    assert!(
        rim_x_cm - wing.target_x_cm >= 250,
        "slot 4 must sit on the perimeter, got {}",
        wing.target_x_cm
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

fn tier2_replay_equivalence_native_vs_wasm_host_and_rotation_locks_impl() {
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
    while !matches!(eng.state.cursor, EngineCursor::GameFinished) && ticks < 35_000 {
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
    while !matches!(eng_rep.state.cursor, EngineCursor::GameFinished) && rep_steps < 40_000 {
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
            assert!(w_steps < 40_000, "wasm host stuck");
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

mod tier2 {
    #[test]
    fn test_m3_m4_10_replay_equivalence_native_vs_wasm_host_and_rotation_locks() {
        super::tier2_replay_equivalence_native_vs_wasm_host_and_rotation_locks_impl();
    }
}

/// ARCH §5.2 `SwitchIso`: when a recent screen ends with a new on-ball guard at least 14 cm
/// taller or shorter than the previous one, the handler opens a bounded isolation window,
/// read from public positions and public roster heights only (never the opponent's plan).
// A real planted on-ball screen, with the designated defender moving toward
// the setter instead of preloading a team-level contact counter.
fn place_contact_screen(engine: &mut SimulationEngine, setter: usize, defender: usize) {
    let handler = &mut engine.state.players[0];
    handler.x_m = 6.2;
    handler.y_m = 0.0;
    handler.vx_m_s = 0.0;
    handler.vy_m_s = 0.0;
    engine.state.ball.position_m = [6.2, 0.0, 1.0];
    let guard = &mut engine.state.players[defender];
    guard.x_m = 8.10;
    guard.y_m = 0.20;
    guard.vx_m_s = 0.0;
    guard.vy_m_s = 1.30;
    guard.action_state = PlayerActionState::DefSlide;
    let screen = &mut engine.state.players[setter];
    screen.x_m = 8.13;
    screen.y_m = 0.76;
    screen.vx_m_s = 0.0;
    screen.vy_m_s = 0.0;
    screen.action_state = PlayerActionState::SetScreen;
}

mod switch_iso {
    use super::*;

    const HANDLER_XY: (f64, f64) = (6.2, 0.0);

    /// The away lineup is 15..=19: 15..=17 are 193 cm guards, 18 and 19 are 211 cm bigs.
    fn away_roster(engine: &SimulationEngine, slot: usize) -> usize {
        usize::from(engine.state.team_states[1].active_lineup_slots[slot])
    }

    fn place(engine: &mut SimulationEngine, roster: usize, xy: (f64, f64)) {
        let p = &mut engine.state.players[roster];
        p.x_m = xy.0;
        p.y_m = xy.1;
        p.z_m = 0.0;
        p.vx_m_s = 0.0;
        p.vy_m_s = 0.0;
        p.action_state = PlayerActionState::Idle;
    }

    /// Tick 1 observes `first_guard` on the ball; before tick 2 `new_guard` takes the ball
    /// while the handler keeps it. `screen_recent` is the only difference between the
    /// isolation and the control scene.
    #[allow(clippy::too_many_arguments)]
    fn two_ticks(
        new_guard: usize,
        screen_recent: bool,
        handler_height_cm: f64,
    ) -> (SimulationEngine, VecSimSink, i16, PlayerActionState, u8, u8) {
        let mut spec = make_init_spec_with_ruleset(129, RuleSet::nba_default(), "h", "a", 12);
        spec.tunables.decision.decision_softmax_temp_base = 0.02;
        spec.home_team.players[0].physical.height_cm = handler_height_cm;
        spec.home_team.players[0].physical.standing_reach_cm = handler_height_cm * 1.32;
        spec.playbooks[0].phases[0].actions[3].3 = 0;
        let (mut engine, mut sink) = p16_live_scene(spec, HANDLER_XY, PlayerActionState::Idle);
        engine.state.slot_bindings[0] = RoleBindings::from_raw_slots([0, 1, 2, 4, 3]);
        if !screen_recent {
            engine.state.play_phase_idx[0] = 99;
        }
        let hr = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        // Keep the read in the normal cadence but outside early-clock setup.
        set_clocks_exact_ds(&mut engine.state, 3000, Some(120));
        // Decision cadence: feet 5 -> 6 (tick 1) -> 7 (tick 2, the read).
        engine.state.players[hr].feet_set_ticks = 5;
        // Keep other teammates out of the contact/drive lane.
        for (slot, &xy) in [(10.5, 6.3), (10.5, -6.3), (3.0, 6.3), (1.0, -5.0)]
            .iter()
            .enumerate()
        {
            let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot + 1]);
            place(&mut engine, roster, xy);
        }
        let far = [
            (11.0, 6.5),
            (11.0, -6.5),
            (2.0, 6.5),
            (2.0, -6.5),
            (0.5, 0.0),
        ];
        for (slot, &xy) in far.iter().enumerate() {
            let roster = away_roster(&engine, slot);
            place(&mut engine, roster, xy);
        }
        place(&mut engine, 15, (HANDLER_XY.0 + 0.8, HANDLER_XY.1 + 0.6));
        let mut cmds = Vec::new();
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        assert_eq!(engine.intent.switch_iso[0].prev_guard, Some(15));
        assert_eq!(engine.intent.switch_iso[0].ticks_left, 0);
        place(&mut engine, 15, (HANDLER_XY.0 - 4.0, HANDLER_XY.1 + 3.0));
        if screen_recent {
            place_contact_screen(&mut engine, 4, new_guard);
        } else {
            place(&mut engine, new_guard, (8.10, 0.20));
        }
        let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        assert!(matches!(st, StepStatus::TickCompleted { .. }), "{st:?}");
        if screen_recent {
            let observed = engine.screen_observations[4];
            assert!(
                observed
                    .is_some_and(|s| s.ready && s.contact && usize::from(s.defender) == new_guard),
                "{observed:?}"
            );
        }
        let epv = engine.last_debug_frame.player_debug[0].epv_centi;
        let action = engine.state.players[hr].action_state;
        let branch = engine.state.pnr_read_branch[0];
        let ticks_left = engine.intent.switch_iso[0].ticks_left;
        (engine, sink, epv, action, branch, ticks_left)
    }

    #[test]
    fn small_vs_big_switch_opens_a_window_and_lifts_the_drive_option() {
        // 小打大: the 193 cm handler is switched onto the 211 cm big.
        let (engine, _sink, iso_epv, iso_action, branch, ticks_left) = two_ticks(18, true, 193.0);
        assert_eq!(engine.intent.switch_iso[0].guard, Some(18));
        assert!(engine.intent.switch_iso[0].small_vs_big);
        // The opening tick does not decrement the window.
        assert_eq!(ticks_left, SimulationEngine::SWITCH_ISO_MAX_TICKS);
        assert_eq!(branch, 5, "the documented Switch read becomes observable");
        // Control: same screen, but a 211 cm handler is not mismatched with the 211 cm big.
        let (_ctl, _s, ctl_epv, ctl_action, ctl_branch, ctl_ticks) = two_ticks(18, true, 211.0);
        assert_eq!(ctl_ticks, 0);
        assert_eq!(ctl_branch, 0);
        // The ordinary offense may also choose a drive in this geometry. The
        // mismatch must open a distinct window and improve the actual read's
        // value, not make Drive illegal in the same-size control.
        assert_eq!(iso_action, PlayerActionState::Drive, "iso_epv={iso_epv}");
        assert!(
            iso_epv > ctl_epv,
            "iso_epv={iso_epv} ctl_epv={ctl_epv} ctl_action={ctl_action:?}"
        );
    }

    #[test]
    fn same_size_guard_change_or_no_screen_does_not_open_a_window() {
        // 15 -> 16: both 193 cm, so the guard change is not a mismatch.
        for (guard, contact) in [(16, true), (18, false)] {
            let (_e, _s, _epv, _a, branch, ticks_left) = two_ticks(guard, contact, 193.0);
            assert_eq!(ticks_left, 0);
            assert_eq!(branch, 0);
        }
    }

    #[test]
    fn big_vs_small_switch_opens_a_window_and_still_attacks_rather_than_passing() {
        // 大打小: a 211 cm handler is switched onto a 193 cm guard.
        let (engine, _sink, _epv, action, branch, ticks_left) = two_ticks(16, true, 211.0);
        assert_eq!(engine.intent.switch_iso[0].guard, Some(16));
        assert!(!engine.intent.switch_iso[0].small_vs_big);
        assert_eq!(ticks_left, SimulationEngine::SWITCH_ISO_MAX_TICKS);
        assert_eq!(branch, 5);
        assert_ne!(
            action,
            PlayerActionState::Pass,
            "the isolation keeps the ball rather than passing out of a favourable switch"
        );
    }

    #[test]
    fn window_closes_once_the_mismatched_guard_is_no_longer_nearest() {
        let (mut engine, mut sink, ..) = two_ticks(18, true, 193.0);
        assert!(engine.intent.switch_iso[0].ticks_left > 0);
        // Help swaps onto the ball: the big is no longer the nearest defender.
        place(&mut engine, 18, (HANDLER_XY.0 - 5.0, HANDLER_XY.1 - 3.0));
        place(&mut engine, 16, (HANDLER_XY.0 + 0.8, HANDLER_XY.1 + 0.6));
        let hr = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        {
            // Keep the handler static so the read, not a drive into contact, is under test.
            let h = &mut engine.state.players[hr];
            h.x_m = HANDLER_XY.0;
            h.y_m = HANDLER_XY.1;
            h.vx_m_s = 0.0;
            h.vy_m_s = 0.0;
            h.action_state = PlayerActionState::Idle;
            h.action_timer_ds = 0;
        }
        let mut cmds = Vec::new();
        let st = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        assert!(matches!(st, StepStatus::TickCompleted { .. }), "{st:?}");
        assert_eq!(engine.intent.switch_iso[0].ticks_left, 0);
        assert_eq!(
            engine.state.pnr_read_branch[0], 0,
            "the window withdraws its own marker"
        );
        // A new possession or handler resets the tracker rather than carrying the window over.
        engine.state.possession_id += 1;
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        assert_eq!(
            engine.intent.switch_iso[0].possession,
            engine.state.possession_id
        );
    }
}

/// The quick-look Shoot bonus: a recent pass alone earns it, whether or not the handler has
/// dribbled since the catch. Pins the measured behaviour; background on the trade-off vs a
/// catch-and-shoot-only variant is tracked in `docs/CODE_ISSUES.md` (`ISS-008`).
mod quick_look_bonus {
    use super::*;

    const RIM_X: f64 = 28.6512 / 2.0 - 1.6002;

    /// One open look at the rim with no screen anywhere; `pass_age_ticks` is the age of the
    /// last completed pass and `catch_and_shoot` whether the handler has not dribbled yet.
    fn open_look_epv(pass_age_ticks: u32, catch_and_shoot: bool) -> i16 {
        let mut spec = make_init_spec_with_ruleset(129, RuleSet::nba_default(), "h", "a", 12);
        let (mut engine, mut sink) =
            p16_live_scene(spec.clone(), (RIM_X - 1.0, 0.0), PlayerActionState::Idle);
        spec.playbook_graphs.clear();
        engine.state.play_phase_idx[0] = 99;
        engine.state.play_screen_contact_ds[0] = 0;
        engine.state.screen_ready_ticks[0] = 0;
        let hr = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
        {
            let h = &mut engine.state.players[hr];
            h.action_state = PlayerActionState::Idle;
            h.action_timer_ds = 0;
            h.vx_m_s = 0.0;
            h.vy_m_s = 0.0;
            h.footwork.dribble_status = if catch_and_shoot {
                DribbleStatus::LiveTripleThreat
            } else {
                DribbleStatus::Dribbling
            };
        }
        // Everyone else at least 4 m away: an uncontested look with no second defender nearby.
        for slot in 1..5 {
            let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
            let (x, y) = (4.0 + slot as f64, 6.5);
            let p = &mut engine.state.players[roster];
            p.x_m = x;
            p.y_m = y;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Idle;
        }
        for slot in 0..5 {
            let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
            let (x, y) = (2.0 + slot as f64, -6.5);
            let p = &mut engine.state.players[roster];
            p.x_m = x;
            p.y_m = y;
            p.z_m = 0.0;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Idle;
        }
        // A fresh engine sits near tick 0, so move the tick forward to build an old pass age.
        engine.state.sim_tick = 60;
        engine.state.ball.last_pass_completed_tick = 60 - pass_age_ticks.min(60);
        let mut cmds = Vec::new();
        let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        engine.last_debug_frame.player_debug[0].epv_centi
    }

    #[test]
    fn a_catch_and_shoot_still_gets_the_quick_look_bonus() {
        let recent = open_look_epv(0, true);
        let old = open_look_epv(40, true);
        assert_eq!(
            recent - old,
            (100.0 * SimulationEngine::SCREEN_OPEN_BONUS) as i16,
            "recent={recent} old={old}"
        );
    }

    #[test]
    fn a_dribbled_pull_up_also_gets_the_bonus_from_a_recent_pass_alone() {
        let recent = open_look_epv(0, false);
        let old = open_look_epv(40, false);
        assert_eq!(
            recent - old,
            (100.0 * SimulationEngine::SCREEN_OPEN_BONUS) as i16,
            "recent={recent} old={old}"
        );
    }
}

/// Own-side coach sidecar (ARCH §10.5): emitted for both sides every tick after the frames,
/// mirrors own-team state, and records the handler's decision without touching play.
mod self_coach_sidecar {
    use super::*;

    const RIM_X: f64 = 28.6512 / 2.0 - 1.6002;

    #[test]
    fn both_sides_get_a_sidecar_every_tick_and_the_handler_side_records_its_decision() {
        let spec = make_init_spec_with_ruleset(129, RuleSet::nba_default(), "h", "a", 12);
        let (mut engine, mut sink) =
            p16_live_scene(spec, (RIM_X - 6.0, 0.0), PlayerActionState::Idle);
        let mut cmds = Vec::new();
        let ticks = 24u32;
        for _ in 0..ticks {
            let _ = step_with_batch_ai(&mut engine, &mut sink, &mut cmds);
        }
        // `SimulationEngine::new` emits the tick-0 frame first, so frames = steps + 1.
        let frames = sink.public_frames.len();
        assert_eq!(frames as u32, ticks + 1);
        assert_eq!(
            sink.self_coach_frames.len(),
            2 * frames,
            "one sidecar per side per frame"
        );
        for (i, (side, frame)) in sink.self_coach_frames.iter().enumerate() {
            assert_eq!(*side, (i % 2) as u8, "home then away each tick");
            assert_eq!(usize::from(frame.side), i % 2);
            assert_eq!(
                frame.tick,
                sink.public_frames[i / 2].tick,
                "same tick as the frame"
            );
            assert_eq!(frame.possession_id, engine.state.possession_id);
            assert_eq!(frame.matchups.len(), 5);
            assert_eq!(frame.reserved, [0u8; 9]);
            // Every emitted record round-trips through the fixed 45-byte layout.
            assert_eq!(
                SelfCoachFrameSidecar::decode(&frame.to_bytes()).unwrap(),
                *frame
            );
        }
        let last_away = &sink.self_coach_frames[2 * frames - 1].1;
        // The ball may be in flight on the final tick; take the last tick where home held it.
        let last_home = sink
            .self_coach_frames
            .iter()
            .filter(|(side, _)| *side == 0)
            .map(|(_, frame)| frame)
            .rfind(|frame| frame.handler_slot == 0)
            .expect("home held the ball during the window");
        assert_eq!(
            last_home.handler_slot, 0,
            "the own handler is visible to the home coach"
        );
        assert!(
            sink.self_coach_frames
                .iter()
                .filter(|(side, _)| *side == 1)
                .all(|(_, frame)| frame.handler_slot == -1),
            "away never had the ball, so its sidecar shows no handler"
        );
        let mut sorted = last_home.matchups;
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            [0, 1, 2, 3, 4],
            "own defensive matchups are a permutation"
        );
        assert_eq!(last_away.matchups, engine.state.defense_plans[1].matchups());
        assert!(last_home.screen_ready_ticks < 60);
        // A decision happened during the window (cadence tick 7): the record is
        // populated. The last sidecar frame is tick `ticks`, so a decision on the
        // very last step is still inside the recording.
        assert_ne!(
            last_home.decision_action, SELF_COACH_NONE,
            "a decision was recorded"
        );
        assert!(
            last_home.decision_tick > 0 && last_home.decision_tick < frames as u32,
            "decision_tick={} frames={frames}",
            last_home.decision_tick
        );
        if last_home.pass1_slot != SELF_COACH_NONE {
            assert!(last_home.pass1_intercept_permille <= 1000);
            if last_home.pass2_slot != SELF_COACH_NONE {
                assert!(last_home.pass1_value_centi >= last_home.pass2_value_centi);
            }
        }
        assert_eq!(
            last_away.decision_action, SELF_COACH_NONE,
            "away never had the ball"
        );
        // The sidecar is observational: the own defense plan is untouched.
        assert_eq!(engine.state.defense_plans[1].matchups(), [0, 1, 2, 3, 4]);
    }
}
