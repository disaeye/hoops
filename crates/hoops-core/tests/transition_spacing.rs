mod common;

use common::make_init_spec_with_ruleset;
use hoops_core::execution_hooks::{
    DecisionError, DecisionPoint, MatchPolicies, MovementChoice, OffBallTarget, PolicyRegistry,
    TeamSide, TransitionLaneAssignment,
};
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::state::CourtSlot;
use hoops_core::*;

fn backcourt(off: usize, is_break: bool) -> (MatchInitSpecV2, SimulationEngine, VecSimSink) {
    backcourt_with_policies(off, is_break, MatchPolicies::default())
}

fn backcourt_with_policies(
    off: usize,
    is_break: bool,
    policies: MatchPolicies,
) -> (MatchInitSpecV2, SimulationEngine, VecSimSink) {
    let spec = make_init_spec_with_ruleset(78, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut eng = SimulationEngine::new_with_policies(&spec, &mut sink, policies).unwrap();
    let dir = if off == 0 { 1.0 } else { -1.0 };
    let side = if off == 0 {
        CommandSide::Home
    } else {
        CommandSide::Away
    };
    let positions = if is_break {
        [
            (-5.0, 0.5),
            (2.0, -2.1),
            (1.8, -1.9),
            (-3.4, 4.3),
            (-7.5, 3.1),
        ]
    } else {
        [
            (-8.0, 0.5),
            (2.0, -4.0),
            (1.8, 2.5),
            (-6.5, 3.3),
            (-1.5, 4.9),
        ]
    };
    for (slot, &(x, y)) in positions.iter().enumerate() {
        let roster = usize::from(eng.state.team_states[off].active_lineup_slots[slot]);
        let p = &mut eng.state.players[roster];
        p.x_m = dir * x;
        p.y_m = y;
    }
    for (slot, &roster) in eng.state.team_states[1 - off]
        .active_lineup_slots
        .iter()
        .enumerate()
    {
        let p = &mut eng.state.players[usize::from(roster)];
        p.x_m = dir * (7.5 + slot as f64);
        p.y_m = -6.0 + 3.0 * slot as f64;
    }
    eng.state.game_phase = GamePhase::LiveBall;
    eng.state.quarter = 2;
    eng.state.possession_side = Some(side);
    eng.state.ball_in_frontcourt = false;
    eng.state.possession_tick = 1;
    eng.state.ball.owner_slot = Some((off * 5) as u8);
    eng.state.ball.last_team_control_side = Some(side);
    eng.state.ball.ball_state = BallState::Dribble;
    eng.state.ball.position_m = [dir * positions[0].0, positions[0].1, 1.0];
    eng.state.game_clock_running = true;
    eng.state.shot_clock_running = true;
    eng.state.transition_window_ds[off] = if is_break { 38 } else { 0 };
    set_clocks_exact_ds(&mut eng.state, 3000, Some(220));
    let r = usize::from(eng.state.team_states[off].active_lineup_slots[0]);
    eng.state.players[r].action_state = PlayerActionState::Dribble;
    eng.state.players[r].footwork.dribble_status = DribbleStatus::Dribbling;
    (spec, eng, sink)
}

#[test]
fn custom_fast_break_assignment_cannot_duplicate_a_lane() {
    for valid in [true, false] {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<TransitionLaneAssignment, _>("break_lanes", move |req, _| {
                assert_eq!(req.observation.handler_slot, 0);
                assert_eq!(req.observation.positions_m[4], Some([-7.5, 3.1]));
                Ok(Some(if valid {
                    [5, 0, 4, 1, 2]
                } else {
                    [5, 0, 4, 1, 1]
                }))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, TransitionLaneAssignment::ID, "break_lanes")
            .unwrap();
        let (_, mut engine, mut sink) = backcourt_with_policies(0, true, policies);
        assert!(matches!(
            engine.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let plan = engine.state.transition_lanes.unwrap();
        if valid {
            assert_eq!(plan.lanes, [5, 0, 4, 1, 2]);
            assert_eq!(engine.first_policy_rejection(), None);
        } else {
            assert_eq!(plan.lanes[0], 5);
            assert_eq!(plan.lanes[1], 4);
            assert_eq!(
                engine.first_policy_rejection().unwrap().error,
                DecisionError::RejectedByEngine
            );
        }
    }
}

#[test]
fn invalid_offball_target_does_not_bypass_inbounds_or_action_constraints() {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OffBallTarget, _>("bad_target", |req, _| {
            assert_ne!(req.observation.roster, 0);
            Ok(Some(MovementChoice {
                target_m: [f64::NAN, 0.0],
                tempo: 0.8,
                action: Some(PlayerActionState::Dunk),
                cut: None,
            }))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, OffBallTarget::ID, "bad_target")
        .unwrap();
    let (_, mut engine, mut sink) = backcourt_with_policies(0, false, policies);
    assert!(matches!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    assert_eq!(
        engine.first_policy_rejection().unwrap().point,
        OffBallTarget::ID
    );
    for p in &engine.state.players[1..5] {
        assert!(p.x_m.is_finite() && p.y_m.is_finite());
        assert_ne!(p.action_state, PlayerActionState::Dunk);
    }
}

#[test]
fn regular_advance_keeps_a_moving_nearby_option_and_one_deep_runner() {
    for off in 0..2 {
        let (_, mut eng, mut sink) = backcourt(off, false);
        for _ in 0..4 {
            assert!(matches!(
                eng.step(&mut sink),
                StepStatus::TickCompleted { .. }
            ));
            let frame = sink.public_frames.last().unwrap();
            let debug = sink.debug_frames.last().unwrap();
            let owner = frame.players[off * 5];
            assert_eq!(frame.ball_owner_slot, (off * 5) as i8);
            let dir = if off == 0 { 1.0 } else { -1.0 };
            let targets = &debug.player_debug[off * 5 + 1..off * 5 + 5];
            assert!(
                targets.iter().any(|t| {
                    let dx =
                        (f64::from(t.target_x_cm) * 0.01 - f64::from(owner.x_mm) * 0.001) * dir;
                    let dy =
                        (f64::from(t.target_y_cm) * 0.01 - f64::from(owner.y_mm) * 0.001).abs();
                    (0.4..=4.5).contains(&dx) && (1.5..=4.5).contains(&dy)
                }),
                "no local outlet at tick {}: {targets:?}",
                frame.tick
            );
            assert!(targets
                .iter()
                .any(|t| f64::from(t.target_x_cm) * dir > 650.0));
        }
    }
}

#[test]
fn break_lane_assignment_survives_crossing_runners_and_checkpoint() {
    for off in 0..2 {
        let (spec, mut eng, mut sink) = backcourt(off, true);
        assert!(matches!(
            eng.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let before = eng
            .state
            .transition_lanes
            .expect("a live break locks lanes");
        let before_targets = eng.transition_lane_targets(off);
        let first = usize::from(eng.state.team_states[off].active_lineup_slots[1]);
        let second = usize::from(eng.state.team_states[off].active_lineup_slots[2]);
        let (x, y) = (eng.state.players[first].x_m, eng.state.players[first].y_m);
        eng.state.players[first].x_m = eng.state.players[second].x_m;
        eng.state.players[first].y_m = eng.state.players[second].y_m;
        eng.state.players[second].x_m = x;
        eng.state.players[second].y_m = y;
        let mut rest_sink = VecSimSink::default();
        let bytes = eng
            .capture_checkpoint_snapshot()
            .try_to_canonical_le_bytes()
            .expect("encode");
        let check = EngineCheckpointSnapshotV2::decode_compat(&bytes).unwrap();
        assert_eq!(check.state.transition_lanes, Some(before));
        assert_eq!(check.try_to_canonical_le_bytes().expect("encode"), bytes);
        assert!(EngineCheckpointSnapshotV2::decode_compat(&bytes[..bytes.len() - 1]).is_err());
        let mut restored =
            SimulationEngine::from_checkpoint_snapshot(&spec, check, &mut rest_sink).unwrap();
        assert!(matches!(
            eng.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert!(matches!(
            restored.step(&mut rest_sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(
            eng.state.transition_lanes,
            Some(before),
            "a marginal depth/lateral crossing is not a new break"
        );
        let now = eng.transition_lane_targets(off);
        assert_eq!(now[1], before_targets[1], "the lead still runs to the rim");
        assert_eq!(
            now[2], before_targets[2],
            "the corner runner keeps the lane"
        );
        assert_eq!(
            now[3].1, before_targets[3].1,
            "trailer keeps the lateral lane"
        );
        assert_ne!(
            now[3].0, before_targets[3].0,
            "trailer depth follows the advancing handler"
        );
        assert_eq!(
            eng.last_hashes, restored.last_hashes,
            "canonical restore must preserve the assignment"
        );
        assert_eq!(eng.last_debug_frame, restored.last_debug_frame);
    }
}

#[test]
fn pass_flight_keeps_break_lanes_and_defers_halfcourt_entry_until_control() {
    for off in 0..2 {
        let (_, mut eng, mut sink) = backcourt(off, true);
        let dir = if off == 0 { 1.0 } else { -1.0 };
        assert!(matches!(
            eng.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        let original = eng.state.transition_lanes.unwrap();
        let passer = (off * 5) as u8;
        let receiver = passer + 1;
        let start = [-4.0 * dir, 0.5, 1.3];
        let end = [4.2 * dir, -2.1, 1.3];
        let r = usize::from(eng.state.team_states[off].active_lineup_slots[1]);
        eng.state.players[r].x_m = end[0];
        eng.state.players[r].y_m = end[1];
        eng.state.players[r].vx_m_s = 0.0;
        eng.state.players[r].vy_m_s = 0.0;
        eng.teams[off].players[r % 15].attributes[AttrIdx::HandsCatch] = 99;
        eng.state.ball.position_m = start;
        eng.state.ball.owner_slot = None;
        eng.state.ball.ball_state = BallState::PassFlight;
        eng.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: CourtSlot::new_checked(passer),
            target_slot: CourtSlot::new_checked(receiver),
            pass_kind: PassKind::Outlet as u8,
            is_extra_pass: false,
            ticks_elapsed: 0,
            total_flight_ticks: 9,
            start_pos_m: start,
            target_pos_m: end,
            intercepted_by: None,
            will_bobble: false,
        });
        let timer = eng.state.transition_window_ds[off];
        let phase_elapsed = eng.state.play_phase_elapsed_ds[off];
        for elapsed in 1..9 {
            assert!(matches!(
                eng.step(&mut sink),
                StepStatus::TickCompleted { .. }
            ));
            assert_eq!(eng.state.ball.owner_slot, None);
            assert!(
                !eng.state.ball_in_frontcourt,
                "a crossing in flight is not control"
            );
            assert_eq!(eng.state.transition_window_ds[off], timer - elapsed);
            assert_eq!(eng.state.transition_lanes, Some(original));
            assert_eq!(eng.state.play_phase_elapsed_ds[off], phase_elapsed);
        }
        assert!(matches!(
            eng.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        assert_eq!(
            eng.state.ball.owner_slot,
            Some(receiver),
            "{:?} receiver=({},{}) ball={:?} {:?}",
            eng.state.game_phase,
            eng.state.players[r].x_m,
            eng.state.players[r].y_m,
            eng.state.ball.position_m,
            sink.events
        );
        assert!(eng.state.ball_in_frontcourt);
        let mut expected = original;
        expected.lanes.swap(0, 1);
        assert_eq!(eng.state.transition_lanes, Some(expected));
        assert_eq!(eng.state.play_phase_elapsed_ds[off], phase_elapsed);
    }
}
