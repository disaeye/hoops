//! Canonical wire codecs for the domain state types (`PSM`), plus the
//! replay archive records that embed the init spec. Domain types are
//! re-exported so every existing `wire_schema_v1::state::..` path resolves.
use serde::{Deserialize, Serialize};

use super::config_ir::MatchInitSpecV2;
use super::intent_state::{EngineIntentState, INTENT_STATE_TAG, INTENT_STATE_V1_TAG};
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::commands::*;
use crate::decision::{
    CognitiveBounds, DefensiveIntent, OffBallIntent, PlayerDecisionClock, PlayerIntent,
};
use crate::defense_plan::TeamDefensePlan;
use crate::enums::*;
use crate::events::GameRecordEventV1;

pub use crate::state::*;

impl CanonicalLeBytes for TeamDefensePlan {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.gameplan_id().write_canonical_le(out);
        self.protect_targets().write_canonical_le(out);
        self.pnr_rule_override().write_canonical_le(out);
        self.manual_matchup_lock().write_canonical_le(out);
        self.matchups().write_canonical_le(out);
        self.adaptive_coverage().write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::from_parts(
            GameplanId::read_canonical_le(reader)?,
            InlinePlayerList::<5>::read_canonical_le(reader)?,
            <Option<PnrRuleId>>::read_canonical_le(reader)?,
            <[u8; 2]>::read_canonical_le(reader)?,
            <[u8; 5]>::read_canonical_le(reader)?,
            AdaptiveCoverageState::read_canonical_le(reader)?,
        ))
    }
}

impl PlayerRuntimeState {
    /// Write the player record, optionally including the V2 physics fields that
    /// revision 1 payloads do not carry.
    fn write_fields(&self, out: &mut Vec<u8>, include_new_fields: bool) {
        self.is_present.write_canonical_le(out);
        self.on_court_slot.write_canonical_le(out);
        self.x_m.write_canonical_le(out);
        self.y_m.write_canonical_le(out);
        self.vx_m_s.write_canonical_le(out);
        self.vy_m_s.write_canonical_le(out);
        self.facing_rad.write_canonical_le(out);
        self.action_state.write_canonical_le(out);
        self.action_timer_ds.write_canonical_le(out);
        self.footwork.write_canonical_le(out);
        self.burst_energy.write_canonical_le(out);
        self.cumulative_stamina.write_canonical_le(out);
        self.rhythm_score.write_canonical_le(out);
        self.personal_fouls.write_canonical_le(out);
        self.foul_out_seq.write_canonical_le(out);
        self.tech_unsportsmanlike_count.write_canonical_le(out);
        self.tech_non_unsportsmanlike_count.write_canonical_le(out);
        self.unsportsmanlike_fouls.write_canonical_le(out);
        self.flagrant1_count.write_canonical_le(out);
        self.flagrant2_count.write_canonical_le(out);
        self.disqualifying_count.write_canonical_le(out);
        self.ejected.write_canonical_le(out);
        self.fouled_out_staying_on_court.write_canonical_le(out);
        self.locked_out_for_game.write_canonical_le(out);
        self.stint_lock_remaining_live_ticks.write_canonical_le(out);
        self.fiba_sub_reentry_lock.write_canonical_le(out);
        self.injury_state.write_canonical_le(out);
        self.court_time_live_ds.write_canonical_le(out);
        self.paint_timer_ds.write_canonical_le(out);
        self.exiting_paint_grace_ticks.write_canonical_le(out);
        self.feet_set_ticks.write_canonical_le(out);
        self.lgp_established_tick.write_canonical_le(out);
        self.caught_ball_inside_ldb.write_canonical_le(out);
        self.z_m.write_canonical_le(out);
        self.vz_m_s.write_canonical_le(out);
        self.oob_reentry_pending.write_canonical_le(out);
        self.dribbles_since_catch.write_canonical_le(out);
        self.offball_cut_kind.write_canonical_le(out);
        self.offball_cut_timer_ds.write_canonical_le(out);
        self.offball_cut_side.write_canonical_le(out);
        self.help_reaction_timer_ds.write_canonical_le(out);
        self.help_target_valid.write_canonical_le(out);
        self.help_committed_xy.write_canonical_le(out);
        if include_new_fields {
            self.contact_recovery_ticks.write_canonical_le(out);
            self.shot_windup_ticks.write_canonical_le(out);
            self.pump_fake_ticks.write_canonical_le(out);
            self.hip_ride_ticks.write_canonical_le(out);
        }
    }
}

impl PlayerRuntimeState {
    /// Read a player record, optionally including the V2 physics fields that
    /// revision 1 payloads do not carry.
    fn read_canonical_le_with_new_fields(
        reader: &mut CanonicalReader<'_>,
        include_new_fields: bool,
    ) -> Result<Self, DecodeError> {
        let mut s = Self {
            is_present: bool::read_canonical_le(reader)?,
            on_court_slot: Option::<u8>::read_canonical_le(reader)?,
            x_m: f64::read_canonical_le(reader)?,
            y_m: f64::read_canonical_le(reader)?,
            vx_m_s: f64::read_canonical_le(reader)?,
            vy_m_s: f64::read_canonical_le(reader)?,
            facing_rad: f64::read_canonical_le(reader)?,
            action_state: PlayerActionState::read_canonical_le(reader)?,
            action_timer_ds: u16::read_canonical_le(reader)?,
            footwork: FootworkRecord::read_canonical_le(reader)?,
            burst_energy: f64::read_canonical_le(reader)?,
            cumulative_stamina: f64::read_canonical_le(reader)?,
            rhythm_score: f64::read_canonical_le(reader)?,
            personal_fouls: u8::read_canonical_le(reader)?,
            foul_out_seq: Option::<u8>::read_canonical_le(reader)?,
            tech_unsportsmanlike_count: u8::read_canonical_le(reader)?,
            tech_non_unsportsmanlike_count: u8::read_canonical_le(reader)?,
            unsportsmanlike_fouls: u8::read_canonical_le(reader)?,
            flagrant1_count: u8::read_canonical_le(reader)?,
            flagrant2_count: u8::read_canonical_le(reader)?,
            disqualifying_count: u8::read_canonical_le(reader)?,
            ejected: bool::read_canonical_le(reader)?,
            fouled_out_staying_on_court: bool::read_canonical_le(reader)?,
            locked_out_for_game: bool::read_canonical_le(reader)?,
            stint_lock_remaining_live_ticks: u16::read_canonical_le(reader)?,
            fiba_sub_reentry_lock: FibaSubReentryLock::read_canonical_le(reader)?,
            injury_state: PlayerInjuryState::read_canonical_le(reader)?,
            court_time_live_ds: u32::read_canonical_le(reader)?,
            paint_timer_ds: u16::read_canonical_le(reader)?,
            exiting_paint_grace_ticks: u8::read_canonical_le(reader)?,
            feet_set_ticks: u16::read_canonical_le(reader)?,
            lgp_established_tick: Option::<u32>::read_canonical_le(reader)?,
            caught_ball_inside_ldb: bool::read_canonical_le(reader)?,
            z_m: f64::read_canonical_le(reader)?,
            vz_m_s: f64::read_canonical_le(reader)?,
            oob_reentry_pending: bool::read_canonical_le(reader)?,
            dribbles_since_catch: u8::read_canonical_le(reader)?,
            dribble_cycle_ds: 0,
            dribble_hand: 0,
            dribble_switch_ticks: 0,
            offball_cut_kind: u8::read_canonical_le(reader)?,
            offball_cut_timer_ds: u8::read_canonical_le(reader)?,
            offball_cut_side: i8::read_canonical_le(reader)?,
            help_reaction_timer_ds: u8::read_canonical_le(reader)?,
            help_target_valid: bool::read_canonical_le(reader)?,
            help_committed_xy: <[f64; 2]>::read_canonical_le(reader)?,
            contact_recovery_ticks: 0,
            shot_windup_ticks: 0,
            pump_fake_ticks: 0,
            hip_ride_ticks: 0,
            decision_clock: crate::decision::PlayerDecisionClock::default(),
        };
        if include_new_fields {
            s.contact_recovery_ticks = u8::read_canonical_le(reader)?;
            s.shot_windup_ticks = u8::read_canonical_le(reader)?;
            s.pump_fake_ticks = u8::read_canonical_le(reader)?;
            s.hip_ride_ticks = u8::read_canonical_le(reader)?;
        }
        Ok(s)
    }
}

impl BallRuntimeState {
    /// Write the ball record, optionally including the V2 pending-shot-release
    /// payload that revision 1 payloads do not carry.
    fn write_fields(&self, out: &mut Vec<u8>, include_new_fields: bool) {
        self.position_m.write_canonical_le(out);
        self.velocity_m_s.write_canonical_le(out);
        self.ball_state.write_canonical_le(out);
        self.owner_slot.write_canonical_le(out);
        self.last_touched_by_slot.write_canonical_le(out);
        self.last_team_control_side.write_canonical_le(out);
        self.shot_ctx.write_canonical_le(out);
        self.pass_ctx.write_canonical_le(out);
        self.live_ball_03s_restricted.write_canonical_le(out);
        self.rim_touched_this_shot.write_canonical_le(out);
        self.backboard_contact_this_shot.write_canonical_le(out);
        self.passes_over_backboard_top_plane.write_canonical_le(out);
        self.last_passer_roster_idx.write_canonical_le(out);
        self.last_pass_completed_tick.write_canonical_le(out);
        if include_new_fields {
            self.pending_release.write_canonical_le(out);
        }
    }
}

