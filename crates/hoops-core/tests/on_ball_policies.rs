mod common;

use common::make_init_spec;
use hoops_core::decision::{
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
                assert_eq!(req.observation.roster, 0);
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
