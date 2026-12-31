//! G2 paired A/B counterfactual, determinism & compatibility tests for Phase 2:
//! 1v1 Offense-Defense Duel (drive arrival-time advantage ΔT, defensive braking/overshoot
//! & recovery, t_release shot window projection, and pump fake / closeout duel).

use crate::common;
use hoops_core::config_ir::AttrIdx;
use hoops_core::execution_hooks::MatchPolicies;
use hoops_core::intent_state::PlayStatus;
use hoops_core::{
    step_with_batch_ai, BallState, CommandSide, DribbleStatus, GamePhase, MatchInitSpecV2,
    NullSimSink, PlayerActionState, SimulationEngine, StateHashMode, VecSimSink,
};

fn build_1v1_halfcourt_engine(
    seed: u64,
    policies: Option<MatchPolicies>,
) -> (MatchInitSpecV2, SimulationEngine) {
    let mut spec = common::make_init_spec(seed);
    spec.state_hash_mode = StateHashMode::PerTickRolling;
    // Give slot 0 ball handler crisp shooting/handling attributes so 1v1 duel reads are clear.
    let p0 = &mut spec.home_team.players[0];
    p0.attributes[AttrIdx::ThreePoint] = 90;
    p0.attributes[AttrIdx::MidRange] = 88;
    p0.attributes[AttrIdx::BallHandle] = 88;
    p0.attributes[AttrIdx::TopSpeed] = 88;
    p0.attributes[AttrIdx::Acceleration] = 88;
    p0.attributes[AttrIdx::ShotSelectionIq] = 86;

    let mut sink = NullSimSink;
    let mut engine = match policies {
        Some(p) => SimulationEngine::new_with_policies(&spec, &mut sink, p).unwrap(),
        None => SimulationEngine::new(&spec, &mut sink).unwrap(),
    };
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    engine.state.quarter = 1;
    engine.state.q1_game_clock_ever_started = true;
    // 10.0s on shot clock: avoids early-clock suppression while keeping normal decision dynamics.
    hoops_core::rules::set_clocks_exact_ds(&mut engine.state, 6000, Some(100));
    engine.state.transition_window_ds[0] = 0;
    engine.intent.play_status[0] = PlayStatus::Completed;

    // Q1 Home attacks +x (rim at +12.7m). Place teammates wide so primary 1v1 duel is isolated.
    let off_pos = [
        (5.5, 0.0),
        (9.5, -6.5),
        (9.5, 6.5),
        (11.8, -6.8),
        (11.8, 6.8),
    ];
    let def_pos = [
        (7.2, 0.0),
        (10.0, -6.0),
        (10.0, 6.0),
        (12.0, -6.2),
        (12.0, 6.2),
    ];
    for (slot, (x, y)) in off_pos.into_iter().enumerate() {
        let r = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        engine.state.players[r].x_m = x;
        engine.state.players[r].y_m = y;
        engine.state.players[r].vx_m_s = 0.0;
        engine.state.players[r].vy_m_s = 0.0;
        engine.state.players[r].facing_rad = 0.0;
    }
    for (slot, (x, y)) in def_pos.into_iter().enumerate() {
        let r = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[r].x_m = x;
        engine.state.players[r].y_m = y;
        engine.state.players[r].vx_m_s = 0.0;
        engine.state.players[r].vy_m_s = 0.0;
        engine.state.players[r].facing_rad = std::f64::consts::PI;
    }

    let handler_r = usize::from(engine.state.team_states[0].active_lineup_slots[0]);
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.position_m = [5.5, 0.0, 1.1];
    engine.state.players[handler_r].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    engine.state.players[handler_r].action_state = PlayerActionState::Idle;
    engine.state.players[handler_r].feet_set_ticks = 4;

    (spec, engine)
}