impl BallRuntimeState {
    /// Read a ball record, optionally including the V2 pending-shot-release payload
    /// that revision 1 payloads do not carry.
    fn read_canonical_le_with_new_fields(
        reader: &mut CanonicalReader<'_>,
        include_new_fields: bool,
    ) -> Result<Self, DecodeError> {
        let mut s = Self {
            position_m: <[f64; 3]>::read_canonical_le(reader)?,
            velocity_m_s: <[f64; 3]>::read_canonical_le(reader)?,
            ball_state: BallState::read_canonical_le(reader)?,
            owner_slot: Option::<u8>::read_canonical_le(reader)?,
            last_touched_by_slot: Option::<u8>::read_canonical_le(reader)?,
            last_team_control_side: Option::<CommandSide>::read_canonical_le(reader)?,
            shot_ctx: Option::<ShotContext>::read_canonical_le(reader)?,
            pass_ctx: Option::<PassFlightContext>::read_canonical_le(reader)?,
            live_ball_03s_restricted: bool::read_canonical_le(reader)?,
            rim_touched_this_shot: bool::read_canonical_le(reader)?,
            backboard_contact_this_shot: BackboardContact::read_canonical_le(reader)?,
            passes_over_backboard_top_plane: bool::read_canonical_le(reader)?,
            last_passer_roster_idx: Option::<u8>::read_canonical_le(reader)?,
            last_pass_completed_tick: u32::read_canonical_le(reader)?,
            pending_release: None,
        };
        if include_new_fields {
            s.pending_release = Option::<PendingShotRelease>::read_canonical_le(reader)?;
        }
        Ok(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotLifecycleWirePresence {
    Auto,
    WireAbsent,
    WireShl1,
    WireShl2,
}

pub fn validate_shot_lifecycle_invariants(
    state: &GameState,
    presence: ShotLifecycleWirePresence,
) -> Result<(), DecodeError> {
    let shl = &state.shot_lifecycle;
    if matches!(
        presence,
        ShotLifecycleWirePresence::WireShl1 | ShotLifecycleWirePresence::WireShl2
    ) && shl.is_none()
    {
        return Err(DecodeError::InvalidFieldValue {
            field: "ShotLifecycleState",
        });
    }
    if presence == ShotLifecycleWirePresence::WireShl1 && shl.takeoff_snapshot.is_some() {
        return Err(DecodeError::InvalidFieldValue {
            field: "ShotLifecycleState.takeoff_snapshot",
        });
    }
    if presence == ShotLifecycleWirePresence::WireShl2 && shl.takeoff_snapshot.is_none() {
        return Err(DecodeError::InvalidFieldValue {
            field: "ShotLifecycleState.takeoff_snapshot",
        });
    }
    match shl.phase {
        ShotPhase::None => {
            if shl.takeoff_at_tick.is_some()
                || shl.release_at_tick.is_some()
                || shl.takeoff_snapshot.is_some()
            {
                return Err(DecodeError::InvalidFieldValue {
                    field: "ShotLifecycleState",
                });
            }
        }
        ShotPhase::GroundPrep => {
            let (Some(takeoff), Some(release)) = (shl.takeoff_at_tick, shl.release_at_tick) else {
                return Err(DecodeError::InvalidFieldValue {
                    field: "ShotLifecycleState",
                });
            };
            if takeoff > release || shl.takeoff_snapshot.is_some() {
                return Err(DecodeError::InvalidFieldValue {
                    field: "ShotLifecycleState",
                });
            }
        }
        ShotPhase::AirRise => {
            let Some(release) = shl.release_at_tick else {
                return Err(DecodeError::InvalidFieldValue {
                    field: "ShotLifecycleState",
                });
            };
            if shl.takeoff_at_tick.is_some_and(|takeoff| takeoff > release) {
                return Err(DecodeError::InvalidFieldValue {
                    field: "ShotLifecycleState",
                });
            }
            if let Some(snap) = shl.takeoff_snapshot {
                if !snap.horiz_speed_m_s.is_finite() || !snap.facing_err_rad.is_finite() {
                    return Err(DecodeError::NonFiniteValue);
                }
                if snap.horiz_speed_m_s < 0.0
                    || !(0.0..=core::f64::consts::PI).contains(&snap.facing_err_rad)
                {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "OffballSpacingHysteresis, ScreenReadPersistence, TakeoffKinematicsSnapshot",
                    });
                }
                if snap.takeoff_tick > release || snap.takeoff_tick > state.sim_tick {
                    return Err(DecodeError::InvalidFieldValue {
                        field: "TakeoffKinematicsSnapshot.takeoff_tick",
                    });
                }
            }
        }
    }
    Ok(())
}

/// Orthogonal writer for fixed V2 `GameState` body (never writes any extension tags).
pub(crate) fn write_game_state_body(state: &GameState, out: &mut Vec<u8>) {
    state.write_fields(out, true);
}

/// Orthogonal writer for `GameState` optional tail extensions (`TRL1`, `SHL1`/`SHL2`, `OSH1`, `SRP1`).
/// Callers on public serialization paths MUST run `validate_game_state_extensions` first.
pub(crate) fn write_game_state_extensions(state: &GameState, out: &mut Vec<u8>) {
    if let Some(plan) = &state.transition_lanes {
        out.extend_from_slice(TRANSITION_STATE_TAG);
        plan.write_canonical_le(out);
    }
    if !state.shot_lifecycle.is_none() {
        if state.shot_lifecycle.takeoff_snapshot.is_some() {
            out.extend_from_slice(SHOT_LIFECYCLE_V2_TAG);
            state.shot_lifecycle.write_v2_canonical_le(out);
        } else {
            out.extend_from_slice(SHOT_LIFECYCLE_TAG);
            state.shot_lifecycle.write_canonical_le(out);
        }
    }
    if let Some(osh) = &state.offball_spacing_hysteresis {
        out.extend_from_slice(OFFBALL_SPACING_HYSTERESIS_TAG);
        osh.write_canonical_le(out);
    }
    if let Some(srp) = &state.screen_read_persistence {
        out.extend_from_slice(SCREEN_READ_PERSISTENCE_TAG);
        srp.write_canonical_le(out);
    }
    let default_clock = PlayerDecisionClock::default();
    if state
        .players
        .iter()
        .any(|p| p.decision_clock != default_clock)
    {
        out.extend_from_slice(PLAYER_DECISION_CLOCK_TAG);
        for player in &state.players {
            player.decision_clock.write_canonical_le(out);
        }
    }
    if state.timeout_sub_stage != 0 || state.timeout_stage_ticks != 0 {
        out.extend_from_slice(TIMEOUT_ANIM_TAG);
        state.timeout_sub_stage.write_canonical_le(out);
        state.timeout_stage_ticks.write_canonical_le(out);
    }
    if state.players.iter().any(|p| p.dribble_cycle_ds != 0) {
        out.extend_from_slice(DRIBBLE_CYCLE_TAG);
        for player in &state.players {
            player.dribble_cycle_ds.write_canonical_le(out);
        }
    }
    if state
        .players
        .iter()
        .any(|p| p.dribble_hand != 0 || p.dribble_switch_ticks != 0)
    {
        out.extend_from_slice(DRIBBLE_HAND_TAG);
        for player in &state.players {
            player.dribble_hand.write_canonical_le(out);
            player.dribble_switch_ticks.write_canonical_le(out);
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct V2TailEvidence {
    matched_any_v2_tag: bool,
    matched_partial_known_tag_prefix: bool,
    reached_eof: bool,
}

impl V2TailEvidence {
    const fn forbids_v1_fallback(&self) -> bool {
        self.matched_any_v2_tag || self.matched_partial_known_tag_prefix || self.reached_eof
    }

    fn record_partial_known_tag_prefix(&mut self, reader: &CanonicalReader<'_>) {
        let rem = reader.remaining();
        if rem > 0 && rem < 4 {
            if let Some(bytes) = reader.peek_bytes(rem) {
                const KNOWN: [&[u8; 4]; 14] = [
                    TRANSITION_STATE_TAG,
                    SHOT_LIFECYCLE_TAG,
                    SHOT_LIFECYCLE_V2_TAG,
                    OFFBALL_SPACING_HYSTERESIS_TAG,
                    SCREEN_READ_PERSISTENCE_TAG,
                    PLAYER_DECISION_CLOCK_TAG,
                    TIMEOUT_ANIM_TAG,
                    DRIBBLE_CYCLE_TAG,
                    DRIBBLE_HAND_TAG,
                    INTENT_STATE_V1_TAG,
                    INTENT_STATE_TAG,
                    crate::engine::l3_cognition::harness::PLAYER_HARNESS_TAG,
                    crate::engine::l3_cognition::harness::COACH_INTENT_TAG,
                    crate::engine::l3_cognition::harness::ACTION_LEDGER_TAG,
                ];
                if KNOWN.iter().any(|tag| &tag[..rem] == bytes) {
                    self.matched_partial_known_tag_prefix = true;
                }
            }
        }
    }
}

impl GameState {
    fn read_state_extensions_staged(
        &mut self,
        reader: &mut CanonicalReader<'_>,
        ev: &mut V2TailEvidence,
    ) -> Result<ShotLifecycleWirePresence, DecodeError> {
        if reader.peek_bytes(TRANSITION_STATE_TAG.len()) == Some(TRANSITION_STATE_TAG) {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(TRANSITION_STATE_TAG.len())?;
            self.transition_lanes = Some(TransitionLanes::read_canonical_le(reader)?);
        }
        let shl_presence = if reader.peek_bytes(SHOT_LIFECYCLE_TAG.len())
            == Some(SHOT_LIFECYCLE_TAG)
        {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(SHOT_LIFECYCLE_TAG.len())?;
            self.shot_lifecycle = ShotLifecycleState::read_canonical_le(reader)?;
            ShotLifecycleWirePresence::WireShl1
        } else if reader.peek_bytes(SHOT_LIFECYCLE_V2_TAG.len()) == Some(SHOT_LIFECYCLE_V2_TAG) {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(SHOT_LIFECYCLE_V2_TAG.len())?;
            self.shot_lifecycle = ShotLifecycleState::read_v2_canonical_le(reader)?;
            ShotLifecycleWirePresence::WireShl2
        } else {
            ShotLifecycleWirePresence::WireAbsent
        };
        if reader.peek_bytes(OFFBALL_SPACING_HYSTERESIS_TAG.len())
            == Some(OFFBALL_SPACING_HYSTERESIS_TAG)
        {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(OFFBALL_SPACING_HYSTERESIS_TAG.len())?;
            self.offball_spacing_hysteresis = Some(Box::new(
                OffballSpacingHysteresis::read_canonical_le(reader)?,
            ));
        }
        if reader.peek_bytes(SCREEN_READ_PERSISTENCE_TAG.len()) == Some(SCREEN_READ_PERSISTENCE_TAG)
        {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(SCREEN_READ_PERSISTENCE_TAG.len())?;
            self.screen_read_persistence = Some(ScreenReadPersistence::read_canonical_le(reader)?);
        }
        if reader.peek_bytes(PLAYER_DECISION_CLOCK_TAG.len()) == Some(PLAYER_DECISION_CLOCK_TAG) {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(PLAYER_DECISION_CLOCK_TAG.len())?;
            for player in &mut self.players {
                player.decision_clock = PlayerDecisionClock::read_canonical_le(reader)?;
            }
        }
        if reader.peek_bytes(TIMEOUT_ANIM_TAG.len()) == Some(TIMEOUT_ANIM_TAG) {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(TIMEOUT_ANIM_TAG.len())?;
            self.timeout_sub_stage = u8::read_canonical_le(reader)?;
            self.timeout_stage_ticks = u8::read_canonical_le(reader)?;
        }
        if reader.peek_bytes(DRIBBLE_CYCLE_TAG.len()) == Some(DRIBBLE_CYCLE_TAG) {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(DRIBBLE_CYCLE_TAG.len())?;
            for player in &mut self.players {
                player.dribble_cycle_ds = u8::read_canonical_le(reader)?;
            }
        }
        if reader.peek_bytes(DRIBBLE_HAND_TAG.len()) == Some(DRIBBLE_HAND_TAG) {
            ev.matched_any_v2_tag = true;
            reader.read_bytes(DRIBBLE_HAND_TAG.len())?;
            for player in &mut self.players {
                player.dribble_hand = i8::read_canonical_le(reader)?;
                player.dribble_switch_ticks = u8::read_canonical_le(reader)?;
            }
        }
        Ok(shl_presence)
    }

    /// Write the game state, optionally including the V2 per-player and per-ball
    /// physics fields that revision 1 payloads do not carry.
    fn write_fields(&self, out: &mut Vec<u8>, include_new_fields: bool) {
        // 1
        self.sim_tick.write_canonical_le(out);
        self.quarter.write_canonical_le(out);
        self.game_clock_rem_10us.write_canonical_le(out);
        self.game_clock_ds.write_canonical_le(out);
        self.game_clock_running.write_canonical_le(out);
        self.game_clock_ticked_this_step.write_canonical_le(out);
        self.q1_game_clock_ever_started.write_canonical_le(out);
        self.shot_clock_rem_10us.write_canonical_le(out);
        self.shot_clock_ds.write_canonical_le(out);
        self.shot_clock_running.write_canonical_le(out);
        self.ball_in_frontcourt.write_canonical_le(out);
        self.backcourt_8s_timer_ds.write_canonical_le(out);
        self.closely_guarded_timer_ds.write_canonical_le(out);
        self.back_to_basket_timer_ds.write_canonical_le(out);
        self.comments_iil_origin_clocks.write_canonical_le(out);
        self.possession_id.write_canonical_le(out);
        self.possession_tick.write_canonical_le(out);
        self.possession_side.write_canonical_le(out);
        self.possession_arrow.write_canonical_le(out);
        self.opening_tip_winner.write_canonical_le(out);
        self.mandatory_timeout_state.write_canonical_le(out);
        self.rng_sample_counters.write_canonical_le(out);
        self.next_ingress_seq.write_canonical_le(out);
        self.player_commands_accepted_count.write_canonical_le(out);
        self.system_commands_accepted_count.write_canonical_le(out);
        self.replay_manifest_projected_bytes.write_canonical_le(out);
        self.next_ruling_id.write_canonical_le(out);
        self.next_event_seq.write_canonical_le(out);
        self.next_shot_id.write_canonical_le(out);
        self.next_foul_out_seq.write_canonical_le(out);
        self.last_stoppage_resume_event_seq.write_canonical_le(out);
        self.reviewable_ring_overflow_watermark_event_seq
            .write_canonical_le(out);
        self.emitted_tick_event_cursor.write_canonical_le(out);
        // 2
        self.cursor.write_canonical_le(out);
        self.game_phase.write_canonical_le(out);
        self.active_pending_ruling.write_canonical_le(out);
        self.pending_post_commit_timeout.write_canonical_le(out);
        self.pending_fiba_timeout_request.write_canonical_le(out);
        self.scramble_origin.write_canonical_le(out);
        self.deferred_def_3s_violation.write_canonical_le(out);
        self.deferred_flopping_tech.write_canonical_le(out);
        self.ft_series_queue.write_canonical_le(out);
        self.inbound_context.write_canonical_le(out);
        self.jump_ball_context.write_canonical_le(out);
        self.suspended_states.write_canonical_le(out);
        self.pending_fiba_hcc_requests.write_canonical_le(out);
        self.fiba_hcc_generation.write_canonical_le(out);
        self.recent_reviewable_events.write_canonical_le(out);
        self.dead_time_pending.write_canonical_le(out);
        self.end_reason.write_canonical_le(out);
        // 3
        self.command_queue.write_canonical_le(out);
        self.pending_deadball_subs.write_canonical_le(out);
        self.pending_deadball_timeouts.write_canonical_le(out);
        self.client_dedup_ring.write_canonical_le(out);
        self.highest_client_request_id.write_canonical_le(out);
        // 4
        self.active_play_id.write_canonical_le(out);
        self.pending_next_play_id.write_canonical_le(out);
        self.play_phase_idx.write_canonical_le(out);
        self.play_phase_elapsed_ds.write_canonical_le(out);
        self.play_mirrored.write_canonical_le(out);
        for binding in self.slot_bindings {
            binding.to_raw_slots().write_canonical_le(out);
        }
        self.defense_plans.write_canonical_le(out);
        self.active_pace.write_canonical_le(out);
        self.full_court_press.write_canonical_le(out);
        self.active_drive_corridor.write_canonical_le(out);
        self.play_screen_contact_ds.write_canonical_le(out);
        self.transition_window_ds.write_canonical_le(out);
        self.shot_sub_stage.write_canonical_le(out);
        self.shot_stage_ticks.write_canonical_le(out);
        self.shot_gc_expired_pending.write_canonical_le(out);
        self.scramble_ticks.write_canonical_le(out);
        self.inbound_sub_stage.write_canonical_le(out);
        self.inbound_stage_ticks.write_canonical_le(out);
        self.inbound_pass_start_m.write_canonical_le(out);
        self.inbound_pass_target_m.write_canonical_le(out);
        self.ft_sub_stage.write_canonical_le(out);
        self.ft_stage_ticks.write_canonical_le(out);
        self.ft_pending_made.write_canonical_le(out);
        self.tip_flight_ticks.write_canonical_le(out);
        self.ball_fx_flags.write_canonical_le(out);
        self.ball_fx_timer_ds.write_canonical_le(out);
        self.slot_contact_timer_ds.write_canonical_le(out);
        self.oob_spot_xy.write_canonical_le(out);
        self.oob_is_endline.write_canonical_le(out);
        self.last_timeout_tick.write_canonical_le(out);
        self.scoring_run_pts.write_canonical_le(out);
        self.screen_ready_ticks.write_canonical_le(out);
        self.active_drive_target_xy.write_canonical_le(out);
        self.pnr_read_branch.write_canonical_le(out);
        for slot in self.xout_rotator_slot {
            slot.map_or(crate::enums::ROSTER_IDX_NONE, CourtSlot::raw)
                .write_canonical_le(out);
        }
        self.xout_timer_ds.write_canonical_le(out);
        // 5
        for player in &self.players {
            player.write_fields(out, include_new_fields);
        }
        // 6
        self.ball.write_fields(out, include_new_fields);
        // 7
        self.team_states.write_canonical_le(out);
    }
}

impl GameState {
    /// Read the game state, optionally including the V2 per-player and per-ball
    /// physics fields that revision 1 payloads do not carry.
    fn read_canonical_le_with_new_fields(
        reader: &mut CanonicalReader<'_>,
        include_new_fields: bool,
    ) -> Result<Self, DecodeError> {
        let s = Self {
            sim_tick: u32::read_canonical_le(reader)?,
            quarter: u8::read_canonical_le(reader)?,
            game_clock_rem_10us: u32::read_canonical_le(reader)?,
            game_clock_ds: u16::read_canonical_le(reader)?,
            game_clock_running: bool::read_canonical_le(reader)?,
            game_clock_ticked_this_step: bool::read_canonical_le(reader)?,
            q1_game_clock_ever_started: bool::read_canonical_le(reader)?,
            shot_clock_rem_10us: Option::<u32>::read_canonical_le(reader)?,
            shot_clock_ds: Option::<u16>::read_canonical_le(reader)?,
            shot_clock_running: bool::read_canonical_le(reader)?,
            ball_in_frontcourt: bool::read_canonical_le(reader)?,
            backcourt_8s_timer_ds: u8::read_canonical_le(reader)?,
            closely_guarded_timer_ds: u8::read_canonical_le(reader)?,
            back_to_basket_timer_ds: u8::read_canonical_le(reader)?,
            comments_iil_origin_clocks: Option::<CommentsIILOrigin>::read_canonical_le(reader)?,
            possession_id: u32::read_canonical_le(reader)?,
            possession_tick: u16::read_canonical_le(reader)?,
            possession_side: Option::<CommandSide>::read_canonical_le(reader)?,
            possession_arrow: CommandSide::read_canonical_le(reader)?,
            opening_tip_winner: Option::<CommandSide>::read_canonical_le(reader)?,
            mandatory_timeout_state: MandatoryTimeoutState::read_canonical_le(reader)?,
            rng_sample_counters: RngSampleCounters::read_canonical_le(reader)?,
            next_ingress_seq: u64::read_canonical_le(reader)?,
            player_commands_accepted_count: u16::read_canonical_le(reader)?,
            system_commands_accepted_count: u16::read_canonical_le(reader)?,
            replay_manifest_projected_bytes: u32::read_canonical_le(reader)?,
            next_ruling_id: u64::read_canonical_le(reader)?,
            next_event_seq: u64::read_canonical_le(reader)?,
            next_shot_id: u32::read_canonical_le(reader)?,
            next_foul_out_seq: u8::read_canonical_le(reader)?,
            last_stoppage_resume_event_seq: u64::read_canonical_le(reader)?,
            reviewable_ring_overflow_watermark_event_seq: u64::read_canonical_le(reader)?,
            emitted_tick_event_cursor: u16::read_canonical_le(reader)?,
            cursor: EngineCursor::read_canonical_le(reader)?,
            game_phase: GamePhase::read_canonical_le(reader)?,
            active_pending_ruling: Option::<PendingRuling>::read_canonical_le(reader)?,
            pending_post_commit_timeout: Option::<(CommandSide, AdvanceOption)>::read_canonical_le(
                reader,
            )?,
            pending_fiba_timeout_request: <[bool; 2]>::read_canonical_le(reader)?,
            scramble_origin: Option::<ScrambleOrigin>::read_canonical_le(reader)?,
            deferred_def_3s_violation: Option::<(u8, bool)>::read_canonical_le(reader)?,
            deferred_flopping_tech: Option::<(CommandSide, u8)>::read_canonical_le(reader)?,
            ft_series_queue: BoundedFtQueue::read_canonical_le(reader)?,
            inbound_context: Option::<InboundContext>::read_canonical_le(reader)?,
            jump_ball_context: Option::<JumpBallContext>::read_canonical_le(reader)?,
            suspended_states: BoundedSuspendedStack::<4>::read_canonical_le(reader)?,
            pending_fiba_hcc_requests: <[Option<PendingFibaHccRequest>; 2]>::read_canonical_le(
                reader,
            )?,
            fiba_hcc_generation: <[u32; 2]>::read_canonical_le(reader)?,
            recent_reviewable_events: BoundedReviewableEventRing::<256>::read_canonical_le(reader)?,
            dead_time_pending: Option::<DeadTimeRecord>::read_canonical_le(reader)?,
            end_reason: Option::<GameEndReason>::read_canonical_le(reader)?,
            command_queue: BoundedCommandQueue::read_canonical_le(reader)?,
            pending_deadball_subs: BoundedSubQueue::<10>::read_canonical_le(reader)?,
            pending_deadball_timeouts: <[Option<AdvanceOption>; 2]>::read_canonical_le(reader)?,
            client_dedup_ring: <[BoundedDedupWindow32; 2]>::read_canonical_le(reader)?,
            highest_client_request_id: <[u64; 2]>::read_canonical_le(reader)?,
            active_play_id: <[PlayId; 2]>::read_canonical_le(reader)?,
            pending_next_play_id: <[Option<PlayId>; 2]>::read_canonical_le(reader)?,
            play_phase_idx: <[u8; 2]>::read_canonical_le(reader)?,
            play_phase_elapsed_ds: <[u16; 2]>::read_canonical_le(reader)?,
            play_mirrored: <[bool; 2]>::read_canonical_le(reader)?,
            slot_bindings: {
                let raw = <[[u8; 5]; 2]>::read_canonical_le(reader)?;
                let decode_binding = |arr: [u8; 5]| -> Result<RoleBindings, DecodeError> {
                    RoleBindings::try_from_raw_slots(arr).ok_or_else(|| {
                        let bad = arr
                            .into_iter()
                            .find(|&v| v >= 5 && v != crate::enums::ROSTER_IDX_NONE)
                            .unwrap_or(0);
                        DecodeError::InvalidEnumValue {
                            field: "GameState.slot_bindings",
                            value: u32::from(bad),
                        }
                    })
                };
                [decode_binding(raw[0])?, decode_binding(raw[1])?]
            },
            defense_plans: <[TeamDefensePlan; 2]>::read_canonical_le(reader)?,
            active_pace: <[u8; 2]>::read_canonical_le(reader)?,
            full_court_press: <[bool; 2]>::read_canonical_le(reader)?,
            active_drive_corridor: u8::read_canonical_le(reader)?,
            play_screen_contact_ds: <[u8; 2]>::read_canonical_le(reader)?,
            transition_window_ds: <[u8; 2]>::read_canonical_le(reader)?,
            transition_lanes: None,
            shot_lifecycle: ShotLifecycleState::default(),
            offball_spacing_hysteresis: None,
            screen_read_persistence: None,
            shot_sub_stage: u8::read_canonical_le(reader)?,
            shot_stage_ticks: u8::read_canonical_le(reader)?,
            shot_gc_expired_pending: bool::read_canonical_le(reader)?,
            scramble_ticks: u8::read_canonical_le(reader)?,
            inbound_sub_stage: u8::read_canonical_le(reader)?,
            inbound_stage_ticks: u8::read_canonical_le(reader)?,
            inbound_pass_start_m: <[f64; 3]>::read_canonical_le(reader)?,
            inbound_pass_target_m: <[f64; 3]>::read_canonical_le(reader)?,
            ft_sub_stage: u8::read_canonical_le(reader)?,
            ft_stage_ticks: u8::read_canonical_le(reader)?,
            ft_pending_made: bool::read_canonical_le(reader)?,
            timeout_sub_stage: 0,
            timeout_stage_ticks: 0,
            tip_flight_ticks: u8::read_canonical_le(reader)?,
            ball_fx_flags: u8::read_canonical_le(reader)?,
            ball_fx_timer_ds: u8::read_canonical_le(reader)?,
            slot_contact_timer_ds: <[u8; 10]>::read_canonical_le(reader)?,
            oob_spot_xy: <[f64; 2]>::read_canonical_le(reader)?,
            oob_is_endline: bool::read_canonical_le(reader)?,
            last_timeout_tick: <[u32; 2]>::read_canonical_le(reader)?,
            scoring_run_pts: <[u8; 2]>::read_canonical_le(reader)?,
            screen_ready_ticks: <[u8; 2]>::read_canonical_le(reader)?,
            active_drive_target_xy: <[f64; 2]>::read_canonical_le(reader)?,
            pnr_read_branch: <[u8; 2]>::read_canonical_le(reader)?,
            xout_rotator_slot: {
                let raw = <[u8; 2]>::read_canonical_le(reader)?;
                let decode_xout = |v: u8| -> Result<Option<CourtSlot>, DecodeError> {
                    if v == crate::enums::ROSTER_IDX_NONE {
                        Ok(None)
                    } else {
                        CourtSlot::try_from_raw(v)
                            .map(Some)
                            .ok_or(DecodeError::InvalidEnumValue {
                                field: "GameState.xout_rotator_slot",
                                value: u32::from(v),
                            })
                    }
                };
                [decode_xout(raw[0])?, decode_xout(raw[1])?]
            },
            xout_timer_ds: <[u8; 2]>::read_canonical_le(reader)?,
            players: read_player_array(reader, include_new_fields)?,
            ball: BallRuntimeState::read_canonical_le_with_new_fields(reader, include_new_fields)?,
            team_states: <[TeamRuntimeState; 2]>::read_canonical_le(reader)?,
        };
        Ok(s)
    }
}

impl CanonicalLeBytes for CommentsIILOrigin {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.kind.write_canonical_le(out);
        self.start_gc_rem_10us.write_canonical_le(out);
        self.start_sc_rem_10us.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            kind: u8::read_canonical_le(reader)?,
            start_gc_rem_10us: u32::read_canonical_le(reader)?,
            start_sc_rem_10us: Option::<u32>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for MandatoryTimeoutState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.slot_under_7m_taken.write_canonical_le(out);
        self.slot_under_3m_taken.write_canonical_le(out);
        self.slot_under_3m_completed.write_canonical_le(out);
        self.first_mandatory_charged_to.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            slot_under_7m_taken: bool::read_canonical_le(reader)?,
            slot_under_3m_taken: bool::read_canonical_le(reader)?,
            slot_under_3m_completed: bool::read_canonical_le(reader)?,
            first_mandatory_charged_to: Option::<CommandSide>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for RngSampleCounters {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.0.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(<[[u16; 9]; 33]>::read_canonical_le(reader)?))
    }
}

impl CanonicalLeBytes for RuleCallSnapshot {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.rule_code.write_canonical_le(out);
        self.offending_side.write_canonical_le(out);
        self.offender_roster_idx.write_canonical_le(out);
        self.victim_roster_idx.write_canonical_le(out);
        self.points_if_made.write_canonical_le(out);
        self.ft_count.write_canonical_le(out);
        self.is_shooting_foul.write_canonical_le(out);
        self.in_shooting_motion_before_whistle
            .write_canonical_le(out);
        self.foul_occurred_after_shooting_motion_started
            .write_canonical_le(out);
        self.whistle_after_shooting_motion_started
            .write_canonical_le(out);
        self.oob_simultaneous_with_made_fg.write_canonical_le(out);
        self.official_not_reasonably_certain.write_canonical_le(out);
        self.basket_made_on_play.write_canonical_le(out);
        self.ball_in_frontcourt_at_call.write_canonical_le(out);
        self.interruption_spot.write_canonical_le(out);
        self.stoppage_sideline_side.write_canonical_le(out);
        self.restart_shot_clock_ds.write_canonical_le(out);
        self.foul_category.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            rule_code: RuleCode::read_canonical_le(reader)?,
            offending_side: CommandSide::read_canonical_le(reader)?,
            offender_roster_idx: u8::read_canonical_le(reader)?,
            victim_roster_idx: Option::<u8>::read_canonical_le(reader)?,
            points_if_made: u8::read_canonical_le(reader)?,
            ft_count: u8::read_canonical_le(reader)?,
            is_shooting_foul: bool::read_canonical_le(reader)?,
            in_shooting_motion_before_whistle: bool::read_canonical_le(reader)?,
            foul_occurred_after_shooting_motion_started: bool::read_canonical_le(reader)?,
            whistle_after_shooting_motion_started: bool::read_canonical_le(reader)?,
            oob_simultaneous_with_made_fg: bool::read_canonical_le(reader)?,
            official_not_reasonably_certain: bool::read_canonical_le(reader)?,
            basket_made_on_play: bool::read_canonical_le(reader)?,
            ball_in_frontcourt_at_call: bool::read_canonical_le(reader)?,
            interruption_spot: InboundSpot::read_canonical_le(reader)?,
            stoppage_sideline_side: CourtSideLine::read_canonical_le(reader)?,
            restart_shot_clock_ds: Option::<u16>::read_canonical_le(reader)?,
            foul_category: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for EligibleSidesMask {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.0.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self(u8::read_canonical_le(reader)?))
    }
}

impl CanonicalLeBytes for PendingRuling {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.ruling_id.write_canonical_le(out);
        self.whistle_tick.write_canonical_le(out);
        self.window_open_tick.write_canonical_le(out);
        self.request_seq.write_canonical_le(out);
        self.window_epoch.write_canonical_le(out);
        self.challenge_attempts_in_window.write_canonical_le(out);
        self.window_state.write_canonical_le(out);
        self.window_kind.write_canonical_le(out);
        self.perceived_call.write_canonical_le(out);
        self.ground_truth.write_canonical_le(out);
        self.eligible_sides.write_canonical_le(out);
        self.period_expired_after_ruling.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            ruling_id: u64::read_canonical_le(reader)?,
            whistle_tick: u32::read_canonical_le(reader)?,
            window_open_tick: u32::read_canonical_le(reader)?,
            request_seq: u32::read_canonical_le(reader)?,
            window_epoch: u32::read_canonical_le(reader)?,
            challenge_attempts_in_window: u8::read_canonical_le(reader)?,
            window_state: ChallengeWindowState::read_canonical_le(reader)?,
            window_kind: ChallengeWindowKind::read_canonical_le(reader)?,
            perceived_call: RuleCallSnapshot::read_canonical_le(reader)?,
            ground_truth: RuleCallSnapshot::read_canonical_le(reader)?,
            eligible_sides: EligibleSidesMask::read_canonical_le(reader)?,
            period_expired_after_ruling: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PendingFibaHccRequest {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.requester.write_canonical_le(out);
        self.target_event_seq.write_canonical_le(out);
        self.request_seq.write_canonical_le(out);
        self.enqueued_ingress_seq.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            requester: CommandSide::read_canonical_le(reader)?,
            target_event_seq: u64::read_canonical_le(reader)?,
            request_seq: u32::read_canonical_le(reader)?,
            enqueued_ingress_seq: u64::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for FtSeriesSpec {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.shooter_roster_idx.write_canonical_le(out);
        self.total_shots.write_canonical_le(out);
        self.shots_remaining.write_canonical_le(out);
        self.is_technical_or_flagrant.write_canonical_le(out);
        self.on_complete.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            shooter_roster_idx: u8::read_canonical_le(reader)?,
            total_shots: u8::read_canonical_le(reader)?,
            shots_remaining: u8::read_canonical_le(reader)?,
            is_technical_or_flagrant: bool::read_canonical_le(reader)?,
            on_complete: PostFtOutcome::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for BoundedFtQueue {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.items.write_canonical_le(out);
        self.len.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            items: <[Option<FtSeriesSpec>; MAX_FT_QUEUE_DEPTH]>::read_canonical_le(reader)?,
            len: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for DeferredShotFoul {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.call.write_canonical_le(out);
        self.whistle_tick.write_canonical_le(out);
        self.whistle_game_clock_ds.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            call: RuleCallSnapshot::read_canonical_le(reader)?,
            whistle_tick: u32::read_canonical_le(reader)?,
            whistle_game_clock_ds: u16::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for ShotContext {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.shot_id.write_canonical_le(out);
        self.shooter_roster_idx.write_canonical_le(out);
        self.assist_roster_idx.write_canonical_le(out);
        self.blocker_roster_idx.write_canonical_le(out);
        self.shot_value.write_canonical_le(out);
        self.ground_truth_is_three_pointer.write_canonical_le(out);
        self.release_zone.write_canonical_le(out);
        self.release_x_mm.write_canonical_le(out);
        self.release_y_mm.write_canonical_le(out);
        self.intended_outcome.write_canonical_le(out);
        self.release_tick.write_canonical_le(out);
        self.release_game_clock_ds.write_canonical_le(out);
        self.whistle_tick.write_canonical_le(out);
        self.whistle_game_clock_ds.write_canonical_le(out);
        self.deferred_foul_call.write_canonical_le(out);
        self.flight_resolved_tick.write_canonical_le(out);
        self.basket_scored_tick.write_canonical_le(out);
        self.rim_touched.write_canonical_le(out);
        self.backboard_contact.write_canonical_le(out);
        self.released_before_shot_clock_zero.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            shot_id: u32::read_canonical_le(reader)?,
            shooter_roster_idx: u8::read_canonical_le(reader)?,
            assist_roster_idx: Option::<u8>::read_canonical_le(reader)?,
            blocker_roster_idx: Option::<u8>::read_canonical_le(reader)?,
            shot_value: u8::read_canonical_le(reader)?,
            ground_truth_is_three_pointer: bool::read_canonical_le(reader)?,
            release_zone: u8::read_canonical_le(reader)?,
            release_x_mm: i16::read_canonical_le(reader)?,
            release_y_mm: i16::read_canonical_le(reader)?,
            intended_outcome: IntendedOutcomeClass::read_canonical_le(reader)?,
            release_tick: u32::read_canonical_le(reader)?,
            release_game_clock_ds: u16::read_canonical_le(reader)?,
            whistle_tick: Option::<u32>::read_canonical_le(reader)?,
            whistle_game_clock_ds: Option::<u16>::read_canonical_le(reader)?,
            deferred_foul_call: Option::<DeferredShotFoul>::read_canonical_le(reader)?,
            flight_resolved_tick: Option::<u32>::read_canonical_le(reader)?,
            basket_scored_tick: Option::<u32>::read_canonical_le(reader)?,
            rim_touched: bool::read_canonical_le(reader)?,
            backboard_contact: BackboardContact::read_canonical_le(reader)?,
            released_before_shot_clock_zero: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for InboundContext {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.side.write_canonical_le(out);
        self.spot.write_canonical_le(out);
        self.sideline_side.write_canonical_le(out);
        self.allow_endline_run.write_canonical_le(out);
        self.stop_clock_until_touch.write_canonical_le(out);
        self.inbound_ball_at_disposal.write_canonical_le(out);
        self.inbound_touched_court_player.write_canonical_le(out);
        self.inbound_5s_timer_ds.write_canonical_le(out);
        self.original_spot.write_canonical_le(out);
        self.pending_shot_clock_ds.write_canonical_le(out);
        self.is_period_start_arrow_inbound.write_canonical_le(out);
        self.allow_both_sides_advance.write_canonical_le(out);
        self.post_made_fg.write_canonical_le(out);
        self.post_made_last_ft.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            side: CommandSide::read_canonical_le(reader)?,
            spot: InboundSpot::read_canonical_le(reader)?,
            sideline_side: CourtSideLine::read_canonical_le(reader)?,
            allow_endline_run: bool::read_canonical_le(reader)?,
            stop_clock_until_touch: bool::read_canonical_le(reader)?,
            inbound_ball_at_disposal: bool::read_canonical_le(reader)?,
            inbound_touched_court_player: bool::read_canonical_le(reader)?,
            inbound_5s_timer_ds: u8::read_canonical_le(reader)?,
            original_spot: InboundSpot::read_canonical_le(reader)?,
            pending_shot_clock_ds: Option::<u16>::read_canonical_le(reader)?,
            is_period_start_arrow_inbound: bool::read_canonical_le(reader)?,
            allow_both_sides_advance: bool::read_canonical_le(reader)?,
            post_made_fg: bool::read_canonical_le(reader)?,
            post_made_last_ft: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for JumpBallContext {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.spot.write_canonical_le(out);
        self.jumpers.write_canonical_le(out);
        self.toss_timer_ds.write_canonical_le(out);
        self.ball_tossed.write_canonical_le(out);
        self.ball_tapped.write_canonical_le(out);
        self.is_opening_tip.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            spot: JumpBallSpot::read_canonical_le(reader)?,
            jumpers: <[u8; 2]>::read_canonical_le(reader)?,
            toss_timer_ds: u8::read_canonical_le(reader)?,
            ball_tossed: bool::read_canonical_le(reader)?,
            ball_tapped: bool::read_canonical_le(reader)?,
            is_opening_tip: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for DeadTimeRecord {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.duration_ds.write_canonical_le(out);
        self.reason_tag.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            duration_ds: u16::read_canonical_le(reader)?,
            reason_tag: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for SuspendedGameState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Inbound(ctx) => {
                out.push(0);
                ctx.write_canonical_le(out);
            }
            Self::FreeThrows => out.push(1),
            Self::JumpBall(ctx) => {
                out.push(2);
                ctx.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Inbound(InboundContext::read_canonical_le(reader)?)),
            1 => Ok(Self::FreeThrows),
            2 => Ok(Self::JumpBall(JumpBallContext::read_canonical_le(reader)?)),
            v => Err(DecodeError::InvalidEnumValue {
                field: "SuspendedGameState",
                value: v as u32,
            }),
        }
    }
}

impl<const N: usize> CanonicalLeBytes for BoundedSuspendedStack<N> {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.items.write_canonical_le(out);
        self.len.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            items: <[Option<SuspendedGameState>; N]>::read_canonical_le(reader)?,
            len: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for ReviewableEventEntry {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.event_seq.write_canonical_le(out);
        self.tick.write_canonical_le(out);
        self.quarter.write_canonical_le(out);
        self.game_clock_ds.write_canonical_le(out);
        self.points_awarded.write_canonical_le(out);
        self.original_rule_code.write_canonical_le(out);
        self.scorer_side.write_canonical_le(out);
        self.shooter_roster_idx.write_canonical_le(out);
        self.assist_roster_idx.write_canonical_le(out);
        self.blocker_roster_idx.write_canonical_le(out);
        self.original_is_three_pointer.write_canonical_le(out);
        self.original_fga_counted.write_canonical_le(out);
        self.stoppage_occurred_since.write_canonical_le(out);
        self.shot_clock_expired_before_release
            .write_canonical_le(out);
        self.ground_truth_is_three_pointer.write_canonical_le(out);
        self.ground_truth_oob_by_side.write_canonical_le(out);
        self.ground_truth_goaltend_violation.write_canonical_le(out);
        self.ground_truth_def_foul_after_motion_start
            .write_canonical_le(out);
        self.official_not_reasonably_certain.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            event_seq: u64::read_canonical_le(reader)?,
            tick: u32::read_canonical_le(reader)?,
            quarter: u8::read_canonical_le(reader)?,
            game_clock_ds: u16::read_canonical_le(reader)?,
            points_awarded: u8::read_canonical_le(reader)?,
            original_rule_code: u16::read_canonical_le(reader)?,
            scorer_side: Option::<CommandSide>::read_canonical_le(reader)?,
            shooter_roster_idx: Option::<u8>::read_canonical_le(reader)?,
            assist_roster_idx: Option::<u8>::read_canonical_le(reader)?,
            blocker_roster_idx: Option::<u8>::read_canonical_le(reader)?,
            original_is_three_pointer: bool::read_canonical_le(reader)?,
            original_fga_counted: bool::read_canonical_le(reader)?,
            stoppage_occurred_since: bool::read_canonical_le(reader)?,
            shot_clock_expired_before_release: bool::read_canonical_le(reader)?,
            ground_truth_is_three_pointer: bool::read_canonical_le(reader)?,
            ground_truth_oob_by_side: Option::<CommandSide>::read_canonical_le(reader)?,
            ground_truth_goaltend_violation: bool::read_canonical_le(reader)?,
            ground_truth_def_foul_after_motion_start: bool::read_canonical_le(reader)?,
            official_not_reasonably_certain: bool::read_canonical_le(reader)?,
        })
    }
}

impl<const N: usize> CanonicalLeBytes for BoundedReviewableEventRing<N> {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        let active = (self.len as usize).min(N);
        self.head.write_canonical_le(out);
        (active as u16).write_canonical_le(out);
        for e in &self.entries[..active] {
            e.write_canonical_le(out);
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let head = u16::read_canonical_le(reader)?;
        let len = u16::read_canonical_le(reader)?;
        if (len as usize) > N || ((head as usize) >= N && N > 0) {
            return Err(DecodeError::InvalidFieldValue {
                field: "BoundedReviewableEventRing.len",
            });
        }
        let mut entries = Box::new([ReviewableEventEntry::default(); N]);
        for e in &mut entries[..(len as usize)] {
            *e = ReviewableEventEntry::read_canonical_le(reader)?;
        }
        Ok(Self { head, len, entries })
    }
}

impl<const N: usize> CanonicalLeBytes for BoundedSubQueue<N> {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.len.write_canonical_le(out);
        self.entries.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            len: u8::read_canonical_le(reader)?,
            entries: <[(CommandSide, u8, u8); N]>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for FootworkRecord {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.dribble_status.write_canonical_le(out);
        self.gather_tick.write_canonical_le(out);
        self.gather_game_clock_ds.write_canonical_le(out);
        self.gather_on_air_catch.write_canonical_le(out);
        self.pivot_foot.write_canonical_le(out);
        self.pivot_pos_mm.write_canonical_le(out);
        self.steps_since_gather.write_canonical_le(out);
        self.landed_simultaneously_after_step1
            .write_canonical_le(out);
        self.jump_tick.write_canonical_le(out);
        self.release_tick.write_canonical_le(out);
        self.pivot_lifted_for_shot_or_pass.write_canonical_le(out);
        self.foot_touched_down_while_lifted.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            dribble_status: DribbleStatus::read_canonical_le(reader)?,
            gather_tick: Option::<u32>::read_canonical_le(reader)?,
            gather_game_clock_ds: Option::<u16>::read_canonical_le(reader)?,
            gather_on_air_catch: bool::read_canonical_le(reader)?,
            pivot_foot: PivotFoot::read_canonical_le(reader)?,
            pivot_pos_mm: Option::<(i16, i16)>::read_canonical_le(reader)?,
            steps_since_gather: u8::read_canonical_le(reader)?,
            landed_simultaneously_after_step1: bool::read_canonical_le(reader)?,
            jump_tick: Option::<u32>::read_canonical_le(reader)?,
            release_tick: Option::<u32>::read_canonical_le(reader)?,
            pivot_lifted_for_shot_or_pass: bool::read_canonical_le(reader)?,
            foot_touched_down_while_lifted: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for AdaptiveCoverageState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.active_coverage.write_canonical_le(out);
        self.n_possessions.write_canonical_le(out);
        self.observed_points.write_canonical_le(out);
        self.escalated.write_canonical_le(out);
        self.cooldown_remaining.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            active_coverage: PnrCoverageKind::read_canonical_le(reader)?,
            n_possessions: u16::read_canonical_le(reader)?,
            observed_points: u32::read_canonical_le(reader)?,
            escalated: bool::read_canonical_le(reader)?,
            cooldown_remaining: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PassFlightContext {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.passer_slot.raw().write_canonical_le(out);
        self.target_slot.raw().write_canonical_le(out);
        self.pass_kind.write_canonical_le(out);
        self.is_extra_pass.write_canonical_le(out);
        self.ticks_elapsed.write_canonical_le(out);
        self.total_flight_ticks.write_canonical_le(out);
        self.start_pos_m.write_canonical_le(out);
        self.target_pos_m.write_canonical_le(out);
        self.intercepted_by.write_canonical_le(out);
        self.will_bobble.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let raw_passer = u8::read_canonical_le(reader)?;
        let passer_slot =
            CourtSlot::try_from_raw(raw_passer).ok_or(DecodeError::InvalidEnumValue {
                field: "PassFlightContext.passer_slot",
                value: u32::from(raw_passer),
            })?;
        let raw_target = u8::read_canonical_le(reader)?;
        let target_slot =
            CourtSlot::try_from_raw(raw_target).ok_or(DecodeError::InvalidEnumValue {
                field: "PassFlightContext.target_slot",
                value: u32::from(raw_target),
            })?;
        Ok(Self {
            passer_slot,
            target_slot,
            pass_kind: u8::read_canonical_le(reader)?,
            is_extra_pass: bool::read_canonical_le(reader)?,
            ticks_elapsed: u16::read_canonical_le(reader)?,
            total_flight_ticks: u16::read_canonical_le(reader)?,
            start_pos_m: <[f64; 3]>::read_canonical_le(reader)?,
            target_pos_m: <[f64; 3]>::read_canonical_le(reader)?,
            intercepted_by: Option::<u8>::read_canonical_le(reader)?,
            will_bobble: bool::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for PlayerRuntimeState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.write_fields(out, true);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Self::read_canonical_le_with_new_fields(reader, true)
    }
}

impl CanonicalLeBytes for PendingShotRelease {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.shooter_roster_idx.write_canonical_le(out);
        self.is_catch_and_shoot.write_canonical_le(out);
        self.deferred_foul.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            shooter_roster_idx: u8::read_canonical_le(reader)?,
            is_catch_and_shoot: bool::read_canonical_le(reader)?,
            deferred_foul: Option::<DeferredShotFoul>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for BallRuntimeState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.write_fields(out, true);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Self::read_canonical_le_with_new_fields(reader, true)
    }
}

impl CanonicalLeBytes for TeamRuntimeState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.score_on_court.write_canonical_le(out);
        self.score_official_override.write_canonical_le(out);
        self.period_team_fouls.write_canonical_le(out);
        self.l2m_period_fouls.write_canonical_le(out);
        self.timeouts_remaining.write_canonical_le(out);
        self.challenges_remaining.write_canonical_le(out);
        self.first_challenge_used_and_won.write_canonical_le(out);
        self.consecutive_timeouts_used_in_deadball
            .write_canonical_le(out);
        self.team_momentum.write_canonical_le(out);
        self.on_court_chemistry.write_canonical_le(out);
        self.intentional_foul_mode.write_canonical_le(out);
        self.consecutive_scoreless_possessions
            .write_canonical_le(out);
        self.active_lineup_slots.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            score_on_court: u16::read_canonical_le(reader)?,
            score_official_override: Option::<u16>::read_canonical_le(reader)?,
            period_team_fouls: u8::read_canonical_le(reader)?,
            l2m_period_fouls: u8::read_canonical_le(reader)?,
            timeouts_remaining: u8::read_canonical_le(reader)?,
            challenges_remaining: u8::read_canonical_le(reader)?,
            first_challenge_used_and_won: bool::read_canonical_le(reader)?,
            consecutive_timeouts_used_in_deadball: u8::read_canonical_le(reader)?,
            team_momentum: f64::read_canonical_le(reader)?,
            on_court_chemistry: f64::read_canonical_le(reader)?,
            intentional_foul_mode: bool::read_canonical_le(reader)?,
            consecutive_scoreless_possessions: u8::read_canonical_le(reader)?,
            active_lineup_slots: <[u8; 5]>::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for TransitionLanes {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.possession_id.write_canonical_le(out);
        self.side.write_canonical_le(out);
        self.lineup.write_canonical_le(out);
        self.lanes.write_canonical_le(out);
        self.rim_y_positive.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let plan = Self {
            possession_id: u32::read_canonical_le(reader)?,
            side: u8::read_canonical_le(reader)?,
            lineup: <[u8; 5]>::read_canonical_le(reader)?,
            lanes: <[u8; 5]>::read_canonical_le(reader)?,
            rim_y_positive: bool::read_canonical_le(reader)?,
        };
        let mut seen = 0u8;
        for (roster, lane) in plan.lineup.into_iter().zip(plan.lanes) {
            if roster == 0xff && lane == 0xff {
                continue;
            }
            if plan.side > 1
                || roster >= 30
                || roster / 15 != plan.side
                || lane > 5
                || seen & (1 << lane) != 0
            {
                return Err(DecodeError::InvalidFieldValue {
                    field: "TransitionLanes",
                });
            }
            seen |= 1 << lane;
        }
        if seen & (1 << 5) == 0 {
            return Err(DecodeError::InvalidFieldValue {
                field: "TransitionLanes.handler",
            });
        }
        Ok(plan)
    }
}

impl CanonicalLeBytes for ShotPhase {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        (*self as u8).write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let raw = u8::read_canonical_le(reader)?;
        Self::from_u8(raw).ok_or(DecodeError::InvalidEnumValue {
            field: "ShotPhase",
            value: u32::from(raw),
        })
    }
}

impl CanonicalLeBytes for TakeoffKinematicsSnapshot {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.horiz_speed_m_s.write_canonical_le(out);
        self.facing_err_rad.write_canonical_le(out);
        self.takeoff_tick.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            horiz_speed_m_s: f64::read_canonical_le(reader)?,
            facing_err_rad: f64::read_canonical_le(reader)?,
            takeoff_tick: u32::read_canonical_le(reader)?,
        })
    }
}

impl ShotLifecycleState {
    fn write_v2_canonical_le(&self, out: &mut Vec<u8>) {
        self.phase.write_canonical_le(out);
        self.takeoff_at_tick.write_canonical_le(out);
        self.release_at_tick.write_canonical_le(out);
        if let Some(snap) = &self.takeoff_snapshot {
            snap.write_canonical_le(out);
        }
    }

    fn read_v2_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let phase = ShotPhase::read_canonical_le(reader)?;
        let takeoff_at_tick = Option::<u32>::read_canonical_le(reader)?;
        let release_at_tick = Option::<u32>::read_canonical_le(reader)?;
        let takeoff_snapshot = Some(TakeoffKinematicsSnapshot::read_canonical_le(reader)?);
        Ok(Self {
            phase,
            takeoff_at_tick,
            release_at_tick,
            takeoff_snapshot,
        })
    }
}

impl CanonicalLeBytes for ShotLifecycleState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.phase.write_canonical_le(out);
        self.takeoff_at_tick.write_canonical_le(out);
        self.release_at_tick.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let state = Self {
            phase: ShotPhase::read_canonical_le(reader)?,
            takeoff_at_tick: Option::<u32>::read_canonical_le(reader)?,
            release_at_tick: Option::<u32>::read_canonical_le(reader)?,
            takeoff_snapshot: None,
        };
        if state.is_none()
            || (state.phase == ShotPhase::GroundPrep && state.takeoff_at_tick.is_none())
            || (state.release_at_tick.is_none())
            || state
                .takeoff_at_tick
                .zip(state.release_at_tick)
                .is_some_and(|(takeoff, release)| takeoff > release)
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "ShotLifecycleState",
            });
        }
        Ok(state)
    }
}

