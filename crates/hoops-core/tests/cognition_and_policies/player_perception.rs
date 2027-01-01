use crate::common;
use common::make_init_spec;
use hoops_core::perception::request::{
    dispatch_contest, observed_contest, ContestIntent, PlayerTrigger,
};
use hoops_core::perception::*;
use hoops_core::*;

fn scene() -> GameState {
    let engine = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap();
    let mut state = engine.state;
    state.game_phase = GamePhase::LiveBall;
    for player in &mut state.players {
        player.x_m = 17.0;
        player.y_m = 0.0;
        player.facing_rad = 0.0;
    }
    state.players[0].x_m = 0.0;
    state.players[15].x_m = 4.0;
    state.players[16].x_m = -3.0;
    state.players[17].x_m = -1.0;
    state.ball.position_m = [2.0, 0.0, 1.0];
    state.ball.owner_slot = Some(5);
    state.ball.ball_state = BallState::Held;
    state
}

#[test]
fn contest_requests_match_byte_for_byte_for_the_same_visible_motion() {
    let mut state = scene();
    state.players[15].x_m = 2.0;
    state.players[15].action_state = PlayerActionState::PumpFake;
    let mut memory = PlayerMemory::default();
    let fake = project_player_observation(&state, 0, &mut memory, None).unwrap();
    state.players[15].action_state = PlayerActionState::ShootJumper;
    state.players[15].shot_windup_ticks = 4;
    state.players[15].pump_fake_ticks = 0;
    state.players[15].help_committed_xy = [1.0, 7.0];
    state.play_phase_idx[1] = 8;
    state.rng_sample_counters.0[1][0] = 3;
    let shot = project_player_observation(&state, 0, &mut memory, None).unwrap();

    let fake = observed_contest(&fake).unwrap();
    let shot = observed_contest(&shot).unwrap();
    assert_eq!(
        fake.trigger,
        PlayerTrigger::OpponentShotMotionObserved { opponent: 15 }
    );
    assert_eq!(
        fake.candidates(),
        &[ContestIntent::StayDown, ContestIntent::Jump]
    );
    assert_eq!(
        serde_json::to_vec(&fake).unwrap(),
        serde_json::to_vec(&shot).unwrap()
    );

    state.sim_tick += 1;
    state.players[0].facing_rad = std::f64::consts::PI;
    let hidden = project_player_observation(&state, 0, &mut memory, None).unwrap();
    assert!(matches!(hidden.players[15], Perceived::Stale { .. }));
    assert!(observed_contest(&hidden).is_none());
}

#[test]
fn contest_dispatch_never_retries_or_returns_an_execution_reason() {
    let mut state = scene();
    state.players[15].x_m = 2.0;
    state.players[15].action_state = PlayerActionState::PumpFake;
    let mut memory = PlayerMemory::default();
    let view = project_player_observation(&state, 0, &mut memory, None).unwrap();
    let request = observed_contest(&view).unwrap();
    for allowed in [true, false] {
        let mut calls = 0;
        let mut executed = 0;
        let () = dispatch_contest(
            &request,
            |_| {
                calls += 1;
                Some(ContestIntent::Jump)
            },
            |_| {
                executed += 1;
                allowed.then_some(()).ok_or("authoritative rejection")
            },
        );
        assert_eq!((calls, executed), (1, 1));
    }
    state.players[0].z_m = 0.3;
    let view = project_player_observation(&state, 0, &mut memory, None).unwrap();
    let request = observed_contest(&view).unwrap();
    assert_eq!(request.candidates(), &[ContestIntent::StayDown]);
    dispatch_contest(
        &request,
        |_| Some(ContestIntent::Jump),
        |_| panic!("jump wasn't offered"),
    );
}

