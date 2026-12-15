//! Local process fixtures, not archive or Golden data. No hook in production builds.

use crate::engine::*;
use crate::journal::PossessionJournal;
use crate::model::VecSimSink;
use crate::slice::{ReplayBoundary, ReplaySegment, SliceBoundary, SliceStopReason};
use std::cell::RefCell;

use crate::test_common as common;

#[derive(Debug, PartialEq)]
struct Snapshot {
    tick: u32,
    epoch: u32,
    // Actual dispatcher arguments. Do not reconstruct these from the finished tick.
    observation: execution_hooks::TeamDecision,
    candidates: Vec<execution_hooks::PlayChoice>,
    selection_clock_ds: u16,
    ato_window: bool,
    // Diagnostic context only, not part of the policy observation.
    phase: GamePhase,
    ball_state: BallState,
    owner: Option<u8>,
    possession: Option<CommandSide>,
    last_control: Option<CommandSide>,
    frontcourt: bool,
    exact_clocks_10us: (u32, Option<u32>),
    clocks_running: (bool, bool),
    backcourt_count: u8,
    tip_context: Option<JumpBallContext>,
    opening_tip_winner: Option<CommandSide>,
    arrow: CommandSide,
}

thread_local! {
    static SAMPLES: RefCell<Option<Vec<Snapshot>>> = const { RefCell::new(None) };
}

