//! Focused local fixtures for the lifecycle of an accepted Hold.
use crate::engine::*;
use crate::execution_hooks::{DecisionPoint, TeamSide};
use crate::model::VecSimSink;
use crate::slice::{ReplayBoundary, ReplaySegment};
use crate::tactics::CandidateAction;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use crate::test_common as common;

/// The Hold scene's policy implementations without bindings: what a slice
/// restore hands to `from_slice_checkpoint`, which replays the snapshot's
/// bindings on top of it.
pub(in crate::engine) fn hold_registry_unbound(
    asked: Arc<AtomicUsize>,
    cadence_open: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> MatchPolicies {
    let mut registry = execution_hooks::PolicyRegistry::default();
    registry
        .register::<execution_hooks::OnBallCadence, _>("open", move |_, _| {
            Ok(Some(
                cadence_open
                    .as_ref()
                    .is_none_or(|open| open.load(Ordering::Relaxed)),
            ))
        })
        .unwrap();
    registry
        .register::<execution_hooks::OnBallAction, _>("hold", move |req, _| {
            asked.fetch_add(1, Ordering::Relaxed);
            Ok(req
                .candidates
                .iter()
                .find(|&&action| action == CandidateAction::Hold)
                .copied())
        })
        .unwrap();
    MatchPolicies::new(registry)
}

pub(in crate::engine) fn hold_registry(
    asked: Arc<AtomicUsize>,
    cadence_open: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> MatchPolicies {
    let mut policies = hold_registry_unbound(asked, cadence_open);
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallCadence::ID, "open")
        .unwrap();
    policies
        .bind(TeamSide::Home, execution_hooks::OnBallAction::ID, "hold")
        .unwrap();
    policies
}

fn holding_scene_with_cadence(
    cadence_open: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> (MatchInitSpecV2, SimulationEngine, Arc<AtomicUsize>) {
    let spec = common::make_init_spec(42);
    let asked = Arc::new(AtomicUsize::new(0));
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(
        &spec,
        &mut sink,
        hold_registry(asked.clone(), cadence_open),
    )
    .unwrap();
    engine.state.game_phase = GamePhase::LiveBall;
    engine.state.possession_side = Some(CommandSide::Home);
    engine.state.ball_in_frontcourt = true;
    engine.state.ball.last_team_control_side = Some(CommandSide::Home);
    engine.state.game_clock_running = true;
    engine.state.shot_clock_running = true;
    crate::rules::set_clocks_exact_ds(&mut engine.state, 600, Some(120));
    let positions = [
        (5.5, 0.0),
        (6.3, -3.8),
        (8.0, 4.9),
        (10.0, 6.0),
        (10.4, -6.0),
        (3.0, 0.5),
        (3.2, -2.0),
        (5.5, 4.8),
        (7.0, 6.4),
        (7.5, -5.6),
    ];
    for (slot, (x, y)) in positions.into_iter().enumerate() {
        let player = &mut engine.state.players[(slot / 5) * 15 + slot % 5];
        player.x_m = x;
        player.y_m = y;
    }
    engine.state.ball.owner_slot = Some(0);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.position_m = [5.5, 0.0, 1.22];
    engine.state.players[0].footwork.dribble_status = DribbleStatus::LiveTripleThreat;
    engine.state.players[0].feet_set_ticks = 6;
    // Mirror the fixture into Q4, where the authoritative attack direction
    // switches; all teammates remain outside the outlet radius.
    engine.state.quarter = 4;
    engine.state.q1_game_clock_ever_started = true;
    for player in engine.state.players.iter_mut() {
        player.x_m = -player.x_m;
        player.facing_rad = core::f64::consts::PI - player.facing_rad;
    }
    engine.state.ball.position_m[0] = -engine.state.ball.position_m[0];
    for slot in 1..5 {
        let roster = usize::from(engine.state.team_states[0].active_lineup_slots[slot]);
        engine.state.players[roster].x_m = 12.0;
        engine.state.players[roster].y_m = (slot as f64 - 3.0) * 0.8;
    }
    for slot in 0..5 {
        let roster = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[roster].x_m = 0.0;
        engine.state.players[roster].y_m = (slot as f64 - 2.0) * 1.2;
    }
    (spec, engine, asked)
}

pub(in crate::engine) fn holding_scene() -> (MatchInitSpecV2, SimulationEngine, Arc<AtomicUsize>) {
    holding_scene_with_cadence(None)
}

pub(in crate::engine) fn step(engine: &mut SimulationEngine) {
    let mut sink = VecSimSink::default();
    step_with_batch_ai(engine, &mut sink, &mut Vec::new());
}

#[test]
fn hold_persists_only_until_reevaluation_and_does_not_freeze_motion() {
    let (_spec, mut engine, asked) = holding_scene();
    let before = [engine.state.players[0].x_m, engine.state.players[0].y_m];
    let mut saw_commitment = false;
    for _ in 0..3 {
        step(&mut engine);
        saw_commitment |= engine.intent.hold_commitments[0].is_some();
    }
    assert!(saw_commitment, "a selected Hold creates a commitment");
    assert_eq!(asked.load(Ordering::Relaxed), 1, "no per-tick resampling");
    assert!(
        libm::hypot(
            engine.state.players[0].x_m - before[0],
            engine.state.players[0].y_m - before[1]
        ) > 1.0e-3,
        "the holder keeps its normal movement while the intent persists"
    );
    for _ in 0..8 {
        step(&mut engine);
    }
    assert!(
        asked.load(Ordering::Relaxed) >= 2,
        "the accepted decision is re-evaluated after hold_reeval_interval_ds"
    );
}

#[test]
fn a_hold_acceptance_is_written_to_the_existing_read_only_sidecar() {
    let (_spec, mut engine, _asked) = holding_scene();
    step(&mut engine);
    assert_eq!(
        engine.intent.self_coach[0].decision_action,
        CandidateAction::Hold.order_key().0,
        "the existing self-coach sidecar should associate the decision with Hold"
    );
    assert_eq!(
        engine.intent.self_coach[0].decision_tick,
        engine.intent.hold_commitments[0].unwrap().accepted_tick
    );
}

#[test]
fn gather_invalidates_hold_before_another_policy_request() {
    let (_spec, mut engine, asked) = holding_scene();
    step(&mut engine);
    let after_hold = asked.load(Ordering::Relaxed);
    engine.state.players[0].footwork.dribble_status = DribbleStatus::Gathered;
    engine.state.players[0].footwork.steps_since_gather = 1;
    step(&mut engine);
    assert!(
        asked.load(Ordering::Relaxed) > after_hold,
        "gathered footwork invalidates a live-dribble Hold immediately"
    );
}

#[test]
fn a_new_open_outlet_invalidates_hold_even_when_cadence_is_closed() {
    let cadence_open = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (_spec, mut engine, asked) = holding_scene_with_cadence(Some(cadence_open.clone()));
    step(&mut engine);
    let after_hold = asked.load(Ordering::Relaxed);
    assert_eq!(after_hold, 1, "fixture must first accept a Hold");
    cadence_open.store(false, Ordering::Relaxed);
    let teammate = usize::from(engine.state.team_states[0].active_lineup_slots[1]);
    engine.state.players[teammate].x_m = engine.state.players[0].x_m + 4.0;
    engine.state.players[teammate].y_m = engine.state.players[0].y_m;
    for slot in 0..5 {
        let defender = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[defender].x_m = engine.state.players[teammate].x_m + 20.0;
        engine.state.players[defender].y_m = engine.state.players[teammate].y_m;
    }
    assert_eq!(
        engine.hold_commitment_status(0, 0, 0, 8.0, 119),
        HoldCommitmentStatus::Reevaluate,
        "opening a real pass outlet invalidates the active commitment"
    );
    step(&mut engine);
    assert!(
        asked.load(Ordering::Relaxed) > after_hold,
        "a genuinely open outlet forces a re-read even when ordinary cadence is closed"
    );
}

#[test]
fn a_real_double_team_invalidates_hold() {
    let cadence_open = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (_spec, mut engine, asked) = holding_scene_with_cadence(Some(cadence_open.clone()));
    step(&mut engine);
    let after_hold = asked.load(Ordering::Relaxed);
    assert_eq!(after_hold, 1, "fixture must first accept a Hold");
    cadence_open.store(false, Ordering::Relaxed);
    for slot in 0..2 {
        let defender = usize::from(engine.state.team_states[1].active_lineup_slots[slot]);
        engine.state.players[defender].x_m = engine.state.players[0].x_m + 0.4;
        engine.state.players[defender].y_m = engine.state.players[0].y_m;
    }
    step(&mut engine);
    assert!(
        asked.load(Ordering::Relaxed) > after_hold,
        "a real trap forces a re-read even when ordinary cadence is closed"
    );
}

#[test]
fn a_new_holder_does_not_inherit_the_old_holders_hold() {
    let (_spec, mut engine, asked) = holding_scene();
    step(&mut engine);
    let after_hold = asked.load(Ordering::Relaxed);
    let new_roster = usize::from(engine.state.team_states[0].active_lineup_slots[1]);
    engine.state.ball.owner_slot = Some(1);
    engine.state.ball.ball_state = BallState::Dribble;
    engine.state.ball.position_m = [
        engine.state.players[new_roster].x_m,
        engine.state.players[new_roster].y_m,
        1.2,
    ];
    engine.state.players[new_roster].footwork.dribble_status = DribbleStatus::Dribbling;
    engine.state.players[new_roster].action_state = PlayerActionState::Dribble;
    assert_eq!(
        engine.hold_commitment_status(0, new_roster as u8, 1, 8.0, 119),
        HoldCommitmentStatus::Reevaluate
    );
    step(&mut engine);
    assert!(
        engine.intent.hold_commitments[0].is_none(),
        "the new holder cannot inherit the previous holder's commitment"
    );
    assert_ne!(
        engine.intent.decision_owner[0],
        Some((engine.state.possession_id, 0, 0))
    );
    assert_eq!(asked.load(Ordering::Relaxed), after_hold);
}

#[test]
fn a_stopped_ball_ends_the_hold_commitment() {
    let (_spec, mut engine, _asked) = holding_scene();
    step(&mut engine);
    engine.state.ball.ball_state = BallState::Dead;
    assert_eq!(
        engine.hold_commitment_status(0, 0, 0, 8.0, 119),
        HoldCommitmentStatus::Reevaluate,
        "a stopped ball cannot inherit the live-dribble Hold"
    );
    engine.clear_hold_commitment(0);
    assert!(engine.intent.hold_commitments[0].is_none());
}

#[test]
fn rim_opportunity_invalidates_hold_immediately() {
    let (_spec, mut engine, asked) = holding_scene();
    step(&mut engine);
    let after_hold = asked.load(Ordering::Relaxed);
    assert_eq!(
        engine.hold_commitment_status(0, 0, 0, 2.0, 119),
        HoldCommitmentStatus::Reevaluate,
        "a rim look is an objective reason to reopen the action window"
    );
    assert_eq!(asked.load(Ordering::Relaxed), after_hold);
}

#[test]
fn expired_shot_clock_invalidates_hold_immediately() {
    let (_spec, mut engine, asked) = holding_scene();
    step(&mut engine);
    let after_hold = asked.load(Ordering::Relaxed);
    engine.state.shot_clock_ds = Some(20);
    engine.state.shot_clock_rem_10us = Some(20 * SUB_DS_UNITS);
    step(&mut engine);
    assert!(asked.load(Ordering::Relaxed) > after_hold);
}

#[test]
fn v4_checkpoint_restores_the_accepted_hold_and_v3_remains_readable() {
    let (spec, mut engine, _asked) = holding_scene();
    step(&mut engine);
    assert!(engine.intent.hold_commitments[0].is_some());
    let anchor = ReplayBoundary::restore_position(
        &engine.state,
        engine.state.quarter,
        ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let v5 = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    assert_eq!(u16::from_le_bytes([v5[4], v5[5]]), 6);
    let restored_checkpoint = SliceCheckpointV3::decode(&v5).unwrap();
    let mut restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &restored_checkpoint,
        hold_registry(Arc::new(AtomicUsize::new(0)), None),
    )
    .unwrap();
    assert_eq!(
        restored.intent.hold_commitments,
        engine.intent.hold_commitments
    );
    let accepted_tick = engine.intent.hold_commitments[0].unwrap().accepted_tick;
    let resumed_asked = Arc::new(AtomicUsize::new(0));
    restored.policies = hold_registry(resumed_asked.clone(), None);
    step(&mut restored);
    assert_eq!(resumed_asked.load(Ordering::Relaxed), 0);
    assert_eq!(
        restored.intent.hold_commitments[0].unwrap().accepted_tick,
        accepted_tick,
        "the original acceptance tick survives restoration"
    );

    // V3 archives remain readable and pin the legacy one-tick Hold semantics.
    // A current (v5) re-encoding of a V3 restore must preserve that semantic lineage.
    let v3 = restored_checkpoint.encode_legacy_v3().unwrap();
    let legacy = SliceCheckpointV3::decode(&v3).unwrap();
    assert!(!legacy.persistent_hold_semantics_for_test());
    assert!(legacy
        .hold_commitments_for_test()
        .iter()
        .all(Option::is_none));
    let legacy_asked = Arc::new(AtomicUsize::new(0));
    let mut legacy_engine = SimulationEngine::from_slice_checkpoint(
        &spec,
        &legacy,
        hold_registry(legacy_asked.clone(), None),
    )
    .unwrap();
    assert!(legacy_engine.intent.hold_commitments[0].is_none());
    step(&mut legacy_engine);
    assert_eq!(legacy_asked.load(Ordering::Relaxed), 1);
    assert!(legacy_engine.intent.hold_commitments[0].is_none());
    let continued_anchor = ReplayBoundary::restore_position(
        &legacy_engine.state,
        legacy_engine.state.quarter,
        ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let continued_v5 = legacy_engine
        .capture_slice_checkpoint(continued_anchor)
        .unwrap()
        .encode()
        .unwrap();
    assert_eq!(u16::from_le_bytes([continued_v5[4], continued_v5[5]]), 6);
    let continued_v5 = SliceCheckpointV3::decode(&continued_v5).unwrap();
    assert!(!continued_v5.persistent_hold_semantics_for_test());
    let mut legacy_v5_engine = SimulationEngine::from_slice_checkpoint(
        &spec,
        &continued_v5,
        hold_registry(Arc::new(AtomicUsize::new(0)), None),
    )
    .unwrap();
    assert!(!legacy_v5_engine.persistent_hold_semantics);
    step(&mut legacy_v5_engine);
    assert!(legacy_v5_engine.intent.hold_commitments[0].is_none());
}
