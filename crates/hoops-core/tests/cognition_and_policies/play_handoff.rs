use crate::common;
use common::make_init_spec_with_ruleset;
use hoops_core::rules::set_clocks_exact_ds;
use hoops_core::*;

/// Frozen live-ball geometry from the White paint-exit regression (tick 766).
fn white_766() -> (SimulationEngine, VecSimSink) {
    let spec = make_init_spec_with_ruleset(76, RuleSet::nba_default(), "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut e = SimulationEngine::new(&spec, &mut sink).unwrap();
    e.state.sim_tick = 766;
    e.state.game_phase = GamePhase::LiveBall;
    e.state.possession_side = Some(CommandSide::Away);
    e.state.ball_in_frontcourt = true;
    e.state.ball.owner_slot = Some(6);
    e.state.ball.last_team_control_side = Some(CommandSide::Away);
    e.state.ball.ball_state = BallState::Dribble;
    e.state.ball.position_m = [-12.382, -3.596, 1.079];
    e.state.play_phase_idx[1] = 0;
    e.state.play_phase_elapsed_ds[1] = 23;
    set_clocks_exact_ds(&mut e.state, 6451, Some(167));
    e.state.game_clock_running = true;
    e.state.shot_clock_running = true;
    let xy = [
        (-12.262, -2.392),
        (-12.886, -4.583),
        (-12.552, 2.999),
        (-9.020, 4.132),
        (-13.525, -2.292),
        (-10.008, -3.006),
        (-12.348, -3.874),
        (-7.738, 6.519),
        (-12.782, 4.918),
        (-13.941, -2.696),
    ];
    for (slot, (x, y)) in xy.into_iter().enumerate() {
        let r = e.state.team_states[slot / 5].active_lineup_slots[slot % 5] as usize;
        let p = &mut e.state.players[r];
        p.x_m = x;
        p.y_m = y;
    }
    let white = &mut e.state.players[16];
    white.vx_m_s = 2.5;
    white.vy_m_s = 3.6;
    white.action_state = PlayerActionState::Dribble;
    white.footwork.dribble_status = DribbleStatus::Dribbling;
    white.paint_timer_ds = 17;
    (e, sink)
}

#[test]
fn urgent_paint_exit_targets_outside_the_lane() {
    let (mut e, mut sink) = white_766();
    let white = &mut e.state.players[16];
    white.x_m = -11.1;
    white.y_m = -1.9;
    white.vx_m_s = 0.0;
    white.vy_m_s = 0.0;
    e.state.ball.position_m = [-11.1, -1.9, 1.0];
    assert!(matches!(
        e.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    let t = e.last_debug_frame.player_debug[6];
    assert!(
        !e.geom.is_in_paint(
            f64::from(t.target_x_cm) / 100.0,
            f64::from(t.target_y_cm) / 100.0,
            -1.0,
            0.0
        ),
        "{t:?}"
    );
}
