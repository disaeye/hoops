mod common;

use common::make_init_spec;
use hoops_core::execution_hooks::{
    Contest, DecisionPoint, DefenseTarget, MatchPolicies, MovementChoice, OnBallAction,
    OnBallMovement, PolicyRegistry, Reaction, ShotCue, TeamSide,
};
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::tactics::CandidateAction;
use hoops_core::*;

fn scene(policies: MatchPolicies) -> SimulationEngine {
    let mut spec = make_init_spec(42);
    // Leave room for the defender's pre-decision movement in this fixture.
    spec.tunables.physics.shot_windup_params[3] = 2.0;
    let mut e = SimulationEngine::new_with_policies(&spec, &mut NullSimSink, policies).unwrap();
    e.state.game_phase = GamePhase::LiveBall;
    e.state.possession_side = Some(CommandSide::Home);
    e.state.ball_in_frontcourt = true;
    e.state.ball.last_team_control_side = Some(CommandSide::Home);
    e.state.ball.owner_slot = Some(0);
    e.state.ball.ball_state = BallState::Held;
    e.state.ball.position_m = [6.5, 0.0, 1.22];
    e.state.game_clock_running = true;
    e.state.shot_clock_running = true;
    set_clocks_exact_ds(&mut e.state, 4800, Some(120));
    for (slot, (x, y)) in [
        (6.5, 0.0),
        (6.0, -4.0),
        (8.0, 4.9),
        (10.0, 6.0),
        (10.4, -6.0),
        (7.65, 0.0),
        (3.2, -2.0),
        (5.5, 4.8),
        (7.0, 6.4),
        (7.5, -5.6),
    ]
    .into_iter()
    .enumerate()
    {
        let p = &mut e.state.players[(slot / 5) * 15 + slot % 5];
        p.x_m = x;
        p.y_m = y;
        p.facing_rad = if slot == 5 {
            core::f64::consts::PI
        } else {
            0.0
        };
    }
    e.state.players[0].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    e.state.players[0].feet_set_ticks = 6;
    e
}

