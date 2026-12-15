//! Narrow fixtures for DEC-036: a perceivable stoppage ends an off-ball route.
use crate::engine::*;
use crate::execution_hooks::{self, TeamSide};
use crate::intent::OffBallRoute;
use crate::model::VecSimSink;
use crate::offball::local_spacing;
use std::sync::{Arc, Mutex};

use crate::test_common as common;

type Seen = Arc<Mutex<Vec<(u8, bool)>>>;

fn policies(seen: Seen) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::StrictOffBall, _>("record", move |request, _| {
            seen.lock().unwrap().push((
                request.observation.player.own.roster,
                request.observation.player.play_stopped,
            ));
            Ok(Some(local_spacing(request.observation)))
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    for side in [TeamSide::Home, TeamSide::Away] {
        policies
            .bind(
                side,
                execution_hooks::DecisionPointId::StrictOffBall,
                "record",
            )
            .unwrap();
    }
    policies
}

fn scene(seen: Seen) -> SimulationEngine {
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen)).unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.quarter = 2;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 450, Some(120));
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        let player = &mut engine.state.players[roster];
        player.on_court_slot = Some(slot as u8);
        player.x_m = 2.0 + slot as f64 * 2.0;
        player.y_m = -4.0 + slot as f64 * 2.0;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = if slot == 0 {
            PlayerActionState::Dribble
        } else {
            PlayerActionState::Idle
        };
        player.footwork.dribble_status = if slot == 0 {
            DribbleStatus::Dribbling
        } else {
            DribbleStatus::None
        };
    }
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        let player = &mut engine.state.players[roster];
        player.on_court_slot = Some(slot as u8);
        player.x_m = 6.0 + slot as f64 * 1.5;
        player.y_m = -6.0 + slot as f64 * 2.0;
        player.z_m = 0.0;
        player.vx_m_s = 0.0;
        player.vy_m_s = 0.0;
        player.action_state = PlayerActionState::Idle;
    }
    engine.state.ball.position_m = [
        engine.state.players[usize::from(engine.state.team_states[0].active_lineup_slots[0])].x_m,
        engine.state.players[usize::from(engine.state.team_states[0].active_lineup_slots[0])].y_m,
        1.1,
    ];
    engine.state.active_play_id[0] = engine.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.slot_bindings[0] = RoleBindings::identity();
    engine
}

/// Call the real strict window path with the plans the caller already has.
fn apply(engine: &mut SimulationEngine) {
    let mut plans = [None; 10];
    for (slot, plan) in plans.iter_mut().take(5).enumerate() {
        let roster = engine.state.team_states[0].active_lineup_slots[slot];
        let player = &engine.state.players[usize::from(roster)];
        *plan = Some((player.x_m, player.y_m, None, 0.8, false));
    }
    engine.apply_strict_offball(
        crate::engine::strict_policy::StrictOffballSlots {
            off: 0,
            enabled: [false, true, true, true, true],
            engine_owned: [false; 5],
            must_exit: &[false; 5],
        },
        None,
        &[],
        &mut plans,
    );
}

fn active_route(engine: &SimulationEngine, roster: u8) -> Option<OffBallRoute> {
    engine.intent.strict_policy.as_ref()?.actors[usize::from(roster)]
        .as_ref()?
        .movement
        .active()
        .map(|active| active.route)
}

