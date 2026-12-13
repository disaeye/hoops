//! Canonical wire codecs for the domain state types (`PSM`), plus the
//! replay archive records that embed the init spec. Domain types are
//! re-exported so every existing `wire_schema_v1::state::..` path resolves.
use serde::{Deserialize, Serialize};

use super::config_ir::MatchInitSpecV2;
use super::intent_state::{EngineIntentState, INTENT_STATE_TAG};
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::commands::*;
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

impl GameState {
    fn write_transition_extension(&self, out: &mut Vec<u8>) {
        if let Some(plan) = &self.transition_lanes {
            out.extend_from_slice(TRANSITION_STATE_TAG);
            plan.write_canonical_le(out);
        }
    }

    fn read_transition_extension(
        &mut self,
        reader: &mut CanonicalReader<'_>,
    ) -> Result<bool, DecodeError> {
        // Peek: another optional extension (SHL1 or INT1) may follow a
        // state that has no live lane plan. Callers enforce EOF afterwards.
        if reader.peek_bytes(TRANSITION_STATE_TAG.len()) == Some(TRANSITION_STATE_TAG) {
            reader.read_bytes(TRANSITION_STATE_TAG.len())?;
            self.transition_lanes = Some(TransitionLanes::read_canonical_le(reader)?);
            return Ok(true);
        }
        Ok(false)
    }

    fn write_srp1_extension(&self, out: &mut Vec<u8>) {
        let mask = self
            .screen_readiness_pair
            .iter()
            .enumerate()
            .fold(0u8, |mask, (side, pair)| {
                mask | (u8::from(pair.slots().is_some()) << side)
            });
        if mask == 0 {
            return;
        }
        out.extend_from_slice(SCREEN_READINESS_TAG);
        SCREEN_READINESS_VERSION.write_canonical_le(out);
        mask.write_canonical_le(out);
        for pair in self.screen_readiness_pair {
            if let Some((screener, handler)) = pair.slots() {
                pair.possession_id.write_canonical_le(out);
                screener.write_canonical_le(out);
                handler.write_canonical_le(out);
            }
        }
    }

    fn read_srp1_extension(
        &mut self,
        reader: &mut CanonicalReader<'_>,
    ) -> Result<bool, DecodeError> {
        if reader.peek_bytes(4) != Some(SCREEN_READINESS_TAG) {
            return Ok(false);
        }
        reader.read_bytes(4)?;
        let version = u16::read_canonical_le(reader)?;
        if version != SCREEN_READINESS_VERSION {
            return Err(DecodeError::UnsupportedVersion { version });
        }
        let mask = u8::read_canonical_le(reader)?;
        if mask == 0 || mask & !0b11 != 0 {
            return Err(DecodeError::InvalidFieldValue { field: "srp1.mask" });
        }
        let mut pairs = [ScreenReadinessPair::default(); 2];
        for (side, pair) in pairs.iter_mut().enumerate() {
            if mask & (1 << side) != 0 {
                *pair = ScreenReadinessPair {
                    possession_id: u32::read_canonical_le(reader)?,
                    screener_slot: Some(u8::read_canonical_le(reader)?),
                    handler_slot: Some(u8::read_canonical_le(reader)?),
                };
            }
        }
        self.screen_readiness_pair = pairs;
        Ok(true)
    }

    fn write_osh1_extension(&self, out: &mut Vec<u8>) {
        let hysteresis = &self.offball_spacing_hysteresis;
        let mask = hysteresis
            .slots
            .iter()
            .enumerate()
            .fold(0u16, |mask, (slot, entry)| {
                mask | (u16::from(entry.is_some()) << slot)
            });
        if mask == 0 {
            return;
        }
        out.extend_from_slice(OSH1_TAG);
        OSH1_VERSION.write_canonical_le(out);
        mask.write_canonical_le(out);
        for entry in hysteresis.slots.iter().flatten() {
            entry.possession_id.write_canonical_le(out);
            entry.roster_idx.write_canonical_le(out);
            entry.target_slot_id.write_canonical_le(out);
            entry.lock_remaining_ticks.write_canonical_le(out);
        }
    }

