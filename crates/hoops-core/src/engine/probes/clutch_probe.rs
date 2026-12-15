//! Opt-in local evidence for one film-room segment; never compiled into the engine binary.

use crate::engine::slice_runner::{run_slice, SliceBoundary, SliceRunInput};
use crate::engine::*;
use crate::execution_hooks::{
    DecisionPointId, OnBallAction, OnBallObservation, PolicyRegistry, TeamSide,
};
use crate::journal::PossessionJournal;
use crate::model::{FollowPlayTarget, VecSimSink};
use crate::slice::{ReplayBoundary, ReplayPosition, SliceStopReason};
use crate::tactics::CandidateAction;
use serde_json::{json, Value};
use std::{cell::RefCell, path::Path};

const GAIN: u32 = 29_486;
const LOSS: u32 = 29_637;
const FIRST_ACTION: u32 = GAIN + 1;

#[derive(Debug, Default, PartialEq)]
struct TickEvidence {
    handler: Option<u8>,
    mode: Option<(bool, u16)>,
    no_request: Option<&'static str>,
    dispatch: Option<Dispatch>,
    accepted_no_op: bool,
    loose_pass: Option<&'static str>,
    follow_play_target: Option<FollowPlayTarget>,
    wp_pass_details: Vec<WpPassDetail>,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub(in crate::engine) struct WpPassDetail {
    pub(in crate::engine) target_slot: u8,
    pub(in crate::engine) score: f64,
    pub(in crate::engine) receiver_value: f64,
    pub(in crate::engine) hold_value: f64,
    pub(in crate::engine) shot_wp: f64,
    pub(in crate::engine) lane_distance_m: f64,
    pub(in crate::engine) nearest_defender_m: f64,
    pub(in crate::engine) p_clean: f64,
    pub(in crate::engine) p_deflect: f64,
    pub(in crate::engine) catch_loss: f64,
    pub(in crate::engine) flight_ticks: u16,
    pub(in crate::engine) return_pass_cost: f64,
}

#[derive(Debug, PartialEq)]
struct Dispatch {
    observation: OnBallObservation,
    scores: Vec<(CandidateAction, f64)>,
    argmax: bool,
    outcome: Result<Option<CandidateAction>, execution_hooks::DecisionError>,
}

thread_local! {
    static SAMPLE: RefCell<Option<TickEvidence>> = const { RefCell::new(None) };
}

fn record(f: impl FnOnce(&mut TickEvidence)) {
    SAMPLE.with_borrow_mut(|sample| {
        if let Some(sample) = sample {
            f(sample);
        }
    });
}

pub(in crate::engine) fn entered(handler: u8) {
    record(|sample| sample.handler = Some(handler));
}

pub(in crate::engine) fn mode(wp: bool, feet: u16) {
    record(|sample| sample.mode = Some((wp, feet)));
}

pub(in crate::engine) fn no_request(reason: &'static str) {
    record(|sample| sample.no_request = Some(reason));
}

pub(in crate::engine) fn dispatch(
    observation: OnBallObservation,
    candidates: &[(CandidateAction, f64)],
    argmax: bool,
    outcome: Result<Option<CandidateAction>, execution_hooks::DecisionError>,
) {
    record(|sample| {
        sample.dispatch = Some(Dispatch {
            observation,
            scores: candidates.to_vec(),
            argmax,
            outcome,
        });
    });
}

pub(in crate::engine) fn accepted_without_action() {
    record(|sample| sample.accepted_no_op = true);
}

pub(in crate::engine) fn follow_play_accepted(target: FollowPlayTarget) {
    record(|sample| sample.follow_play_target = Some(target));
}

pub(in crate::engine) fn loose_pass(reason: &'static str) {
    record(|sample| sample.loose_pass = Some(reason));
}

pub(in crate::engine) fn wp_pass_detail(detail: WpPassDetail) {
    record(|sample| sample.wp_pass_details.push(detail));
}

fn step(
    engine: &mut SimulationEngine,
    sink: &mut VecSimSink,
    anchor: &mut ReplayBoundary,
    commands: &mut Vec<AnchoredCommand>,
) -> Option<SliceStopReason> {
    let status = step_with_batch_ai(engine, sink, commands);
    let (next, stop) = anchor.observe_step(status, &engine.state).unwrap().unwrap();
    *anchor = next;
    stop
}

fn assert_same(left: &VecSimSink, right: &VecSimSink) {
    assert_eq!(left.public_frames, right.public_frames);
    assert_eq!(left.debug_frames, right.debug_frames);
    assert_eq!(left.self_coach_frames, right.self_coach_frames);
    assert_eq!(left.events, right.events);
    assert_eq!(left.anchored_commands, right.anchored_commands);
    assert_eq!(left.hashes, right.hashes);
}

fn event_boundary(previous: CommandSide, next: CommandSide) -> Option<SliceStopReason> {
    Some(SliceStopReason::PossessionEnded { previous, next })
}

fn assert_film_window(film: &Path, events: &[GameRecordEventV1], frames: &[PublicFrameV1]) {
    // Use the operator's existing archive, not a golden regenerated from the tested engine.
    let saved_events: Vec<GameRecordEventV1> =
        serde_json::from_slice(&std::fs::read(film.join("new.events.json")).unwrap()).unwrap();
    let events_start = saved_events.partition_point(|event| event.tick < GAIN);
    let events_end = saved_events.partition_point(|event| event.tick <= LOSS);
    assert_eq!(&saved_events[events_start..events_end], events);

    let saved: Value =
        serde_json::from_slice(&std::fs::read(film.join("new.frames.json")).unwrap()).unwrap();
    let saved = saved["frames"].as_array().unwrap();
    let start = saved.partition_point(|f| f["tick"].as_u64().unwrap() < u64::from(GAIN - 1));
    let end = saved.partition_point(|f| f["tick"].as_u64().unwrap() <= u64::from(LOSS));
    assert_eq!(end - start, frames.len());
    for (frame, archived) in frames.iter().zip(&saved[start..end]) {
        let players: Vec<_> = frame
            .players
            .iter()
            .map(|p| {
                json!([
                    p.roster_idx,
                    p.x_mm,
                    p.y_mm,
                    p.vx_dm_s,
                    p.vy_dm_s,
                    p.facing_bin,
                    p.visible_action,
                    p.public_flags
                ])
            })
            .collect();
        let local = json!({
            "tick": frame.tick, "quarter": frame.quarter, "clock": frame.game_clock_ds,
            "sc": frame.shot_clock_ds, "phase": frame.game_phase, "side": frame.possession_side,
            "h": frame.score_home, "a": frame.score_away, "p": players,
            "ball": [frame.ball_x_mm, frame.ball_y_mm, frame.ball_z_mm, frame.ball_state,
                frame.ball_owner_slot, frame.ball_flags],
        });
        assert_eq!(&local, archived, "film frame {}", frame.tick);
    }
}

fn summarize_tick(
    before: &PublicFrameV1,
    after: &PublicFrameV1,
    evidence: TickEvidence,
    events: &[GameRecordEventV1],
) -> Value {
    let request = evidence.dispatch.map(|d| json!({
        "game_clock_ds": d.observation.player.game_clock_ds, "shot_clock_ds": d.observation.player.shot_clock_ds,
        "score_method": if d.argmax { "argmax" } else { "softmax" },
        "scores": d.scores.iter().map(|(action, value)| (format!("{action:?}"), value)).collect::<Vec<_>>(),
        "dispatch_result": format!("{:?}", d.outcome),
    }));
    let no_request = if request.is_some() {
        None
    } else {
        Some(evidence.no_request.unwrap_or(
            match (evidence.handler, before.ball_state, before.game_phase) {
                (Some(_), _, _) => "handler_returned_before_dispatch",
                (None, state, _) if state == BallState::PassFlight as u8 => "pass_in_flight",
                (None, _, phase) if phase == GamePhase::ReboundScramble as u8 => "scramble",
                _ => "handler_not_entered",
            },
        ))
    };
    json!({
        "tick": after.tick, "game_clock_ds": after.game_clock_ds, "shot_clock_ds": after.shot_clock_ds,
        "handler_roster": evidence.handler, "wp_mode": evidence.mode.map(|m| m.0),
        "handler_feet_ticks": evidence.mode.map(|m| m.1), "no_request": no_request,
        "request": request, "accepted_no_op": evidence.accepted_no_op,
        "loose_pass": evidence.loose_pass, "wp_pass_details": evidence.wp_pass_details,
        "events": events,
        "before_ball_state": before.ball_state, "after_ball_state": after.ball_state,
        "before_owner": before.ball_owner_slot, "after_owner": after.ball_owner_slot,
    })
}

#[test]
#[ignore = "uses a local operator-authorized film and a full deterministic prefix; see docs/CODE_ISSUES.md"]
fn film_223() {
    let dir = std::env::var_os("HOOPS_CLUTCH_OUT").expect("private output directory");
    let dir = Path::new(&dir);
    let film = std::env::var_os("HOOPS_CLUTCH_FILM").expect("path to operator's local film data");
    let spec_bytes = std::fs::read(dir.join("spec.bin")).unwrap();
    let spec = MatchInitSpecV2::from_canonical_le_bytes(&spec_bytes).unwrap();
    assert_eq!(spec.seed, 42);
    assert_eq!(spec.home_team.team_id, "bay_motion_split");
    assert_eq!(spec.away_team.team_id, "boston_five_out");
    assert_eq!(spec.state_hash_mode, StateHashMode::PerTickRolling);

    let mut continuous = VecSimSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut continuous).unwrap();
    let mut anchor = ReplayBoundary::opening(&engine.state).unwrap();
    let mut journal = PossessionJournal::default();
    journal
        .observe_tick(0, &engine.state, &continuous.events)
        .unwrap();
    let mut commands = Vec::new();
    while engine.state.sim_tick <= GAIN {
        let tick = engine.state.sim_tick;
        let event_start = continuous.events.len();
        let stop = step(&mut engine, &mut continuous, &mut anchor, &mut commands);
        journal
            .observe_tick(tick, &engine.state, &continuous.events[event_start..])
            .unwrap();
        if tick == GAIN {
            assert_eq!(stop, event_boundary(CommandSide::Home, CommandSide::Away));
            assert!(continuous.events[event_start..].iter().any(|e| matches!(
                e.payload,
                GameRecordEventPayload::ReboundSecured {
                    rebound_team: 1,
                    is_offensive: 0,
                    is_deadball_team_reb: 0,
                    ..
                }
            )));
        }
    }
    assert_eq!(
        anchor.position(),
        ReplayPosition::ReadyForPreTick {
            next_tick_to_execute: FIRST_ACTION
        }
    );
    let _boundary = SliceBoundary {
        checkpoint: engine.capture_slice_checkpoint(anchor).unwrap(),
        journal: journal.clone(),
    };
    let saved = engine
        .capture_slice_checkpoint(anchor)
        .unwrap()
        .encode()
        .unwrap();
    let mut restored = SimulationEngine::from_slice_checkpoint(
        &spec,
        &SliceCheckpointV3::decode(&saved).unwrap(),
        MatchPolicies::default(),
    )
    .unwrap();

