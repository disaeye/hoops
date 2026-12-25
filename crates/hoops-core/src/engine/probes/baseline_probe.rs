//! Step 0.1 read-only causal probes.
//! Pipeline hooks and observers exist only in test builds or when `feature = "baseline-probe"` is enabled.
use std::cell::RefCell;

thread_local! {
    static PIPELINE_TRACE: RefCell<Option<Vec<PipelineSample>>> = const { RefCell::new(None) };
}

/// Canonical stage identifiers for read-only causal probes.
pub mod stage {
    /// 0: offensive target before target-separation.
    pub const PRE_TARGET_SEP: u8 = 0;
    /// 1: offensive target after target-separation.
    pub const POST_TARGET_SEP: u8 = 1;
    /// 2: post steering / velocity-separation velocity.
    pub const POST_STEERING: u8 = 2;
    /// 3: velocity-separation delta.
    pub const VEL_SEP_DELTA: u8 = 3;
    /// 4: pre body contact.
    pub const PRE_BODY_CONTACT: u8 = 4;
    /// 5: post body contact.
    pub const POST_BODY_CONTACT: u8 = 5;
    /// 6: post swept CCD.
    pub const POST_SWEPT_CCD: u8 = 6;
    /// 7: final post-movement state.
    pub const FINAL_MOVEMENT: u8 = 7;
    /// 8: shot release event.
    pub const SHOT_RELEASE: u8 = 8;
    /// 9: tick displacement.
    pub const TICK_DISPLACEMENT: u8 = 9;
    /// 10: screen-ready counter before movement.
    pub const SCREEN_READY_BEFORE: u8 = 10;
    /// 11: screen-ready counter after movement.
    pub const SCREEN_READY_AFTER: u8 = 11;
    /// 12: post local avoidance target adjustment (`engine/mod.rs:8820+`).
    pub const POST_LOCAL_AVOIDANCE: u8 = 12;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipelineSample {
    pub tick: u32,
    pub slot: u8,
    pub stage: u8,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

pub fn begin_pipeline_trace() {
    PIPELINE_TRACE.with_borrow_mut(|trace| {
        assert!(trace.is_none());
        *trace = Some(Vec::new());
    });
}

pub fn take_pipeline_trace() -> Vec<PipelineSample> {
    PIPELINE_TRACE.with_borrow_mut(|trace| match trace.take() {
        Some(samples) => samples,
        None => panic!("pipeline trace was not started"),
    })
}

pub fn record_pipeline(tick: u32, slot: u8, stage: u8, x: f64, y: f64, vx: f64, vy: f64) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical_le_bytes::CanonicalLeBytes;
    use crate::engine::{step_with_batch_ai, SimulationEngine, StepStatus};
    use crate::enums::ROSTER_IDX_NONE;
    use crate::events::{GameRecordEventPayload, GameRecordEventV1};
    use crate::hash::compute_state_hash;
    use crate::model::{NullSimSink, VecSimSink};
    use crate::test_common as common;

    type PlayerSnapshotTuple = (u8, f64, f64, f64, f64, f64, f64, f64, u8, u8, u8);
    type TickHashTuple = (u32, [u8; 32], [u8; 32], [u8; 32]);

    #[derive(Debug, Clone, PartialEq)]
    struct TickObservation {
        tick: u32,
        state_hash: [u8; 32],
        players: Vec<PlayerSnapshotTuple>,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct FullSpectrumRun {
        trace_len: usize,
        tick_hashes: Vec<TickHashTuple>,
        events: Vec<GameRecordEventV1>,
        final_state_bytes: Vec<u8>,
        final_state_hash: [u8; 32],
        final_intent_bytes: Vec<u8>,
        rng_counters_per_tick: Vec<[[u16; 9]; 33]>,
        final_score: [u16; 2],
        box_fga_fgm_3pa_3pm: [u32; 4],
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

    fn run(seed: u64, observed: bool, ticks: u32) -> (FullSpectrumRun, Vec<PipelineSample>) {
        let spec = common::make_init_spec(seed);
        let mut engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        let mut sink = VecSimSink::default();
        let mut commands = Vec::new();
        let mut trace = Vec::new();
        let mut release_samples = Vec::new();
        let mut rng_counters_per_tick = Vec::with_capacity(ticks as usize);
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
            rng_counters_per_tick.push(engine.state.rng_sample_counters.0);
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
                        stage::TICK_DISPLACEMENT,
                        p.x_m - x0,
                        p.y_m - y0,
                        p.vx_m_s,
                        p.vy_m_s,
                    );
                }
                for (side, (&before, &after)) in ready_before
                    .iter()
                    .zip(engine.state.screen_ready_ticks.iter())
                    .enumerate()
                {
                    let slot = engine.state.ball.owner_slot.unwrap_or(0xff);
                    record_pipeline(
                        engine.state.sim_tick,
                        slot,
                        stage::SCREEN_READY_BEFORE,
                        f64::from(before),
                        side as f64,
                        0.0,
                        0.0,
                    );
                    record_pipeline(
                        engine.state.sim_tick,
                        slot,
                        stage::SCREEN_READY_AFTER,
                        f64::from(after),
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
                    stage::SHOT_RELEASE,
                    f64::from(x) / 1000.0,
                    f64::from(y) / 1000.0,
                    0.0,
                    0.0,
                );
            }
        }
        let mut box_fga_fgm_3pa_3pm = [0u32; 4];
        for event in &sink.events {
            match event.payload {
                GameRecordEventPayload::ShotReleased { shot_value, .. } => {
                    box_fga_fgm_3pa_3pm[0] += 1;
                    if shot_value == 3 {
                        box_fga_fgm_3pa_3pm[2] += 1;
                    }
                }
                GameRecordEventPayload::ShotResolved { points_awarded, .. }
                    if points_awarded > 0 =>
                {
                    box_fga_fgm_3pa_3pm[1] += 1;
                    if points_awarded == 3 {
                        box_fga_fgm_3pa_3pm[3] += 1;
                    }
                }
                _ => {}
            }
        }
        let cp = engine.capture_checkpoint_snapshot();
        let final_intent_bytes = cp
            .intent
            .as_ref()
            .map(CanonicalLeBytes::to_canonical_le_bytes)
            .unwrap_or_default();
        let summary = FullSpectrumRun {
            trace_len: trace.len(),
            tick_hashes: sink.hashes,
            events: sink.events,
            final_state_bytes: engine
                .state
                .try_to_canonical_le_bytes()
                .expect("encode final state"),
            final_state_hash: compute_state_hash(&engine.state),
            final_intent_bytes,
            rng_counters_per_tick,
            final_score: [
                engine.state.team_states[0].score_on_court,
                engine.state.team_states[1].score_on_court,
            ],
            box_fga_fgm_3pa_3pm,
        };
        let pipeline = if observed {
            take_pipeline_trace()
        } else {
            Vec::new()
        };
        (summary, pipeline)
    }

