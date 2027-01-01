use crate::common;
use common::make_init_spec;
use hoops_core::intent::{MoveCommitment, ObservedPlay, OffBallMoveIntent, OffBallRoute};
use hoops_core::offball::{plan_offball, MoveTarget, OffBallActor, OffBallJob, OffBallRequest};
use hoops_core::perception::{project_player_observation, PlayerMemory};
use hoops_core::{CommandSide, NullSimSink, SimulationEngine};

#[test]
fn arbitration_is_stable_by_identity_and_does_not_change_the_accepted_intent() {
    let engine = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap();
    let a =
        project_player_observation(&engine.state, 0, &mut PlayerMemory::default(), None).unwrap();
    let b =
        project_player_observation(&engine.state, 1, &mut PlayerMemory::default(), None).unwrap();
    fn actor(view: &hoops_core::perception::PlayerObservation) -> OffBallActor<'_> {
        OffBallActor {
            roster: view.own.roster,
            position_m: [4.0, 0.0],
            job: OffBallJob::Ask(OffBallRequest {
                observation: view,
                own_intent: None,
            }),
        }
    }
    let a = actor(&a);
    let b = actor(&b);
    let proposal = OffBallMoveIntent {
        route: OffBallRoute::RollToRim,
        commit_ticks: 12,
    };
    let run = |inputs, first_route| {
        plan_offball(&engine.geom, CommandSide::Home, 1, inputs, |request| {
            assert!(request.own_intent.is_none());
            Some(if request.observation.own.roster == 0 {
                OffBallMoveIntent {
                    route: first_route,
                    ..proposal
                }
            } else {
                proposal
            })
        })
    };
    let out = run([Some(a), Some(b), None, None, None], proposal.route);
    let reversed = run([Some(b), Some(a), None, None, None], proposal.route);
    let [first, second, ..] = out;
    assert_eq!(first, reversed[1]);
    assert_eq!(second, reversed[0]);
    let first = first.unwrap();
    let second = second.unwrap();
    assert!(engine
        .geom
        .is_in_paint(first.target.xy[0], first.target.xy[1], 1.0, 0.0));
    assert!(!engine
        .geom
        .is_in_paint(second.target.xy[0], second.target.xy[1], 1.0, 0.0));
    assert_eq!(second.proposed, Some(proposal));
    let without_conflict =
        run([Some(a), Some(b), None, None, None], OffBallRoute::Hold)[1].unwrap();
    assert_eq!(without_conflict.proposed, second.proposed);
    assert_ne!(without_conflict.target, second.target);
}

#[test]
fn fixed_kernel_targets_survive_and_policy_coordinates_remain_bounded() {
    let engine = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap();
    let view =
        project_player_observation(&engine.state, 1, &mut PlayerMemory::default(), None).unwrap();
    let target = MoveTarget {
        xy: [10.0, 3.0],
        tempo: 0.89,
    };
    let actors = [
        Some(OffBallActor {
            roster: 0,
            position_m: [9.0, 1.5],
            job: OffBallJob::Fixed(target),
        }),
        Some(OffBallActor {
            roster: 1,
            position_m: [9.0, 1.5],
            job: OffBallJob::Ask(OffBallRequest {
                observation: &view,
                own_intent: None,
            }),
        }),
        None,
        None,
        None,
    ];
    let out = plan_offball(&engine.geom, CommandSide::Home, 1, actors, |_| {
        Some(OffBallMoveIntent {
            route: OffBallRoute::CustomSpot {
                anchor_m: target.xy,
            },
            commit_ticks: 5,
        })
    });
    assert_eq!(out[0].unwrap().target, target);
    assert_ne!(out[1].unwrap().target.xy, target.xy);
    let out = plan_offball(&engine.geom, CommandSide::Home, 1, actors, |_| {
        Some(OffBallMoveIntent {
            route: OffBallRoute::CustomSpot {
                anchor_m: [100.0, -100.0],
            },
            commit_ticks: 5,
        })
    });
    let [x, y] = out[1].unwrap().target.xy;
    assert_eq!(engine.geom.inbounds_nav_bounds(0.85).clamp(x, y), (x, y));
}