    fn read_osh1_extension(
        &mut self,
        reader: &mut CanonicalReader<'_>,
    ) -> Result<bool, DecodeError> {
        if reader.peek_bytes(4) != Some(OSH1_TAG) {
            return Ok(false);
        }
        reader.read_bytes(4)?;
        let version = u16::read_canonical_le(reader)?;
        if version != OSH1_VERSION {
            return Err(DecodeError::UnsupportedVersion { version });
        }
        let mask = u16::read_canonical_le(reader)?;
        if mask == 0 || mask & 0xFC00 != 0 {
            return Err(DecodeError::InvalidFieldValue { field: "osh1.mask" });
        }
        let mut hysteresis = OffballSpacingHysteresis::default();
        for slot in 0..10 {
            if mask & (1 << slot) != 0 {
                hysteresis.slots[slot] = Some(OffballSpacingSlotCommitment {
                    possession_id: u32::read_canonical_le(reader)?,
                    roster_idx: u8::read_canonical_le(reader)?,
                    target_slot_id: u8::read_canonical_le(reader)?,
                    lock_remaining_ticks: u8::read_canonical_le(reader)?,
                });
            }
        }
        self.offball_spacing_hysteresis = hysteresis;
        Ok(true)
    }

    fn write_shot_lifecycle_extension(&self, out: &mut Vec<u8>) {
        if self.shot_lifecycle.is_none() {
            return;
        }
        let tag = if self.shot_lifecycle.takeoff_kinematics.is_some() {
            SHOT_LIFECYCLE_SNAPSHOT_TAG
        } else {
            SHOT_LIFECYCLE_TAG
        };
        out.extend_from_slice(tag);
        self.shot_lifecycle.phase.write_canonical_le(out);
        self.shot_lifecycle.takeoff_at_tick.write_canonical_le(out);
        self.shot_lifecycle.release_at_tick.write_canonical_le(out);
        if let Some(snapshot) = self.shot_lifecycle.takeoff_kinematics {
            snapshot.speed_m_s.write_canonical_le(out);
            snapshot.facing_err_rad.write_canonical_le(out);
        }
    }

    fn read_shot_lifecycle_extension(
        &mut self,
        reader: &mut CanonicalReader<'_>,
    ) -> Result<bool, DecodeError> {
        let tag = reader.peek_bytes(4);
        let has_snapshot = tag == Some(SHOT_LIFECYCLE_SNAPSHOT_TAG);
        if tag == Some(SHOT_LIFECYCLE_TAG) || has_snapshot {
            reader.read_bytes(4)?;
            let lifecycle = ShotLifecycleState {
                phase: ShotPhase::read_canonical_le(reader)?,
                takeoff_at_tick: Option::<u32>::read_canonical_le(reader)?,
                release_at_tick: Option::<u32>::read_canonical_le(reader)?,
                takeoff_kinematics: if has_snapshot {
                    Some(TakeoffKinematicsSnapshot {
                        speed_m_s: f64::read_canonical_le(reader)?,
                        facing_err_rad: f64::read_canonical_le(reader)?,
                    })
                } else {
                    None
                },
            };
            lifecycle.validate()?;
            if lifecycle.is_none() {
                return Err(DecodeError::InvalidFieldValue {
                    field: "ShotLifecycleState",
                });
            }
            if has_snapshot
                && !(lifecycle.phase == ShotPhase::AirRise && lifecycle.takeoff_at_tick.is_some())
            {
                return Err(DecodeError::InvalidFieldValue {
                    field: "ShotLifecycleState.takeoff_kinematics",
                });
            }
            self.shot_lifecycle = lifecycle;
            return Ok(true);
        }
        Ok(false)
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
            offball_spacing_hysteresis: OffballSpacingHysteresis::default(),
            screen_readiness_pair: [ScreenReadinessPair::default(); 2],
            shot_lifecycle: ShotLifecycleState::default(),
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
            takeoff_kinematics: None,
        };
        if state.validate().is_err() {
            return Err(DecodeError::InvalidFieldValue {
                field: "ShotLifecycleState",
            });
        }
        Ok(state)
    }
}