// Extension after the old payload, absent on historical checkpoints (including mid-break).
const TRANSITION_STATE_TAG: &[u8; 4] = b"TRL1";
// Extension after TRL1 (and before INT1 in EngineCheckpointSnapshotV2), absent on
// historical V2 checkpoints (including legacy mid-windup pending_release snapshots).
pub const SHOT_LIFECYCLE_TAG: &[u8; 4] = b"SHL1";
// V2 shot lifecycle extension carrying `TakeoffKinematicsSnapshot` (mutually exclusive with SHL1).
pub const SHOT_LIFECYCLE_V2_TAG: &[u8; 4] = b"SHL2";
// Phase F extension carrying off-ball spacing target hysteresis (after SHL1/SHL2, before SRP1/INT1).
pub const OFFBALL_SPACING_HYSTERESIS_TAG: &[u8; 4] = b"OSH1";
// Phase G extension carrying screen-read wait persistence (after OSH1, before PDC1/INT1).
pub const SCREEN_READ_PERSISTENCE_TAG: &[u8; 4] = b"SRP1";
// Per-player asynchronous decision clock & L3 intent state (after SRP1, before INT1).
pub const PLAYER_DECISION_CLOCK_TAG: &[u8; 4] = b"PDC1";
/// Timeout multi-tick animation sub-stage extension (after PDC1, before INT1).
pub const TIMEOUT_ANIM_TAG: &[u8; 4] = b"TMA1";
pub const DRIBBLE_CYCLE_TAG: &[u8; 4] = b"DRC1";
const DRIBBLE_HAND_TAG: &[u8; 4] = b"DRH1";