#[test]
fn accepted_hold_is_a_fixed_spot_ahead_of_a_conflicting_lane_route() {
    let engine = SimulationEngine::new(&make_init_spec(43), &mut NullSimSink).unwrap();
    let hold_view =
        project_player_observation(&engine.state, 0, &mut PlayerMemory::default(), None).unwrap();
    let roll_view =
        project_player_observation(&engine.state, 1, &mut PlayerMemory::default(), None).unwrap();
    let rim = engine.geom.rim_xy(1.0);
    let fixed_spot = [rim.0 - 0.7, 0.6];
    let hold_roster = hold_view.own.roster;
    let roll_roster = roll_view.own.roster;
    let hold_intent = OffBallMoveIntent {
        route: OffBallRoute::Hold,
        commit_ticks: 7,
    };
    let accepted_hold = MoveCommitment::default()
        .accept(&hold_view, ObservedPlay::Continuing, false, hold_intent)
        .expect("the Hold is accepted before this arbitration tick");
    let hold_job = OffBallJob::Keep(accepted_hold);
    let roll_job = OffBallJob::Ask(OffBallRequest {
        observation: &roll_view,
        own_intent: None,
    });
    let actors = [
        Some(OffBallActor {
            roster: hold_roster,
            position_m: fixed_spot,
            job: hold_job,
        }),
        Some(OffBallActor {
            roster: roll_roster,
            position_m: [fixed_spot[0] - 3.0, fixed_spot[1]],
            job: roll_job,
        }),
        None,
        None,
        None,
    ];
    let roll = OffBallMoveIntent {
        route: OffBallRoute::RollToRim,
        commit_ticks: 7,
    };
    let resolved = plan_offball(&engine.geom, CommandSide::Home, 1, actors, |request| {
        assert_eq!(request.observation.own.roster, roll_roster);
        Some(roll)
    });

    let hold_result = resolved[0].expect("the hold proposal is retained");
    let roll_result = resolved[1].expect("the roll proposal is retained");
    assert_eq!(
        hold_result.target.xy, fixed_spot,
        "fixed Hold is not displaced"
    );
    assert_eq!(
        hold_result.proposed, None,
        "Keep is already accepted intent"
    );
    assert_eq!(
        roll_result.proposed,
        Some(roll),
        "rerouting does not rewrite intent"
    );
    assert_ne!(
        roll_result.target.xy, hold_result.target.xy,
        "the lane route must yield to the fixed spot"
    );
    assert!(
        (roll_result.target.xy[0] - hold_result.target.xy[0])
            .hypot(roll_result.target.xy[1] - hold_result.target.xy[1])
            >= 1.6,
        "the selected alternative must clear the fixed target: hold={:?} roll={:?}",
        hold_result.target.xy,
        roll_result.target.xy
    );
    assert_eq!(
        engine
            .geom
            .inbounds_nav_bounds(0.85)
            .clamp(roll_result.target.xy[0], roll_result.target.xy[1]),
        (roll_result.target.xy[0], roll_result.target.xy[1]),
        "the replacement stays in bounds"
    );
    assert!(
        !engine
            .geom
            .is_in_paint(roll_result.target.xy[0], roll_result.target.xy[1], 1.0, 0.0),
        "the fallback is a legal non-paint location for a collision reroute"
    );

    // Reverse the input slot order but keep identities and proposals. Results
    // remain attached to the same actors and fixed Hold retains its exact spot.
    let reversed = [actors[1], actors[0], None, None, None];
    let reversed_out = plan_offball(&engine.geom, CommandSide::Home, 1, reversed, |request| {
        Some(if request.observation.own.roster == hold_roster {
            hold_intent
        } else {
            roll
        })
    });
    assert_eq!(reversed_out[1], Some(hold_result));
    assert_eq!(reversed_out[0], Some(roll_result));
}