/// Counterfactual 2: High-speed closeout encountering drive/reversal produces genuine L1
/// braking overshoot displacement and `contact_recovery_ticks` lag vs steady low-speed slide,
/// while an off-ball offensive cutter executing a sharp cut/reversal is NOT polluted with
/// `contact_recovery_ticks` (negative control).
#[test]
fn counterfactual_2_high_speed_closeout_braking_overshoot_vs_steady_lateral_slide() {
    let (_, mut eng_fast) = build_1v1_halfcourt_engine(77, None);
    let (_, mut eng_steady) = build_1v1_halfcourt_engine(77, None);

    let handler_r = usize::from(eng_fast.state.team_states[0].active_lineup_slots[0]);
    let cutter_r = usize::from(eng_fast.state.team_states[0].active_lineup_slots[1]);
    let def_r = usize::from(eng_fast.state.team_states[1].active_lineup_slots[0]);

    // Both handlers actively driving toward the rim (+x, +y).
    // Off-ball cutter (slot 1) sprints sharply in -x while its play target pulls opposite,
    // exercising `steer_player_velocity` reversal path as a negative control.
    for eng in [&mut eng_fast, &mut eng_steady] {
        eng.state.players[handler_r].action_state = PlayerActionState::Drive;
        eng.state.players[handler_r].action_timer_ds = 8;
        eng.state.players[handler_r].footwork.dribble_status = DribbleStatus::Dribbling;
        eng.state.players[handler_r].vx_m_s = 3.5;
        eng.state.players[handler_r].vy_m_s = 1.2;
        eng.state.active_drive_corridor = 0;

        eng.state.players[cutter_r].x_m = 8.0;
        eng.state.players[cutter_r].y_m = -4.5;
        eng.state.players[cutter_r].vx_m_s = -4.6;
        eng.state.players[cutter_r].vy_m_s = 0.0;
        eng.state.players[cutter_r].contact_recovery_ticks = 0;

        eng.state.players[def_r].x_m = 7.3;
        eng.state.players[def_r].y_m = 0.0;
        eng.state.players[def_r].facing_rad = std::f64::consts::PI;
    }

    // Fast closeout: sprinting toward handler at -5.0 m/s.
    eng_fast.state.players[def_r].vx_m_s = -5.0;
    eng_fast.state.players[def_r].vy_m_s = 0.0;
    eng_fast.state.players[def_r].action_state = PlayerActionState::Closeout;

    // Steady low-speed guard: balanced stance, low speed.
    eng_steady.state.players[def_r].vx_m_s = 0.0;
    eng_steady.state.players[def_r].vy_m_s = 1.0;
    eng_steady.state.players[def_r].action_state = PlayerActionState::Idle;

    let mut sink_f = VecSimSink::default();
    let mut sink_s = VecSimSink::default();
    let mut cmds = Vec::new();
    let mut min_x_fast = f64::INFINITY;
    let mut min_x_steady = f64::INFINITY;
    let mut max_rec_fast = 0u8;
    let mut max_rec_steady = 0u8;
    let mut max_cutter_rec = 0u8;

    for _ in 0..6 {
        let _ = step_with_batch_ai(&mut eng_fast, &mut sink_f, &mut cmds);
        let _ = step_with_batch_ai(&mut eng_steady, &mut sink_s, &mut cmds);
        let pf = &eng_fast.state.players[def_r];
        let ps = &eng_steady.state.players[def_r];
        min_x_fast = min_x_fast.min(pf.x_m);
        min_x_steady = min_x_steady.min(ps.x_m);
        max_rec_fast = max_rec_fast.max(pf.contact_recovery_ticks);
        max_rec_steady = max_rec_steady.max(ps.contact_recovery_ticks);
        max_cutter_rec = max_cutter_rec
            .max(eng_fast.state.players[cutter_r].contact_recovery_ticks)
            .max(eng_steady.state.players[cutter_r].contact_recovery_ticks);
    }

    let overshoot_fast = (7.3 - min_x_fast).max(0.0);
    let overshoot_steady = (7.3 - min_x_steady).max(0.0);
    assert!(
        overshoot_fast > overshoot_steady,
        "high-speed closeout must produce real braking overshoot: fast={overshoot_fast:.2}m vs steady={overshoot_steady:.2}m"
    );
    assert!(
        max_rec_fast >= 2 && max_rec_fast > max_rec_steady,
        "high-speed closeout must incur recovery delay: fast_rec={max_rec_fast} vs steady_rec={max_rec_steady}"
    );
    assert_eq!(
        max_cutter_rec, 0,
        "off-ball offensive cutter reversal must NOT be polluted with contact_recovery_ticks: got {max_cutter_rec}"
    );
}