    let mut plain = VecSimSink::default();
    let mut traced = VecSimSink::default();
    let mut traced_anchor = anchor;
    let (mut plain_cmds, mut traced_cmds) = (Vec::new(), Vec::new());
    let mut before = *continuous.public_frames.last().unwrap();
    let mut trace = Vec::new();
    let mut first_outcome = None;
    for tick in FIRST_ACTION..=LOSS {
        let start = traced.events.len();
        let plain_stop = step(&mut engine, &mut plain, &mut anchor, &mut plain_cmds);
        SAMPLE.with_borrow_mut(|slot| assert!(slot.replace(TickEvidence::default()).is_none()));
        let traced_stop = step(
            &mut restored,
            &mut traced,
            &mut traced_anchor,
            &mut traced_cmds,
        );
        let observed = SAMPLE.with_borrow_mut(|slot| slot.take().unwrap());
        if tick == FIRST_ACTION {
            first_outcome = observed
                .dispatch
                .as_ref()
                .and_then(|d| d.outcome.ok().flatten());
        }
        assert_eq!(plain_stop, traced_stop);
        assert_eq!(anchor, traced_anchor);
        assert_eq!(
            engine.state.rng_sample_counters,
            restored.state.rng_sample_counters
        );
        assert_eq!(plain.hashes.last(), traced.hashes.last());
        let frame = traced.public_frames.last().unwrap();
        assert_eq!(frame.tick, tick);
        trace.push(summarize_tick(
            &before,
            frame,
            observed,
            &traced.events[start..],
        ));
        before = *frame;
        assert_eq!(
            traced_stop,
            if tick == LOSS {
                event_boundary(CommandSide::Away, CommandSide::Home)
            } else {
                None
            }
        );
    }
    assert_same(&plain, &traced);
    assert_eq!(plain_cmds, traced_cmds);
    assert!(
        plain_cmds.is_empty(),
        "original window accepts no new commands"
    );
    assert_eq!(
        engine
            .capture_slice_checkpoint(anchor)
            .unwrap()
            .encode()
            .unwrap(),
        restored
            .capture_slice_checkpoint(traced_anchor)
            .unwrap()
            .encode()
            .unwrap()
    );
    let mut film_frames = continuous.public_frames[continuous.public_frames.len() - 2..].to_vec();
    film_frames.extend(&plain.public_frames);
    let first_event = continuous.events.partition_point(|event| event.tick < GAIN);
    let film_events: Vec<_> = continuous.events[first_event..]
        .iter()
        .chain(&plain.events)
        .cloned()
        .collect();
    assert_film_window(Path::new(&film), &film_events, &film_frames);
    let boundary = SliceBoundary {
        checkpoint: SliceCheckpointV3::decode(&saved).unwrap(),
        journal,
    };
    let original = run_slice(SliceRunInput {
        init_spec: &spec,
        boundary: &boundary,
        policies: MatchPolicies::default(),
        inputs: &[],
        overrides: &[],
    })
    .unwrap();
    assert_same(&original.outputs, &plain);
    assert_eq!(
        (
            original.start_tick,
            original.last_completed_tick,
            original.consumed_inputs
        ),
        (FIRST_ACTION, LOSS, 0)
    );

