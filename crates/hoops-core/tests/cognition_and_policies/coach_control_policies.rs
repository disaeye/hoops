use crate::common;
use common::make_init_spec;
use hoops_core::execution_hooks::{
    CallTimeout, ChallengeChoice, ChallengeWindow, DecisionPoint, MatchPolicies, PolicyRegistry,
    TeamSide, TimeoutChoice,
};
use hoops_core::*;

#[test]
fn auto_timeout_uses_only_the_existing_window_and_runs_after_human_requests() {
    let spec = make_init_spec(96);
    for (tick, at_disposal, human, called) in [
        (1200, false, false, true),
        (1199, false, false, false),
        (1200, true, false, false),
        (1200, false, true, true),
    ] {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<CallTimeout, _>("call", move |request, _| {
                assert_eq!(tick, 1200);
                assert!(!at_disposal && !human);
                assert_eq!(request.observation.team.side, TeamSide::Home);
                assert_eq!(
                    request.candidates,
                    &[TimeoutChoice::Continue, TimeoutChoice::Call]
                );
                Ok(Some(TimeoutChoice::Call))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, CallTimeout::ID, "call")
            .unwrap();
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
        engine.state.sim_tick = tick;
        engine.state.q1_game_clock_ever_started = true;
        engine.state.game_phase = GamePhase::InboundSetup;
        engine.state.inbound_context = Some(InboundContext {
            side: CommandSide::Home,
            spot: InboundSpot::BackcourtEndline,
            sideline_side: CourtSideLine::TableSide,
            allow_endline_run: true,
            stop_clock_until_touch: true,
            inbound_ball_at_disposal: at_disposal,
            inbound_touched_court_player: false,
            inbound_5s_timer_ds: 0,
            original_spot: InboundSpot::BackcourtEndline,
            pending_shot_clock_ds: Some(240),
            is_period_start_arrow_inbound: false,
            allow_both_sides_advance: false,
            post_made_fg: true,
            post_made_last_ft: false,
        });
        let remaining = engine.state.team_states[0].timeouts_remaining;
        if human {
            engine
                .enqueue_command(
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
                .unwrap();
        }
        engine.step(&mut sink);
        assert_eq!(
            engine.state.team_states[0].timeouts_remaining,
            remaining - u8::from(called)
        );
        assert_eq!(engine.first_policy_rejection(), None);
        assert_eq!(
            sink.events
                .iter()
                .filter(|event| matches!(
                    event.payload,
                    GameRecordEventPayload::TimeoutGranted { .. }
                ))
                .count(),
            usize::from(called)
        );
    }
}

#[test]
fn batch_challenge_policy_observes_only_the_public_window_and_keeps_system_anchoring() {
    let spec = make_init_spec(4);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<ChallengeWindow, _>("observe", |request, _| {
            assert_eq!(
                request.observation.window.initial_rule_code,
                RuleCode::FOUL_CHARGE as u16
            );
            assert_eq!(request.observation.window.window_epoch, 3);
            assert_eq!(request.candidates, &[ChallengeChoice::NoRequest]);
            Ok(Some(ChallengeChoice::NoRequest))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, ChallengeWindow::ID, "observe")
        .unwrap();
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    let tick = engine.state.sim_tick;
    engine.state.game_phase = GamePhase::WhistlePendingCommit;
    engine.state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: tick,
        ruling_id: 7,
    };
    engine.state.active_pending_ruling = Some(PendingRuling {
        ruling_id: 7,
        whistle_tick: tick,
        window_open_tick: tick,
        request_seq: 0,
        window_epoch: 3,
        challenge_attempts_in_window: 0,
        window_state: ChallengeWindowState::Open,
        window_kind: ChallengeWindowKind::LiveDeadball,
        perceived_call: RuleCallSnapshot {
            rule_code: RuleCode::FOUL_CHARGE,
            offending_side: CommandSide::Home,
            offender_roster_idx: 0,
            victim_roster_idx: Some(15),
            ..RuleCallSnapshot::default()
        },
        ground_truth: RuleCallSnapshot::default(),
        eligible_sides: EligibleSidesMask(0b11),
        period_expired_after_ruling: false,
    });
    let mut commands = Vec::new();
    assert!(matches!(
        step_with_batch_ai(&mut engine, &mut sink, &mut commands),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(commands.len(), 1);
    let command = commands[0];
    assert_eq!(command.enqueued_at_tick, tick);
    assert_eq!(command.enqueued_phase, CommandPhase::PostWhistle);
    assert_eq!(command.resolved_phase, CommandPhase::PostWhistle);
    assert_eq!(command.side, CommandSide::System);
    assert_eq!(
        command.payload,
        CommandPayload::System(SystemCommand::CloseChallengeWindow {
            ruling_id: 7,
            window_epoch: 3
        })
    );
}
