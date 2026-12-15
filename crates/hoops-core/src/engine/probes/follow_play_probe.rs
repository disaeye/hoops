//! Narrow fixtures for the active object and interruption rules of FollowPlay.
use crate::engine::*;
use crate::execution_hooks::{DecisionPoint, TeamSide};
use crate::model::VecSimSink;
use std::sync::Arc;

use crate::test_common as common;

fn follow_play_spec() -> MatchInitSpecV2 {
    let mut spec = common::make_init_spec(42);
    for action in &mut spec.playbooks[0].phases[0].actions[..4] {
        action.0 = PlayActionKindV2::SpaceAnchor as u8;
    }
    spec.playbooks[0].phases[0].actions[4] =
        (PlayActionKindV2::DribbleHold as u8, 4, 0, 0, 0.0, 0.0, 0.9);
    spec
}

fn live_engine() -> SimulationEngine {
    let spec = follow_play_spec();
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    // Keep this fixture on the legacy playbook path so its explicit action mutations
    // are the same objects consumed by `executable_follow_play_target`.
    engine.playbook_graphs.clear();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(4);
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 450, Some(120));
    for (slot, player) in engine.state.players.iter_mut().take(10).enumerate() {
        player.on_court_slot = Some((slot % 5) as u8);
        player.x_m = if slot < 5 {
            8.0 + slot as f64
        } else {
            3.0 + slot as f64
        };
        player.y_m = (slot % 5) as f64 * 1.3 - 2.6;
        player.footwork.dribble_status = if slot == 4 {
            DribbleStatus::Dribbling
        } else {
            DribbleStatus::None
        };
    }
    for player in engine.state.players.iter_mut().skip(15).take(5) {
        player.on_court_slot = Some(0);
        player.x_m = 0.0;
        player.y_m = 10.0;
    }
    engine.state.ball.position_m = [12.0, 2.6, 1.2];
    engine.state.active_play_id[0] = engine.playbooks[0].play_id;
    engine.state.play_phase_idx[0] = 0;
    engine.state.slot_bindings[0] = RoleBindings::identity();
    engine
}

fn follow_play_policy(asked: Arc<std::sync::atomic::AtomicUsize>) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::OnBallCadence, _>("always", |_, _| Ok(Some(true)))
        .unwrap();
    registry
        .register::<execution_hooks::OnBallRead, _>("no_switch_iso", |_, _| Ok(Some(false)))
        .unwrap();
    registry
        .register::<execution_hooks::OnBallAction, _>("continue", move |request, _| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(request
                .candidates
                .iter()
                .find(|&&action| action == crate::tactics::CandidateAction::FollowPlay)
                .copied())
        })
        .unwrap();
    let mut policies = MatchPolicies::new(registry);
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "always")
        .unwrap();
    policies
        .bind(
            TeamSide::Home,
            execution_hooks::OnBallAction::ID,
            "continue",
        )
        .unwrap();
    policies
        .bind(
            TeamSide::Home,
            execution_hooks::OnBallRead::ID,
            "no_switch_iso",
        )
        .unwrap();
    policies
}

fn legal_has_follow(engine: &mut SimulationEngine) -> bool {
    let off = 0;
    let owner_slot = 4;
    let owner = engine.state.team_states[off].active_lineup_slots[4];
    let attack = crate::rules::attack_direction(engine.state.quarter, off);
    engine.state.players[usize::from(owner)].x_m = attack * 8.0;
    engine.state.ball.position_m[0] = attack * 8.0;
    engine
        .executable_follow_play_target(off, owner_slot, owner)
        .is_some()
}

