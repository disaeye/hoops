use crate::common;
use common::make_init_spec;
use hoops_core::intent::*;
use hoops_core::perception::*;
use hoops_core::{NullSimSink, SimulationEngine};

fn observation(tick: u32) -> PlayerObservation {
    let mut e = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink).unwrap();
    e.state.sim_tick = tick;
    project_player_observation(&e.state, 0, &mut PlayerMemory::default(), None).unwrap()
}

fn proposal(route: OffBallRoute, commit_ticks: u8) -> OffBallMoveIntent {
    OffBallMoveIntent {
        route,
        commit_ticks,
    }
}

#[test]
fn commitment_uses_an_exclusive_tick_deadline_and_cannot_be_renewed_early() {
    let mut state = MoveCommitment::default();
    let mut view = observation(20);
    for duration in [4, 26] {
        assert!(state
            .accept(
                &view,
                ObservedPlay::Continuing,
                false,
                proposal(OffBallRoute::PopOut, duration)
            )
            .is_none());
    }
    assert!(state
        .accept(
            &view,
            ObservedPlay::Continuing,
            false,
            proposal(
                OffBallRoute::CustomSpot {
                    anchor_m: [f64::NAN, 0.0]
                },
                5
            )
        )
        .is_none());
    let active = state
        .accept(
            &view,
            ObservedPlay::Continuing,
            false,
            proposal(OffBallRoute::PopOut, 5),
        )
        .unwrap();
    assert_eq!(active.until_tick, 25);
    for tick in 20..25 {
        view.tick = tick;
        assert_eq!(
            state.open_window(&view, ObservedPlay::Continuing, false),
            MoveWindow::Keep(active)
        );
        // A new policy's proposal cannot replace or prolong the previously accepted route.
        assert_eq!(
            state.accept(
                &view,
                ObservedPlay::Continuing,
                false,
                proposal(OffBallRoute::RollToRim, 25)
            ),
            None
        );
    }
    view.tick = 25;
    assert_eq!(
        state.open_window(&view, ObservedPlay::Continuing, false),
        MoveWindow::Request
    );
    assert_eq!(state.active(), None);
}

#[test]
fn visible_interruption_waits_for_any_in_flight_atomic_action() {
    let mut state = MoveCommitment::default();
    let mut view = observation(20);
    let active = state
        .accept(
            &view,
            ObservedPlay::Continuing,
            false,
            proposal(OffBallRoute::ShortRoll, 25),
        )
        .unwrap();
    view.tick = 21;
    view.own.controls_ball = true;
    assert_eq!(
        state.open_window(&view, ObservedPlay::Stopped, true),
        MoveWindow::EngineOwned
    );
    assert_eq!(state.active(), Some(active));
    assert_eq!(
        state.accept(
            &view,
            ObservedPlay::Continuing,
            true,
            proposal(OffBallRoute::Slip, 5)
        ),
        None
    );
    assert_eq!(
        state.open_window(&view, ObservedPlay::Continuing, false),
        MoveWindow::Inactive
    );
    assert_eq!(state.active(), None);

    view.own.controls_ball = false;
    state
        .accept(
            &view,
            ObservedPlay::Continuing,
            false,
            proposal(OffBallRoute::PopOut, 10),
        )
        .unwrap();
    assert_eq!(
        state.open_window(&view, ObservedPlay::Stopped, false),
        MoveWindow::Inactive
    );
    assert_eq!(state.active(), None);
}

#[test]
fn newer_delivered_instruction_interrupts_but_older_instruction_does_not() {
    let mut state = MoveCommitment::default();
    let mut view = observation(20);
    let instruction = CoachInstruction {
        recipient: 0,
        sent_tick: 19,
        expires_at_tick: 50,
        role: AssignedRole::Cut {
            anchor_m: [5.0, 0.0],
        },
    };
    view.instruction = Some(instruction);
    let active = state
        .accept(
            &view,
            ObservedPlay::Continuing,
            false,
            proposal(OffBallRoute::GortatRoute, 25),
        )
        .unwrap();
    view.tick = 21;
    assert_eq!(
        state.open_window(&view, ObservedPlay::Continuing, false),
        MoveWindow::Keep(active)
    );
    view.instruction = Some(CoachInstruction {
        sent_tick: 21,
        ..instruction
    });
    assert_eq!(
        state.open_window(&view, ObservedPlay::Continuing, false),
        MoveWindow::Request
    );
    assert_eq!(state.active(), None);
}