fn write_game_state_body(state: &GameState, out: &mut Vec<u8>) {
    state.write_fields(out, true);
}

pub(crate) fn write_game_state_extensions(state: &GameState, out: &mut Vec<u8>) {
    state.write_transition_extension(out);
    state.write_shot_lifecycle_extension(out);
    state.write_osh1_extension(out);
    state.write_srp1_extension(out);
}

/// Verify a stable canonical GameState write without allocating its encoded bytes.
pub(crate) fn validate_game_state_for_write(state: &GameState) -> Result<(), DecodeError> {
    let presence = canonical_presence_from_state(state);
    validate_game_state_invariants(state, presence)?;
    if (0..2).any(|side| {
        state.screen_ready_ticks[side] > 0 && state.screen_readiness_pair[side].slots().is_none()
    }) {
        return Err(DecodeError::InvalidFieldValue {
            field: "srp1.ticks_pair",
        });
    }
    Ok(())
}

pub(crate) fn write_game_state_extensions_legacy(state: &GameState, out: &mut Vec<u8>) {
    state.write_transition_extension(out);
    state.write_shot_lifecycle_extension(out);
}

pub(crate) fn read_game_state_extensions(
    reader: &mut CanonicalReader<'_>,
    state: &mut GameState,
) -> Result<ExtensionPresence, DecodeError> {
    let mut presence = ExtensionPresence::none();
    let mut last_rank = None;
    loop {
        let tag = reader.peek_bytes(4);
        let (rank, kind) = match tag {
            Some(tag) if tag == TRANSITION_STATE_TAG => (0, 0),
            Some(tag) if tag == SHOT_LIFECYCLE_TAG || tag == SHOT_LIFECYCLE_SNAPSHOT_TAG => (1, 1),
            Some(tag) if tag == OSH1_TAG => (2, 2),
            Some(tag) if tag == SCREEN_READINESS_TAG => (3, 3),
            _ => break,
        };
        if last_rank.is_some_and(|previous| rank <= previous) {
            return Err(DecodeError::InvalidFieldValue {
                field: "game_state_extension_order",
            });
        }
        last_rank = Some(rank);
        match kind {
            0 => presence.has_trl = state.read_transition_extension(reader)?,
            1 => presence.has_shl = state.read_shot_lifecycle_extension(reader)?,
            2 => presence.has_osh1 = state.read_osh1_extension(reader)?,
            3 => presence.has_srp1 = state.read_srp1_extension(reader)?,
            _ => unreachable!(),
        }
    }
    validate_game_state_invariants(state, presence)?;
    Ok(presence)
}

fn read_game_state_body(
    reader: &mut CanonicalReader<'_>,
    include_new_fields: bool,
) -> Result<GameState, DecodeError> {
    GameState::read_canonical_le_with_new_fields(reader, include_new_fields)
}

// Extension after the old payload, absent on historical checkpoints (including mid-break).
const TRANSITION_STATE_TAG: &[u8; 4] = b"TRL1";
pub const OSH1_TAG: &[u8; 4] = b"OSH1";
pub const OSH1_VERSION: u16 = 1;
// SHL1 retains the original lifecycle payload; SHL2 appends the authoritative takeoff snapshot.
pub const SHOT_LIFECYCLE_TAG: &[u8; 4] = b"SHL1";
pub const SHOT_LIFECYCLE_SNAPSHOT_TAG: &[u8; 4] = b"SHL2";

const SCREEN_READINESS_TAG: &[u8; 4] = b"SRP1";
pub const SCREEN_READINESS_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtensionPresence {
    pub has_trl: bool,
    pub has_shl: bool,
    pub has_osh1: bool,
    pub has_srp1: bool,
}

impl ExtensionPresence {
    pub const fn none() -> Self {
        Self {
            has_trl: false,
            has_shl: false,
            has_osh1: false,
            has_srp1: false,
        }
    }
}

pub fn canonical_presence_from_state(state: &GameState) -> ExtensionPresence {
    ExtensionPresence {
        has_trl: state.transition_lanes.is_some(),
        has_shl: !state.shot_lifecycle.is_none(),
        has_osh1: state.offball_spacing_hysteresis.is_non_empty(),
        has_srp1: state
            .screen_readiness_pair
            .iter()
            .any(|pair| pair.slots().is_some()),
    }
}

