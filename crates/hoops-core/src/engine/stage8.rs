//! Stage 8 统一收尾管线：事件派发、可回看环缓冲、四域滚动哈希链与确定性中止处理。

use super::SimulationEngine;
use crate::hash::{
    compute_event_hash, compute_rolling_hash, compute_state_hash_with_buf, compute_tick_digest,
};
use crate::intent_state::SELF_COACH_NONE;
use crate::model::SimSink;
use crate::rng::RngBudgetExceeded;
use crate::{enums::*, events::*, state::*};

impl SimulationEngine {
    /// Pure read-only Phase-1 admission check (§3.3). Never mutates `self.state` or calls `sink`.
    pub fn push_event(&mut self, payload: GameRecordEventPayload) {
        let seq = self.state.next_event_seq;
        self.state.next_event_seq += 1;
        let ev = GameRecordEventV1 {
            event_seq: seq,
            tick: self.state.sim_tick,
            game_clock_ds: self.state.game_clock_ds,
            shot_clock_ds: encode_shot_clock_opt(self.state.shot_clock_ds),
            quarter: self.state.quarter,
            payload,
        };
        self.current_tick_events.push(ev);
    }

    pub(super) fn emit_new_events_to_sink(&mut self, sink: &mut impl SimSink) {
        let cursor = self.state.emitted_tick_event_cursor as usize;
        let slice = self.current_tick_events.as_slice();
        if cursor < slice.len() {
            for ev in &slice[cursor..] {
                sink.on_game_event(ev);
            }
            self.state.emitted_tick_event_cursor = slice.len() as u16;
        }
    }

    pub(in crate::engine) fn record_reviewable_event(&mut self, entry: ReviewableEventEntry) {
        let mut pinned = [0u64; 2];
        let mut pn = 0usize;
        for req in self.state.pending_fiba_hcc_requests.iter().flatten() {
            if pn < 2 {
                pinned[pn] = req.target_event_seq;
                pn += 1;
            }
        }
        if let Some(evicted) = self
            .state
            .recent_reviewable_events
            .push_with_eviction(entry, &pinned[..pn])
        {
            if evicted > self.state.reviewable_ring_overflow_watermark_event_seq {
                self.state.reviewable_ring_overflow_watermark_event_seq = evicted;
            }
        }
    }

