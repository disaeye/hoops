use crate::common;
use hoops_core::{
    config_ir::AttrIdx,
    enums::{
        BallState, CommandSide, CourtSideLine, GamePhase, InboundSpot, PassKind, PlayerActionState,
    },
    events::GameRecordEventPayload,
    model::GRAVITY_M_S2,
    physics::pass,
    state::{CourtSlot, InboundContext, PassFlightContext},
    SimulationEngine, StepStatus,
};

#[test]
fn inbound_pass_uses_locked_gravity_trajectory_and_allows_interception() {
    let spec = common::make_init_spec(42);
    let mut sink = hoops_core::VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();

    // Put engine directly into Stage 2 (InboundPassFlight) with a locked target
    // and place an away defender right inside the inbound passing lane facing the ball.
    eng.state.game_phase = GamePhase::InboundSetup;
    eng.state.quarter = 1;
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.inbound_sub_stage = 2;
    eng.state.inbound_stage_ticks = 0;
    eng.state.inbound_pass_start_m = [-14.45, 0.0, 1.45];
    eng.state.inbound_pass_target_m = [-10.0, 0.0, 1.25];
    eng.state.ball.position_m = eng.state.inbound_pass_start_m;
    eng.state.ball.ball_state = BallState::PassFlight;
    eng.state.ball.owner_slot = None;
    eng.state.inbound_context = Some(InboundContext {
        side: CommandSide::Home,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: true,
        stop_clock_until_touch: false,
        inbound_ball_at_disposal: true,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 10,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(240),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: true,
        post_made_last_ft: false,
    });

    // Move receiver slightly away from locked target to verify ball does NOT magically home to receiver
    let pg_r = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    eng.state.players[pg_r].x_m = -9.5;
    eng.state.players[pg_r].y_m = 3.0;
    eng.state.players[pg_r].vx_m_s = 0.0;
    eng.state.players[pg_r].vy_m_s = 0.0;

    // Place away defender directly in the inbound lane facing the inbounder
    let def_r = usize::from(eng.state.team_states[1].active_lineup_slots[0]);
    eng.state.players[def_r].x_m = -12.2;
    eng.state.players[def_r].y_m = 0.0;
    eng.state.players[def_r].z_m = 0.0;
    eng.state.players[def_r].facing_rad = core::f64::consts::PI;
    eng.teams[1].players[def_r % 15].attributes[AttrIdx::Steal] = 99;
    eng.teams[1].players[def_r % 15].attributes[AttrIdx::PerimeterDefense] = 99;

    let saved_inb_ctx = eng.state.inbound_context;
    let locked_target = eng.state.inbound_pass_target_m;
    let mut saw_inflight_straight = false;
    for _ in 0..3 {
        let _ = eng.step(&mut sink);
        assert_eq!(eng.state.inbound_pass_target_m, locked_target);
        if eng.state.ball.ball_state == BallState::PassFlight {
            assert!(
                eng.state.ball.position_m[1].abs() < 1.0e-6,
                "inbound pass must follow locked gravity trajectory, never homing to receiver y=3.0 (got y={})",
                eng.state.ball.position_m[1]
            );
            saw_inflight_straight = true;
        }
    }
    assert!(
        saw_inflight_straight,
        "must observe at least one in-flight inbound tick"
    );

    // Across multiple seeds with a defender fronting the inbound corridor, real interception must occur
    let mut any_intercepted = false;
    for seed in 1..=25u64 {
        let spec2 = common::make_init_spec(seed);
        let mut sink2 = hoops_core::VecSimSink::default();
        let mut e2 = SimulationEngine::new(&spec2, &mut sink2).unwrap();
        e2.state.game_phase = GamePhase::InboundSetup;
        e2.state.quarter = 1;
        e2.state.possession_side = Some(CommandSide::Home);
        e2.state.inbound_sub_stage = 2;
        e2.state.inbound_stage_ticks = 0;
        e2.state.inbound_pass_start_m = [-14.45, 0.0, 1.45];
        e2.state.inbound_pass_target_m = [-9.5, 0.0, 1.25];
        e2.state.ball.position_m = e2.state.inbound_pass_start_m;
        e2.state.ball.ball_state = BallState::PassFlight;
        e2.state.ball.owner_slot = None;
        e2.state.inbound_context = saved_inb_ctx;
        let dr = usize::from(e2.state.team_states[1].active_lineup_slots[0]);
        e2.state.players[dr].x_m = -13.5;
        e2.state.players[dr].y_m = 0.0;
        e2.state.players[dr].z_m = 0.0;
        e2.state.players[dr].facing_rad = core::f64::consts::PI;
        e2.teams[1].players[dr % 15].attributes[AttrIdx::Steal] = 99;
        e2.teams[1].players[dr % 15].attributes[AttrIdx::PerimeterDefense] = 99;
        for _ in 0..4 {
            let _ = e2.step(&mut sink2);
            if sink2
                .events
                .iter()
                .any(|e| matches!(e.payload, GameRecordEventPayload::PassIntercepted { .. }))
            {
                assert_ne!(e2.state.game_phase, GamePhase::InboundSetup);
                any_intercepted = true;
                break;
            }
        }
        if any_intercepted {
            break;
        }
    }
    assert!(
        any_intercepted,
        "defender fronting the inbound passing lane must be able to intercept/deflect"
    );
}