impl CanonicalLeBytes for CognitiveBounds {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.t_min_ticks.write_canonical_le(out);
        self.t_max_ticks.write_canonical_le(out);
        self.base_ticks.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            t_min_ticks: u8::read_canonical_le(reader)?,
            t_max_ticks: u8::read_canonical_le(reader)?,
            base_ticks: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for OffBallIntent {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::SpaceToCorner { left } => {
                0u8.write_canonical_le(out);
                left.write_canonical_le(out);
            }
            Self::SpaceToWing { left } => {
                1u8.write_canonical_le(out);
                left.write_canonical_le(out);
            }
            Self::SpaceToDunker { left } => {
                2u8.write_canonical_le(out);
                left.write_canonical_le(out);
            }
            Self::CutToRim => 3u8.write_canonical_le(out),
            Self::BackdoorCut => 4u8.write_canonical_le(out),
            Self::SetBallScreen => 5u8.write_canonical_le(out),
            Self::SetOffBallScreen { target_slot } => {
                6u8.write_canonical_le(out);
                target_slot.write_canonical_le(out);
            }
            Self::RollToRim => 7u8.write_canonical_le(out),
            Self::ShortRoll => 8u8.write_canonical_le(out),
            Self::PopToPerimeter => 9u8.write_canonical_le(out),
            Self::CrashOffensiveGlass => 10u8.write_canonical_le(out),
            Self::TransitionGetBack => 11u8.write_canonical_le(out),
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let tag = u8::read_canonical_le(reader)?;
        match tag {
            0 => Ok(Self::SpaceToCorner {
                left: bool::read_canonical_le(reader)?,
            }),
            1 => Ok(Self::SpaceToWing {
                left: bool::read_canonical_le(reader)?,
            }),
            2 => Ok(Self::SpaceToDunker {
                left: bool::read_canonical_le(reader)?,
            }),
            3 => Ok(Self::CutToRim),
            4 => Ok(Self::BackdoorCut),
            5 => Ok(Self::SetBallScreen),
            6 => Ok(Self::SetOffBallScreen {
                target_slot: u8::read_canonical_le(reader)?,
            }),
            7 => Ok(Self::RollToRim),
            8 => Ok(Self::ShortRoll),
            9 => Ok(Self::PopToPerimeter),
            10 => Ok(Self::CrashOffensiveGlass),
            11 => Ok(Self::TransitionGetBack),
            other => Err(DecodeError::InvalidEnumValue {
                field: "OffBallIntent",
                value: u32::from(other),
            }),
        }
    }
}

