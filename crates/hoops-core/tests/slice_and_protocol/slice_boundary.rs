use crate::common;
use common::{make_init_spec, make_init_spec_with_ruleset};
use hoops_core::slice::{
    replay_position, ReplayBoundary, ReplayBoundaryError, ReplayPosition, ReplaySegment,
    SliceStopReason,
};
use hoops_core::*;

fn completed(
    boundary: ReplayBoundary,
    state: &mut GameState,
) -> (ReplayBoundary, Option<SliceStopReason>) {
    let tick = state.sim_tick;
    state.sim_tick += 1;
    state.cursor = EngineCursor::ReadyForPreTick;
    let next = boundary
        .observe_step(StepStatus::TickCompleted { tick }, state)
        .unwrap()
        .unwrap();
    next.0.validate(state).unwrap();
    next
}

fn inbound_to(side: CommandSide) -> InboundContext {
    InboundContext {
        side,
        spot: InboundSpot::BackcourtEndline,
        sideline_side: CourtSideLine::TableSide,
        allow_endline_run: false,
        stop_clock_until_touch: true,
        inbound_ball_at_disposal: false,
        inbound_touched_court_player: false,
        inbound_5s_timer_ds: 0,
        original_spot: InboundSpot::BackcourtEndline,
        pending_shot_clock_ds: Some(240),
        is_period_start_arrow_inbound: false,
        allow_both_sides_advance: false,
        post_made_fg: false,
        post_made_last_ft: false,
    }
}

fn hold(state: &mut GameState, side: CommandSide) {
    state.game_phase = GamePhase::LiveBall;
    state.possession_side = Some(side);
    state.ball.ball_state = BallState::Held;
    state.ball.owner_slot = Some(if side == CommandSide::Home { 0 } else { 5 });
}

#[test]
fn opening_tip_is_not_a_boundary_until_someone_controls_the_ball() {
    for rules in [RuleSet::nba_default(), RuleSet::fiba_default()] {
        let spec = make_init_spec_with_ruleset(42, rules, "h", "a", 12);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let mut boundary = ReplayBoundary::opening(&engine.state).unwrap();
        assert_eq!(
            boundary.position(),
            ReplayPosition::ReadyForPreTick {
                next_tick_to_execute: 1
            }
        );
        let mut saw_unowned_tip = false;
        for _ in 0..64 {
            let status = engine.step(&mut sink);
            let (next, stop) = boundary
                .observe_step(status, &engine.state)
                .unwrap()
                .unwrap();
            next.validate(&engine.state).unwrap();
            if let Some(SliceStopReason::PlayOpened { offense }) = stop {
                assert_eq!(engine.state.possession_side, Some(offense));
                assert_eq!(next.segment(), ReplaySegment::Play { offense });
                assert!(saw_unowned_tip);
                break;
            }
            assert_eq!(stop, None);
            if sink.events.iter().any(|event| {
                matches!(
                    event.payload,
                    GameRecordEventPayload::JumpBallTapped { ball_tapped: 1, .. }
                )
            }) {
                assert_eq!(engine.state.ball.owner_slot, None);
                saw_unowned_tip = true;
            }
            boundary = next;
        }
        assert!(engine.state.ball.owner_slot.is_some());
    }
}

#[test]
fn the_whole_change_tick_belongs_to_the_old_segment() {
    let mut engine = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap();
    let mut boundary = ReplayBoundary::opening(&engine.state).unwrap();
    hold(&mut engine.state, CommandSide::Home);
    (boundary, _) = completed(boundary, &mut engine.state);
    let old = boundary;
    let change_tick = engine.state.sim_tick;
    hold(&mut engine.state, CommandSide::Away);
    let (next, stop) = completed(old, &mut engine.state);
    assert_eq!(
        old.position(),
        ReplayPosition::ReadyForPreTick {
            next_tick_to_execute: change_tick
        }
    );
    assert_eq!(
        old.segment(),
        ReplaySegment::Play {
            offense: CommandSide::Home
        }
    );
    assert_eq!(
        next.segment(),
        ReplaySegment::Play {
            offense: CommandSide::Away
        }
    );
    assert_eq!(
        next.position(),
        ReplayPosition::ReadyForPreTick {
            next_tick_to_execute: change_tick + 1
        }
    );
    assert_eq!(
        stop,
        Some(SliceStopReason::PossessionEnded {
            previous: CommandSide::Home,
            next: CommandSide::Away
        })
    );
    assert_eq!(
        next.observe_step(
            StepStatus::TickCompleted { tick: change_tick },
            &engine.state
        ),
        Err(ReplayBoundaryError::WrongTick)
    );
    assert_eq!(completed(next, &mut engine.state).1, None);
}