    #[test]
    fn read_only_observer_does_not_perturb_replay() {
        let (observed, pipeline) = run(42, true, 2_000);
        let (plain, _) = run(42, false, 2_000);
        assert_eq!(observed.trace_len, 2_000);
        assert_eq!(
            observed.tick_hashes, plain.tick_hashes,
            "per-tick state/event/rolling hashes"
        );
        assert_eq!(observed.events, plain.events, "event sequence");
        assert_eq!(
            observed.final_state_bytes, plain.final_state_bytes,
            "final canonical GameState bytes"
        );
        assert_eq!(
            observed.final_state_hash, plain.final_state_hash,
            "final canonical state hash"
        );
        assert_eq!(
            observed.final_intent_bytes, plain.final_intent_bytes,
            "final EngineIntentState bytes"
        );
        assert_eq!(
            observed.rng_counters_per_tick, plain.rng_counters_per_tick,
            "per-tick rng_sample_counters"
        );
        assert_eq!(observed.final_score, plain.final_score, "final score");
        assert_eq!(
            observed.box_fga_fgm_3pa_3pm, plain.box_fga_fgm_3pa_3pm,
            "box score FGA/FGM/3PA/3PM"
        );
        for st in [
            stage::PRE_TARGET_SEP,
            stage::POST_TARGET_SEP,
            stage::POST_STEERING,
            stage::VEL_SEP_DELTA,
            stage::PRE_BODY_CONTACT,
            stage::POST_BODY_CONTACT,
            stage::POST_SWEPT_CCD,
            stage::FINAL_MOVEMENT,
            stage::SHOT_RELEASE,
            stage::TICK_DISPLACEMENT,
            stage::SCREEN_READY_BEFORE,
            stage::SCREEN_READY_AFTER,
            stage::POST_LOCAL_AVOIDANCE,
        ] {
            assert!(
                pipeline.iter().any(|sample| sample.stage == st),
                "missing stage {st}"
            );
        }
    }

    #[test]
    fn canonical_state_hash_is_the_observer_authority() {
        let spec = common::make_init_spec(7);
        let engine = SimulationEngine::new(&spec, &mut NullSimSink).unwrap();
        assert!(!engine
            .state
            .try_to_canonical_le_bytes()
            .expect("encode state")
            .is_empty());
        assert_eq!(
            compute_state_hash(&engine.state),
            observe(&engine).state_hash
        );
    }
}