impl CanonicalLeBytes for DefensiveIntent {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::TightPressure => 0u8.write_canonical_le(out),
            Self::SagContain => 1u8.write_canonical_le(out),
            Self::FightOverScreen => 2u8.write_canonical_le(out),
            Self::GoUnderScreen => 3u8.write_canonical_le(out),
            Self::CallSwitch { partner_slot } => {
                4u8.write_canonical_le(out);
                partner_slot.write_canonical_le(out);
            }
            Self::HedgeAndRecover => 5u8.write_canonical_le(out),
            Self::BlitzTrap => 6u8.write_canonical_le(out),
            Self::ContestJump => 7u8.write_canonical_le(out),
            Self::StayDown => 8u8.write_canonical_le(out),
            Self::DenyPass => 9u8.write_canonical_le(out),
            Self::StayHome => 10u8.write_canonical_le(out),
            Self::StuntAndRecover => 11u8.write_canonical_le(out),
            Self::HelpRotate { target_slot } => {
                12u8.write_canonical_le(out);
                target_slot.write_canonical_le(out);
            }
            Self::Closeout { target_slot } => {
                13u8.write_canonical_le(out);
                target_slot.write_canonical_le(out);
            }
            Self::BoxOut { target_slot } => {
                14u8.write_canonical_le(out);
                target_slot.write_canonical_le(out);
            }
            Self::ChaseRebound => 15u8.write_canonical_le(out),
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let tag = u8::read_canonical_le(reader)?;
        match tag {
            0 => Ok(Self::TightPressure),
            1 => Ok(Self::SagContain),
            2 => Ok(Self::FightOverScreen),
            3 => Ok(Self::GoUnderScreen),
            4 => Ok(Self::CallSwitch {
                partner_slot: u8::read_canonical_le(reader)?,
            }),
            5 => Ok(Self::HedgeAndRecover),
            6 => Ok(Self::BlitzTrap),
            7 => Ok(Self::ContestJump),
            8 => Ok(Self::StayDown),
            9 => Ok(Self::DenyPass),
            10 => Ok(Self::StayHome),
            11 => Ok(Self::StuntAndRecover),
            12 => Ok(Self::HelpRotate {
                target_slot: u8::read_canonical_le(reader)?,
            }),
            13 => Ok(Self::Closeout {
                target_slot: u8::read_canonical_le(reader)?,
            }),
            14 => Ok(Self::BoxOut {
                target_slot: u8::read_canonical_le(reader)?,
            }),
            15 => Ok(Self::ChaseRebound),
            other => Err(DecodeError::InvalidEnumValue {
                field: "DefensiveIntent",
                value: u32::from(other),
            }),
        }
    }
}