    // Prove the anchor precedes the first replaceable action, not merely its event.
    // No comparison of later trajectories or basketball quality is inferred from this check.
    let original_choice = first_outcome.expect("the first action tick must dispatch a request");
    let mut registry = PolicyRegistry::default();
    registry
        .register::<OnBallAction, _>("film_alternate", move |request, _| {
            Ok(request
                .candidates
                .iter()
                .copied()
                .find(|choice| *choice != original_choice))
        })
        .unwrap();
    let mut intervention = SimulationEngine::from_slice_checkpoint(
        &spec,
        &boundary.checkpoint,
        MatchPolicies::new(registry),
    )
    .unwrap();
    intervention.policies.set_slice_overrides(
        [(
            (TeamSide::Away, DecisionPointId::OnBallAction),
            "film_alternate".into(),
        )]
        .into(),
    );
    let mut changed = VecSimSink::default();
    SAMPLE.with_borrow_mut(|slot| assert!(slot.replace(TickEvidence::default()).is_none()));
    assert_eq!(
        intervention.step(&mut changed),
        StepStatus::TickCompleted { tick: FIRST_ACTION },
    );
    let changed_decision = SAMPLE.with_borrow_mut(|slot| slot.take().unwrap());
    let alternate = changed_decision.dispatch.unwrap().outcome.unwrap().unwrap();
    assert_ne!(alternate, original_choice);
    assert!(changed.anchored_commands.is_empty());
    assert_ne!(changed.public_frames[0], plain.public_frames[0]);

    let summary = json!({
        "boundary_hash": hex::encode(boundary.checkpoint.boundary_hash()),
        "spec_hash": hex::encode(boundary.checkpoint.init_spec_sha256()),
        "start_tick": FIRST_ACTION, "end_tick": LOSS, "accepted_inputs": 0,
        "first_action_override": { "original": format!("{original_choice:?}"), "alternate": format!("{alternate:?}") },
        "outputs_checked_against_film": { "frames": film_frames.len(), "events": film_events.len() },
        "trace": trace,
    });
    std::fs::write(dir.join("after-rebound.hsc3"), saved).unwrap();
    std::fs::write(
        dir.join("film-223.json"),
        serde_json::to_vec_pretty(&summary).unwrap(),
    )
    .unwrap();
}