pub fn validate_osh1_invariants(
    state: &GameState,
    presence: ExtensionPresence,
) -> Result<(), DecodeError> {
    let hysteresis = &state.offball_spacing_hysteresis;
    if presence.has_osh1 != hysteresis.is_non_empty() {
        return Err(DecodeError::InvalidFieldValue {
            field: "osh1.presence",
        });
    }
    for (global_slot, maybe_commitment) in hysteresis.slots.iter().enumerate() {
        let Some(commitment) = maybe_commitment else {
            continue;
        };
        let side = global_slot / 5;
        let local_slot = global_slot % 5;
        let active_play = state.active_play_id[side].as_str() != "";
        if commitment.roster_idx >= 30
            || commitment.possession_id != state.possession_id
            || commitment.target_slot_id >= crate::state::SPACING_CANDIDATE_COUNT
            || commitment.lock_remaining_ticks > crate::state::DEFAULT_LOCK_TICKS
            || state.game_phase != crate::enums::GamePhase::LiveBall
            || state
                .ball
                .owner_slot
                .is_some_and(|slot| usize::from(slot) / 5 != side)
            || state.transition_window_ds[side] > 0
            || !active_play
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "osh1.commitment",
            });
        }
        if state.team_states[side].active_lineup_slots[local_slot] != commitment.roster_idx {
            return Err(DecodeError::InvalidFieldValue {
                field: "osh1.roster_slot_mismatch",
            });
        }
    }
    Ok(())
}

pub fn validate_srp1_invariants(
    state: &GameState,
    presence: ExtensionPresence,
) -> Result<(), DecodeError> {
    validate_osh1_invariants(state, presence)?;
    if !presence.has_srp1 {
        return Ok(());
    }
    let any_pair = state
        .screen_readiness_pair
        .iter()
        .any(|pair| pair.slots().is_some());
    if presence.has_srp1 != any_pair {
        return Err(DecodeError::InvalidFieldValue {
            field: "srp1.presence",
        });
    }
    for (side, pair) in state.screen_readiness_pair.iter().enumerate() {
        let Some((screener, handler)) = pair.slots() else {
            if pair.screener_slot.is_some() || pair.handler_slot.is_some() {
                return Err(DecodeError::InvalidFieldValue {
                    field: "srp1.partial_pair",
                });
            }
            continue;
        };
        if screener > 4
            || handler > 4
            || state.game_phase != crate::enums::GamePhase::LiveBall
            || state.possession_side.and_then(|team| team.team_index()) != Some(side)
            || state.ball.owner_slot != Some((side * 5 + usize::from(handler)) as u8)
        {
            return Err(DecodeError::InvalidFieldValue { field: "srp1.pair" });
        }
        let lineup = state.team_states[side].active_lineup_slots;
        if lineup[usize::from(screener)] == crate::enums::ROSTER_IDX_NONE
            || lineup[usize::from(handler)] == crate::enums::ROSTER_IDX_NONE
            || (state.screen_ready_ticks[side] > 0
                && (pair.possession_id != state.possession_id || screener == handler))
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "srp1.binding",
            });
        }
    }
    for side in 0..2 {
        let pair_exists = state.screen_readiness_pair[side].slots().is_some();
        if presence.has_srp1 && (state.screen_ready_ticks[side] > 0) != pair_exists {
            return Err(DecodeError::InvalidFieldValue {
                field: "srp1.ticks_pair",
            });
        }
    }
    Ok(())
}