impl CanonicalLeBytes for PlayerIntent {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::None => 0u8.write_canonical_le(out),
            Self::OffBall(intent) => {
                1u8.write_canonical_le(out);
                intent.write_canonical_le(out);
            }
            Self::Defense(intent) => {
                2u8.write_canonical_le(out);
                intent.write_canonical_le(out);
            }
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let tag = u8::read_canonical_le(reader)?;
        match tag {
            0 => Ok(Self::None),
            1 => Ok(Self::OffBall(OffBallIntent::read_canonical_le(reader)?)),
            2 => Ok(Self::Defense(DefensiveIntent::read_canonical_le(reader)?)),
            other => Err(DecodeError::InvalidEnumValue {
                field: "PlayerIntent",
                value: u32::from(other),
            }),
        }
    }
}

impl CanonicalLeBytes for PlayerDecisionClock {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.bounds.write_canonical_le(out);
        self.next_eval_tick.write_canonical_le(out);
        self.pending_event_tick.write_canonical_le(out);
        self.active_intent.write_canonical_le(out);
        self.commit_until_tick.write_canonical_le(out);
        self.last_cadence_ticks.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            bounds: CognitiveBounds::read_canonical_le(reader)?,
            next_eval_tick: u32::read_canonical_le(reader)?,
            pending_event_tick: Option::<u32>::read_canonical_le(reader)?,
            active_intent: PlayerIntent::read_canonical_le(reader)?,
            commit_until_tick: u32::read_canonical_le(reader)?,
            last_cadence_ticks: u8::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for OffballSpacingHysteresis {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.possession_id.write_canonical_le(out);
        self.active_mask.write_canonical_le(out);
        for xy in &self.target_xy_m {
            xy.write_canonical_le(out);
        }
        self.hold_ticks.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let possession_id = u32::read_canonical_le(reader)?;
        let active_mask = u8::read_canonical_le(reader)?;
        let mut target_xy_m = [[0.0; 2]; 5];
        for xy in &mut target_xy_m {
            *xy = <[f64; 2]>::read_canonical_le(reader)?;
        }
        let hold_ticks = <[u8; 5]>::read_canonical_le(reader)?;
        Ok(Self {
            possession_id,
            active_mask,
            target_xy_m,
            hold_ticks,
        })
    }
}

impl CanonicalLeBytes for ScreenReadPersistence {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.side.write_canonical_le(out);
        self.hold_ticks.write_canonical_le(out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            side: CommandSide::read_canonical_le(reader)?,
            hold_ticks: u8::read_canonical_le(reader)?,
        })
    }
}

pub(crate) fn validate_osh1_invariants(state: &GameState) -> Result<(), DecodeError> {
    let Some(osh) = &state.offball_spacing_hysteresis else {
        return Ok(());
    };
    if state.game_phase != GamePhase::LiveBall {
        return Err(DecodeError::InvalidFieldValue {
            field: "osh1.game_phase",
        });
    }
    if osh.active_mask == 0 || (osh.active_mask & !0x1F) != 0 {
        return Err(DecodeError::InvalidFieldValue {
            field: "osh1.active_mask",
        });
    }
    if osh.possession_id != state.possession_id {
        return Err(DecodeError::InvalidFieldValue {
            field: "osh1.possession_id",
        });
    }
    for slot in 0..5 {
        let active = (osh.active_mask & (1 << slot)) != 0;
        let [x, y] = osh.target_xy_m[slot];
        if !x.is_finite() || !y.is_finite() {
            return Err(DecodeError::NonFiniteValue);
        }
        if active {
            if x.abs() > 20.0 || y.abs() > 15.0 {
                return Err(DecodeError::InvalidFieldValue {
                    field: "osh1.target_xy_m",
                });
            }
        } else if x != 0.0 || y != 0.0 || osh.hold_ticks[slot] != 0 {
            return Err(DecodeError::InvalidFieldValue {
                field: "osh1.inactive_slot_nonzero",
            });
        }
    }
    Ok(())
}

pub(crate) fn validate_srp1_side_canonical(state: &GameState) -> Result<(), DecodeError> {
    let Some(srp) = state.screen_read_persistence else {
        return Ok(());
    };
    if state.game_phase != GamePhase::LiveBall {
        return Err(DecodeError::InvalidFieldValue {
            field: "srp1.game_phase",
        });
    }
    match state.possession_side {
        None => {
            return Err(DecodeError::InvalidFieldValue {
                field: "srp1.possession_none",
            });
        }
        Some(pos_side) if pos_side != srp.side => {
            return Err(DecodeError::InvalidFieldValue {
                field: "srp1.side_mismatch",
            });
        }
        Some(_) => {}
    }
    if srp.hold_ticks == 0 || srp.hold_ticks > 20 {
        return Err(DecodeError::InvalidFieldValue {
            field: "srp1.hold_ticks",
        });
    }
    Ok(())
}

pub(crate) fn validate_game_state_extensions(
    state: &GameState,
    shl_presence: ShotLifecycleWirePresence,
) -> Result<(), DecodeError> {
    validate_shot_lifecycle_invariants(state, shl_presence)?;
    validate_osh1_invariants(state)?;
    validate_srp1_side_canonical(state)?;
    Ok(())
}

// Guard 1 (Plan A): GameState does NOT implement public CanonicalLeBytes so callers
// cannot silently serialize an unvalidated state; all external serialization flows
// through `try_write_canonical_le` / `try_to_canonical_le_bytes`.
impl GameState {
    pub fn try_write_canonical_le(&self, out: &mut Vec<u8>) -> Result<(), DecodeError> {
        validate_game_state_extensions(self, ShotLifecycleWirePresence::Auto)?;
        write_game_state_body(self, out);
        write_game_state_extensions(self, out);
        Ok(())
    }

    pub fn try_to_canonical_le_bytes(&self) -> Result<Vec<u8>, DecodeError> {
        let mut out = Vec::with_capacity(8192);
        self.try_write_canonical_le(&mut out)?;
        Ok(out)
    }

