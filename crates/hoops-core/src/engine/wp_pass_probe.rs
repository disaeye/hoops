//! Deterministic direct counterfactuals for end-of-game pass value.
use super::*;
use crate::model::VecSimSink;
use crate::tactics::{evaluate_wp_hold, EndgameWpContext};

#[path = "../../tests/common/mod.rs"]
mod common;

const TARGET_SLOT: u8 = 1;

#[derive(Debug, Clone, Copy)]
struct Case {
    score_diff: f64,
    game_ds: u32,
    shot_ds: u32,
    lane_pressure: bool,
    outlet_x: f64,
    outlet_y: f64,
    recent_pass: bool,
}

impl Default for Case {
    fn default() -> Self {
        Self {
            score_diff: 0.0,
            game_ds: 180,
            shot_ds: 150,
            lane_pressure: false,
            outlet_x: 11.0,
            outlet_y: 5.0,
            recent_pass: false,
        }
    }
}

fn engine() -> SimulationEngine {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    engine.playbook_graphs.clear();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 200, Some(100));
    for roster in 0..30usize {
        engine.state.players[roster].x_m = -12.0 + 0.4 * roster as f64;
        engine.state.players[roster].y_m = -6.0 + 0.4 * (roster % 15) as f64;
    }
    engine.state.players[0].x_m = 0.0;
    engine.state.players[0].y_m = 0.0;
    engine.state.slot_bindings[0] = [0, 1, 2, 3, 4];
    engine.state.slot_bindings[1] = [15, 16, 17, 18, 19];
    engine.state.ball.position_m = [8.0, 0.0, 1.2];
    engine
}

fn context(engine: &SimulationEngine, case: Case) -> EndgameWpContext<'_> {
    EndgameWpContext {
        delta_s: case.score_diff,
        gc_rem_10us: case.game_ds * SUB_DS_UNITS,
        sc_rem_10us: Some(case.shot_ds * SUB_DS_UNITS),
        is_deadball_restart: false,
        opp_in_bonus_on_next_foul: false,
        intentional_foul_policy: IntentionalFoulPolicy::Disabled,
        lambda_steal_per_ds: 0.0,
        lambda_foul_per_ds: 0.0,
        p_ft: 0.75,
        p_orb: 0.24,
        p_orb_ft: 0.14,
        ruleset: &engine.ruleset,
        tunables: &engine.tunables,
    }
}

/// Evaluate the pass to `TARGET_SLOT`, moving only the facts the case changes.
fn evaluate(case: Case) -> f64 {
    let mut engine = engine();
    let target_r = engine.state.team_states[0].active_lineup_slots[usize::from(TARGET_SLOT)];
    assert_ne!(target_r, ROSTER_IDX_NONE);
    engine.state.players[usize::from(target_r)].x_m = case.outlet_x;
    engine.state.players[usize::from(target_r)].y_m = case.outlet_y;
    if case.lane_pressure {
        let (hx, hy) = (engine.state.players[0].x_m, engine.state.players[0].y_m);
        engine.state.players[15].x_m = 0.5 * (hx + case.outlet_x);
        engine.state.players[15].y_m = 0.5 * (hy + case.outlet_y);
    }
    if case.recent_pass {
        engine.state.ball.last_passer_roster_idx = Some(target_r);
        engine.state.ball.last_pass_completed_tick = engine.state.sim_tick;
    }
    let handler_x = engine.state.players[0].x_m;
    let handler_y = engine.state.players[0].y_m;
    let ctx = context(&engine, case);
    engine.endgame_wp_pass_value(
        &ctx,
        0,
        1,
        TARGET_SLOT,
        handler_x,
        handler_y,
        crate::rules::attack_direction(engine.state.quarter, 0),
        false,
        &engine.teams[0].players[0],
    )
}

#[test]
fn single_factor_wp_pass_counterfactuals_distinguish_score_clock_pressure_and_outlets() {
    let base = Case::default();
    let base_value = evaluate(base);
    assert!(
        base_value.is_finite() && (0.0..=1.0).contains(&base_value),
        "baseline is a probability: {base_value}"
    );

    for (label, case) in [
        (
            "leading",
            Case {
                score_diff: 3.0,
                ..base
            },
        ),
        (
            "trailing",
            Case {
                score_diff: -3.0,
                ..base
            },
        ),
        (
            "short_game_clock",
            Case {
                game_ds: 30,
                ..base
            },
        ),
        (
            "visible_lane_pressure",
            Case {
                lane_pressure: true,
                ..base
            },
        ),
        (
            "bad_receiver_look",
            Case {
                outlet_x: 4.0,
                outlet_y: 0.5,
                ..base
            },
        ),
        (
            "recent_return_pass",
            Case {
                recent_pass: true,
                ..base
            },
        ),
    ] {
        let value = evaluate(case);
        assert!(
            value.is_finite() && (0.0..=1.0).contains(&value),
            "{label} is a probability: {value}"
        );
        assert_ne!(
            value.to_bits(),
            base_value.to_bits(),
            "single-factor case did not move: {label} (base={base_value}, case={value})"
        );
    }

    let pressured = evaluate(Case {
        lane_pressure: true,
        ..base
    });
    assert!(
        base_value > pressured,
        "a visible defender in the lane lowers the pass value: open={base_value} pressured={pressured}"
    );
    let rim_look = evaluate(Case {
        outlet_x: 12.0,
        outlet_y: 1.5,
        ..base
    });
    assert!(
        rim_look > base_value,
        "a deeper receiver look is worth more than a distant one: wing={base_value} rim={rim_look}"
    );
    let returned = evaluate(Case {
        recent_pass: true,
        ..base
    });
    assert!(
        base_value > returned,
        "a quick return pass pays an opportunity cost: forward={base_value} returned={returned}"
    );

    let expiring = evaluate(Case { shot_ds: 1, ..base });
    assert!(
        expiring < base_value,
        "a pass that cannot complete before the shot clock expires is a turnover: base={base_value} expiring={expiring}"
    );
}

#[test]
fn wp_pass_value_is_a_probability_next_to_the_hold_it_replaces() {
    let base = Case::default();
    let engine = engine();
    let ctx = context(&engine, base);
    let hold = evaluate_wp_hold(&ctx).expect("a long shot clock is still holdable");
    let pass = evaluate(base);
    assert!(
        pass.is_finite() && (0.0..=1.0).contains(&pass),
        "pass={pass}"
    );
    assert!(
        hold.is_finite() && (0.0..=1.0).contains(&hold),
        "hold={hold}"
    );
}
