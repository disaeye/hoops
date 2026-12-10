//! Step 1 read-only probes. Pipeline hooks and observers exist only in test builds.
use super::*;
use crate::canonical_le_bytes::CanonicalLeBytes;
use crate::hash::compute_state_hash;
use crate::model::VecSimSink;
use crate::test_common as common;
use std::cell::RefCell;

thread_local! {
    static PIPELINE_TRACE: RefCell<Option<Vec<PipelineSample>>> = const { RefCell::new(None) };
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PipelineSample {
    pub tick: u32,
    pub slot: u8,
    /// 0 offensive target before target-separation; 1 afterward; 2 post steering;
    /// 3 velocity-separation delta; 4 pre body contact; 5 post body contact;
    /// 6 post swept CCD; 7 final state; 8 shot release event;
    /// 9 tick displacement; 10/11 screen-ready counter before/after movement.
    pub stage: u8,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

pub(super) fn begin_pipeline_trace() {
    PIPELINE_TRACE.with_borrow_mut(|trace| {
        assert!(trace.is_none());
        *trace = Some(Vec::new());
    });
}

pub(super) fn take_pipeline_trace() -> Vec<PipelineSample> {
    PIPELINE_TRACE.with_borrow_mut(|trace| match trace.take() {
        Some(samples) => samples,
        None => panic!("pipeline trace was not started"),
    })
}

pub(super) fn record_pipeline(tick: u32, slot: u8, stage: u8, x: f64, y: f64, vx: f64, vy: f64) {
    PIPELINE_TRACE.with_borrow_mut(|trace| {
        if let Some(samples) = trace.as_mut() {
            samples.push(PipelineSample {
                tick,
                slot,
                stage,
                x,
                y,
                vx,
                vy,
            });
        }
    });
}

#[derive(Debug, Clone, PartialEq)]
struct TickObservation {
    tick: u32,
    state_hash: [u8; 32],
    players: Vec<(u8, f64, f64, f64, f64, f64, f64, f64, u8, u8, u8)>,
}

fn observe(engine: &SimulationEngine) -> TickObservation {
    TickObservation {
        tick: engine.state.sim_tick,
        state_hash: compute_state_hash(&engine.state),
        players: engine
            .state
            .players
            .iter()
            .enumerate()
            .filter(|(_, p)| p.is_present)
            .map(|(i, p)| {
                (
                    i as u8,
                    p.x_m,
                    p.y_m,
                    p.z_m,
                    p.vx_m_s,
                    p.vy_m_s,
                    p.vz_m_s,
                    p.facing_rad,
                    p.action_state as u8,
                    p.footwork.dribble_status as u8,
                    p.shot_windup_ticks,
                )
            })
            .collect(),
    }
}

fn run(
    seed: u64,
    observed: bool,
    ticks: u32,
) -> (
    Vec<TickObservation>,
    Vec<(u32, [u8; 32])>,
    Vec<GameRecordEventV1>,
    [u8; 32],
    Vec<PipelineSample>,
) {
    let spec = common::make_init_spec(seed);
    let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    let mut sink = VecSimSink::default();
    let mut commands = Vec::new();
    let mut trace = Vec::new();
    let mut release_samples = Vec::new();
    if observed {
        begin_pipeline_trace();
    }
    for _ in 0..ticks {
        let before: [(u8, f64, f64); 10] = core::array::from_fn(|slot| {
            let roster = engine.state.team_states[slot / 5].active_lineup_slots[slot % 5];
            if roster == ROSTER_IDX_NONE {
                (roster, 0.0, 0.0)
            } else {
                let p = engine.state.players[usize::from(roster)];
                (roster, p.x_m, p.y_m)
            }
        });
        let ready_before = engine.state.screen_ready_ticks;
        let event_start = sink.events.len();
        let status = step_with_batch_ai(&mut engine, &mut sink, &mut commands);
        if observed {
            for (slot, (roster, x0, y0)) in before.into_iter().enumerate() {
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                if engine.state.team_states[slot / 5].active_lineup_slots[slot % 5] != roster {
                    continue;
                }
                let p = engine.state.players[usize::from(roster)];
                record_pipeline(
                    engine.state.sim_tick,
                    slot as u8,
                    9,
                    p.x_m - x0,
                    p.y_m - y0,
                    p.vx_m_s,
                    p.vy_m_s,
                );
            }
            for side in 0..2 {
                let slot = engine.state.ball.owner_slot.unwrap_or(0xff);
                record_pipeline(
                    engine.state.sim_tick,
                    slot,
                    10,
                    f64::from(ready_before[side]),
                    side as f64,
                    0.0,
                    0.0,
                );
                record_pipeline(
                    engine.state.sim_tick,
                    slot,
                    11,
                    f64::from(engine.state.screen_ready_ticks[side]),
                    side as f64,
                    0.0,
                    0.0,
                );
            }
            for event in sink.events.iter().skip(event_start) {
                if let GameRecordEventPayload::ShotReleased {
                    shooter_roster_idx,
                    release_x_mm,
                    release_y_mm,
                    ..
                } = event.payload
                {
                    release_samples.push((
                        event.tick,
                        shooter_roster_idx,
                        release_x_mm,
                        release_y_mm,
                    ));
                }
            }
            trace.push(observe(&engine));
        }
        if matches!(
            status,
            StepStatus::Finished { .. } | StepStatus::Aborted { .. }
        ) {
            break;
        }
    }
    if observed {
        for (tick, roster, x, y) in release_samples {
            record_pipeline(
                tick,
                roster,
                8,
                f64::from(x) / 1000.0,
                f64::from(y) / 1000.0,
                0.0,
                0.0,
            );
        }
    }
    let hashes = sink
        .hashes
        .iter()
        .map(|(tick, hash, _, _)| (*tick, *hash))
        .collect();
    let pipeline = if observed {
        take_pipeline_trace()
    } else {
        Vec::new()
    };
    (
        trace,
        hashes,
        sink.events,
        compute_state_hash(&engine.state),
        pipeline,
    )
}

#[test]
fn read_only_observer_does_not_perturb_replay() {
    let observed = run(42, true, 2_000);
    let plain = run(42, false, 2_000);
    assert_eq!(observed.0.len(), 2_000);
    assert_eq!(observed.1, plain.1, "per-tick canonical state hashes");
    assert_eq!(observed.2, plain.2, "event sequence");
    assert_eq!(observed.3, plain.3, "final canonical state hash");
    for stage in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11] {
        assert!(
            observed.4.iter().any(|sample| sample.stage == stage),
            "missing stage {stage}"
        );
    }
}

#[test]
fn canonical_state_hash_is_the_observer_authority() {
    let spec = common::make_init_spec(7);
    let engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
    assert!(!engine.state.to_canonical_le_bytes().is_empty());
    assert_eq!(
        compute_state_hash(&engine.state),
        observe(&engine).state_hash
    );
}