    /// Internal fast-path used only by `hash::compute_state_hash_with_buf` on live engine states.
    pub(crate) fn write_canonical_le_for_hash(&self, out: &mut Vec<u8>) {
        debug_assert!(
            validate_game_state_extensions(self, ShotLifecycleWirePresence::Auto).is_ok(),
            "invalid ShotLifecycleState reached state hash"
        );
        write_game_state_body(self, out);
        write_game_state_extensions(self, out);
    }

    pub fn read_canonical_le_validated(
        reader: &mut CanonicalReader<'_>,
    ) -> Result<Self, DecodeError> {
        let mut state = Self::read_canonical_le_with_new_fields(reader, true)?;
        let mut ev = V2TailEvidence::default();
        let shl_presence = state.read_state_extensions_staged(reader, &mut ev)?;
        validate_game_state_extensions(&state, shl_presence)?;
        Ok(state)
    }

    pub fn from_canonical_le_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = CanonicalReader::new(bytes);
        let state = Self::read_canonical_le_validated(&mut reader)?;
        reader.ensure_eof()?;
        Ok(state)
    }
}

/// Read the 30-slot player array, honouring the payload revision.
fn read_player_array(
    reader: &mut CanonicalReader<'_>,
    include_new_fields: bool,
) -> Result<[PlayerRuntimeState; 30], DecodeError> {
    let mut players = [PlayerRuntimeState::default(); 30];
    for slot in players.iter_mut() {
        *slot = PlayerRuntimeState::read_canonical_le_with_new_fields(reader, include_new_fields)?;
    }
    Ok(players)
}

/// Revision 1 engine checkpoint.
///
/// This is the pre-V2 payload: it carries neither the per-player physics fields
/// (`contact_recovery_ticks`, `shot_windup_ticks`, `pump_fake_ticks`,
/// `hip_ride_ticks`) nor the ball's pending-shot-release payload. It is kept
/// verbatim so archives written before V2 still round-trip byte-for-byte.
/// New checkpoints are written as [`EngineCheckpointSnapshotV2`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineCheckpointSnapshotV1 {
    pub state: GameState,
    pub prev_rolling_hash: [u8; 32],
    pub current_tick_events: Vec<GameRecordEventV1>,
}

impl CanonicalLeBytes for EngineCheckpointSnapshotV1 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.state.write_fields(out, false);
        self.prev_rolling_hash.write_canonical_le(out);
        self.current_tick_events.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            state: GameState::read_canonical_le_with_new_fields(reader, false)?,
            prev_rolling_hash: <[u8; 32]>::read_canonical_le(reader)?,
            current_tick_events: Vec::<GameRecordEventV1>::read_canonical_le(reader)?,
        })
    }
}

/// Revision 2 engine checkpoint.
///
/// Carries the V2 physics state. Reading accepts both revisions so archives
/// written before V2 stay loadable; writing always emits revision 2.
///
/// `intent` is the optional `INT1` tail (`DEC-075`): the engine-side
/// decision/execution commitments a restored engine needs to continue
/// identically. Historical snapshots carry no tag and restore defaults.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EngineCheckpointSnapshotV2 {
    pub state: GameState,
    pub prev_rolling_hash: [u8; 32],
    pub current_tick_events: Vec<GameRecordEventV1>,
    /// Not part of the serde projection; the canonical codec carries it.
    #[serde(skip, default)]
    pub intent: Option<EngineIntentState>,
    /// Emergence v2 L3 球员认知外壳快照（可选 `PLH1` TLV 尾部，向下兼容旧快照）。
    #[serde(skip, default)]
    pub player_harnesses: Option<[crate::engine::l3_cognition::PlayerHarness; 10]>,
    /// L4 教练战术意图与 5 人角色分配快照（可选 `COI1` TLV 尾部，向下兼容旧快照）。
    #[serde(skip, default)]
    pub coach_intents: Option<[crate::engine::CoachIntent; 2]>,
    /// L4 动作效率账本快照（可选 `AEL1` TLV 尾部）。
    #[serde(skip, default)]
    pub action_ledgers: Option<[crate::engine::ActionEfficiencyLedger; 2]>,
}

// Guard 1 (Plan A): EngineCheckpointSnapshotV2 does NOT implement public CanonicalLeBytes.
// Orthogonal layout: body + prev_rolling_hash + current_tick_events + extensions + optional INT1.
impl EngineCheckpointSnapshotV2 {
    pub fn try_write_canonical_le(&self, out: &mut Vec<u8>) -> Result<(), DecodeError> {
        validate_game_state_extensions(&self.state, ShotLifecycleWirePresence::Auto)?;
        write_game_state_body(&self.state, out);
        self.prev_rolling_hash.write_canonical_le(out);
        self.current_tick_events.write_canonical_le(out);
        write_game_state_extensions(&self.state, out);
        if let Some(intent) = &self.intent {
            out.extend_from_slice(INTENT_STATE_TAG);
            intent.write_canonical_le(out);
        }
        if let Some(harnesses) = &self.player_harnesses {
            crate::engine::l3_cognition::harness::write_plh1_tlv(harnesses, out);
        }
        if let Some(coaches) = &self.coach_intents {
            crate::engine::l3_cognition::harness::write_coi1_tlv(coaches, out);
        }
        if let Some(ledgers) = &self.action_ledgers {
            crate::engine::l3_cognition::harness::write_ael1_tlv(ledgers, out);
        }
        Ok(())
    }

    pub fn try_to_canonical_le_bytes(&self) -> Result<Vec<u8>, DecodeError> {
        let mut out = Vec::with_capacity(8192);
        self.try_write_canonical_le(&mut out)?;
        Ok(out)
    }