#[test]
fn no_cut_during_half_tick_or_unresolved_penalties_and_same_side_restarts() {
    let mut engine = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap();
    let mut boundary = ReplayBoundary::opening(&engine.state).unwrap();
    hold(&mut engine.state, CommandSide::Home);
    (boundary, _) = completed(boundary, &mut engine.state);
    let state = &mut engine.state;
    let tick = state.sim_tick;
    state.cursor = EngineCursor::PausedInPostWhistle {
        window_open_tick: tick,
        ruling_id: 7,
    };
    assert_eq!(
        replay_position(state),
        Err(ReplayBoundaryError::NotBetweenTicks)
    );
    assert_eq!(
        boundary.observe_step(
            StepStatus::AwaitingPostWhistle {
                window_open_tick: tick,
                ruling_id: 7,
                window_state: ChallengeWindowState::Open
            },
            state
        ),
        Ok(None)
    );
    state.game_phase = GamePhase::FreeThrows;
    state.possession_side = Some(CommandSide::Away); // Not evidence of a committed restart.
    let (next, stop) = completed(boundary, state);
    assert_eq!(
        next.segment(),
        ReplaySegment::Play {
            offense: CommandSide::Home
        }
    );
    assert_eq!(stop, None);
    state.game_phase = GamePhase::InboundSetup;
    state.inbound_context = Some(inbound_to(CommandSide::Home));
    let (next, stop) = completed(next, state);
    assert_eq!(stop, None);
    state.game_phase = GamePhase::Timeout;
    state.inbound_context = None;
    assert!(state
        .suspended_states
        .push(SuspendedGameState::Inbound(inbound_to(CommandSide::Away))));
    assert_eq!(
        completed(next, state).1,
        Some(SliceStopReason::PossessionEnded {
            previous: CommandSide::Home,
            next: CommandSide::Away
        })
    );
}

#[test]
fn period_break_is_an_independent_tick_and_overtime_tip_is_an_opening() {
    let rules = RuleSet::nba_default();
    let mut engine = SimulationEngine::new(
        &make_init_spec_with_ruleset(42, rules, "h", "a", 12),
        &mut NullSimSink,
    )
    .unwrap();
    let boundary = ReplayBoundary::opening(&engine.state).unwrap();
    let (boundary, _) = {
        hold(&mut engine.state, CommandSide::Home);
        completed(boundary, &mut engine.state)
    };
    engine.state.game_phase = GamePhase::PeriodBreak;
    let (break_start, stop) = completed(boundary, &mut engine.state);
    assert_eq!(stop, Some(SliceStopReason::PeriodEnded));
    assert_eq!(break_start.segment(), ReplaySegment::PeriodTransition);
    let status = engine.step(&mut NullSimSink);
    let (next, stop) = break_start
        .observe_step(status, &engine.state)
        .unwrap()
        .unwrap();
    assert_eq!(stop, Some(SliceStopReason::PeriodTransitionComplete));
    assert_eq!(next.quarter(), 2);
    next.validate(&engine.state).unwrap();

    // Restore an equivalent routing shape for the Q4->OT step; do not run a full match.
    let mut boundary = next;
    for quarter in [3, 4] {
        engine.state.game_phase = GamePhase::PeriodBreak;
        let (break_start, _) = completed(boundary, &mut engine.state);
        let status = engine.step(&mut NullSimSink);
        (boundary, _) = break_start
            .observe_step(status, &engine.state)
            .unwrap()
            .unwrap();
        assert_eq!(boundary.quarter(), quarter);
    }
    engine.state.game_phase = GamePhase::PeriodBreak;
    let (break_start, _) = completed(boundary, &mut engine.state);
    let status = engine.step(&mut NullSimSink);
    let (next, stop) = break_start
        .observe_step(status, &engine.state)
        .unwrap()
        .unwrap();
    assert_eq!(stop, Some(SliceStopReason::PeriodTransitionComplete));
    assert_eq!(next.quarter(), 5);
    assert_eq!(next.segment(), ReplaySegment::Opening);
}

#[test]
fn terminal_anchor_does_not_advance_or_execute_the_final_tick_again() {
    let mut engine = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap();
    let boundary = ReplayBoundary::opening(&engine.state).unwrap();
    let state = &mut engine.state;
    state.cursor = EngineCursor::PendingForfeitFinalize {
        forfeiting_side: CommandSide::Away,
        cleared_ruling_id: None,
    };
    assert_eq!(
        replay_position(state),
        Err(ReplayBoundaryError::NotBetweenTicks)
    );
    state.game_phase = GamePhase::GameOver;
    state.cursor = EngineCursor::GameFinished;
    state.end_reason = Some(GameEndReason::ForfeitAway);
    let status = StepStatus::Finished {
        tick: state.sim_tick,
    };
    let (next, stop) = boundary.observe_step(status, state).unwrap().unwrap();
    assert_eq!(
        stop,
        Some(SliceStopReason::GameOver {
            reason: GameEndReason::ForfeitAway
        })
    );
    assert_eq!(
        next.position(),
        ReplayPosition::GameFinished {
            final_tick: state.sim_tick
        }
    );
    next.validate(state).unwrap();
    assert_eq!(
        next.observe_step(status, state),
        Err(ReplayBoundaryError::AlreadyFinished)
    );
}