#[test]
fn receiver_active_meet_pass_enables_early_catch_and_gravity_arc_is_exact() {
    let start = [0.0, 0.0, 1.4];
    let target = [9.0, 0.0, 1.35];
    let lob_ticks = pass::lob_flight_ticks(start, target);
    let dur = f64::from(lob_ticks) * 0.1;
    let v0 = pass::velocity(pass::LOB, start, target, 0.1, dur);
    let v1 = pass::velocity(pass::LOB, start, target, 0.9, dur);
    let az = (v1[2] - v0[2]) / (0.8 * dur);
    assert!(
        (az + GRAVITY_M_S2).abs() < 1.0e-9,
        "lob pass must obey exact Newtonian gravity"
    );

    // Live pass early catch: receiver stepped 1.4m ahead of target along the pass line
    let spec = common::make_init_spec(77);
    let mut sink = hoops_core::VecSimSink::default();
    let mut eng = SimulationEngine::new(&spec, &mut sink).unwrap();
    eng.state.game_phase = GamePhase::LiveBall;
    eng.state.quarter = 1;
    eng.state.possession_side = Some(CommandSide::Home);
    eng.state.ball_in_frontcourt = true;
    eng.state.game_clock_running = true;
    eng.state.shot_clock_running = true;

    let passer_r = usize::from(eng.state.team_states[0].active_lineup_slots[0]);
    let recv_r = usize::from(eng.state.team_states[0].active_lineup_slots[1]);
    eng.state.players[passer_r].x_m = 4.0;
    eng.state.players[passer_r].y_m = 0.0;
    // Receiver stepped forward to x=9.5 to meet a pass aimed at x=11.0
    eng.state.players[recv_r].x_m = 7.8;
    eng.state.players[recv_r].y_m = 0.0;
    eng.state.players[recv_r].z_m = 0.0;
    eng.state.players[recv_r].vx_m_s = 0.0;
    eng.state.players[recv_r].vy_m_s = 0.0;
    eng.state.players[recv_r].action_state = PlayerActionState::Jog;
    eng.teams[0].players[recv_r % 15].attributes[AttrIdx::HandsCatch] = 99;
    // Place one defender pressuring behind the target spot (forcing active meet-the-pass),
    // and move other defenders away from the lane.
    for p in 0..5 {
        let dr = usize::from(eng.state.team_states[1].active_lineup_slots[p]);
        if p == 0 {
            eng.state.players[dr].x_m = 10.6;
            eng.state.players[dr].y_m = 0.8;
        } else {
            eng.state.players[dr].x_m = -5.0;
            eng.state.players[dr].y_m = -5.0 + p as f64;
        }
    }

    eng.state.ball.position_m = [4.0, 0.0, 1.4];
    eng.state.ball.owner_slot = None;
    eng.state.ball.ball_state = BallState::PassFlight;
    eng.state.ball.pass_ctx = Some(PassFlightContext {
        passer_slot: CourtSlot::new_checked(0),
        target_slot: CourtSlot::new_checked(1),
        pass_kind: PassKind::Chest as u8,
        is_extra_pass: false,
        ticks_elapsed: 0,
        total_flight_ticks: 8,
        start_pos_m: [4.0, 0.0, 1.4],
        target_pos_m: [11.0, 0.0, 1.35],
        intercepted_by: None,
        will_bobble: false,
    });

    let mut caught_tick = None;
    for tick in 1..=8 {
        assert!(matches!(
            eng.step(&mut sink),
            StepStatus::TickCompleted { .. }
        ));
        if eng.state.ball.owner_slot == Some(1) {
            caught_tick = Some(tick);
            break;
        }
    }
    assert!(
        caught_tick.is_some_and(|t| t < 8),
        "receiver stepping out to meet the pass must catch it early (got {caught_tick:?})"
    );
}