#[test]
fn sight_checks_range_heading_and_a_small_near_field() {
    let mut state = scene();
    let mut memory = PlayerMemory::default();
    let view = project_player_observation(&state, 0, &mut memory, None).unwrap();
    assert!(matches!(
        view.players[15],
        Perceived::Current {
            source: CueSource::Sight,
            ..
        }
    ));
    assert_eq!(view.players[16], Perceived::Unknown);
    assert!(view.players[17].current().is_some());
    assert_eq!(view.players[1], Perceived::Unknown);
    assert_eq!(view.ball.current().unwrap().holder, Some(15));

    state.sim_tick += 1;
    state.players[0].facing_rad = std::f64::consts::PI;
    let view = project_player_observation(&state, 0, &mut memory, None).unwrap();
    assert!(view.players[16].current().is_some());
    assert!(matches!(view.players[15], Perceived::Stale { .. }));
    assert!(matches!(view.ball, Perceived::Stale { .. }));

    state.ball.owner_slot = Some(0);
    let view = project_player_observation(&state, 0, &mut memory, None).unwrap();
    assert!(
        matches!(view.ball, Perceived::Current { source: CueSource::OwnTouch, value } if value.holder == Some(0))
    );
}

#[test]
fn occluded_updates_do_not_refresh_memory_or_cross_between_observers() {
    let mut state = scene();
    let mut memory = PlayerMemory::default();
    let first = state.sim_tick;
    let value = *project_player_observation(&state, 0, &mut memory, None)
        .unwrap()
        .players[15]
        .current()
        .unwrap();
    state.players[15].x_m = -5.0;
    state.players[15].vx_m_s = 4.0;
    state.sim_tick += MEMORY_TICKS;
    let snapshot = serde_json::to_vec(&memory).unwrap();
    let mut persisted = serde_json::from_slice(&snapshot).unwrap();
    let stale = project_player_observation(&state, 0, &mut persisted, None).unwrap();
    assert_eq!(
        stale.players[15],
        Perceived::Stale {
            seen_at: first,
            value
        }
    );
    assert_eq!(
        stale,
        project_player_observation(&state, 0, &mut memory, None).unwrap()
    );
    state.sim_tick += 1;
    assert_eq!(
        project_player_observation(&state, 0, &mut memory, None)
            .unwrap()
            .players[15],
        Perceived::Unknown
    );

    state.players[15].x_m = 4.0;
    project_player_observation(&state, 0, &mut memory, None).unwrap();
    assert_eq!(
        project_player_observation(&state, 1, &mut memory, None)
            .unwrap()
            .players[15],
        Perceived::Unknown
    );
}

#[test]
fn observation_does_not_expose_private_plans_or_internal_motion_tags() {
    let mut state = scene();
    let command = CoachInstruction {
        recipient: 0,
        sent_tick: state.sim_tick,
        expires_at_tick: state.sim_tick + 2,
        role: AssignedRole::Space {
            anchor_m: [4.0, 3.0],
        },
    };
    state.players[15].action_state = PlayerActionState::PumpFake;
    let view = |state: &GameState| {
        project_player_observation(state, 0, &mut PlayerMemory::default(), Some(command)).unwrap()
    };
    let original = view(&state);
    assert_eq!(original.instruction, Some(command));
    assert_eq!(
        original.players[15].current().unwrap().body,
        BodyCue::ShotMotion
    );
    state.players[15].action_state = PlayerActionState::ShootJumper;
    state.players[15].shot_windup_ticks = 3;
    state.players[15].burst_energy = 11.0;
    state.players[15].help_committed_xy = [-3.0, 4.0];
    state.players[1].offball_cut_kind = 4;
    state.play_phase_idx[1] = 8;
    state.rng_sample_counters.0[0][0] += 1;
    assert_eq!(view(&state), original);

    let view = |instruction| {
        project_player_observation(&state, 0, &mut PlayerMemory::default(), Some(instruction))
            .unwrap()
    };
    assert_eq!(
        view(CoachInstruction {
            recipient: 1,
            ..command
        })
        .instruction,
        None
    );
    assert_eq!(
        view(CoachInstruction {
            sent_tick: state.sim_tick + 1,
            ..command
        })
        .instruction,
        None
    );
    assert_eq!(
        view(CoachInstruction {
            expires_at_tick: state.sim_tick,
            ..command
        })
        .instruction,
        None
    );
}
