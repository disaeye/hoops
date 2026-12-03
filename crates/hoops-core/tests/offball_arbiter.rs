mod common;

use common::make_init_spec;
use hoops_core::intent::{OffBallMoveIntent, OffBallRoute};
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
        plan_offball(&engine.geom, CommandSide::Home, inputs, |request| {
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
    let out = plan_offball(&engine.geom, CommandSide::Home, actors, |_| {
        Some(OffBallMoveIntent {
            route: OffBallRoute::CustomSpot {
                anchor_m: target.xy,
            },
            commit_ticks: 5,
        })
    });
    assert_eq!(out[0].unwrap().target, target);
    assert_ne!(out[1].unwrap().target.xy, target.xy);
    let out = plan_offball(&engine.geom, CommandSide::Home, actors, |_| {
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