    /// Internal unchecked writer used only by `SliceCheckpointV3::payload_unchecked`
    /// for non-canonical comparison and `boundary_hash`.
    pub(crate) fn to_canonical_le_bytes_unchecked(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8192);
        write_game_state_body(&self.state, &mut out);
        self.prev_rolling_hash.write_canonical_le(&mut out);
        self.current_tick_events.write_canonical_le(&mut out);
        write_game_state_extensions(&self.state, &mut out);
        if let Some(intent) = &self.intent {
            out.extend_from_slice(INTENT_STATE_TAG);
            intent.write_canonical_le(&mut out);
        }
        if let Some(harnesses) = &self.player_harnesses {
            crate::engine::l3_cognition::harness::write_plh1_tlv(harnesses, &mut out);
        }
        if let Some(coaches) = &self.coach_intents {
            crate::engine::l3_cognition::harness::write_coi1_tlv(coaches, &mut out);
        }
        if let Some(ledgers) = &self.action_ledgers {
            crate::engine::l3_cognition::harness::write_ael1_tlv(ledgers, &mut out);
        }
        out
    }

    fn decode_v2_staged(bytes: &[u8]) -> Result<Self, (DecodeError, V2TailEvidence)> {
        let mut ev = V2TailEvidence::default();
        let mut reader = CanonicalReader::new(bytes);
        let mut state = match GameState::read_canonical_le_with_new_fields(&mut reader, true) {
            Ok(s) => s,
            Err(e) => return Err((e, ev)),
        };
        let prev_rolling_hash = match <[u8; 32]>::read_canonical_le(&mut reader) {
            Ok(h) => h,
            Err(e) => return Err((e, ev)),
        };
        let current_tick_events = match Vec::<GameRecordEventV1>::read_canonical_le(&mut reader) {
            Ok(evts) => evts,
            Err(e) => return Err((e, ev)),
        };
        let shl_presence = match state.read_state_extensions_staged(&mut reader, &mut ev) {
            Ok(p) => p,
            Err(e) => return Err((e, ev)),
        };
        let intent = if reader.peek_bytes(INTENT_STATE_TAG.len()) == Some(INTENT_STATE_TAG) {
            ev.matched_any_v2_tag = true;
            if let Err(e) = reader.read_bytes(INTENT_STATE_TAG.len()) {
                return Err((e, ev));
            }
            match EngineIntentState::read_canonical_le(&mut reader) {
                Ok(i) => Some(i),
                Err(e) => return Err((e, ev)),
            }
        } else if reader.peek_bytes(INTENT_STATE_V1_TAG.len()) == Some(INTENT_STATE_V1_TAG) {
            ev.matched_any_v2_tag = true;
            if let Err(e) = reader.read_bytes(INTENT_STATE_V1_TAG.len()) {
                return Err((e, ev));
            }
            match EngineIntentState::read_v1_canonical_le(&mut reader) {
                Ok(i) => Some(i),
                Err(e) => return Err((e, ev)),
            }
        } else {
            None
        };
        let player_harnesses =
            match crate::engine::l3_cognition::harness::read_plh1_tlv_opt(&mut reader) {
                Ok(h) => {
                    if h.is_some() {
                        ev.matched_any_v2_tag = true;
                    }
                    h
                }
                Err(e) => return Err((e, ev)),
            };
        let coach_intents =
            match crate::engine::l3_cognition::harness::read_coi1_tlv_opt(&mut reader) {
                Ok(c) => {
                    if c.is_some() {
                        ev.matched_any_v2_tag = true;
                    }
                    c
                }
                Err(e) => return Err((e, ev)),
            };
        let action_ledgers =
            match crate::engine::l3_cognition::harness::read_ael1_tlv_opt(&mut reader) {
                Ok(l) => {
                    if l.is_some() {
                        ev.matched_any_v2_tag = true;
                    }
                    l
                }
                Err(e) => return Err((e, ev)),
            };
        ev.record_partial_known_tag_prefix(&reader);
        if let Err(e) = reader.ensure_eof() {
            return Err((e, ev));
        }
        ev.reached_eof = true;
        if let Err(e) = validate_game_state_extensions(&state, shl_presence) {
            return Err((e, ev));
        }
        Ok(Self {
            state,
            prev_rolling_hash,
            current_tick_events,
            intent,
            player_harnesses,
            coach_intents,
            action_ledgers,
        })
    }

    /// Strict revision 2 decode (never falls back to V1).
    pub fn from_canonical_le_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        Self::decode_v2_staged(bytes).map_err(|(e, _)| e)
    }

    /// Decode a checkpoint of either revision.
    ///
    /// Preserves the explicit `MAGIC_CHECKPOINT_V3` pre-check. Case B (any V2 tag
    /// evidence, partial known-tag prefix, or post-EOF validation failure) short-circuits
    /// and never calls V1. Case A (no V2 tag evidence and not EOF) tries strict V1 and,
    /// if V1 also fails, returns the original V2 error rather than masking it with V1's.
    pub fn decode_compat(bytes: &[u8]) -> Result<Self, DecodeError> {
        if let Some(hdr) = super::VersionedEnvelopeHeader::peek(bytes) {
            if hdr.magic == super::MAGIC_CHECKPOINT_V3 {
                return Err(DecodeError::UnsupportedVersion {
                    version: hdr.version,
                });
            }
        }
        match Self::decode_v2_staged(bytes) {
            Ok(snapshot) => Ok(snapshot),
            Err((v2_err, ev)) if ev.forbids_v1_fallback() => Err(v2_err),
            Err((v2_err, _)) => {
                let mut reader = CanonicalReader::new(bytes);
                match EngineCheckpointSnapshotV1::read_canonical_le(&mut reader).and_then(
                    |legacy| {
                        reader.ensure_eof()?;
                        Ok(legacy)
                    },
                ) {
                    Ok(legacy) => Ok(Self {
                        state: legacy.state,
                        prev_rolling_hash: legacy.prev_rolling_hash,
                        current_tick_events: legacy.current_tick_events,
                        intent: None,
                        player_harnesses: None,
                        coach_intents: None,
                        action_ledgers: None,
                    }),
                    Err(_) => Err(v2_err),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReplayVerificationV1 {
    pub state_hash_checkpoints: Vec<(u32, [u8; 32])>,
    pub final_tick: u32,
    pub final_state_hash: [u8; 32],
}

impl CanonicalLeBytes for ReplayVerificationV1 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.state_hash_checkpoints.write_canonical_le(out);
        self.final_tick.write_canonical_le(out);
        self.final_state_hash.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            state_hash_checkpoints: Vec::<(u32, [u8; 32])>::read_canonical_le(reader)?,
            final_tick: u32::read_canonical_le(reader)?,
            final_state_hash: <[u8; 32]>::read_canonical_le(reader)?,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReplayManifest {
    pub init_spec: MatchInitSpecV2,
    pub applied_commands: Vec<AnchoredCommand>,
    pub verification: Option<ReplayVerificationV1>,
}

impl CanonicalLeBytes for ReplayManifest {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.init_spec.write_canonical_le(out);
        self.applied_commands.write_canonical_le(out);
        self.verification.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            // Accepts both spec revisions so `.hreplay` archives written before V2
            // still replay.
            init_spec: MatchInitSpecV2::read_canonical_le(reader)?,
            applied_commands: Vec::<AnchoredCommand>::read_canonical_le(reader)?,
            verification: Option::<ReplayVerificationV1>::read_canonical_le(reader)?,
        })
    }
}

#[cfg(test)]
mod checkpoint_compat_tests {
    use super::*;
    use crate::wire_schema_v1::{VersionedEnvelopeHeader, MAGIC_CHECKPOINT_V3};

    #[test]
    fn checkpoint_compat_rejects_v3_envelope_magic() {
        let mut bytes = Vec::new();
        VersionedEnvelopeHeader::new(MAGIC_CHECKPOINT_V3, 3).write_le(&mut bytes);
        assert_eq!(
            EngineCheckpointSnapshotV2::decode_compat(&bytes),
            Err(DecodeError::UnsupportedVersion { version: 3 })
        );
    }

    #[test]
    fn court_slot_and_role_bindings_round_trip_and_reject_invalid_bytes() {
        let bindings = RoleBindings::from_raw_slots([2, 0, ROSTER_IDX_NONE, 4, 1]);
        let raw = bindings.to_raw_slots();
        assert_eq!(raw, [2, 0, ROSTER_IDX_NONE, 4, 1]);
        assert_eq!(RoleBindings::try_from_raw_slots(raw), Some(bindings));
        assert_eq!(bindings.slot_for_role(2), None);
        assert_eq!(bindings.slot_for_role(3), Some(4));
        assert_eq!(bindings.role_for_slot(0), Some(1));
        assert!(RoleBindings::try_from_raw_slots([0, 1, 5, 3, 4]).is_none());

        let pass = PassFlightContext {
            passer_slot: CourtSlot::new_checked(0),
            target_slot: CourtSlot::new_checked(9),
            pass_kind: 1,
            is_extra_pass: true,
            ticks_elapsed: 2,
            total_flight_ticks: 5,
            start_pos_m: [1.0, 2.0, 1.5],
            target_pos_m: [4.0, -1.0, 1.4],
            intercepted_by: None,
            will_bobble: false,
        };
        let mut encoded = Vec::new();
        pass.write_canonical_le(&mut encoded);
        let mut reader = CanonicalReader::new(&encoded);
        assert_eq!(
            PassFlightContext::read_canonical_le(&mut reader).unwrap(),
            pass
        );

        let mut bad_pass = encoded.clone();
        bad_pass[0] = 10;
        let mut reader = CanonicalReader::new(&bad_pass);
        assert_eq!(
            PassFlightContext::read_canonical_le(&mut reader),
            Err(DecodeError::InvalidEnumValue {
                field: "PassFlightContext.passer_slot",
                value: 10,
            })
        );

        let mut gs = crate::engine::SimulationEngine::new(
            &crate::test_common::make_init_spec(42),
            &mut crate::model::NullSimSink,
        )
        .unwrap()
        .state;
        gs.slot_bindings[0] = bindings;
        gs.xout_rotator_slot = [CourtSlot::from_team_pos(0, 3), None];
        let mut gs_bytes = Vec::new();
        gs.try_write_canonical_le(&mut gs_bytes).unwrap();
        let decoded = GameState::from_canonical_le_bytes(&gs_bytes).unwrap();
        assert_eq!(decoded.slot_bindings[0], bindings);
        assert_eq!(
            decoded.xout_rotator_slot,
            [CourtSlot::try_from_raw(3), None]
        );
    }

    #[test]
    fn player_decision_clock_all_variants_round_trip_and_reject_invalid_tags() {
        let offball_variants = [
            OffBallIntent::SpaceToCorner { left: true },
            OffBallIntent::SpaceToCorner { left: false },
            OffBallIntent::SpaceToWing { left: true },
            OffBallIntent::SpaceToWing { left: false },
            OffBallIntent::SpaceToDunker { left: true },
            OffBallIntent::SpaceToDunker { left: false },
            OffBallIntent::CutToRim,
            OffBallIntent::BackdoorCut,
            OffBallIntent::SetBallScreen,
            OffBallIntent::SetOffBallScreen { target_slot: 4 },
            OffBallIntent::RollToRim,
            OffBallIntent::ShortRoll,
            OffBallIntent::PopToPerimeter,
            OffBallIntent::CrashOffensiveGlass,
            OffBallIntent::TransitionGetBack,
        ];
        for intent in offball_variants {
            let mut buf = Vec::new();
            intent.write_canonical_le(&mut buf);
            let mut reader = CanonicalReader::new(&buf);
            assert_eq!(
                OffBallIntent::read_canonical_le(&mut reader).unwrap(),
                intent
            );
            reader.ensure_eof().unwrap();
        }
        assert_eq!(
            OffBallIntent::read_canonical_le(&mut CanonicalReader::new(&[12])),
            Err(DecodeError::InvalidEnumValue {
                field: "OffBallIntent",
                value: 12,
            })
        );

        let def_variants = [
            DefensiveIntent::TightPressure,
            DefensiveIntent::SagContain,
            DefensiveIntent::FightOverScreen,
            DefensiveIntent::GoUnderScreen,
            DefensiveIntent::CallSwitch { partner_slot: 3 },
            DefensiveIntent::HedgeAndRecover,
            DefensiveIntent::BlitzTrap,
            DefensiveIntent::ContestJump,
            DefensiveIntent::StayDown,
            DefensiveIntent::DenyPass,
            DefensiveIntent::StayHome,
            DefensiveIntent::StuntAndRecover,
            DefensiveIntent::HelpRotate { target_slot: 1 },
            DefensiveIntent::Closeout { target_slot: 2 },
            DefensiveIntent::BoxOut { target_slot: 4 },
            DefensiveIntent::ChaseRebound,
        ];
        for intent in def_variants {
            let mut buf = Vec::new();
            intent.write_canonical_le(&mut buf);
            let mut reader = CanonicalReader::new(&buf);
            assert_eq!(
                DefensiveIntent::read_canonical_le(&mut reader).unwrap(),
                intent
            );
            reader.ensure_eof().unwrap();
        }
        assert_eq!(
            DefensiveIntent::read_canonical_le(&mut CanonicalReader::new(&[16])),
            Err(DecodeError::InvalidEnumValue {
                field: "DefensiveIntent",
                value: 16,
            })
        );

        let intents = [
            PlayerIntent::None,
            PlayerIntent::OffBall(OffBallIntent::SetOffBallScreen { target_slot: 2 }),
            PlayerIntent::Defense(DefensiveIntent::HelpRotate { target_slot: 4 }),
        ];
        for intent in intents {
            let mut buf = Vec::new();
            intent.write_canonical_le(&mut buf);
            let mut reader = CanonicalReader::new(&buf);
            assert_eq!(
                PlayerIntent::read_canonical_le(&mut reader).unwrap(),
                intent
            );
            reader.ensure_eof().unwrap();
        }
        assert_eq!(
            PlayerIntent::read_canonical_le(&mut CanonicalReader::new(&[3])),
            Err(DecodeError::InvalidEnumValue {
                field: "PlayerIntent",
                value: 3,
            })
        );

        let mut gs = crate::engine::SimulationEngine::new(
            &crate::test_common::make_init_spec(99),
            &mut crate::model::NullSimSink,
        )
        .unwrap()
        .state;
        gs.players[0].decision_clock = PlayerDecisionClock {
            bounds: CognitiveBounds {
                t_min_ticks: 2,
                t_max_ticks: 11,
                base_ticks: 6,
            },
            next_eval_tick: 42,
            pending_event_tick: Some(40),
            active_intent: PlayerIntent::OffBall(OffBallIntent::SpaceToCorner { left: true }),
            commit_until_tick: 47,
            last_cadence_ticks: 5,
        };
        gs.players[29].decision_clock = PlayerDecisionClock {
            bounds: CognitiveBounds {
                t_min_ticks: 4,
                t_max_ticks: 12,
                base_ticks: 8,
            },
            next_eval_tick: 55,
            pending_event_tick: None,
            active_intent: PlayerIntent::Defense(DefensiveIntent::BoxOut { target_slot: 3 }),
            commit_until_tick: 60,
            last_cadence_ticks: 9,
        };

        let encoded = gs.try_to_canonical_le_bytes().unwrap();
        assert!(encoded.windows(4).any(|w| w == PLAYER_DECISION_CLOCK_TAG));
        let decoded = GameState::from_canonical_le_bytes(&encoded).unwrap();
        assert_eq!(
            decoded.players[0].decision_clock,
            gs.players[0].decision_clock
        );
        assert_eq!(
            decoded.players[29].decision_clock,
            gs.players[29].decision_clock
        );

        // Backward compatibility: older snapshots lacking PDC1 decode with default clocks.
        for p in &mut gs.players {
            p.decision_clock = PlayerDecisionClock::default();
        }
        let legacy_bytes = gs.try_to_canonical_le_bytes().unwrap();
        assert!(!legacy_bytes
            .windows(4)
            .any(|w| w == PLAYER_DECISION_CLOCK_TAG));
        let legacy_decoded = GameState::from_canonical_le_bytes(&legacy_bytes).unwrap();
        for p in &legacy_decoded.players {
            assert_eq!(p.decision_clock, PlayerDecisionClock::default());
        }
    }

    #[test]
    fn dribble_cycle_drc1_extension_round_trips_and_omits_when_all_zero() {
        let mut gs = crate::engine::SimulationEngine::new(
            &crate::test_common::make_init_spec(99),
            &mut crate::model::NullSimSink,
        )
        .unwrap()
        .state;

        // All zeros -> DRC1 tag is omitted so frozen V2 bytes remain unchanged.
        for p in &mut gs.players {
            p.dribble_cycle_ds = 0;
        }
        let encoded_zero = gs.try_to_canonical_le_bytes().unwrap();
        assert!(!encoded_zero.windows(4).any(|w| w == DRIBBLE_CYCLE_TAG));
        let decoded_zero = GameState::from_canonical_le_bytes(&encoded_zero).unwrap();
        assert!(decoded_zero.players.iter().all(|p| p.dribble_cycle_ds == 0));

        // Non-zero dribble_cycle_ds -> DRC1 tag is emitted and round-trips bit-exact.
        gs.players[0].dribble_cycle_ds = 3;
        gs.players[29].dribble_cycle_ds = 4;
        let encoded = gs.try_to_canonical_le_bytes().unwrap();
        assert!(encoded.windows(4).any(|w| w == DRIBBLE_CYCLE_TAG));
        let decoded = GameState::from_canonical_le_bytes(&encoded).unwrap();
        assert_eq!(decoded.players[0].dribble_cycle_ds, 3);
        assert_eq!(decoded.players[29].dribble_cycle_ds, 4);
        for p in &decoded.players[1..29] {
            assert_eq!(p.dribble_cycle_ds, 0);
        }
    }

    #[test]
    fn dribble_hand_drh1_extension_round_trips_and_omits_when_all_zero() {
        let mut gs = crate::engine::SimulationEngine::new(
            &crate::test_common::make_init_spec(101),
            &mut crate::model::NullSimSink,
        )
        .unwrap()
        .state;

        for p in &mut gs.players {
            p.dribble_hand = 0;
            p.dribble_switch_ticks = 0;
        }
        let encoded_zero = gs.try_to_canonical_le_bytes().unwrap();
        assert!(!encoded_zero.windows(4).any(|w| w == DRIBBLE_HAND_TAG));
        let decoded_zero = GameState::from_canonical_le_bytes(&encoded_zero).unwrap();
        assert!(decoded_zero
            .players
            .iter()
            .all(|p| p.dribble_hand == 0 && p.dribble_switch_ticks == 0));

        gs.players[0].dribble_hand = -1;
        gs.players[0].dribble_switch_ticks = 2;
        gs.players[29].dribble_hand = 1;
        gs.players[29].dribble_switch_ticks = 1;
        let encoded = gs.try_to_canonical_le_bytes().unwrap();
        assert!(encoded.windows(4).any(|w| w == DRIBBLE_HAND_TAG));
        let decoded = GameState::from_canonical_le_bytes(&encoded).unwrap();
        assert_eq!(decoded.players[0].dribble_hand, -1);
        assert_eq!(decoded.players[0].dribble_switch_ticks, 2);
        assert_eq!(decoded.players[29].dribble_hand, 1);
        assert_eq!(decoded.players[29].dribble_switch_ticks, 1);
    }
}