#[test]
fn accepted_follow_play_has_a_specific_target_and_continues_that_task() {
    let spec = follow_play_spec();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut engine = live_engine();
    engine.policies = follow_play_policy(asked.clone());
    engine.intent.switch_iso[0] = SwitchIsoState::default();
    engine.state.screen_ready_ticks[0] = 0;
    engine.state.play_screen_contact_ds[0] = 0;
    assert!(legal_has_follow(&mut engine));
    engine.state.players[usize::from(engine.state.team_states[0].active_lineup_slots[4])]
        .feet_set_ticks = 7;
    let chosen = engine
        .executable_follow_play_target(0, 4, engine.state.team_states[0].active_lineup_slots[4])
        .unwrap();
    let (ox, oy) = {
        let handler =
            &engine.state.players[usize::from(engine.state.team_states[0].active_lineup_slots[4])];
        (handler.x_m, handler.y_m)
    };
    engine
        .evaluate_ball_handler_decision(
            0,
            1,
            4,
            engine.state.team_states[0].active_lineup_slots[4],
            (ox, oy),
            crate::rules::attack_direction(engine.state.quarter, 0),
        )
        .unwrap();
    assert_eq!(
        asked.load(std::sync::atomic::Ordering::Relaxed),
        1,
        "fixture must reach policy dispatch before asserting accepted intent"
    );
    assert_eq!(engine.pending_audit.follow_play_target, Some(chosen));
    let carried = engine.intent.follow_play_carry[0].expect("accepted task is carried");
    assert_eq!(carried.0, chosen);
    assert!(engine.follow_play_carry_is_active(0, carried.0));
    engine.intent.decision_owner[0] = Some((
        engine.state.possession_id,
        4,
        engine.state.team_states[0].active_lineup_slots[4],
    ));
    let mut accepted_sink = VecSimSink::default();
    engine.run_stage8(&mut accepted_sink, false);
    assert_eq!(accepted_sink.audits[0].follow_play_target, Some(chosen));

    // The accepted task marker is a native continuation; it is not GameState or wire state.
    engine.pending_audit.clear_for_next_tick();
    let anchor = crate::slice::ReplayBoundary::restore_position(
        &engine.state,
        engine.state.quarter,
        crate::slice::ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let encoded = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let checkpoint = SliceCheckpointV3::decode(&encoded).unwrap();
    let mut resumed = SimulationEngine::from_slice_checkpoint(
        &spec,
        &checkpoint,
        follow_play_policy(Arc::new(std::sync::atomic::AtomicUsize::new(0))),
    )
    .unwrap();
    // The probe deliberately exercises the legacy playbook path; restore the same
    // execution mode after the normal constructor rebuilds optional graphs.
    resumed.playbook_graphs.clear();
    assert_eq!(
        resumed.intent.follow_play_carry[0],
        engine.intent.follow_play_carry[0]
    );
    let (resumed_target, _) = resumed.intent.follow_play_carry[0].unwrap();
    assert!(resumed.follow_play_carry_is_active(0, resumed_target));
    assert!(resumed
        .executable_follow_play_target(0, 4, resumed.state.team_states[0].active_lineup_slots[4])
        .is_some());

    let continuation_asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    resumed.policies = follow_play_policy(continuation_asked.clone());
    resumed.state.sim_tick += 1;
    resumed.state.game_clock_ds -= 1;
    resumed.state.shot_clock_ds = Some(119);
    resumed.state.players[usize::from(resumed.state.team_states[0].active_lineup_slots[4])]
        .feet_set_ticks = 7;
    let owner = resumed.state.team_states[0].active_lineup_slots[4];
    let (ox, oy) = {
        let handler = &resumed.state.players[usize::from(owner)];
        (handler.x_m, handler.y_m)
    };
    resumed
        .evaluate_ball_handler_decision(
            0,
            1,
            4,
            owner,
            (ox, oy),
            crate::rules::attack_direction(resumed.state.quarter, 0),
        )
        .unwrap();
    assert_eq!(
        continuation_asked.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert_eq!(resumed.pending_audit.follow_play_target, None);
    assert!(resumed.follow_play_carry_is_active(0, chosen));

    let mut interrupted = engine;
    interrupted.playbooks[0].phases[0].actions[4].0 = PlayActionKindV2::SetScreen as u8;
    let (target, _) = interrupted.intent.follow_play_carry[0].unwrap();
    assert!(!interrupted.follow_play_carry_is_active(0, target));
    interrupted.state.sim_tick += 1;
    interrupted.state.game_clock_ds -= 1;
    interrupted.state.players
        [usize::from(interrupted.state.team_states[0].active_lineup_slots[4])]
    .feet_set_ticks = 7;
    let owner = interrupted.state.team_states[0].active_lineup_slots[4];
    let (ox, oy) = {
        let handler = &interrupted.state.players[usize::from(owner)];
        (handler.x_m, handler.y_m)
    };
    interrupted
        .evaluate_ball_handler_decision(
            0,
            1,
            4,
            owner,
            (ox, oy),
            crate::rules::attack_direction(interrupted.state.quarter, 0),
        )
        .unwrap();
    assert_eq!(interrupted.intent.follow_play_carry[0], None);
    assert_eq!(interrupted.pending_audit.follow_play_target, None);

    let mut expired = resumed;
    let (target, _) = expired.intent.follow_play_carry[0].unwrap();
    expired.state.active_play_id[0] = PlayId::new("missing_play").unwrap();
    assert!(!expired.follow_play_carry_is_active(0, target));
}

#[test]
fn handler_follow_play_requires_an_action_that_can_continue_this_tick() {
    let mut engine = live_engine();
    assert!(
        legal_has_follow(&mut engine),
        "fixture has a real live handler task"
    );

    // A play ID still exists, but the active role is an action whose execution
    // belongs to another actor and does not describe work the holder continues.
    engine.playbooks[0].phases[0].actions[4] =
        (PlayActionKindV2::SetScreen as u8, 2, 1, 4, 0.0, 0.0, 0.9);
    assert!(
        !legal_has_follow(&mut engine),
        "play metadata alone must not make FollowPlay a feasible handler action"
    );
}

#[test]
fn carry_invalidation_distinguishes_missing_owner_from_valid_but_ineligible_play_roles() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut engine = live_engine();
    engine.policies = follow_play_policy(asked.clone());
    engine.intent.switch_iso[0] = SwitchIsoState::default();
    engine.state.screen_ready_ticks[0] = 0;
    engine.state.play_screen_contact_ds[0] = 0;
    let owner = engine.state.team_states[0].active_lineup_slots[4];
    let target = engine.executable_follow_play_target(0, 4, owner).unwrap();
    engine.intent.follow_play_carry[0] = Some((target, engine.state.sim_tick));

    // The handler's live-ball task ended; static play metadata no longer carries it.
    engine.playbooks[0].phases[0].actions[4].0 = PlayActionKindV2::SetScreen as u8;
    assert!(!engine.follow_play_carry_is_active(0, target));
    engine.state.players[usize::from(owner)].feet_set_ticks = 7;
    let mut sink = VecSimSink::default();
    step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());

    assert_eq!(asked.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(engine.intent.follow_play_carry[0], None);
    assert_eq!(engine.pending_audit.follow_play_target, None);

    let mut phase_changed = live_engine();
    assert!(legal_has_follow(&mut phase_changed));
    let next_phase = phase_changed.playbooks[0].phases[0];
    phase_changed.playbooks[0].phases.push(next_phase);
    let owner = phase_changed.state.team_states[0].active_lineup_slots[4];
    let old_target = phase_changed
        .executable_follow_play_target(0, 4, owner)
        .unwrap();
    phase_changed.intent.follow_play_carry[0] = Some((old_target, phase_changed.state.sim_tick));
    phase_changed.state.play_phase_idx[0] = 1;
    let new_target = phase_changed
        .executable_follow_play_target(0, 4, owner)
        .unwrap();
    assert_ne!(old_target.phase_idx, new_target.phase_idx);
    assert!(!phase_changed.follow_play_carry_is_active(0, old_target));

    let mut missing_owner = live_engine();
    let target = missing_owner
        .executable_follow_play_target(
            0,
            4,
            missing_owner.state.team_states[0].active_lineup_slots[4],
        )
        .unwrap();
    missing_owner.intent.follow_play_carry[0] = Some((target, missing_owner.state.sim_tick));
    missing_owner.state.ball.owner_slot = None;
    assert!(!missing_owner.follow_play_carry_is_active(0, target));
}

#[test]
fn absent_or_finished_play_has_no_follow_play_candidate() {
    let mut engine = live_engine();
    engine.state.active_play_id[0] = PlayId::new("missing_play").unwrap();
    assert!(!legal_has_follow(&mut engine));

    let mut engine = live_engine();
    engine.state.play_phase_idx[0] = u8::MAX;
    assert!(!legal_has_follow(&mut engine));
}

#[test]
fn timeout_or_interrupted_in_progress_action_is_not_counted_as_followed() {
    let mut engine = live_engine();
    engine.state.transition_window_ds[0] = 4;
    assert!(!legal_has_follow(&mut engine));

    let mut engine = live_engine();
    let owner = usize::from(engine.state.team_states[0].active_lineup_slots[4]);
    engine.state.players[owner].shot_windup_ticks = 2;
    assert!(!legal_has_follow(&mut engine));

    let mut engine = live_engine();
    let owner = usize::from(engine.state.team_states[0].active_lineup_slots[4]);
    engine.state.players[owner].action_state = PlayerActionState::Drive;
    engine.state.players[owner].action_timer_ds = 3;
    assert!(!legal_has_follow(&mut engine));
}
