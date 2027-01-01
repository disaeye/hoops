use crate::common;
use common::make_init_spec;
use hoops_core::*;

fn release(
    reach_cm: f64,
    distance: f64,
    y: f64,
    dunk: u8,
    lift: f64,
) -> (SimulationEngine, VecSimSink) {
    let mut spec = make_init_spec(42);
    let p = &mut spec.home_team.players[0];
    p.physical.standing_reach_cm = reach_cm;
    p.attributes[AttrIdx::Dunk] = dunk;
    let mut sink = VecSimSink::default();
    let mut e = SimulationEngine::new(&spec, &mut sink).unwrap();
    e.state.game_phase = GamePhase::LiveBall;
    e.state.possession_side = Some(CommandSide::Home);
    e.state.ball.last_team_control_side = Some(CommandSide::Home);
    e.state.ball_in_frontcourt = true;
    e.state.ball.owner_slot = Some(0);
    e.state.ball.ball_state = BallState::Held;
    e.state.ball.pending_release = Some(PendingShotRelease {
        shooter_roster_idx: 0,
        is_catch_and_shoot: false,
        deferred_foul: None,
    });
    let rim = e.geom.rim_xy(1.0);
    for side in 0..2 {
        for i in 0..5 {
            let r = usize::from(e.state.team_states[side].active_lineup_slots[i]);
            let p = &mut e.state.players[r];
            p.x_m = 2.0 + side as f64 * 4.0;
            p.y_m = i as f64 * 2.5 - 5.0;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
        }
    }
    let p = &mut e.state.players[0];
    p.x_m = rim.0 - distance;
    p.y_m = y;
    p.z_m = lift;
    p.vz_m_s = 0.50;
    p.facing_rad = libm::atan2(-y, distance);
    p.footwork.dribble_status = DribbleStatus::AirborneWithBall;
    p.shot_windup_ticks = 1;
    p.action_state = if dunk >= 75 {
        PlayerActionState::Dunk
    } else {
        PlayerActionState::Layup
    };
    e.state.ball.position_m = [p.x_m, p.y_m, reach_cm * 0.01 + lift];
    e.state.game_clock_running = true;
    e.state.shot_clock_running = true;
    hoops_core::rules::set_clocks_exact_ds(&mut e.state, 1000, Some(100));
    assert!(matches!(
        e.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    assert!(
        e.state.ball.shot_ctx.is_some(),
        "{} {:?}",
        e.state.sim_tick,
        sink.events
    );
    (e, sink)
}

#[test]
fn dunk_requires_the_ball_to_be_physically_above_and_close_to_the_rim() {
    let (low, _) = release(235.0, 0.7, 0.25, 95, 0.27);
    assert_ne!(
        low.state.players[0].action_state,
        PlayerActionState::Dunk,
        "legacy rated dunk released at {} m with rim at {} m",
        low.state.ball.position_m[2],
        low.geom.rim_height_m
    );
    let (far, _) = release(292.0, 1.08, 0.18, 95, 0.55);
    assert_ne!(far.state.players[0].action_state, PlayerActionState::Dunk);
    let (valid, _) = release(292.0, 0.53, 0.27, 95, 0.55);
    assert_eq!(valid.state.players[0].action_state, PlayerActionState::Dunk);
    assert!(valid.state.ball.position_m[2] > valid.geom.rim_height_m + BALL_RADIUS_M);
    assert!(
        valid.state.ball.velocity_m_s[2] <= 0.0,
        "dunk must not launch another high arc"
    );
}
