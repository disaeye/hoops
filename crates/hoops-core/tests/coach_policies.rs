mod common;

use common::{make_graph_node, make_init_spec, make_playbook};
use hoops_core::execution_hooks::{
    AdaptCoverage, AdvancePlay, AssignMatchups, DecisionError, DecisionPoint, InitialPlay,
    MatchPolicies, PolicyRegistry, StartPlay, TeamSide,
};
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::*;

#[test]
fn initial_and_next_play_are_independent_and_pending_human_choice_wins() {
    let mut spec = make_init_spec(42);
    spec.playbooks.push(make_playbook("alternate"));
    let legacy = spec.playbooks[0].play_id;
    let alternate = spec.playbooks[1].play_id;
    for team in [&mut spec.home_team, &mut spec.away_team] {
        team.tactics.play_weights = vec![(legacy.as_str().to_owned(), 1.0)];
    }
    for human in [false, true] {
        let mut policies = MatchPolicies::new({
            let mut registry = PolicyRegistry::default();
            // Deliberately use different names and bind each point separately.
            registry
                .register::<InitialPlay, _>("initial", move |_, _| Ok(Some(alternate)))
                .unwrap();
            registry
                .register::<StartPlay, _>("restart", move |request, _| {
                    assert!(
                        !human,
                        "valid pending human call must bypass the restart policy"
                    );
                    assert_eq!(request.observation.side, TeamSide::Home);
                    Ok(request
                        .candidates
                        .iter()
                        .find(|choice| choice.play == alternate && !choice.mirrored)
                        .copied())
                })
                .unwrap();
            registry
        });
        policies
            .bind(TeamSide::Away, InitialPlay::ID, "initial")
            .unwrap();
        policies
            .bind(TeamSide::Home, StartPlay::ID, "restart")
            .unwrap();
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
        assert_eq!(engine.state.active_play_id, [legacy, alternate]);
        if human {
            engine
                .enqueue_command(
                    IngressCommand {
                        client_request_id: 1,
                        apply_at_tick: None,
                        phase: CommandPhase::PreTick,
                        side: CommandSide::Home,
                        payload: CommandPayload::Player(PlayerCoachCommand::SetOffensivePlay {
                            play_id: legacy,
                            force_immediate: false,
                        }),
                    },
                    &mut sink,
                )
                .unwrap();
        }
        let mut commands = Vec::new();
        let established = (0..2000).any(|_| {
            step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            engine.state.possession_side == Some(CommandSide::Home)
                && engine.state.ball.owner_slot.is_some_and(|slot| slot < 5)
                && engine.state.game_phase == GamePhase::LiveBall
        });
        assert!(established, "fixture never reached Home control");
        assert_eq!(
            engine.state.active_play_id[0],
            if human { legacy } else { alternate }
        );
        assert_eq!(engine.first_policy_rejection(), None);
    }
}

#[test]
fn matchup_policy_cannot_override_a_manual_lock() {
    let spec = make_init_spec(7);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<AssignMatchups, _>("reverse", |request, _| {
            assert_eq!(request.observation.locked_pair, Some((4, 1)));
            Ok(Some([4, 3, 2, 1, 0]))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, AssignMatchups::ID, "reverse")
        .unwrap();
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    engine
        .enqueue_command(
            IngressCommand {
                client_request_id: 1,
                apply_at_tick: None,
                phase: CommandPhase::PreTick,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::SetDefensiveGameplan {
                    gameplan_id: PatchField::Set(spec.defenses[0].gameplan_id),
                    protect_targets: PatchField::Keep,
                    pnr_rule_override: PatchField::Keep,
                    matchup_override: PatchField::Set((4, 16)),
                }),
            },
            &mut sink,
        )
        .unwrap();
    let mut commands = Vec::new();
    assert!(
        (0..2000).any(|_| {
            step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            engine.first_policy_rejection().is_some()
        }),
        "fixture never reached a defensive matchup reassignment"
    );
    assert_eq!(engine.state.defense_plans[0].matchups()[4], 1);
    assert_eq!(
        engine.first_policy_rejection().unwrap().error,
        DecisionError::RejectedByEngine
    );
}

#[test]
fn coverage_policy_chooses_a_configured_alternate_but_cannot_skip_cooldown() {
    let spec = make_init_spec(17);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<AdaptCoverage, _>("blitz", |request, _| {
            assert_eq!(request.observation.points_allowed, 0);
            assert_eq!(request.observation.current.cooldown_remaining, 0);
            assert_eq!(
                request.candidates,
                &[PnrCoverageKind::Drop, PnrCoverageKind::Blitz]
            );
            Ok(Some(PnrCoverageKind::Blitz))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Away, AdaptCoverage::ID, "blitz")
        .unwrap();
    let mut sink = NullSimSink;
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    let mut commands = Vec::new();
    for _ in 0..2 {
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.game_clock_running = true;
        engine.state.shot_clock_running = true;
        set_clocks_exact_ds(&mut engine.state, 4000, Some(1));
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        let observed = engine.state.defense_plans[1].inspect();
        assert!(observed.escalated);
        assert_eq!(observed.active_coverage, PnrCoverageKind::Blitz);
        assert_eq!(engine.first_policy_rejection(), None);
    }
}

#[test]
fn graph_policy_may_choose_a_matching_edge_but_not_a_hidden_one() {
    let mut spec = make_init_spec(23);
    spec.playbook_graphs.push(CompiledPlaybookGraphV2 {
        play_id: spec.playbooks[0].play_id,
        initial_node: 0,
        nodes: (0..4)
            .map(|id| make_graph_node(id, 40, None, &[]))
            .collect(),
        edges: vec![
            CompiledPlayEdgeV2 {
                from_node: 0,
                to_node: 2,
                priority: 1,
                condition: PlayEdgeConditionV2::Always,
            },
            CompiledPlayEdgeV2 {
                from_node: 0,
                to_node: 1,
                priority: 0,
                condition: PlayEdgeConditionV2::Always,
            },
            CompiledPlayEdgeV2 {
                from_node: 0,
                to_node: 3,
                priority: 2,
                condition: PlayEdgeConditionV2::AfterDs { ds: 8 },
            },
        ],
    });
    for (choice, expected) in [(None, 1), (Some(2), 2), (Some(3), 0)] {
        let mut registry = PolicyRegistry::default();
        let mut policies = MatchPolicies::default();
        if let Some(choice) = choice {
            registry
                .register::<AdvancePlay, _>("select", move |req, _| {
                    assert_eq!(req.candidates, &[2, 1]);
                    Ok(Some(choice))
                })
                .unwrap();
            policies = MatchPolicies::new(registry);
            policies
                .bind(TeamSide::Home, AdvancePlay::ID, "select")
                .unwrap();
        }
        let mut sink = NullSimSink;
        let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball_in_frontcourt = true;
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.last_team_control_side = Some(CommandSide::Home);
        engine.state.ball.ball_state = BallState::Held;
        engine.state.ball.position_m = [8.0, 0.0, 1.0];
        engine.state.players[0].x_m = 8.0;
        set_clocks_exact_ds(&mut engine.state, 4000, Some(180));
        step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
        assert_eq!(engine.state.play_phase_idx[0], expected);
        assert_eq!(
            engine.first_policy_rejection().map(|x| x.point),
            (choice == Some(3)).then_some(AdvancePlay::ID)
        );
    }
}