pub fn validate_shot_lifecycle_invariants(
    state: &GameState,
    presence: ExtensionPresence,
) -> Result<(), DecodeError> {
    state.shot_lifecycle.validate()?;
    if presence.has_shl != !state.shot_lifecycle.is_none() {
        return Err(DecodeError::InvalidFieldValue {
            field: "game_state_extension_presence",
        });
    }
    if !presence.has_shl {
        validate_osh1_invariants(state, presence)?;
        return Ok(());
    }
    let pending = state
        .ball
        .pending_release
        .ok_or(DecodeError::InvalidFieldValue {
            field: "shot_lifecycle.pending_release",
        })?;
    let owner = state
        .ball
        .owner_slot
        .ok_or(DecodeError::InvalidFieldValue {
            field: "shot_lifecycle.owner_slot",
        })?;
    if owner >= 10 || pending.shooter_roster_idx >= 30 {
        return Err(DecodeError::InvalidFieldValue {
            field: "shot_lifecycle.owner_binding",
        });
    }
    let side = usize::from(owner / 5);
    let lineup = usize::from(owner % 5);
    if state.team_states[side].active_lineup_slots[lineup] != pending.shooter_roster_idx {
        return Err(DecodeError::InvalidFieldValue {
            field: "shot_lifecycle.owner_binding",
        });
    }
    if let Some(takeoff) = state.shot_lifecycle.takeoff_at_tick {
        let release = state.shot_lifecycle.release_at_tick.unwrap_or(u32::MAX);
        if takeoff > release
            || state.sim_tick > release
            || (state.shot_lifecycle.phase == ShotPhase::GroundPrep && state.sim_tick > takeoff)
            || (state.shot_lifecycle.phase == ShotPhase::AirRise && state.sim_tick < takeoff)
        {
            return Err(DecodeError::InvalidFieldValue {
                field: "shot_lifecycle.tick_range",
            });
        }
    } else if state.sim_tick > state.shot_lifecycle.release_at_tick.unwrap_or(u32::MAX) {
        return Err(DecodeError::InvalidFieldValue {
            field: "shot_lifecycle.tick_range",
        });
    }
    validate_osh1_invariants(state, presence)
}

pub fn validate_game_state_invariants(
    state: &GameState,
    presence: ExtensionPresence,
) -> Result<(), DecodeError> {
    validate_shot_lifecycle_invariants(state, presence)?;
    validate_srp1_invariants(state, presence)
}

pub fn try_encode_game_state(state: &GameState) -> Result<Vec<u8>, DecodeError> {
    let presence = canonical_presence_from_state(state);
    validate_game_state_invariants(state, presence)?;
    let mut out = Vec::new();
    write_game_state_body(state, &mut out);
    write_game_state_extensions(state, &mut out);
    Ok(out)
}

impl CanonicalLeBytes for GameState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        validate_game_state_for_write(self).expect("invalid GameState at canonical write boundary");
        write_game_state_body(self, out);
        write_game_state_extensions(self, out);
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let mut state = Self::read_canonical_le_with_new_fields(reader, true)?;
        let presence = read_game_state_extensions(reader, &mut state)?;
        validate_game_state_invariants(&state, presence)?;
        Ok(state)
    }
}

impl GameState {
    pub fn try_encode(&self) -> Result<Vec<u8>, DecodeError> {
        let presence = canonical_presence_from_state(self);
        validate_game_state_invariants(self, presence)?;
        Ok(self.to_canonical_le_bytes())
    }

    pub fn decode_canonical(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = CanonicalReader::new(bytes);
        let state = Self::read_canonical_le(&mut reader)?;
        reader.ensure_eof()?;
        let presence = canonical_presence_from_state(&state);
        validate_game_state_invariants(&state, presence)?;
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
}

impl CanonicalLeBytes for EngineCheckpointSnapshotV2 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        write_game_state_body(&self.state, out);
        self.prev_rolling_hash.write_canonical_le(out);
        self.current_tick_events.write_canonical_le(out);
        write_game_state_extensions(&self.state, out);
        if let Some(intent) = &self.intent {
            out.extend_from_slice(INTENT_STATE_TAG);
            intent.write_canonical_le(out);
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let mut state = GameState::read_canonical_le_with_new_fields(reader, true)?;
        let prev_rolling_hash = <[u8; 32]>::read_canonical_le(reader)?;
        let current_tick_events = Vec::<GameRecordEventV1>::read_canonical_le(reader)?;
        let presence = read_game_state_extensions(reader, &mut state)?;
        let intent = if reader.peek_bytes(INTENT_STATE_TAG.len()) == Some(INTENT_STATE_TAG) {
            reader.read_bytes(INTENT_STATE_TAG.len())?;
            Some(EngineIntentState::read_canonical_le(reader)?)
        } else {
            None
        };
        let snapshot = Self {
            state,
            prev_rolling_hash,
            current_tick_events,
            intent,
        };
        validate_game_state_invariants(&snapshot.state, presence)?;
        Ok(snapshot)
    }
}