#[test]
fn a_committed_stoppage_ends_the_route_and_resumption_reopens_it() {
    let seen: Seen = Arc::default();
    let mut engine = scene(seen.clone());
    let roster = engine.state.team_states[0].active_lineup_slots[1];
    apply(&mut engine);
    let first = engine.intent.strict_policy.as_ref().unwrap().actors[usize::from(roster)]
        .as_ref()
        .unwrap()
        .movement
        .active()
        .expect("a live route is accepted");
    assert!(first.route.is_finite());
    let asked = seen.lock().unwrap().len();

    // The referee's stoppage is committed and audible to everyone.
    engine.state.game_phase = GamePhase::FreeThrows;
    engine.state.sim_tick += 3;
    apply(&mut engine);
    assert_eq!(
        active_route(&engine, roster),
        None,
        "a committed stoppage must drop the old route"
    );
    assert_eq!(
        seen.lock().unwrap().len(),
        asked,
        "nobody is asked to move during a stoppage"
    );

    // Play resumes: the window is open again and a fresh route is accepted.
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.sim_tick += 5;
    apply(&mut engine);
    let resumed = engine.intent.strict_policy.as_ref().unwrap().actors[usize::from(roster)]
        .as_ref()
        .unwrap()
        .movement
        .active()
        .expect("a fresh route after resumption");
    assert_eq!(
        resumed.accepted_at_tick, engine.state.sim_tick,
        "the resumed route is accepted on the first live tick"
    );
    assert!(seen.lock().unwrap().len() > asked);
    assert!(
        seen.lock().unwrap().iter().all(|(_, stopped)| !*stopped),
        "a live phase is never reported as stopped"
    );
}

#[test]
fn a_pending_or_hidden_ruling_does_not_interrupt_the_route_early() {
    let seen: Seen = Arc::default();
    let mut engine = scene(seen.clone());
    let roster = engine.state.team_states[0].active_lineup_slots[1];
    apply(&mut engine);
    let before = engine.intent.strict_policy.as_ref().unwrap().actors[usize::from(roster)]
        .as_ref()
        .unwrap()
        .movement
        .active()
        .expect("a live route is accepted");
    let asked = seen.lock().unwrap().len();

    for pending in [
        GamePhase::WhistlePendingCommit,
        GamePhase::CoachChallengeReview,
    ] {
        engine.state.game_phase = pending;
        engine.state.sim_tick += 2;
        apply(&mut engine);
        assert_eq!(
            active_route(&engine, roster),
            Some(before.route),
            "{pending:?} is not a committed fact the actor may act on"
        );
        assert_eq!(
            seen.lock().unwrap().len(),
            asked,
            "{pending:?} must not reopen the window early"
        );
    }

    // An in-flight atomic action keeps the kernel's ownership for its own span;
    // once it finishes, the committed stoppage clears the pending route.
    let target = &mut engine.state.players[usize::from(roster)];
    target.action_state = PlayerActionState::Catch;
    target.action_timer_ds = 2;
    engine.state.game_phase = GamePhase::FreeThrows;
    apply(&mut engine);
    assert_eq!(
        active_route(&engine, roster),
        Some(before.route),
        "an in-flight action is not interrupted mid-span"
    );
    engine.state.players[usize::from(roster)].action_timer_ds = 0;
    engine.state.players[usize::from(roster)].action_state = PlayerActionState::Idle;
    apply(&mut engine);
    assert_eq!(
        active_route(&engine, roster),
        None,
        "the route ends once the atomic action no longer owns the player"
    );
}

fn any_route(engine: &SimulationEngine) -> bool {
    let Some(strict) = engine.intent.strict_policy.as_ref() else {
        return false;
    };
    strict
        .actors
        .iter()
        .flatten()
        .any(|actor| actor.movement.active().is_some())
}

#[test]
fn a_real_match_keeps_no_route_across_a_committed_stoppage() {
    let seen: Seen = Arc::default();
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(&spec, &mut sink, policies(seen)).unwrap();
    let mut commands = Vec::new();
    let mut stoppages = 0usize;
    let mut live_route_ticks = 0usize;
    let mut expect_cleared = false;
    for _ in 0..1500 {
        step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if expect_cleared {
            assert!(
                !any_route(&engine),
                "a stopped tick must not keep an off-ball route (tick {})",
                engine.state.sim_tick
            );
            expect_cleared = false;
        }
        if engine.state.game_phase.is_committed_stoppage() {
            stoppages += 1;
            expect_cleared = true;
        } else if any_route(&engine) {
            live_route_ticks += 1;
        }
    }
    assert!(stoppages > 0, "the match must reach a real stoppage");
    assert!(
        live_route_ticks > 0,
        "the strict path must own routes while live"
    );
}
