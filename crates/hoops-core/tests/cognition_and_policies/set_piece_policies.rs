use crate::common;
use common::make_init_spec;
use hoops_core::execution_hooks::{
    DecisionPoint, InboundRoles, JumpTap, MatchPolicies, PolicyRegistry, SetPieceRoles,
    TapDirection, TeamSide,
};
use hoops_core::*;

#[test]
fn selected_inbound_pair_is_shared_until_catch() {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<InboundRoles, _>("pair", |request, _| {
            let roles = SetPieceRoles {
                initiator: 2,
                receiver: 1,
            };
            assert!(request.candidates.contains(&roles));
            Ok(Some(roles))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, InboundRoles::ID, "pair")
        .unwrap();
    let mut sink = VecSimSink::default();
    let mut engine =
        SimulationEngine::new_with_policies(&make_init_spec(42), &mut sink, policies).unwrap();
    engine.state.game_phase = GamePhase::InboundSetup;
    engine.state.q1_game_clock_ever_started = true;
    engine.state.inbound_context = Some(InboundContext {
        side: CommandSide::Home,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: false,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 0,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(240),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    });
    let mut commands = Vec::new();
    let mut passed = false;
    for _ in 0..32 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if engine.state.ball.ball_state == BallState::PassFlight {
            passed = true;
            assert_eq!(engine.state.ball.last_touched_by_slot, Some(2));
        }
        if engine.state.game_phase == GamePhase::LiveBall {
            assert!(passed);
            assert_eq!(engine.state.ball.owner_slot, Some(1));
            assert_eq!(engine.first_policy_rejection(), None);
            return;
        }
    }
    panic!("throw-in failed to reach live play");
}

#[test]
fn jump_tap_policy_changes_lateral_direction_but_not_first_toucher() {
    let spec = make_init_spec(42);
    let mut registry = PolicyRegistry::default();
    registry
        .register::<JumpTap, _>("positive", |request, _| {
            assert_eq!(
                request.candidates,
                &[TapDirection::NegativeY, TapDirection::PositiveY]
            );
            Ok(Some(TapDirection::PositiveY))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    for side in [TeamSide::Home, TeamSide::Away] {
        policies.bind(side, JumpTap::ID, "positive").unwrap();
    }
    let run = |policies| {
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
        for _ in 0..32 {
            engine.step(&mut sink);
            if let Some(event) = sink.events.iter().find(|event| {
                matches!(
                    event.payload,
                    GameRecordEventPayload::JumpBallTapped { ball_tapped: 1, .. }
                )
            }) {
                assert_eq!(engine.state.ball.owner_slot, None);
                assert_eq!(engine.first_policy_rejection(), None);
                return (event.clone(), engine.state.ball.velocity_m_s[1]);
            }
        }
        panic!("no legal tap");
    };
    let (legacy, legacy_y) = run(MatchPolicies::default());
    let (selected, selected_y) = run(policies);
    assert_eq!(legacy, selected);
    assert_eq!(legacy_y, -2.45);
    assert_eq!(selected_y, 2.45);
}