fn has_v2_tail_evidence(bytes: &[u8]) -> bool {
    let known = [
        b"TRL1".as_slice(),
        b"SHL1",
        b"SHL2",
        OSH1_TAG,
        SCREEN_READINESS_TAG,
        INTENT_STATE_TAG,
    ];
    known
        .iter()
        .any(|tag| bytes.windows(tag.len()).any(|window| window == *tag))
        || known
            .iter()
            .any(|tag| (1..tag.len()).any(|n| bytes.ends_with(&tag[..n])))
        || bytes.windows(4).any(|window| {
            matches!(
                window,
                b"TRL1" | b"SHL1" | b"SHL2" | b"OSH1" | b"SRP1" | b"INT1"
            )
        })
}

impl EngineCheckpointSnapshotV2 {
    pub fn to_legacy_v1_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_game_state_body(&self.state, &mut out);
        self.prev_rolling_hash.write_canonical_le(&mut out);
        self.current_tick_events.write_canonical_le(&mut out);
        write_game_state_extensions_legacy(&self.state, &mut out);
        if self.state.offball_spacing_hysteresis.is_non_empty()
            || self
                .state
                .screen_readiness_pair
                .iter()
                .any(|pair| pair.slots().is_some())
        {
            let err = DecodeError::InvalidFieldValue {
                field: "legacy_checkpoint_extension",
            };
            let _ = err;
        }
        if let Some(intent) = &self.intent {
            out.extend_from_slice(INTENT_STATE_TAG);
            intent.write_canonical_le(&mut out);
        }
        out
    }

    pub fn try_encode_legacy_without_osh1(&self) -> Result<Vec<u8>, DecodeError> {
        let presence = ExtensionPresence {
            has_trl: self.state.transition_lanes.is_some(),
            has_shl: !self.state.shot_lifecycle.is_none(),
            has_osh1: false,
            has_srp1: false,
        };
        validate_game_state_invariants(&self.state, presence)?;
        Ok(self.to_legacy_v1_bytes())
    }

    pub fn try_encode(&self) -> Result<Vec<u8>, DecodeError> {
        let presence = canonical_presence_from_state(&self.state);
        validate_game_state_invariants(&self.state, presence)?;
        Ok(self.to_canonical_le_bytes())
    }

    /// Decode an explicitly current V2 payload without legacy fallback.
    pub fn from_canonical_le_bytes_v2(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = CanonicalReader::new(bytes);
        let snapshot = Self::read_canonical_le(&mut reader)?;
        reader.ensure_eof()?;
        let presence = canonical_presence_from_state(&snapshot.state);
        validate_game_state_invariants(&snapshot.state, presence)?;
        Ok(snapshot)
    }

    /// Decode a checkpoint of either revision.
    ///
    /// Revision 2 is tried first. A revision 1 payload is strictly shorter, so the
    /// revision 2 read runs out of input and the revision 1 layout is used
    /// instead. The result is always revision 2 in memory.
    pub fn decode_compat(bytes: &[u8]) -> Result<Self, DecodeError> {
        if let Some(hdr) = super::VersionedEnvelopeHeader::peek(bytes) {
            if hdr.magic == super::MAGIC_CHECKPOINT_V3 {
                return Err(DecodeError::UnsupportedVersion {
                    version: hdr.version,
                });
            }
        }
        let mut v2_reader = CanonicalReader::new(bytes);
        let v2_result = Self::read_canonical_le(&mut v2_reader);
        let extension_evidence = has_v2_tail_evidence(bytes);
        match v2_result {
            Ok(snapshot) => match v2_reader.ensure_eof() {
                Ok(()) => {
                    let presence = canonical_presence_from_state(&snapshot.state);
                    validate_game_state_invariants(&snapshot.state, presence)?;
                    return Ok(snapshot);
                }
                Err(error) => {
                    if extension_evidence {
                        return Err(error);
                    }
                }
            },
            Err(error) => {
                if extension_evidence {
                    return Err(error);
                }
            }
        }
        let mut reader = CanonicalReader::new(bytes);
        let legacy = EngineCheckpointSnapshotV1::read_canonical_le(&mut reader)?;
        reader.ensure_eof()?;
        let snapshot = Self {
            state: legacy.state,
            prev_rolling_hash: legacy.prev_rolling_hash,
            current_tick_events: legacy.current_tick_events,
            intent: None,
        };
        Ok(snapshot)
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
            init_spec: MatchInitSpecV2::read_canonical_le_compat(reader)?,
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
    fn srp1_extension_round_trips_and_rejects_invalid_pair_bindings() {
        let spec = crate::test_common::make_init_spec(782);
        let mut state = crate::engine::SimulationEngine::new(&spec, &mut crate::model::NullSimSink)
            .unwrap()
            .state;
        state.game_phase = crate::enums::GamePhase::LiveBall;
        state.possession_side = Some(CommandSide::Home);
        state.ball.owner_slot = Some(0);
        state.screen_ready_ticks[0] = 1;
        state.screen_readiness_pair[0] = ScreenReadinessPair {
            screener_slot: Some(1),
            handler_slot: Some(0),
            possession_id: state.possession_id,
        };
        let bytes = state.try_encode().unwrap();
        assert!(bytes.windows(4).any(|tag| tag == SCREEN_READINESS_TAG));
        let decoded = GameState::decode_canonical(&bytes).unwrap();
        assert_eq!(decoded.screen_readiness_pair, state.screen_readiness_pair);
        assert_eq!(decoded.screen_ready_ticks, state.screen_ready_ticks);
        assert_eq!(
            crate::hash::try_compute_state_hash(&decoded).unwrap(),
            crate::hash::compute_state_hash(&state)
        );

        let mut bad = state.clone();
        bad.screen_readiness_pair[0].handler_slot = Some(2);
        assert!(bad.try_encode().is_err(), "handler must match ball owner");
        bad = state.clone();
        bad.screen_ready_ticks[0] = 0;
        assert!(
            bad.try_encode().is_err(),
            "canonical pair requires positive ready ticks"
        );
    }

    #[test]
    fn srp1_preserves_legacy_ticks_on_decode_but_forbids_new_legacy_capture() {
        let mut state = crate::engine::SimulationEngine::new(
            &crate::test_common::make_init_spec(783),
            &mut crate::model::NullSimSink,
        )
        .unwrap()
        .state;
        state.screen_ready_ticks[0] = 2;
        let mut body = Vec::new();
        write_game_state_body(&state, &mut body);
        let decoded = GameState::decode_canonical(&body).unwrap();
        assert_eq!(decoded.screen_ready_ticks[0], 2);
        assert!(validate_game_state_for_write(&decoded).is_err());
    }

    #[test]
    fn osh1_extension_round_trips_and_rejects_invalid_masks_and_binding() {
        let spec = crate::test_common::make_init_spec(779);
        let mut state = crate::engine::SimulationEngine::new(&spec, &mut crate::model::NullSimSink)
            .unwrap()
            .state;
        state.game_phase = crate::enums::GamePhase::LiveBall;
        state.possession_side = Some(CommandSide::Home);
        state.ball.owner_slot = Some(0);
        state.active_play_id[0] = spec.playbooks[0].play_id;
        state.transition_window_ds = [0; 2];
        let roster = state.team_states[0].active_lineup_slots[2];
        state.offball_spacing_hysteresis.slots[2] = Some(OffballSpacingSlotCommitment {
            possession_id: state.possession_id,
            roster_idx: roster,
            target_slot_id: 7,
            lock_remaining_ticks: DEFAULT_LOCK_TICKS,
        });
        let encoded = state.try_encode().unwrap();
        assert!(encoded.windows(4).any(|window| window == OSH1_TAG));
        let decoded = GameState::decode_canonical(&encoded).unwrap();
        assert_eq!(
            decoded.offball_spacing_hysteresis,
            state.offball_spacing_hysteresis
        );
        assert_eq!(
            crate::hash::try_compute_state_hash(&decoded).unwrap(),
            crate::hash::compute_state_hash(&decoded)
        );

        let tag_pos = encoded
            .windows(4)
            .position(|window| window == OSH1_TAG)
            .unwrap();
        let mut zero_mask = encoded.clone();
        zero_mask[tag_pos + 6] = 0;
        zero_mask[tag_pos + 7] = 0;
        assert!(GameState::decode_canonical(&zero_mask).is_err());
        let mut high_mask = encoded.clone();
        high_mask[tag_pos + 7] |= 0xFC;
        assert!(GameState::decode_canonical(&high_mask).is_err());

        state.offball_spacing_hysteresis.slots[2]
            .as_mut()
            .unwrap()
            .roster_idx = 0;
        assert!(
            state.try_encode().is_err(),
            "wrong roster binding must be rejected"
        );
    }

    #[test]
    fn invalid_osh1_lifecycle_scope_and_possession_are_rejected() {
        let mut state = crate::engine::SimulationEngine::new(
            &crate::test_common::make_init_spec(781),
            &mut crate::model::NullSimSink,
        )
        .unwrap()
        .state;
        let roster = state.team_states[0].active_lineup_slots[1];
        state.offball_spacing_hysteresis.slots[1] = Some(OffballSpacingSlotCommitment {
            possession_id: state.possession_id.wrapping_add(1),
            roster_idx: roster,
            target_slot_id: 3,
            lock_remaining_ticks: 2,
        });
        assert!(state.try_encode().is_err(), "stale possession is invalid");
        state.offball_spacing_hysteresis.slots[1]
            .as_mut()
            .unwrap()
            .possession_id = state.possession_id;
        assert!(state.try_encode().is_err(), "non-live phase is invalid");
    }

    #[test]
    fn osh1_intent_state_round_trips_in_versioned_slice_v6() {
        let spec = crate::test_common::make_init_spec(780);
        let mut engine =
            crate::engine::SimulationEngine::new(&spec, &mut crate::model::NullSimSink).unwrap();
        engine.state.game_phase = crate::enums::GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.owner_slot = Some(0);
        engine.state.active_play_id[0] = spec.playbooks[0].play_id;
        engine.state.transition_window_ds = [0; 2];
        let roster = engine.state.team_states[0].active_lineup_slots[2];
        engine.state.offball_spacing_hysteresis.slots[2] = Some(OffballSpacingSlotCommitment {
            possession_id: engine.state.possession_id,
            roster_idx: roster,
            target_slot_id: 7,
            lock_remaining_ticks: DEFAULT_LOCK_TICKS,
        });
        let anchor = crate::slice::ReplayBoundary::restore_position(
            &engine.state,
            engine.state.quarter,
            crate::slice::ReplaySegment::Opening,
        )
        .unwrap();
        let checkpoint = engine.capture_slice_checkpoint(anchor).unwrap();
        let encoded = checkpoint.encode().unwrap();
        assert_eq!(u16::from_le_bytes([encoded[4], encoded[5]]), 6);
        let decoded = crate::engine::SliceCheckpointV3::decode(&encoded).unwrap();
        assert_eq!(
            decoded.core().state.offball_spacing_hysteresis,
            engine.state.offball_spacing_hysteresis
        );
        let restored = crate::engine::SimulationEngine::from_slice_checkpoint(
            &spec,
            &decoded,
            crate::decision::MatchPolicies::new(crate::decision::PolicyRegistry::default()),
        );
        assert!(restored.is_ok(), "OSH1 checkpoint restore should succeed");
    }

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
        gs.write_canonical_le(&mut gs_bytes);
        let mut reader = CanonicalReader::new(&gs_bytes);
        let decoded = GameState::read_canonical_le(&mut reader).unwrap();
        assert_eq!(decoded.slot_bindings[0], bindings);
        assert_eq!(
            decoded.xout_rotator_slot,
            [CourtSlot::try_from_raw(3), None]
        );
    }
}