#[test]
fn movement_policy_cannot_request_a_defensive_jump() {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<DefenseTarget, _>("jump", |req, _| {
            assert_eq!(req.observation.side, TeamSide::Away);
            Ok(Some(MovementChoice {
                target_m: req.observation.position_m,
                tempo: 0.8,
                action: Some(PlayerActionState::ContestJump),
                cut: None,
            }))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Away, DefenseTarget::ID, "jump")
        .unwrap();
    let mut e = scene(policies);
    e.state.players[0].feet_set_ticks = 0;
    step_with_batch_ai(&mut e, &mut NullSimSink, &mut Vec::new());
    assert_eq!(e.first_policy_rejection().unwrap().point, DefenseTarget::ID);
    assert!(e.state.players[15..20]
        .iter()
        .all(|p| p.action_state != PlayerActionState::ContestJump));
}

#[test]
fn fake_and_real_shot_use_the_same_motion_cue_and_release_can_be_declined() {
    use std::sync::{Arc, Mutex};
    for action in [CandidateAction::PumpFake, CandidateAction::Shoot] {
        let cues = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&cues);
        let mut registry = PolicyRegistry::default();
        registry
            .register::<OnBallAction, _>("shoot", move |req, _| {
                assert!(
                    req.candidates.contains(&action),
                    "{action:?} not available at {:?}: {:?}",
                    req.observation.player.position_m,
                    req.candidates
                );
                Ok(Some(action))
            })
            .unwrap();
        registry
            .register::<Contest, _>("stay", move |req, _| {
                assert_eq!(req.observation.0.side, TeamSide::Away);
                recorded.lock().unwrap().push(req.observation.1);
                Ok(Some(Reaction::StayDown))
            })
            .unwrap();
        registry
            .register::<OnBallMovement, _>("fixed", |req, _| {
                Ok(Some(MovementChoice {
                    target_m: req.observation.position_m,
                    tempo: 0.0,
                    action: None,
                    cut: None,
                }))
            })
            .unwrap();
        registry
            .register::<DefenseTarget, _>("fixed", |req, _| {
                Ok(Some(MovementChoice {
                    target_m: req.observation.position_m,
                    tempo: 0.0,
                    action: None,
                    cut: None,
                }))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, OnBallMovement::ID, "fixed")
            .unwrap();
        policies
            .bind(TeamSide::Away, DefenseTarget::ID, "fixed")
            .unwrap();
        policies
            .bind(TeamSide::Home, OnBallAction::ID, "shoot")
            .unwrap();
        policies.bind(TeamSide::Away, Contest::ID, "stay").unwrap();
        let mut e = scene(policies);
        let mut sink = NullSimSink;
        let mut cmds = Vec::new();
        step_with_batch_ai(&mut e, &mut sink, &mut cmds);
        assert_eq!(*cues.lock().unwrap(), [ShotCue::MotionObserved]);
        if action == CandidateAction::Shoot {
            for _ in 0..8 {
                if cues.lock().unwrap().contains(&ShotCue::Released) {
                    break;
                }
                step_with_batch_ai(&mut e, &mut sink, &mut cmds);
            }
            assert!(cues.lock().unwrap().contains(&ShotCue::Released));
        }
        assert!(e.state.players[15..20]
            .iter()
            .all(|p| p.action_state != PlayerActionState::ContestJump));
    }
}

#[test]
fn strict_shot_motion_uses_local_request_for_both_windup_and_fake() {
    use hoops_core::execution_hooks::StrictShotMotion;
    use hoops_core::perception::request::{ContestIntent, PlayerTrigger};
    use std::sync::{Arc, Mutex};

    for action in [CandidateAction::PumpFake, CandidateAction::Shoot] {
        let cues = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&cues);
        let mut registry = PolicyRegistry::default();
        registry
            .register::<OnBallAction, _>("start", move |req, _| {
                assert!(req.candidates.contains(&action));
                Ok(Some(action))
            })
            .unwrap();
        registry
            .register::<OnBallMovement, _>("fixed", |req, _| {
                Ok(Some(MovementChoice {
                    target_m: req.observation.position_m,
                    tempo: 0.0,
                    action: None,
                    cut: None,
                }))
            })
            .unwrap();
        registry
            .register::<DefenseTarget, _>("fixed", |req, _| {
                Ok(Some(MovementChoice {
                    target_m: req.observation.position_m,
                    tempo: 0.0,
                    action: None,
                    cut: None,
                }))
            })
            .unwrap();
        registry
            .register::<StrictShotMotion, _>("local", move |req, _| {
                assert_eq!(req.observation.player.own.roster, 15);
                recorded
                    .lock()
                    .unwrap()
                    .push((req.observation.trigger, req.candidates.to_vec()));
                Ok(Some(ContestIntent::StayDown))
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Home, OnBallAction::ID, "start")
            .unwrap();
        policies
            .bind(TeamSide::Home, OnBallMovement::ID, "fixed")
            .unwrap();
        policies
            .bind(TeamSide::Away, DefenseTarget::ID, "fixed")
            .unwrap();
        policies
            .bind(TeamSide::Away, StrictShotMotion::ID, "local")
            .unwrap();
        let mut e = scene(policies);
        step_with_batch_ai(&mut e, &mut NullSimSink, &mut Vec::new());
        assert_eq!(
            *cues.lock().unwrap(),
            [(
                PlayerTrigger::OpponentShotMotionObserved { opponent: 0 },
                vec![ContestIntent::StayDown, ContestIntent::Jump]
            )]
        );
        assert_ne!(
            e.state.players[15].action_state,
            PlayerActionState::ContestJump
        );
    }
}

#[test]
fn in_flight_contest_can_be_declined_without_changing_the_shot_control_path() {
    let mut registry = PolicyRegistry::default();
    registry
        .register::<Contest, _>("stay", |req, _| {
            assert_eq!(req.observation.1, ShotCue::InFlight);
            Ok(Some(Reaction::StayDown))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies.bind(TeamSide::Away, Contest::ID, "stay").unwrap();
    for (policy, expect_jump) in [(MatchPolicies::default(), true), (policies, false)] {
        let mut e = scene(policy);
        let (x, y) = e.geom.rim_xy(1.0);
        e.state.game_phase = GamePhase::ShotInFlight;
        e.state.sim_tick = 3;
        e.state.ball.owner_slot = None;
        e.state.ball.ball_state = BallState::ShotFlight;
        e.state.ball.position_m = [x - 2.0, y, 2.8];
        e.state.ball.velocity_m_s = [3.0, 0.0, 0.5];
        e.state.players[15].x_m = x - 2.7;
        e.state.ball.shot_ctx = Some(ShotContext {
            shot_id: 1,
            shooter_roster_idx: 0,
            assist_roster_idx: None,
            blocker_roster_idx: None,
            shot_value: 2,
            ground_truth_is_three_pointer: false,
            release_zone: 2,
            release_x_mm: 0,
            release_y_mm: 0,
            intended_outcome: IntendedOutcomeClass::Airball,
            release_tick: 0,
            release_game_clock_ds: 4800,
            whistle_tick: None,
            whistle_game_clock_ds: None,
            deferred_foul_call: None,
            flight_resolved_tick: None,
            basket_scored_tick: None,
            rim_touched: false,
            backboard_contact: BackboardContact::None,
            released_before_shot_clock_zero: true,
        });
        step_with_batch_ai(&mut e, &mut NullSimSink, &mut Vec::new());
        assert_eq!(
            e.state.players[15].action_state == PlayerActionState::ContestJump,
            expect_jump
        );
    }
}
