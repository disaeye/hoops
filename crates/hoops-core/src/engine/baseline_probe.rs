//! Default-off, read-only causal diagnostics. Hooks are compiled only for tests
//! or the explicit `baseline-probe` feature; recording still requires a runtime guard.
use std::cell::{Cell, RefCell};

use crate::{events::GameRecordEventV1, intent_state::EngineIntentState, state::GameState};

thread_local! {
    static TRACE: RefCell<Option<ProbeTrace>> = const { RefCell::new(None) };
    static TRACE_ENABLED: Cell<bool> = const { Cell::new(false) };
    static MOVEMENT_TICK: Cell<u32> = const { Cell::new(u32::MAX) };
    static MOVEMENT_PASS: Cell<u8> = const { Cell::new(0) };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeStage {
    KinematicTarget,
    TargetAfterSeparation,
    PostSteering,
    VelocitySeparationDelta,
    PreBodyContact,
    PostBodyContact,
    PostSweptCcd,
    AuthoritativeWriteback,
    TickDisplacement,
    ScreenBefore,
    ScreenAfter,
}

impl ProbeStage {
    fn from_legacy(stage: u8) -> Option<Self> {
        Some(match stage {
            0 => Self::KinematicTarget,
            1 => Self::TargetAfterSeparation,
            2 => Self::PostSteering,
            3 => Self::VelocitySeparationDelta,
            4 => Self::PreBodyContact,
            5 => Self::PostBodyContact,
            6 => Self::PostSweptCcd,
            7 => Self::AuthoritativeWriteback,
            9 => Self::TickDisplacement,
            10 => Self::ScreenBefore,
            11 => Self::ScreenAfter,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementSample {
    pub tick: u32,
    pub movement_pass: u8,
    pub global_slot: u8,
    pub stage: ProbeStage,
    pub x_m: f64,
    pub y_m: f64,
    pub vx_m_s: f64,
    pub vy_m_s: f64,
    pub target_source: u8,
    pub peer_slot: Option<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecisionSample {
    pub sim_tick: u32,
    pub possession_id: u32,
    pub possession_tick: u16,
    pub side: u8,
    pub point: &'static str,
    pub owner_slot: Option<u8>,
    pub owner_roster: Option<u8>,
    pub policy_id: String,
    pub endgame_wp: bool,
    pub argmax: bool,
    pub observation_tick: u32,
    pub observation_owner: u8,
    pub screen_ready_ticks: u8,
    pub candidates: Vec<DecisionCandidateSample>,
    pub proposed_tag: u8,
    pub proposed_target: u8,
    pub accepted_tag: Option<u8>,
    pub accepted_target: Option<u8>,
    pub accepted: bool,
    pub rejected: bool,
    pub rng_counters: [[u16; 9]; 33],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecisionCandidateSample {
    pub action_tag: u8,
    pub target_slot: u8,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotProbePoint {
    Committed,
    GroundPrepPostKinematics,
    PreTakeoff,
    PostTakeoffVertical,
    ReleaseEntry,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShotSample {
    pub tick: u32,
    pub roster: u8,
    pub point: ShotProbePoint,
    pub immediate: bool,
    pub catch_and_shoot: bool,
    pub form_tag: u8,
    pub windup_ticks: u8,
    pub x_m: f64,
    pub y_m: f64,
    pub z_m: f64,
    pub vx_m_s: f64,
    pub vy_m_s: f64,
    pub vz_m_s: f64,
    pub facing_rad: f64,
    pub rim_error_rad: f64,
    pub takeoff_speed_m_s: Option<f64>,
    pub takeoff_facing_error_rad: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenSample {
    pub tick: u32,
    pub possession_id: u32,
    pub side: u8,
    pub handler_slot: u8,
    pub handler_roster: u8,
    pub screener_slot: Option<u8>,
    pub screener_roster: Option<u8>,
    pub observed: bool,
    pub ready: bool,
    pub contact: bool,
    pub used: bool,
    pub ready_ticks_before: u8,
    pub ready_ticks_after: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenWaitSample {
    pub tick: u32,
    pub possession_id: u32,
    pub side: u8,
    pub handler_slot: u8,
    pub screener_slot: u8,
    pub eligible: bool,
    pub ticks_requested: u16,
    pub readiness_ticks: u8,
    pub fallback_reason: u8,
    pub offered_value: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TickEquivalenceSample {
    pub tick: u32,
    pub state: GameState,
    pub intent: EngineIntentState,
    pub rng_before_reset: [[u16; 9]; 33],
    pub events: Vec<GameRecordEventV1>,
    pub hashes: ([u8; 32], [u8; 32], [u8; 32]),
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScreenWaitSummary {
    pub offered: usize,
    pub fulfilled: usize,
    pub not_fulfilled: usize,
    pub fallback_by_reason: [usize; 8],
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ProbeTrace {
    pub movement: Vec<MovementSample>,
    pub decisions: Vec<DecisionSample>,
    pub shots: Vec<ShotSample>,
    pub screens: Vec<ScreenSample>,
    pub screen_waits: Vec<ScreenWaitSample>,
    pub ticks: Vec<TickEquivalenceSample>,
}

impl ProbeTrace {
    /// Descriptive offer-to-observation fulfillment only; it is not causal acceptance evidence.
    pub fn screen_wait_summary(&self) -> ScreenWaitSummary {
        let mut summary = ScreenWaitSummary::default();
        for wait in &self.screen_waits {
            if !wait.eligible {
                let index = usize::from(wait.fallback_reason).min(7);
                summary.fallback_by_reason[index] += 1;
                continue;
            }
            summary.offered += 1;
            let fulfilled = self.screens.iter().any(|screen| {
                screen.possession_id == wait.possession_id
                    && screen.side == wait.side
                    && screen.handler_slot == wait.handler_slot
                    && screen.screener_slot == Some(wait.screener_slot)
                    && screen.tick > wait.tick
                    && screen.tick <= wait.tick.saturating_add(u32::from(wait.ticks_requested))
                    && screen.ready_ticks_after >= 2
            });
            if fulfilled {
                summary.fulfilled += 1;
            } else {
                summary.not_fulfilled += 1;
            }
        }
        summary
    }
}

pub struct ProbeGuard {
    previous_enabled: bool,
}

impl ProbeGuard {
    pub fn begin() -> Self {
        assert!(
            !TRACE.with_borrow(|trace| trace.is_some()),
            "baseline probe trace already active"
        );
        TRACE.with_borrow_mut(|trace| {
            *trace = Some(ProbeTrace::default());
        });
        let previous_enabled = TRACE_ENABLED.with(|enabled| enabled.replace(true));
        Self { previous_enabled }
    }

    pub fn finish(self) -> ProbeTrace {
        TRACE_ENABLED.with(|enabled| enabled.set(self.previous_enabled));
        TRACE.with_borrow_mut(|trace| match trace.take() {
            Some(trace) => trace,
            None => ProbeTrace::default(),
        })
    }
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        TRACE_ENABLED.with(|enabled| enabled.set(self.previous_enabled));
        TRACE.with_borrow_mut(|trace| {
            trace.take();
        });
    }
}

#[inline]
pub(super) fn enabled() -> bool {
    TRACE_ENABLED.with(Cell::get)
}

fn with_trace(f: impl FnOnce(&mut ProbeTrace)) {
    if !enabled() {
        return;
    }
    TRACE.with_borrow_mut(|trace| {
        if let Some(trace) = trace.as_mut() {
            f(trace);
        }
    });
}

pub(super) fn begin_movement_pass(tick: u32) {
    if !enabled() {
        return;
    }
    MOVEMENT_TICK.with(|last_tick| {
        if last_tick.get() != tick {
            last_tick.set(tick);
            MOVEMENT_PASS.with(|pass| pass.set(0));
        } else {
            MOVEMENT_PASS.with(|pass| pass.set(pass.get().saturating_add(1)));
        }
    });
}

pub(super) fn record_pipeline(
    tick: u32,
    slot: u8,
    stage: u8,
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    target_source: u8,
) {
    let Some(stage) = ProbeStage::from_legacy(stage) else {
        return;
    };
    let movement_pass = MOVEMENT_PASS.with(Cell::get);
    let source = if stage == ProbeStage::KinematicTarget {
        0
    } else {
        target_source
    };
    with_trace(|trace| {
        trace.movement.push(MovementSample {
            tick,
            movement_pass,
            global_slot: slot,
            stage,
            x_m: x,
            y_m: y,
            vx_m_s: vx,
            vy_m_s: vy,
            target_source: source,
            peer_slot: None,
        })
    });
}

pub(super) fn record_decision(sample: DecisionSample) {
    with_trace(|trace| trace.decisions.push(sample));
}

pub(super) fn record_shot(sample: ShotSample) {
    with_trace(|trace| trace.shots.push(sample));
}

pub(super) fn record_screen(sample: ScreenSample) {
    with_trace(|trace| trace.screens.push(sample));
}

pub(super) fn record_screen_wait(sample: ScreenWaitSample) {
    with_trace(|trace| trace.screen_waits.push(sample));
}

pub(super) fn record_completed_tick(sample: TickEquivalenceSample) {
    with_trace(|trace| trace.ticks.push(sample));
}

#[cfg(any(test, feature = "baseline-probe"))]
pub(super) fn record_tick_snapshot(
    tick: u32,
    state: &GameState,
    intent: &EngineIntentState,
    rng_before_reset: [[u16; 9]; 33],
    events: &[GameRecordEventV1],
    hashes: ([u8; 32], [u8; 32], [u8; 32]),
) {
    if !enabled() {
        return;
    }
    record_completed_tick(TickEquivalenceSample {
        tick,
        state: state.clone(),
        intent: intent.clone(),
        rng_before_reset,
        events: events.to_vec(),
        hashes,
    });
}

#[cfg(test)]
mod tests {
    use super::super::SimulationEngine;
    use super::*;
    use crate::{
        hash::compute_state_hash,
        model::{NullSimSink, VecSimSink},
        test_common as common,
    };

    #[test]
    fn runtime_guard_owns_one_unified_buffer_and_drops_safely() {
        assert!(!enabled());
        let guard = ProbeGuard::begin();
        assert!(enabled());
        record_pipeline(1, 0, 0, 0.0, 0.0, 0.0, 0.0, 0);
        let trace = guard.finish();
        assert_eq!(trace.movement.len(), 1);
        assert!(!enabled());
    }

    #[test]
    fn runtime_guard_restores_previous_probe_state_after_unwind() {
        assert!(!enabled());
        let result = std::panic::catch_unwind(|| {
            let _guard = ProbeGuard::begin();
            record_pipeline(4, 0, 0, 1.0, 2.0, 3.0, 4.0, 0);
            panic!("test unwind");
        });
        assert!(result.is_err());
        assert!(!enabled());
        assert!(TRACE.with_borrow(|trace| trace.is_none()));
    }

    #[test]
    fn screen_wait_summary_uses_possession_pair_and_reports_censored_failures() {
        let trace = ProbeTrace {
            screens: vec![
                ScreenSample {
                    tick: 12,
                    possession_id: 7,
                    side: 0,
                    handler_slot: 0,
                    handler_roster: 2,
                    screener_slot: Some(1),
                    screener_roster: Some(3),
                    observed: true,
                    ready: true,
                    contact: false,
                    used: false,
                    ready_ticks_before: 1,
                    ready_ticks_after: 2,
                },
                ScreenSample {
                    tick: 13,
                    possession_id: 8,
                    side: 0,
                    handler_slot: 0,
                    handler_roster: 2,
                    screener_slot: Some(1),
                    screener_roster: Some(3),
                    observed: true,
                    ready: true,
                    contact: false,
                    used: false,
                    ready_ticks_before: 1,
                    ready_ticks_after: 2,
                },
            ],
            screen_waits: vec![
                ScreenWaitSample {
                    tick: 10,
                    possession_id: 7,
                    side: 0,
                    handler_slot: 0,
                    screener_slot: 1,
                    eligible: true,
                    ticks_requested: 2,
                    readiness_ticks: 1,
                    fallback_reason: 0,
                    offered_value: 0.7,
                },
                ScreenWaitSample {
                    tick: 11,
                    possession_id: 9,
                    side: 0,
                    handler_slot: 0,
                    screener_slot: 1,
                    eligible: true,
                    ticks_requested: 1,
                    readiness_ticks: 1,
                    fallback_reason: 0,
                    offered_value: 0.7,
                },
                ScreenWaitSample {
                    tick: 11,
                    possession_id: 9,
                    side: 0,
                    handler_slot: 0,
                    screener_slot: 1,
                    eligible: false,
                    ticks_requested: 0,
                    readiness_ticks: 0,
                    fallback_reason: 3,
                    offered_value: 0.0,
                },
            ],
            ..ProbeTrace::default()
        };
        let summary = trace.screen_wait_summary();
        assert_eq!(summary.offered, 2);
        assert_eq!(summary.fulfilled, 1);
        assert_eq!(summary.not_fulfilled, 1);
        assert_eq!(summary.fallback_by_reason[3], 1);
    }

    #[test]
    fn disabled_probe_does_not_record() {
        assert!(!enabled());
        record_pipeline(1, 0, 0, 0.0, 0.0, 0.0, 0.0, 0);
        assert!(TRACE.with_borrow(|trace| trace.is_none()));
    }

    #[derive(Debug, Clone, PartialEq)]
    struct TickSnapshot {
        state_hash: [u8; 32],
        state: GameState,
        intent: EngineIntentState,
        events: Vec<GameRecordEventV1>,
        hashes: Vec<(u32, [u8; 32], [u8; 32], [u8; 32])>,
        public: Vec<crate::model::PublicFrameV1>,
        debug: Vec<crate::model::DebugOverlayFrameV1>,
        sidecars: Vec<(u8, crate::model::SelfCoachFrameSidecar)>,
        audits: Vec<crate::model::AuditGroundTruthRecord>,
        terminal: Option<(u8, [u16; 2], [u16; 2], u8, [u32; 30])>,
    }

    fn run(seed: u64, observed: bool, ticks: u32) -> (TickSnapshot, ProbeTrace) {
        let spec = common::make_init_spec(seed);
        let mut engine = match SimulationEngine::new(&spec, &mut NullSimSink) {
            Ok(engine) => engine,
            Err(error) => panic!("probe test engine init failed: {error}"),
        };
        let mut sink = VecSimSink::default();
        let mut commands = Vec::new();
        let guard = match observed {
            true => Some(ProbeGuard::begin()),
            false => None,
        };
        for _ in 0..ticks {
            let status = super::super::step_with_batch_ai(&mut engine, &mut sink, &mut commands);
            if matches!(
                status,
                super::super::StepStatus::Finished { .. }
                    | super::super::StepStatus::Aborted { .. }
            ) {
                break;
            }
        }
        let trace = guard.map_or_else(ProbeTrace::default, ProbeGuard::finish);
        let terminal = sink.events.iter().find_map(|event| match &event.payload {
            crate::events::GameRecordEventPayload::GameEnded {
                score_home_official,
                score_away_official,
                winner_side,
                end_reason,
                final_court_time_ds,
                ..
            } => Some((
                *end_reason,
                [*score_home_official, *score_away_official],
                [
                    engine.state.team_states[0].score_on_court,
                    engine.state.team_states[1].score_on_court,
                ],
                *winner_side,
                final_court_time_ds.0,
            )),
            _ => None,
        });
        let snapshot = TickSnapshot {
            state_hash: compute_state_hash(&engine.state),
            state: engine.state.clone(),
            intent: engine.intent.clone(),
            events: sink.events,
            hashes: sink.hashes,
            public: sink.public_frames,
            debug: sink.debug_frames,
            sidecars: sink.self_coach_frames,
            audits: sink.audits,
            terminal,
        };
        (snapshot, trace)
    }

    #[test]
    fn observer_on_off_preserves_authoritative_state_and_outputs() {
        let (plain, _) = run(42, false, 2_000);
        let (observed, trace) = run(42, true, 2_000);
        assert_eq!(observed.state_hash, plain.state_hash);
        assert_eq!(observed.state, plain.state);
        assert_eq!(observed.intent, plain.intent);
        assert_eq!(observed.events, plain.events);
        assert_eq!(observed.hashes, plain.hashes);
        assert_eq!(observed.public, plain.public);
        assert_eq!(observed.debug, plain.debug);
        assert_eq!(observed.sidecars, plain.sidecars);
        assert_eq!(observed.audits, plain.audits);
        assert_eq!(observed.terminal, plain.terminal);
        assert!(!trace.movement.is_empty());
        assert!(!trace.decisions.is_empty());
        assert!(!trace.screens.is_empty());
        assert!(!trace.ticks.is_empty());
        assert!(!trace.shots.is_empty());
        assert!(trace.ticks.iter().all(|sample| sample.tick <= 2_000));
        assert!(trace
            .ticks
            .iter()
            .all(|sample| sample.rng_before_reset.len() == 33));
        assert!(trace
            .ticks
            .iter()
            .any(|sample| !sample.hashes.2.iter().all(|&byte| byte == 0)));
        for stage in [
            ProbeStage::KinematicTarget,
            ProbeStage::TargetAfterSeparation,
            ProbeStage::PostSteering,
            ProbeStage::VelocitySeparationDelta,
            ProbeStage::PreBodyContact,
            ProbeStage::PostBodyContact,
            ProbeStage::PostSweptCcd,
            ProbeStage::AuthoritativeWriteback,
        ] {
            assert!(
                trace.movement.iter().any(|sample| sample.stage == stage),
                "missing {stage:?}"
            );
        }
    }
}