    /// Unified 4-step Stage 8 finalizer (§2.3 / §3.3).
    pub(super) fn run_stage8(&mut self, sink: &mut impl SimSink, is_tick0: bool) -> StepStatus {
        let t = self.state.sim_tick;
        if let Some(reason @ (GameEndReason::Normal | GameEndReason::MaxSimTicksExceeded)) =
            self.state.end_reason
        {
            self.record_game_ended(reason);
        }
        self.emit_new_events_to_sink(sink);

        let is_forfeit_fin = matches!(
            self.state.cursor,
            EngineCursor::PendingForfeitFinalize { .. }
        );
        let is_det_abort =
            self.state.end_reason == Some(GameEndReason::DeterminismInvariantViolation);

        if !is_tick0 && !is_forfeit_fin && !is_det_abort {
            // Every active/deadball step advances possession_tick; roll over at 60_000
            self.state.possession_tick =
                self.state.possession_tick.checked_add(1).unwrap_or(60_000);
            if self.state.possession_tick >= 60_000 {
                self.state.possession_id = self.state.possession_id.saturating_add(1);
                self.state.possession_tick = 0;
            }
        }

        // Step (1): write final cursor & reset per-tick fields BEFORE hashing
        if self.state.game_phase == GamePhase::GameOver {
            self.state.cursor = EngineCursor::GameFinished;
        } else {
            self.state.cursor = EngineCursor::ReadyForPreTick;
        }
        self.state.rng_sample_counters = RngSampleCounters::default();
        self.state.emitted_tick_event_cursor = 0;

        // Exit barrier for LiveBall-only extension states (OSH1, SRP1) BEFORE hashing.
        if self.state.game_phase != GamePhase::LiveBall {
            self.state.offball_spacing_hysteresis = None;
            self.state.screen_read_persistence = None;
        } else {
            if let Some(osh) = self.state.offball_spacing_hysteresis.as_deref() {
                if osh.active_mask == 0 || osh.possession_id != self.state.possession_id {
                    self.state.offball_spacing_hysteresis = None;
                }
            }
            match (
                self.state.possession_side,
                self.state.screen_read_persistence,
            ) {
                (Some(pos_side), Some(srp)) if pos_side == srp.side && srp.hold_ticks > 0 => {}
                _ => {
                    self.state.screen_read_persistence = None;
                }
            }
        }

        // Step (2): compute 4-domain SHA-256 hash chain
        let (state_hash, event_hash, rolling_hash) =
            if self.state_hash_mode == StateHashMode::PerTickRolling {
                let sh = compute_state_hash_with_buf(&self.state, &mut self.state_hash_scratch);
                self.event_wire_scratch.clear();
                for ev in self.current_tick_events.as_slice() {
                    ev.write_le(&mut self.event_wire_scratch);
                }
                let eh = compute_event_hash(
                    self.current_tick_events.len() as u16,
                    &self.event_wire_scratch,
                );
                let td = compute_tick_digest(t, sh, eh);
                let rh = compute_rolling_hash(self.prev_rolling_hash, td);
                self.prev_rolling_hash = rh;
                (sh, eh, rh)
            } else {
                ([0u8; 32], [0u8; 32], [0u8; 32])
            };
        self.last_hashes = (state_hash, event_hash, rolling_hash);

        // The on-ball decision and its immutable target key are prepared before Stage 8.
        // Detach a valid carry only after the current phase/possession has survived the tick;
        // a phase change or interruption cancels it without modifying authoritative state.
        let mut audit = core::mem::take(&mut self.pending_audit);
        audit.tick = t;
        for side in 0..2 {
            if let Some((target, _accepted_tick)) = self.intent.follow_play_carry[side] {
                if self.follow_play_carry_is_active(side, target) {
                    audit.follow_play_target = Some(target);
                } else {
                    audit.follow_play_target = None;
                    self.intent.follow_play_carry[side] = None;
                }
            }
        }

        // Step (3): emit frames, hashes, audit & clear current_tick_events
        let (pub_frame, dbg_frame) = self.build_frames(t);
        self.last_public_frame = pub_frame;
        self.last_debug_frame = dbg_frame;
        sink.on_public_frame(&pub_frame);
        sink.on_debug_frame(&dbg_frame);
        for side in 0usize..2 {
            let own_possession = matches!(
                self.state.possession_side,
                Some(side_team) if usize::from(side_team as u8) == side
            );
            let owner = self.state.ball.owner_slot.filter(|slot| {
                own_possession
                    && self.state.game_phase == GamePhase::LiveBall
                    && matches!(
                        self.state.ball.ball_state,
                        BallState::Held | BallState::Dribble
                    )
                    && usize::from(*slot) / 5 == side
                    && pub_frame.players[usize::from(*slot)].roster_idx != ROSTER_IDX_NONE
            });
            let identity = owner.map(|slot| {
                (
                    self.state.possession_id,
                    slot,
                    pub_frame.players[usize::from(slot)].roster_idx,
                )
            });
            if identity.is_none() || self.intent.decision_owner[side] != identity {
                self.intent.decision_owner[side] = None;
                self.clear_hold_commitment(side);
                self.intent.follow_play_carry[side] = None;
                self.intent.self_coach[side].clear_decision();
            }
            let sc = &mut self.intent.self_coach[side];
            sc.tick = t;
            sc.side = side as u8;
            sc.handler_slot = owner.map_or(-1, |slot| (slot % 5) as i8);
            sc.matchups = self.state.defense_plans[side].matchups();
            sc.screen_ready_ticks = if owner.is_some() {
                self.state.screen_ready_ticks[side]
            } else {
                0
            };
            sc.switch_iso_ticks_left = self.intent.switch_iso[side].ticks_left;
            sc.observed_coverage = if own_possession {
                self.intent.observed_coverage[side]
            } else {
                SELF_COACH_NONE
            };
            sc.play_phase_idx = self.state.play_phase_idx[side];
            sc.possession_id = self.state.possession_id;
        }
        sink.on_self_coach_frame(0, &self.intent.self_coach[0]);
        sink.on_self_coach_frame(1, &self.intent.self_coach[1]);
        sink.on_tick_hashes(t, state_hash, event_hash, rolling_hash);

        audit.tick = t;
        sink.on_audit(&audit);
        // The sink borrow ends here; retain the audit vectors' warmed capacity for the next tick.
        audit.clear_for_next_tick();
        self.pending_audit = audit;

        self.finish_policy_control_boundary(t);
        self.current_tick_events.clear();

        // Step (4): return StepStatus
        if is_det_abort {
            StepStatus::Aborted {
                tick: t,
                reason: DeterminismViolationKind::RngCounterSaturated,
            }
        } else if self.state.game_phase == GamePhase::GameOver {
            StepStatus::Finished { tick: t }
        } else {
            self.state.sim_tick = t + 1;
            StepStatus::TickCompleted { tick: t }
        }
    }

    pub(super) fn finalize_stage8_tick0(&mut self, sink: &mut impl SimSink) {
        let _ = self.run_stage8(sink, true);
    }

    pub fn abort_match_determinism(
        &mut self,
        err: RngBudgetExceeded,
        sink: &mut impl SimSink,
    ) -> StepStatus {
        self.pending_audit
            .warnings
            .push(AuditWarning::RngCounterSaturated {
                actor_slot: err.actor_slot,
                purpose: err.purpose as u8,
                budget: err.budget,
            });
        self.state.game_phase = GamePhase::GameOver;
        self.state.end_reason = Some(GameEndReason::DeterminismInvariantViolation);
        self.state.command_queue.clear();
        let mut court_times = [0u32; 30];
        for (i, p) in self.state.players.iter().enumerate() {
            court_times[i] = p.court_time_live_ds;
        }
        self.push_event(GameRecordEventPayload::GameEnded {
            score_home_official: self.state.team_states[0].score_on_court,
            score_away_official: self.state.team_states[1].score_on_court,
            on_court_score_home: self.state.team_states[0].score_on_court,
            on_court_score_away: self.state.team_states[1].score_on_court,
            winner_side: 0xFF,
            end_reason: GameEndReason::DeterminismInvariantViolation as u8,
            final_quarter: self.state.quarter,
            final_court_time_ds: FinalCourtTimeDs(court_times),
        });
        self.run_stage8(sink, false)
    }

    pub(super) fn finish_tick_with_dynamics(&mut self, sink: &mut impl SimSink) -> StepStatus {
        match self.execute_stage7_dynamics() {
            Ok(()) => self.run_stage8(sink, false),
            Err(err) => self.abort_match_determinism(err, sink),
        }
    }
}