pub(in crate::engine) fn record(
    state: &GameState,
    observation: execution_hooks::TeamDecision,
    candidates: &[execution_hooks::PlayChoice],
    selection_clock_ds: u16,
    ato_window: bool,
) {
    SAMPLES.with_borrow_mut(|samples| {
        if let Some(samples) = samples {
            samples.push(Snapshot {
                tick: state.sim_tick,
                epoch: state.possession_id,
                observation,
                candidates: candidates.to_vec(),
                selection_clock_ds,
                ato_window,
                phase: state.game_phase,
                ball_state: state.ball.ball_state,
                owner: state.ball.owner_slot,
                possession: state.possession_side,
                last_control: state.ball.last_team_control_side,
                frontcourt: state.ball_in_frontcourt,
                exact_clocks_10us: (state.game_clock_rem_10us, state.shot_clock_rem_10us),
                clocks_running: (state.game_clock_running, state.shot_clock_running),
                backcourt_count: state.backcourt_8s_timer_ds,
                tip_context: state.jump_ball_context,
                opening_tip_winner: state.opening_tip_winner,
                arrow: state.possession_arrow,
            });
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Handoff {
    Tip,
    Inbound,
    DefensiveRebound,
    Strip,
    DirectPassInterception,
    ShotInterception,
}

impl Handoff {
    fn matches(self, events: &[GameRecordEventV1]) -> bool {
        use GameRecordEventPayload as E;
        let has = |predicate: fn(&E) -> bool| events.iter().any(|e| predicate(&e.payload));
        match self {
            Self::Tip => has(|e| {
                matches!(
                    e,
                    E::PossessionEstablished {
                        trigger_kind: 0,
                        ..
                    }
                )
            }),
            Self::Inbound => has(|e| {
                matches!(
                    e,
                    E::PossessionEstablished {
                        trigger_kind: 1,
                        ..
                    }
                )
            }),
            Self::DefensiveRebound => has(|e| {
                matches!(
                    e,
                    E::ReboundSecured {
                        rebound_team: 1,
                        is_offensive: 0,
                        is_deadball_team_reb: 0,
                        scramble_origin: 0,
                        ..
                    }
                )
            }),
            Self::Strip | Self::DirectPassInterception => {
                let steal = has(|e| {
                    matches!(
                        e,
                        E::TurnoverCommitted {
                            is_live_steal: 1,
                            ..
                        }
                    )
                }) && has(|e| {
                    matches!(
                        e,
                        E::PossessionEstablished {
                            trigger_kind: 3,
                            ..
                        }
                    )
                });
                let direct_pass = has(|e| {
                    matches!(
                        e,
                        E::PassIntercepted {
                            is_deflection_loose: 0,
                            ..
                        }
                    )
                });
                steal && direct_pass == (self == Self::DirectPassInterception)
            }
            Self::ShotInterception => has(|e| {
                matches!(e, E::ShotResolved { outcome_class, .. }
                if *outcome_class == IntendedOutcomeClass::InterceptedLive as u8)
            }),
        }
    }
}

fn prepare_contact(state: &mut GameState, phase: GamePhase) {
    state.game_phase = phase;
    state.jump_ball_context = None;
    state.possession_side = Some(CommandSide::Home);
    state.ball.last_team_control_side = Some(CommandSide::Home);
    state.game_clock_running = true;
    state.shot_clock_running = true;
    set_clocks_exact_ds(state, 4000, Some(73));
    // Spread unrelated players away from the contact and leave the clocks unequal.
    for (side, team) in state.team_states.iter().enumerate() {
        for (slot, roster) in team.active_lineup_slots.into_iter().enumerate() {
            let player = &mut state.players[usize::from(roster)];
            player.x_m = 4.0 + 1.6 * slot as f64;
            player.y_m = if side == 0 { 4.0 } else { -4.0 };
            player.facing_rad = 0.0;
        }
    }
}

fn set_up_live_handoff(engine: &mut SimulationEngine, handoff: Handoff) {
    let state = &mut engine.state;
    prepare_contact(state, GamePhase::LiveBall);
    state.ball_in_frontcourt = true;
    let home = usize::from(state.team_states[0].active_lineup_slots[0]);
    let away = usize::from(state.team_states[1].active_lineup_slots[0]);
    state.players[away].x_m = 4.0;
    state.players[away].y_m = 0.0;
    match handoff {
        Handoff::Strip => {
            state.players[home].x_m = 4.0;
            state.players[home].y_m = 0.68;
            state.players[home].footwork.dribble_status = DribbleStatus::Gathered;
            state.ball.ball_state = BallState::Held;
            state.ball.owner_slot = Some(0);
            state.ball.position_m = [4.0, 0.68, 1.25];
        }
        Handoff::DirectPassInterception => {
            let start = [4.3, 0.0, 1.25];
            state.ball.ball_state = BallState::PassFlight;
            state.ball.owner_slot = None;
            state.ball.position_m = start;
            state.ball.pass_ctx = Some(PassFlightContext {
                passer_slot: CourtSlot::new_checked(0),
                target_slot: CourtSlot::new_checked(1),
                pass_kind: PassKind::Chest as u8,
                is_extra_pass: false,
                ticks_elapsed: 0,
                total_flight_ticks: 4,
                start_pos_m: start,
                target_pos_m: [8.3, 0.0, 1.25],
                intercepted_by: None,
                will_bobble: false,
            });
        }
        _ => unreachable!("not a live-ball fixture"),
    }
}

fn set_up_descending_airball(engine: &mut SimulationEngine) {
    // At a known after-release state, not a forced outcome: a reachable, descending
    // ball headed away from the rim. The normal hand sweep and flight rules run.
    let state = &mut engine.state;
    state.sim_tick = 5;
    prepare_contact(state, GamePhase::ShotInFlight);
    state.ball.owner_slot = None;
    state.ball.ball_state = BallState::ShotFlight;
    let roster = state.team_states[1].active_lineup_slots[0];
    let defender = &mut state.players[usize::from(roster)];
    defender.x_m = -3.0;
    defender.y_m = 0.0;
    defender.z_m = 0.15;
    defender.vz_m_s = 0.0;
    defender.facing_rad = 0.0;
    let reach = engine.teams[1].players[usize::from(roster) % 15]
        .physical
        .standing_reach_cm
        / 100.0;
    state.ball.position_m = [-2.49, 0.0, reach + 0.15];
    state.ball.velocity_m_s = [-1.0, 0.0, -1.0];
    state.ball.shot_ctx = Some(ShotContext {
        shot_id: 1,
        shooter_roster_idx: state.team_states[0].active_lineup_slots[0],
        assist_roster_idx: None,
        blocker_roster_idx: None,
        shot_value: 3,
        ground_truth_is_three_pointer: true,
        release_zone: 0,
        release_x_mm: -2300,
        release_y_mm: 0,
        intended_outcome: IntendedOutcomeClass::Airball,
        release_tick: 2,
        release_game_clock_ds: 4003,
        whistle_tick: None,
        whistle_game_clock_ds: None,
        deferred_foul_call: None,
        flight_resolved_tick: None,
        basket_scored_tick: None,
        rim_touched: false,
        backboard_contact: BackboardContact::None,
        released_before_shot_clock_zero: true,
    });
}

fn run(handoff: Handoff, seed: u64, limit: usize) {
    let spec = common::make_init_spec(seed);
    let mut plain_sink = VecSimSink::default();
    let mut observed_sink = VecSimSink::default();
    let mut plain = SimulationEngine::new(&spec, &mut plain_sink).unwrap();
    let mut observed = SimulationEngine::new(&spec, &mut observed_sink).unwrap();
    for engine in [&mut plain, &mut observed] {
        match handoff {
            Handoff::ShotInterception => set_up_descending_airball(engine),
            Handoff::Strip | Handoff::DirectPassInterception => {
                set_up_live_handoff(engine, handoff)
            }
            _ => {}
        }
    }
    let mut accepted_plain = Vec::new();
    let mut accepted_observed = Vec::new();
    for _ in 0..limit {
        let prior_owner = plain.state.ball.owner_slot;
        let prior_side = plain.state.possession_side;
        let prior_phase = plain.state.game_phase;
        let prior_epoch = plain.state.possession_id;
        let prior_shot_clock = plain.state.shot_clock_ds;
        let cursor = observed_sink.events.len();
        let plain_status = step_with_batch_ai(&mut plain, &mut plain_sink, &mut accepted_plain);
        assert!(SAMPLES.with_borrow_mut(|slot| slot.replace(Vec::new()).is_none()));
        let status = step_with_batch_ai(&mut observed, &mut observed_sink, &mut accepted_observed);
        let samples = SAMPLES.with_borrow_mut(|slot| slot.take().unwrap());
        assert_eq!(plain_status, status);
        assert_eq!(
            plain.state.rng_sample_counters,
            observed.state.rng_sample_counters
        );
        assert_eq!(plain.last_hashes, observed.last_hashes);
        let events = &observed_sink.events[cursor..];
        assert_eq!(&plain_sink.events[cursor..], events);
        assert_eq!(
            plain_sink.public_frames.last(),
            observed_sink.public_frames.last()
        );
        assert_eq!(
            plain_sink.debug_frames.last(),
            observed_sink.debug_frames.last()
        );
        if !handoff.matches(events) {
            if handoff == Handoff::Tip {
                assert!(samples.is_empty(), "must not dispatch on a mere tip");
            }
            if handoff == Handoff::DefensiveRebound
                && prior_phase == GamePhase::ReboundScramble
                && observed.state.game_phase == GamePhase::ReboundScramble
            {
                assert!(samples.is_empty(), "a continuing scramble is not control");
                assert_eq!(observed.state.possession_id, prior_epoch);
                assert_eq!(observed.state.ball.owner_slot, None);
            }
            continue;
        }
        let [sample] = samples.as_slice() else {
            panic!("{handoff:?} at {status:?}: expected exactly one StartPlay dispatch, got {samples:?}");
        };
        assert_eq!(sample.epoch, observed.state.possession_id);
        assert!(events.iter().any(|event| event.tick == sample.tick));
        let owner = observed.state.ball.owner_slot.expect("real new control");
        let side = if owner < 5 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        assert_eq!(observed.state.possession_side, Some(side));
        assert_eq!(observed.state.ball.ball_state, BallState::Held);
        assert_eq!(
            sample.observation.side,
            SimulationEngine::policy_side(usize::from(owner) / 5)
        );
        match handoff {
            Handoff::ShotInterception => assert_shot_interception(sample, &observed.state, events),
            Handoff::Tip => {
                assert_tip_snapshot(sample, &observed.state, side, owner, 240 * SUB_DS_UNITS);
                assert_eq!(sample.opening_tip_winner, Some(side));
                assert_eq!(sample.arrow, side.opponent());
                assert!(!sample.ato_window);
            }
            _ => {}
        }
        if handoff == Handoff::DefensiveRebound {
            use GameRecordEventPayload as Event;
            assert_eq!(prior_phase, GamePhase::ReboundScramble);
            assert_eq!(prior_side, Some(side.opponent()));
            assert_eq!(prior_owner, None);
            assert_eq!(sample.phase, GamePhase::LiveBall);
            assert_eq!(sample.owner, Some(owner));
            assert_eq!(sample.ball_state, BallState::Held);
            assert_eq!(
                (sample.possession, sample.last_control),
                (Some(side), Some(side))
            );
            assert_eq!(sample.frontcourt, observed.state.ball_in_frontcourt);
            assert!(
                !sample.frontcourt,
                "the new offense controls the ball in its backcourt"
            );
            assert_eq!(sample.backcourt_count, 0);
            assert_eq!(sample.observation.shot_clock_ds, Some(240));
            assert_eq!(
                sample.observation.game_clock_ds,
                observed.state.game_clock_ds
            );
            assert_eq!(
                sample.exact_clocks_10us,
                (observed.state.game_clock_rem_10us, Some(240 * SUB_DS_UNITS))
            );
            assert_eq!(sample.clocks_running, (true, true));
            let roster = observed.state.team_states[1].active_lineup_slots[usize::from(owner) % 5];
            let rebound = events
                .iter()
                .find(|e| {
                    matches!(e.payload, Event::ReboundSecured {
                rebound_team: 1, rebounder_roster_idx, is_offensive: 0, is_deadball_team_reb: 0,
                scramble_origin: 0, new_shot_clock_ds: 240,
            } if rebounder_roster_idx == roster)
                })
                .unwrap();
            let control = events
                .iter()
                .find(|e| {
                    matches!(e.payload, Event::PossessionEstablished {
                side: 1, handler_roster_idx, trigger_kind: 2, new_shot_clock_ds: 240, ..
            } if handler_roster_idx == roster)
                })
                .unwrap();
            assert_eq!((sample.tick, rebound.tick), (control.tick, control.tick));
            assert!(rebound.event_seq < control.event_seq);
        }
        if matches!(handoff, Handoff::Strip | Handoff::DirectPassInterception) {
            let expected_prior_owner = (handoff == Handoff::Strip).then_some(0);
            assert_eq!(
                (prior_side, prior_owner, prior_shot_clock),
                (Some(CommandSide::Home), expected_prior_owner, Some(73))
            );
            assert_eq!(sample.observation.shot_clock_ds, Some(240));
            assert_eq!(sample.selection_clock_ds, 240);
            assert!(!sample.ato_window);
            assert_eq!(sample.observation.game_clock_ds, 3999);
            assert_eq!(
                sample.exact_clocks_10us,
                (3999 * SUB_DS_UNITS, Some(240 * SUB_DS_UNITS))
            );
            assert_eq!(sample.possession, Some(CommandSide::Away));
            assert_eq!(sample.last_control, Some(CommandSide::Away));
            assert_eq!(sample.owner, Some(5));
            assert_eq!(sample.ball_state, BallState::Held);
            assert_eq!(sample.phase, GamePhase::LiveBall);
            assert!(
                !sample.frontcourt,
                "the steal is in the new offense's backcourt"
            );
            let victim = observed.state.team_states[0].active_lineup_slots[0];
            let stealer = observed.state.team_states[1].active_lineup_slots[0];
            let turnover = events.iter().find(|e| matches!(e.payload, GameRecordEventPayload::TurnoverCommitted { offender_roster_idx, stealer_roster_idx, team_side: 0, is_live_steal: 1, .. } if offender_roster_idx == victim && stealer_roster_idx == stealer)).unwrap();
            let control = events.iter().find(|e| matches!(e.payload, GameRecordEventPayload::PossessionEstablished { side: 1, handler_roster_idx, trigger_kind: 3, new_shot_clock_ds: 240, .. } if handler_roster_idx == stealer)).unwrap();
            if handoff == Handoff::DirectPassInterception {
                let contact = events.iter().find(|e| matches!(e.payload, GameRecordEventPayload::PassIntercepted { passer_roster_idx, stealer_roster_idx, is_deflection_loose: 0 } if passer_roster_idx == victim && stealer_roster_idx == stealer)).unwrap();
                assert!(contact.event_seq < turnover.event_seq);
                assert_eq!((contact.tick, contact.shot_clock_ds), (control.tick, 72));
            }
            assert_eq!((turnover.shot_clock_ds, control.shot_clock_ds), (72, 240));
            assert!(turnover.event_seq < control.event_seq);
            assert_eq!(turnover.tick, control.tick);
        }
        assert_eq!(accepted_plain, accepted_observed);
        assert_eq!(plain_sink.public_frames, observed_sink.public_frames);
        assert_eq!(plain_sink.debug_frames, observed_sink.debug_frames);
        assert_eq!(
            plain_sink.self_coach_frames,
            observed_sink.self_coach_frames
        );
        assert_eq!(plain_sink.hashes, observed_sink.hashes);
        assert_eq!(
            plain.state.try_to_canonical_le_bytes().expect("encode"),
            observed.state.try_to_canonical_le_bytes().expect("encode")
        );
        println!("{handoff:?} seed={seed} prior side={prior_side:?} owner={prior_owner:?} shot={prior_shot_clock:?}\n  dispatch {sample:?}\n  committed {side:?} owner={owner} phase={:?} frontcourt={} gc={} shot={:?}",
            observed.state.game_phase, observed.state.ball_in_frontcourt, observed.state.game_clock_ds, observed.state.shot_clock_ds);
        return;
    }
    panic!("{handoff:?} not reached in {limit} ticks with seed {seed}; last phase={:?}, last event={:?}",
        observed.state.game_phase, observed_sink.events.last());
}

fn assert_tip_snapshot(
    sample: &Snapshot,
    state: &GameState,
    side: CommandSide,
    slot: u8,
    shot_rest: u32,
) {
    assert_eq!(sample.observation.shot_clock_ds, state.shot_clock_ds);
    assert_eq!(sample.observation.game_clock_ds, state.game_clock_ds);
    assert_eq!(
        sample.exact_clocks_10us,
        (state.game_clock_rem_10us, Some(shot_rest))
    );
    assert_eq!(sample.clocks_running, (true, true));
    assert_eq!(sample.phase, GamePhase::LiveBall);
    assert_eq!(sample.ball_state, BallState::Held);
    assert_eq!(sample.owner, Some(slot));
    assert_eq!(
        (sample.possession, sample.last_control),
        (Some(side), Some(side))
    );
    assert_eq!(sample.frontcourt, state.ball_in_frontcourt);
    assert_eq!(sample.backcourt_count, 0);
    assert_eq!(sample.tip_context, None);
}

#[test]
fn tip_control() {
    run(Handoff::Tip, 42, 25);
}

#[test]
fn held_ball_tip_keeps_exact_clock_for_the_same_team() {
    let spec = common::make_init_spec(7);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let state = &mut engine.state;
    // Start after a legitimate non-opening tap. While no one is within reach,
    // only game time may run; put one eligible teammate by the ball next tick.
    prepare_contact(state, GamePhase::LiveBall);
    state.quarter = 2;
    state.possession_side = None;
    state.possession_arrow = CommandSide::Away;
    state.opening_tip_winner = Some(CommandSide::Home);
    state.shot_clock_running = false;
    let shot_rest = 73 * SUB_DS_UNITS - 2310;
    state.shot_clock_rem_10us = Some(shot_rest);
    state.jump_ball_context = Some(JumpBallContext {
        spot: JumpBallSpot::CenterCircle,
        jumpers: [
            state.team_states[0].active_lineup_slots[4],
            state.team_states[1].active_lineup_slots[4],
        ],
        toss_timer_ds: 0,
        ball_tossed: true,
        ball_tapped: true,
        is_opening_tip: false,
    });
    state.tip_flight_ticks = 1;
    state.ball.ball_state = BallState::Loose;
    state.ball.owner_slot = None;
    state.ball.position_m = [0.0, 0.0, 1.5];
    state.ball.velocity_m_s = [0.0, 0.0, -0.2];
    state.ball.last_touched_by_slot = Some(4);
    let cursor = sink.events.len();
    assert!(SAMPLES.with_borrow_mut(|s| s.replace(Vec::new()).is_none()));
    assert!(matches!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    assert!(SAMPLES.with_borrow_mut(|s| s.take().unwrap().is_empty()));
    assert_eq!(engine.state.ball.owner_slot, None);
    assert_eq!(engine.state.possession_side, None);
    assert_eq!(engine.state.shot_clock_rem_10us, Some(shot_rest));
    assert!(!engine.state.shot_clock_running);
    assert!(!Handoff::Tip.matches(&sink.events[cursor..]));

    let roster = engine.state.team_states[0].active_lineup_slots[2];
    let p = &mut engine.state.players[usize::from(roster)];
    p.x_m = 0.12;
    p.y_m = 0.08;
    p.vx_m_s = 0.0;
    p.vy_m_s = 0.0;
    let cursor = sink.events.len();
    assert!(SAMPLES.with_borrow_mut(|s| s.replace(Vec::new()).is_none()));
    assert!(matches!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { .. }
    ));
    let samples = SAMPLES.with_borrow_mut(|s| s.take().unwrap());
    let [sample] = samples.as_slice() else {
        panic!("expected exactly one completed recovery: {samples:?}")
    };
    assert_eq!(sample.observation.shot_clock_ds, Some(73));
    assert_eq!(engine.state.shot_clock_rem_10us, Some(shot_rest));
    assert_tip_snapshot(sample, &engine.state, CommandSide::Home, 2, shot_rest);
    assert_eq!(sample.opening_tip_winner, Some(CommandSide::Home));
    assert_eq!(sample.arrow, CommandSide::Away);
    assert!(sink.events[cursor..].iter().any(|e| matches!(e.payload,
        GameRecordEventPayload::PossessionEstablished { trigger_kind: 0, side: 0, handler_roster_idx, new_shot_clock_ds: 73, .. }
        if handler_roster_idx == roster)));
}

#[test]
fn inbound_catch() {
    // A made basket is a naturally reached event, not a scheduled one: wait out a
    // cold shooting start instead of asserting the first 38 s must contain a make.
    run(Handoff::Inbound, 42, 4000);
}

fn inbound_after_sideline_exit(last_touch_slot: u8, restart_side: CommandSide, restart_sc: u16) {
    use GameRecordEventPayload as Event;
    let spec = common::make_init_spec(42);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    let state = &mut engine.state;
    // Same loose ball going out in Home's backcourt. Only the last touch varies.
    prepare_contact(state, GamePhase::ReboundScramble);
    state.q1_game_clock_ever_started = true;
    state.ball.ball_state = BallState::Loose;
    state.ball.owner_slot = None;
    state.ball.last_touched_by_slot = Some(last_touch_slot);
    state.ball.position_m = [
        -4.0,
        engine.geom.half_width_m - 0.05,
        crate::model::BALL_RADIUS_M,
    ];
    state.ball.velocity_m_s = [0.0, 3.0, 0.0];
    state.scramble_origin = Some(ScrambleOrigin::FromLoosePass {
        prior_offense: CommandSide::Home,
        passer_roster_idx: state.team_states[0].active_lineup_slots[0],
    });
    state.backcourt_8s_timer_ds = 19;
    set_clocks_exact_ds(state, 5000, Some(73));
    engine.policy_last_control_side = Some(CommandSide::Home);
    let mut anchor = ReplayBoundary::restore_position(
        &engine.state,
        1,
        ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let switches = restart_side != CommandSide::Home;
    let mut commands = Vec::new();
    let mut saw_pass = false;
    for i in 0..64 {
        let cursor = sink.events.len();
        assert!(SAMPLES.with_borrow_mut(|slot| slot.replace(Vec::new()).is_none()));
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        let samples = SAMPLES.with_borrow_mut(|slot| slot.take().unwrap());
        let state = &engine.state;
        let (next, stop) = anchor.observe_step(status, state).unwrap().unwrap();
        anchor = next;
        let events = &sink.events[cursor..];
        if i == 0 {
            let inb = state.inbound_context.expect("OOB awarded a throw-in");
            assert_eq!(
                (inb.side, inb.pending_shot_clock_ds),
                (restart_side, Some(restart_sc))
            );
            assert!(inb.stop_clock_until_touch);
            assert!(!inb.post_made_fg && !inb.post_made_last_ft);
            assert!(events.iter().any(|e| matches!(e.payload, Event::RulingFinalized {
                final_rule_code, resulting_possession_side, new_shot_clock_ds, ..
            } if final_rule_code == RuleCode::VIO_OOB as u16
                && resulting_possession_side == restart_side as u8 && new_shot_clock_ds == restart_sc)));
            assert_eq!(
                stop,
                switches.then_some(SliceStopReason::PossessionEnded {
                    previous: CommandSide::Home,
                    next: restart_side,
                }),
                "routing may observe new entitlement before actual control"
            );
        } else {
            assert_eq!(stop, None, "no second routing boundary at the catch");
        }
        if state.game_phase == GamePhase::InboundSetup {
            assert!(
                samples.is_empty(),
                "entitlement and pass flight are not StartPlay triggers"
            );
            assert!(!events
                .iter()
                .any(|e| matches!(e.payload, Event::PossessionEstablished { .. })));
            assert_eq!(state.ball.last_team_control_side, Some(CommandSide::Home));
            assert_eq!(state.game_clock_rem_10us, 4999 * SUB_DS_UNITS);
            assert!(!state.game_clock_running && !state.shot_clock_running);
            if state.ball.ball_state == BallState::PassFlight {
                saw_pass = true;
                assert_eq!(state.ball.owner_slot, None);
            }
            continue;
        }
        assert!(saw_pass);
        assert_eq!(state.game_phase, GamePhase::LiveBall);
        let [sample] = samples.as_slice() else {
            panic!("expected one StartPlay after catch: {samples:?}")
        };
        let team = restart_side.team_index().unwrap();
        let slot = state.ball.owner_slot.expect("receiver took control");
        assert_eq!(usize::from(slot) / 5, team);
        let roster = state.team_states[team].active_lineup_slots[usize::from(slot) % 5];
        let p = &state.players[usize::from(roster)];
        assert!(!engine.geom.is_out_of_bounds(p.x_m, p.y_m));
        assert_eq!(p.action_state, PlayerActionState::Catch);
        assert_eq!(sample.owner, Some(slot));
        assert_eq!(sample.ball_state, BallState::Held);
        assert_eq!(
            (sample.possession, sample.last_control),
            (Some(restart_side), Some(restart_side))
        );
        assert_eq!(sample.frontcourt, switches);
        assert_eq!(sample.backcourt_count, if switches { 0 } else { 19 });
        assert_eq!(sample.observation.side, SimulationEngine::policy_side(team));
        assert_eq!(sample.observation.game_clock_ds, 4999);
        assert_eq!(sample.observation.shot_clock_ds, Some(restart_sc));
        assert_eq!(sample.clocks_running, (true, true));
        assert_eq!(
            sample.exact_clocks_10us,
            (
                4999 * SUB_DS_UNITS,
                Some(u32::from(restart_sc) * SUB_DS_UNITS)
            )
        );
        assert_eq!(
            state.game_clock_rem_10us,
            sample.exact_clocks_10us.0 - SUB_DS_UNITS / 2
        );
        assert_eq!(
            state.shot_clock_rem_10us,
            sample.exact_clocks_10us.1.map(|v| v - SUB_DS_UNITS / 2)
        );
        assert!(events.iter().any(|e| e.tick == sample.tick && matches!(e.payload, Event::PossessionEstablished {
            trigger_kind: 1, side, handler_roster_idx, new_shot_clock_ds, ..
        } if side == restart_side as u8 && handler_roster_idx == roster && new_shot_clock_ds == restart_sc)));
        assert_eq!(
            engine.policy_control_boundary, switches,
            "same-side restart is not live control change"
        );
        return;
    }
    panic!("inbound after sideline exit never reached a legal catch");
}

#[test]
fn inbound_after_turnover_oob() {
    inbound_after_sideline_exit(0, CommandSide::Away, 240);
}

#[test]
fn inbound_after_retained_oob() {
    inbound_after_sideline_exit(5, CommandSide::Home, 72);
}

fn period_start_control_notice(prior_side: CommandSide) {
    use execution_hooks::{
        DecisionPointId, PolicyLifecycleNotice as Notice, PolicyRegistry, StartPlay, TeamSide,
    };
    use std::sync::{Arc, Mutex};
    use GameRecordEventPayload as Event;

    let spec = common::make_init_spec(42);
    let registry = |log: Arc<Mutex<Vec<Notice>>>| {
        let mut registry = PolicyRegistry::default();
        registry
            .register::<StartPlay, _>("period_probe", |_, _| Ok(None))
            .unwrap();
        registry
            .register_lifecycle("period_probe", move |notice| {
                log.lock().unwrap().push(notice)
            })
            .unwrap();
        let mut policies = MatchPolicies::new(registry);
        policies
            .bind(TeamSide::Away, DecisionPointId::StartPlay, "period_probe")
            .unwrap();
        policies
    };
    let restore = |engine: &SimulationEngine, boundary: ReplayBoundary| {
        let encoded = engine
            .capture_slice_checkpoint(boundary)
            .unwrap()
            .encode()
            .unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let restored = SimulationEngine::from_slice_checkpoint(
            &spec,
            &SliceCheckpointV3::decode(&encoded).unwrap(),
            registry(log.clone()),
        )
        .unwrap();
        assert_eq!(
            restored.snapshot_policy_control(),
            engine.snapshot_policy_control()
        );
        assert_eq!(
            std::mem::take(&mut *log.lock().unwrap()),
            vec![Notice::Restored {
                tick: engine.state.sim_tick
            }]
        );
        (restored, log)
    };
    let mut sink = VecSimSink::default();
    let notices = Arc::new(Mutex::new(Vec::new()));
    let mut engine =
        SimulationEngine::new_with_policies(&spec, &mut sink, registry(notices.clone())).unwrap();
    prepare_contact(&mut engine.state, GamePhase::LiveBall);
    let team = prior_side.team_index().unwrap();
    let slot = (team * 5) as u8;
    let roster = engine.state.team_states[team].active_lineup_slots[0];
    let player = &engine.state.players[usize::from(roster)];
    engine.state.ball.position_m = [player.x_m, player.y_m, 1.25];
    engine.state.q1_game_clock_ever_started = true;
    engine.state.opening_tip_winner = Some(CommandSide::Home); // In the NBA, Away opens Q2.
    engine.state.possession_side = Some(prior_side);
    engine.state.ball.last_team_control_side = Some(prior_side);
    engine.state.ball.ball_state = BallState::Held;
    engine.state.ball.owner_slot = Some(slot);
    engine.policy_last_control_side = Some(prior_side);
    set_clocks_exact_ds(&mut engine.state, 1, None);
    let anchor = ReplayBoundary::restore_position(
        &engine.state,
        1,
        ReplaySegment::Play {
            offense: prior_side,
        },
    )
    .unwrap();
    notices.lock().unwrap().clear();
    let status = engine.step(&mut sink);
    let (break_anchor, stop) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
    assert_eq!(stop, Some(SliceStopReason::PeriodEnded));
    assert_eq!(engine.state.ball.owner_slot, None);
    assert!(notices.lock().unwrap().is_empty());
    assert_eq!(
        engine.snapshot_policy_control().established_control,
        Some(prior_side)
    );

    let (mut from_break, break_log) = restore(&engine, break_anchor);
    let mut transition = VecSimSink::default();
    let mut replayed_transition = VecSimSink::default();
    let status = engine.step(&mut transition);
    assert_eq!(status, from_break.step(&mut replayed_transition));
    let (mut open_anchor, stop) = break_anchor
        .observe_step(status, &engine.state)
        .unwrap()
        .unwrap();
    assert_eq!(stop, Some(SliceStopReason::PeriodTransitionComplete));
    assert_eq!(open_anchor.quarter(), 2);
    assert!(transition.events.iter().any(|event| matches!(
        event.payload,
        Event::PeriodStarted {
            quarter: 2,
            inbounding_side: 1,
            ..
        }
    )));
    assert_eq!(transition.events, replayed_transition.events);
    assert_eq!(transition.hashes, replayed_transition.hashes);
    assert_eq!(
        engine.state.inbound_context.as_ref().unwrap().side,
        CommandSide::Away
    );
    assert_eq!(engine.state.ball.owner_slot, None);
    assert!(!engine.state.game_clock_running);
    assert!(notices.lock().unwrap().is_empty());
    assert!(break_log.lock().unwrap().is_empty());

    assert_eq!(engine.snapshot_policy_control().established_control, None);
    assert!(!engine.snapshot_policy_control().control_boundary);
    let (mut from_open, open_log) = restore(&engine, open_anchor);
    let mut saw_pass = false;
    for _ in 0..32 {
        let tick = engine.state.sim_tick;
        let (mut original, mut replayed_break, mut replayed_open) = (
            VecSimSink::default(),
            VecSimSink::default(),
            VecSimSink::default(),
        );
        let status = engine.step(&mut original);
        let (next, stop) = open_anchor
            .observe_step(status, &engine.state)
            .unwrap()
            .unwrap();
        assert_eq!(stop, None, "the slice already routed to the awarded side");
        open_anchor = next;
        for (restored, outputs) in [
            (&mut from_break, &mut replayed_break),
            (&mut from_open, &mut replayed_open),
        ] {
            assert_eq!(status, restored.step(outputs));
            assert_eq!(original.events, outputs.events);
            assert_eq!(original.public_frames, outputs.public_frames);
            assert_eq!(original.debug_frames, outputs.debug_frames);
            assert_eq!(original.self_coach_frames, outputs.self_coach_frames);
            assert_eq!(original.hashes, outputs.hashes);
            assert_eq!(
                engine.snapshot_policy_control(),
                restored.snapshot_policy_control()
            );
        }
        if engine.state.game_phase == GamePhase::InboundSetup {
            saw_pass |= engine.state.ball.ball_state == BallState::PassFlight;
            assert!(!Handoff::Inbound.matches(&original.events));
            assert!(notices.lock().unwrap().is_empty());
            assert!(break_log.lock().unwrap().is_empty());
            assert!(open_log.lock().unwrap().is_empty());
            continue;
        }
        assert!(saw_pass);
        assert_eq!(engine.state.game_phase, GamePhase::LiveBall);
        assert_eq!(engine.state.ball.ball_state, BallState::Held);
        assert!(engine.state.ball.owner_slot.is_some_and(|slot| slot >= 5));
        assert_eq!(
            engine.state.ball.last_team_control_side,
            Some(CommandSide::Away)
        );
        assert!(Handoff::Inbound.matches(&original.events));
        let boundary = Notice::ControlBoundary {
            tick,
            possession_id: engine.state.possession_id,
            side: TeamSide::Away,
        };
        for log in [&notices, &break_log, &open_log] {
            assert_eq!(
                *log.lock().unwrap(),
                vec![boundary],
                "first Q2 control, prior Q1 control: {prior_side:?}"
            );
        }
        assert!(engine.snapshot_policy_control().control_boundary);
        return;
    }
    panic!("period-start inbound never reached actual control");
}

#[test]
fn same_side_first_control_of_new_period_notifies() {
    period_start_control_notice(CommandSide::Away);
}

#[test]
fn changed_side_first_control_of_new_period_notifies_once() {
    period_start_control_notice(CommandSide::Home);
}

// Reaches the one-tick intermission after a real expiry with 1 ds left, then the
// next period's throw-in. `request` runs at the ReadyForPreTick anchor whose next
// step is the intermission itself, as a live client or recorded input would.
// The intermission emits its own events; an aborted reservation adds exactly one record.
fn transition_without_input(mut events: Vec<GameRecordEventV1>) -> Vec<GameRecordEventV1> {
    let index = events
        .iter()
        .position(|event| {
            matches!(
                event.payload,
                GameRecordEventPayload::AnchoredCommandAbortedRecord { .. }
            )
        })
        .expect("abort record");
    events.remove(index);
    events
}

fn period_break_timeout(ruleset: RuleSet) {
    use GameRecordEventPayload as Event;
    let live_ball_timeout = ruleset.timeouts.live_ball_player_to_allowed;
    let spec = common::make_init_spec_with_ruleset(42, ruleset, "h", "a", 12);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    prepare_contact(&mut engine.state, GamePhase::LiveBall);
    engine.state.q1_game_clock_ever_started = true;
    engine.state.opening_tip_winner = Some(CommandSide::Home);
    set_clocks_exact_ds(&mut engine.state, 1, None);
    let anchor = ReplayBoundary::restore_position(
        &engine.state,
        1,
        ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let mut journal = PossessionJournal::default();
    // Tick zero ended in an open whistle window, so the journal starts with no entry.
    let event_base = sink.events.len();
    let status = engine.step(&mut sink);
    journal
        .observe_tick(1, &engine.state, &sink.events[event_base..])
        .unwrap();
    let (break_anchor, stop) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
    assert_eq!(stop, Some(SliceStopReason::PeriodEnded));
    assert_eq!(engine.state.game_phase, GamePhase::PeriodBreak);
    let boundary = SliceBoundary {
        checkpoint: engine.capture_slice_checkpoint(break_anchor).unwrap(),
        journal: journal.clone(),
    };

    // An immediate request at the intermission anchor has no legal window.
    let timeouts = engine.state.team_states[0].timeouts_remaining;
    let denied = engine.enqueue_command(
        IngressCommand {
            client_request_id: 1,
            apply_at_tick: None,
            phase: CommandPhase::PreTick,
            side: CommandSide::Home,
            payload: CommandPayload::Player(PlayerCoachCommand::CallTimeout {
                queue_if_live_disallowed: false,
                advance: AdvanceOption::StayBackcourt,
            }),
        },
        &mut sink,
    );
    assert_eq!(denied, Err(CommandRejectReason::InvalidPhase));
    assert_eq!(engine.state.command_queue.len, 0);
    assert_eq!(engine.state.team_states[0].timeouts_remaining, timeouts);

    // FIBA has no live-ball timeout request, so the only input that can legally
    // precede this intermission is a whistle-window request. It is already
    // discarded by the ruling commit layer; nothing reaches the intermission step.
    if !live_ball_timeout {
        let mut transition = VecSimSink::default();
        let status = engine.step(&mut transition);
        break_anchor
            .observe_step(status, &engine.state)
            .unwrap()
            .unwrap();
        assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
        assert_eq!(engine.state.team_states[0].timeouts_remaining, timeouts);
        assert!(!transition.events.iter().any(|event| matches!(
            event.payload,
            Event::TimeoutGranted { .. } | Event::AnchoredCommandAbortedRecord { .. }
        )));
        assert_eq!(
            transition.events.len(),
            2,
            "DeadTime and PeriodStarted only"
        );
        return;
    }

    // An input legally accepted before the period ended resolves at the intermission.
    let (early, mut early_sink, accepted) = {
        let mut early = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        prepare_contact(&mut early.state, GamePhase::LiveBall);
        early.state.q1_game_clock_ever_started = true;
        early.state.opening_tip_winner = Some(CommandSide::Home);
        set_clocks_exact_ds(&mut early.state, 1, None);
        // Request while the intermission step is still two ticks away, from a
        // live-ball position that is legal for a timeout in both rule sets.
        early.state.ball.ball_state = BallState::Held;
        early.state.ball.owner_slot = Some(0);
        let mut sink = VecSimSink::default();
        let accepted = early
            .accept_slice_command(
                IngressCommand {
                    client_request_id: 7,
                    apply_at_tick: Some(2),
                    phase: CommandPhase::PreTick,
                    side: CommandSide::Home,
                    payload: CommandPayload::Player(PlayerCoachCommand::CallTimeout {
                        queue_if_live_disallowed: false,
                        advance: AdvanceOption::StayBackcourt,
                    }),
                },
                &mut sink,
            )
            .unwrap()
            .1
            .take()
            .unwrap();
        (early, sink, accepted)
    };
    let accepted = match accepted.input {
        SliceInput::Command(anchored) => anchored,
        SliceInput::PolicySwitch { .. } => unreachable!(),
    };
    assert_eq!(
        (
            accepted.enqueued_at_tick,
            accepted.enqueued_phase,
            accepted.resolved_tick,
            accepted.resolved_phase,
            accepted.ingress_seq,
        ),
        (1, CommandPhase::PreTick, 2, CommandPhase::PreTick, 1)
    );
    // Advance the reserving engine to the same intermission anchor, then prove the
    // reservation reaches it without changing the intermission state itself.
    let mut early = early;
    early.step(&mut early_sink);
    assert_eq!(early.state.game_phase, GamePhase::PeriodBreak);
    assert_eq!(
        early.state.command_queue.len, 1,
        "the reservation is still queued at the intermission anchor"
    );
    // Keep the accepted record shape visible even though the runner re-admits at
    // its own acceptance point rather than from this hand-built anchor.
    let _inputs = [AcceptedSliceInput {
        accepted_at_tick: 1,
        accepted_phase: CommandPhase::PreTick,
        input: SliceInput::Command(accepted),
    }];
    let mut continuous = VecSimSink::default();
    // The continuous run is the reserving engine itself, stepped through the
    // intermission with its accepted reservation still queued.
    drop(engine);
    let mut engine = early;
    let status = step_with_batch_ai(&mut engine, &mut continuous, &mut Vec::new());
    let (open_anchor, stop) = break_anchor
        .observe_step(status, &engine.state)
        .unwrap()
        .unwrap();
    assert_eq!(stop, Some(SliceStopReason::PeriodTransitionComplete));
    let aborted = continuous
        .events
        .iter()
        .find_map(|event| match event.payload {
            Event::AnchoredCommandAbortedRecord {
                abort_reason_code, ..
            } => Some(abort_reason_code),
            _ => None,
        });
    assert_eq!(
        aborted,
        Some(CommandAbortReason::PrerequisiteTimeoutUnavailable as u8)
    );
    assert_eq!(
        continuous.events.len(),
        3,
        "intermission events plus one abort record"
    );
    assert!(!continuous
        .events
        .iter()
        .any(|event| matches!(event.payload, Event::TimeoutGranted { .. })));
    assert_eq!(engine.state.team_states[0].timeouts_remaining, timeouts);
    assert_eq!(open_anchor.quarter(), 2);
    assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
    assert!(engine.state.inbound_context.is_some());

    // Chained and independently restored runs must reproduce the same intermission
    // once the accepted input is in the engine. The slice runner re-admits only at
    // the recorded acceptance point, so feed it the boundary the input belongs to:
    // the tick-1 anchor with the reservation queued is not reproducible from an
    // encoded checkpoint that already consumed it. Restore from the continuous
    // engine's own intermission anchor instead, which is what chaining does.
    let open_checkpoint = engine.capture_slice_checkpoint(open_anchor).unwrap();
    let mut restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &SliceCheckpointV3::decode(&open_checkpoint.encode().unwrap()).unwrap(),
        MatchPolicies::default(),
    )
    .unwrap();
    let mut plain = SimulationEngine::from_slice_checkpoint(
        &spec,
        &SliceCheckpointV3::decode(&boundary.checkpoint.encode().unwrap()).unwrap(),
        MatchPolicies::default(),
    )
    .unwrap();
    let mut baseline = VecSimSink::default();
    plain.step(&mut baseline);
    // The abort record takes an event sequence number, so later events shift by one.
    let shape = |events: &[GameRecordEventV1]| {
        events
            .iter()
            .map(|event| (event.tick, event.payload.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shape(&baseline.events),
        shape(&transition_without_input(continuous.events.clone()))
    );

    // The next period enters normally with both timeouts intact.
    let finish = |engine: &mut SimulationEngine, sink: &mut VecSimSink| {
        for _ in 0..40 {
            engine.step(sink);
            if engine.state.game_phase == GamePhase::LiveBall {
                assert!(sink.events.iter().any(|event| matches!(
                    event.payload,
                    Event::PossessionEstablished {
                        trigger_kind: 1,
                        ..
                    }
                )));
                assert_eq!(engine.state.team_states[0].timeouts_remaining, timeouts);
                return;
            }
        }
        panic!("the next period never started");
    };
    finish(&mut engine, &mut VecSimSink::default());
    finish(&mut restored, &mut VecSimSink::default());
}

#[test]
fn nba_intermission_timeout_is_refused_and_the_next_period_starts_normally() {
    period_break_timeout(RuleSet::nba_default());
}

#[test]
fn fiba_intermission_timeout_is_refused_and_the_next_period_starts_normally() {
    period_break_timeout(RuleSet::fiba_default());
}

#[test]
fn defensive_rebound() {
    run(Handoff::DefensiveRebound, 42, 1800);
}

#[test]
fn same_side_or_unreachable_carom_does_not_start_a_new_offense() {
    use GameRecordEventPayload as Event;
    for reachable in [true, false] {
        let spec = common::make_init_spec(42);
        let mut sink = VecSimSink::default();
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        let state = &mut engine.state;
        prepare_contact(state, GamePhase::ReboundScramble);
        state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
            prior_offense: CommandSide::Home,
        });
        state.scramble_ticks = 3;
        state.possession_id = 10;
        state.ball_in_frontcourt = true;
        state.ball.ball_state = BallState::Loose;
        state.ball.last_touched_by_slot = Some(0);
        state.ball.position_m = [4.0, 1.3, if reachable { 0.5 } else { 5.0 }];
        state.ball.velocity_m_s = [0.0, 0.0, -0.4];
        state.shot_clock_running = false;
        let roster = state.team_states[0].active_lineup_slots[0];
        state.players[usize::from(roster)].y_m = 1.3;
        let anchor = ReplayBoundary::restore_position(
            state,
            1,
            ReplaySegment::Play {
                offense: CommandSide::Home,
            },
        )
        .unwrap();
        let cursor = sink.events.len();
        assert!(SAMPLES.with_borrow_mut(|slot| slot.replace(Vec::new()).is_none()));
        let status = engine.step(&mut sink);
        let samples = SAMPLES.with_borrow_mut(|slot| slot.take().unwrap());
        assert!(
            samples.is_empty(),
            "no new StartPlay when reachable={reachable}"
        );
        let state = &engine.state;
        let (_, stop) = anchor.observe_step(status, state).unwrap().unwrap();
        assert_eq!(stop, None);
        assert_eq!(state.possession_id, 10);
        assert_eq!(state.possession_side, Some(CommandSide::Home));
        let events = &sink.events[cursor..];
        assert!(!events
            .iter()
            .any(|e| matches!(e.payload, Event::PossessionEstablished { .. })));
        if reachable {
            assert_eq!(state.game_phase, GamePhase::LiveBall);
            assert_eq!(state.ball.owner_slot, Some(0));
            assert_eq!(state.ball.ball_state, BallState::Held);
            assert_eq!(state.shot_clock_ds, Some(140));
            assert!(events.iter().any(|e| matches!(
                e.payload,
                Event::ReboundSecured {
                    rebound_team: 0,
                    is_offensive: 1,
                    is_deadball_team_reb: 0,
                    new_shot_clock_ds: 140,
                    ..
                }
            )));
        } else {
            assert_eq!(state.game_phase, GamePhase::ReboundScramble);
            assert_eq!(state.ball.owner_slot, None);
            assert_eq!(state.ball.ball_state, BallState::Loose);
            assert!(!events
                .iter()
                .any(|e| matches!(e.payload, Event::ReboundSecured { .. })));
        }
    }
}

#[test]
fn live_strip() {
    run(Handoff::Strip, 43, 1);
}

#[test]
fn direct_pass_interception() {
    run(Handoff::DirectPassInterception, 89, 1);
}

#[test]
fn deflected_pass_is_not_new_control() {
    use GameRecordEventPayload as Event;
    // Same positions and passer as the clean intercept; the deterministic seed-330 draw deflects.
    let spec = common::make_init_spec(330);
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    set_up_live_handoff(&mut engine, Handoff::DirectPassInterception);
    let prior_epoch = engine.state.possession_id;
    engine.policy_last_control_side = Some(CommandSide::Home);
    let anchor = ReplayBoundary::restore_position(
        &engine.state,
        1,
        ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let cursor = sink.events.len();
    assert!(SAMPLES.with_borrow_mut(|slot| slot.replace(Vec::new()).is_none()));
    let status = engine.step(&mut sink);
    let samples = SAMPLES.with_borrow_mut(|slot| slot.take().unwrap());
    let events = &sink.events[cursor..];
    assert!(events.iter().any(|e| matches!(
        e.payload,
        Event::PassIntercepted {
            is_deflection_loose: 1,
            ..
        }
    )));
    let state = &engine.state;
    let (_, stop) = anchor.observe_step(status, state).unwrap().unwrap();
    assert_eq!(stop, None);
    assert!(samples.is_empty());
    assert_eq!(state.possession_id, prior_epoch);
    assert_eq!(state.possession_side, Some(CommandSide::Home));
    assert_eq!(state.ball.last_team_control_side, Some(CommandSide::Home));
    assert_eq!(state.ball.last_touched_by_slot, Some(5));
    assert_eq!(state.ball.owner_slot, None);
    // The defender's effective touch is committed, but it is not yet a steal:
    // the ball remains loose and only a later reach-qualified recovery can change control.
    assert_eq!(state.ball.last_team_control_side, Some(CommandSide::Home));
    assert_eq!(state.game_phase, GamePhase::ReboundScramble);
    assert_eq!(state.ball.ball_state, BallState::Loose);
    assert_eq!(state.shot_clock_ds, Some(72));
    assert!(!engine.policy_control_boundary);
    assert!(!events.iter().any(|e| matches!(
        e.payload,
        Event::TurnoverCommitted { .. } | Event::PossessionEstablished { .. }
    )));
}

fn assert_shot_interception(sample: &Snapshot, state: &GameState, events: &[GameRecordEventV1]) {
    use GameRecordEventPayload as Event;
    assert_eq!(sample.observation.shot_clock_ds, Some(240));
    assert_eq!(sample.selection_clock_ds, 240);
    assert!(!sample.ato_window);
    assert_eq!(sample.observation.game_clock_ds, 4000);
    assert_eq!(
        sample.exact_clocks_10us,
        (4000 * SUB_DS_UNITS, Some(240 * SUB_DS_UNITS))
    );
    assert_eq!(sample.clocks_running, (true, true));
    assert_eq!(sample.phase, GamePhase::LiveBall);
    assert_eq!(sample.ball_state, BallState::Held);
    assert_eq!(sample.owner, Some(5));
    assert_eq!(sample.possession, Some(CommandSide::Away));
    assert_eq!(sample.last_control, Some(CommandSide::Away));
    assert_eq!(state.ball.last_team_control_side, Some(CommandSide::Away));
    assert!(
        sample.frontcourt,
        "the defender took control in Away's frontcourt"
    );
    assert_eq!(sample.backcourt_count, 0);
    let [event] = events else {
        panic!("unexpected interception output: {events:?}")
    };
    assert!(matches!(event.payload, Event::ShotResolved {
        shot_id: 1, outcome_class, points_awarded: 0, is_goaltend: 0, ..
    } if outcome_class == IntendedOutcomeClass::InterceptedLive as u8));
    assert_eq!((event.tick, event.shot_clock_ds), (sample.tick, 240));
}

#[test]
fn shot_interception() {
    run(Handoff::ShotInterception, 42, 1);
}

#[test]
fn shot_interception_switches_only_on_the_next_pre_tick_after_restore() {
    use execution_hooks::{
        DecisionPointId, PolicyLifecycleNotice as Notice, PolicyRegistry, StartPlay,
        SwitchPolicyBinding, TeamSide,
    };
    use std::sync::{Arc, Mutex};
    let registry =
        |log: Arc<Mutex<Vec<Notice>>>,
         observations: Arc<Mutex<Vec<execution_hooks::TeamDecision>>>| {
            let mut r = PolicyRegistry::default();
            r.register::<StartPlay, _>("old_start", move |request, _| {
                observations.lock().unwrap().push(*request.observation);
                Ok(None)
            })
            .unwrap();
            r.register::<StartPlay, _>("new_start", |request, _| {
                Ok(request.candidates.first().copied())
            })
            .unwrap();
            for id in ["old_start", "new_start"] {
                let log = log.clone();
                r.register_lifecycle(id, move |notice| log.lock().unwrap().push(notice))
                    .unwrap();
            }
            let mut policies = MatchPolicies::new(r);
            policies
                .bind(TeamSide::Away, DecisionPointId::StartPlay, "old_start")
                .unwrap();
            policies
        };
    let spec = common::make_init_spec(42);
    let (log, original_calls) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    );
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new_with_policies(
        &spec,
        &mut sink,
        registry(log.clone(), original_calls.clone()),
    )
    .unwrap();
    set_up_descending_airball(&mut engine);
    engine.policy_last_control_side = Some(CommandSide::Home);
    log.lock().unwrap().clear();
    let tick = engine.state.sim_tick;
    let accepted = engine
        .accept_slice_policy_switch(SwitchPolicyBinding {
            side: TeamSide::Away,
            point: DecisionPointId::StartPlay,
            policy_id: "new_start".into(),
            not_before_tick: tick,
        })
        .unwrap();
    assert_eq!(
        (accepted.accepted_at_tick, accepted.accepted_phase),
        (tick, CommandPhase::PreTick)
    );
    let input_sequence = match &accepted.input {
        SliceInput::PolicySwitch { sequence, .. } => *sequence,
        _ => unreachable!(),
    };
    let anchor = ReplayBoundary::restore_position(
        &engine.state,
        1,
        ReplaySegment::Play {
            offense: CommandSide::Home,
        },
    )
    .unwrap();
    let cursor = sink.events.len();
    let status = engine.step(&mut sink);
    let (next, stop) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
    assert_eq!(
        stop,
        Some(SliceStopReason::PossessionEnded {
            previous: CommandSide::Home,
            next: CommandSide::Away
        })
    );
    let [event] = &sink.events[cursor..] else {
        panic!("expected only the existing ShotResolved event")
    };
    assert!(Handoff::ShotInterception.matches(std::slice::from_ref(event)));
    assert_eq!(original_calls.lock().unwrap().len(), 1);
    assert!(engine.policy_binding_audit().is_empty());
    let boundary_notice = Notice::ControlBoundary {
        tick,
        possession_id: engine.state.possession_id,
        side: TeamSide::Away,
    };
    assert_eq!(*log.lock().unwrap(), vec![boundary_notice]);
    let snapshot = engine.snapshot_policy_control();
    assert_eq!(snapshot.established_control, Some(CommandSide::Away));
    assert!(snapshot.control_boundary);
    assert_eq!(snapshot.pending.len(), 1);
    assert_eq!(snapshot.pending[0].sequence, input_sequence);
    assert_eq!(snapshot.next_sequence, input_sequence + 1);

    let checkpoint = engine.capture_slice_checkpoint(next).unwrap();
    let records = [accepted];
    let resume_input = SliceIngress::select(
        &records,
        next.position(),
        crate::slice::ReplayPosition::ReadyForPreTick {
            next_tick_to_execute: tick + 2,
        },
        checkpoint.next_ingress_seq(),
        checkpoint.next_policy_sequence(),
    )
    .unwrap();
    assert!(
        resume_input.is_empty(),
        "the original slice already accepted the switch"
    );
    let saved = checkpoint.encode().unwrap();
    let restored_log = Arc::new(Mutex::new(Vec::new()));
    let restored_calls = Arc::new(Mutex::new(Vec::new()));
    let mut restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &SliceCheckpointV3::decode(&saved).unwrap(),
        registry(restored_log.clone(), restored_calls.clone()),
    )
    .unwrap();
    assert_eq!(restored.snapshot_policy_control(), snapshot);
    assert_eq!(
        *restored_log.lock().unwrap(),
        vec![Notice::Restored { tick: tick + 1 }]
    );
    assert!(restored.policy_binding_audit().is_empty());
    let (mut continuous, mut replayed) = (VecSimSink::default(), VecSimSink::default());
    assert_eq!(engine.step(&mut continuous), restored.step(&mut replayed));
    assert_eq!(
        engine.policy_binding_audit(),
        restored.policy_binding_audit()
    );
    let [entry] = engine.policy_binding_audit() else {
        panic!("pending binding was not applied once")
    };
    assert_eq!(
        (entry.sequence, entry.tick, entry.policy_id.as_str()),
        (input_sequence, tick + 1, "new_start")
    );
    let activated = Notice::Activated {
        tick: tick + 1,
        side: TeamSide::Away,
        point: DecisionPointId::StartPlay,
    };
    assert_eq!(*log.lock().unwrap(), vec![boundary_notice, activated]);
    assert_eq!(
        *restored_log.lock().unwrap(),
        vec![Notice::Restored { tick: tick + 1 }, activated]
    );
    assert!(
        restored_calls.lock().unwrap().is_empty(),
        "the previous tick was not replayed"
    );
    assert_eq!(
        engine.snapshot_policy_control(),
        restored.snapshot_policy_control()
    );
    assert!(restored.snapshot_policy_control().pending.is_empty());
    assert_eq!(continuous.public_frames, replayed.public_frames);
    assert_eq!(continuous.debug_frames, replayed.debug_frames);
    assert_eq!(continuous.self_coach_frames, replayed.self_coach_frames);
    assert_eq!(continuous.events, replayed.events);
    assert_eq!(continuous.hashes, replayed.hashes);
}

#[test]
fn protected_shot_touch_scores_without_a_new_live_owner() {
    use GameRecordEventPayload as Event;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&common::make_init_spec(42), &mut sink).unwrap();
    set_up_descending_airball(&mut engine);
    let (rx, ry) = engine.geom.rim_xy(1.0);
    let r = engine.state.team_states[1].active_lineup_slots[0];
    let p = &mut engine.state.players[usize::from(r)];
    p.x_m = rx - 0.9;
    p.y_m = ry;
    p.z_m = 0.8;
    let reach = engine.teams[1].players[usize::from(r) % 15]
        .physical
        .standing_reach_cm
        / 100.0;
    engine.state.ball.position_m = [rx - 0.75, ry, reach + p.z_m + 0.05];
    engine.state.ball.velocity_m_s = [2.6, 0.0, -0.6];
    let cursor = sink.events.len();
    assert!(SAMPLES.with_borrow_mut(|slot| slot.replace(Vec::new()).is_none()));
    assert_eq!(
        engine.step(&mut sink),
        StepStatus::TickCompleted { tick: 5 }
    );
    let samples = SAMPLES.with_borrow_mut(|slot| slot.take().unwrap());
    let events = &sink.events[cursor..];
    assert!(samples.is_empty());
    assert_eq!(engine.state.ball.owner_slot, None);
    assert_eq!(engine.state.possession_side, Some(CommandSide::Home));
    assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
    assert_eq!(
        engine.state.inbound_context.unwrap().side,
        CommandSide::Away
    );
    assert_eq!(engine.state.team_states[0].score_on_court, 3);
    assert!(events.iter().any(|e| matches!(e.payload, Event::ViolationTriggered { rule_code, .. } if rule_code == RuleCode::VIO_GOALTEND as u16)), "{events:?}");
    assert!(events.iter().any(|e| matches!(
        e.payload,
        Event::ShotResolved {
            is_goaltend: 1,
            points_awarded: 3,
            ..
        }
    )));
    assert!(!events
        .iter()
        .any(|e| matches!(e.payload, Event::PossessionEstablished { .. })));
}

#[test]
fn expired_nba_airball_touch_is_a_violation_not_live_control() {
    use GameRecordEventPayload as Event;
    let mut sink = VecSimSink::default();
    let mut engine = SimulationEngine::new(&common::make_init_spec(42), &mut sink).unwrap();
    set_up_descending_airball(&mut engine);
    // Above the mandatory-timeout threshold, keep the ruling's restart visible.
    set_clocks_exact_ds(&mut engine.state, 5000, Some(0));
    let cursor = sink.events.len();
    assert!(SAMPLES.with_borrow_mut(|slot| slot.replace(Vec::new()).is_none()));
    let status = step_with_batch_ai(&mut engine, &mut sink, &mut Vec::new());
    let samples = SAMPLES.with_borrow_mut(|slot| slot.take().unwrap());
    let events = &sink.events[cursor..];
    assert_eq!(status, StepStatus::TickCompleted { tick: 5 });
    assert!(samples.is_empty());
    assert_eq!(engine.state.ball.owner_slot, None);
    assert_eq!(engine.state.game_phase, GamePhase::InboundSetup);
    assert_eq!(
        engine.state.inbound_context.unwrap().side,
        CommandSide::Away
    );
    assert!(events.iter().any(|e| matches!(e.payload, Event::RulingFinalized { final_rule_code, .. } if final_rule_code == RuleCode::VIO_SHOT_CLOCK as u16)));
    assert!(!events
        .iter()
        .any(|e| matches!(e.payload, Event::PossessionEstablished { .. })));
    assert!(!Handoff::ShotInterception.matches(events));
    assert!(!engine.snapshot_policy_control().control_boundary);
}
