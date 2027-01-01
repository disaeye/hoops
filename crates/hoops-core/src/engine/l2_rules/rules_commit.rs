// 规则提交模块：暂停进入与恢复、死球时段推进、回合与子阶段复位、违例与判罚提交点、节次结束与终场。

use crate::model::SUB_DS_UNITS;
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::{
    apply_deadtime_stamina_recovery, canonical_actor_id, is_mandatory_out,
    is_player_eligible_for_sub_in, player_fatigue, retain_or_restore_nba_short_handed_player,
    update_stamina_live_tick, StaminaTickKinematics,
};
use crate::rules::{
    apply_l2m_inbound_advance, apply_q4_timeout_caps, charge_team_timeout_with_mandatory_slots,
    check_auto_mandatory_timeout, compute_shot_clock_reset, dead_time_duration_ds,
    eligible_challenge_sides_for_ruling, inbound_window_permissions, is_team_in_bonus,
    merge_same_tick_double_foul, set_clocks_exact_ds, try_apply_comments_iil_deduction,
    L2mInboundAdvanceContext, ShotClockScenario,
};
use crate::{config_ir::*, enums::*, events::*, state::*};

use crate::engine::SimulationEngine;

impl SimulationEngine {
    fn upgrade_to_clear_path_if_qualified(&self, call: RuleCallSnapshot) -> RuleCallSnapshot {
        if !matches!(
            call.rule_code,
            RuleCode::FOUL_REACH_COMMON | RuleCode::FOUL_BLOCKING
        ) || call.is_shooting_foul
        {
            return call;
        }
        if Self::clear_path_qualifies(&self.state, &self.ruleset, &call) {
            return RuleCallSnapshot {
                rule_code: RuleCode::FOUL_CLEAR_PATH,
                ft_count: 2,
                interruption_spot: InboundSpot::NearestToInterruption,
                ..call
            };
        }
        if Self::transition_take_qualifies(&self.state, &self.ruleset, &call) {
            return RuleCallSnapshot {
                rule_code: RuleCode::FOUL_TRANSITION_TAKE,
                ft_count: 1,
                interruption_spot: InboundSpot::NearestToInterruption,
                ..call
            };
        }
        self.excessive_contact_upgrade(&call).unwrap_or(call)
    }

    /// Minimum relative speed (m/s) between the fouling defender and the victim
    /// for contact to count as unnecessary/excessive (Rule 12B §IV-1, Art. 37.1.1).
    pub const EXCESSIVE_CONTACT_CLOSING_SPEED_M_S: f64 = 7.0;
    /// Closing speed on an airborne victim that turns excessive contact into
    /// dangerous contact (flagrant 2 / disqualifying).
    pub const DANGEROUS_CONTACT_CLOSING_SPEED_M_S: f64 = 9.0;

    /// NBA Rule 12B §IV / FIBA Art. 37–38 classification from observable physics:
    /// a defensive reach/blocking foul with relative closing speed at or above
    /// [`Self::EXCESSIVE_CONTACT_CLOSING_SPEED_M_S`] and no established legal
    /// guarding position is excessive contact (flagrant 1 / unsportsmanlike);
    /// the same contact on an airborne victim is dangerous (flagrant 2 / disqualifying).
    /// `transient_contact_closing_m_s` carries the pre-impulse closing speed of the
    /// latest cross-team contact per slot (filled by the swept CCD step).
    fn excessive_contact_upgrade(&self, call: &RuleCallSnapshot) -> Option<RuleCallSnapshot> {
        let (state, ruleset) = (&self.state, &self.ruleset);
        if !matches!(
            call.rule_code,
            RuleCode::FOUL_REACH_COMMON | RuleCode::FOUL_BLOCKING
        ) || call.is_shooting_foul
            || call.offender_roster_idx == ROSTER_IDX_NONE
        {
            return None;
        }
        let off_side = call.offending_side.team_index()?;
        if state.possession_side != Some(call.offending_side.opponent()) {
            return None;
        }
        let offender = state.players.get(usize::from(call.offender_roster_idx))?;
        let victim = state.players.get(usize::from(call.victim_roster_idx?))?;
        if !offender
            .on_court_slot
            .is_some_and(|slot| usize::from(slot) / 5 == off_side)
            || !victim
                .on_court_slot
                .is_some_and(|slot| usize::from(slot) / 5 != off_side)
        {
            return None;
        }
        let offender_slot = offender.on_court_slot?;
        let closing_speed = self.transient_contact_closing_m_s[usize::from(offender_slot)];
        if closing_speed < Self::EXCESSIVE_CONTACT_CLOSING_SPEED_M_S {
            return None;
        }
        let established_guard = offender
            .lgp_established_tick
            .is_some_and(|t| state.sim_tick.saturating_sub(t) >= 2);
        let victim_airborne = (victim.z_m > 0.20 || victim.vz_m_s > 0.5)
            && closing_speed >= Self::DANGEROUS_CONTACT_CLOSING_SPEED_M_S;
        let nba = ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::NbaRule7;
        let (code, category) = if victim_airborne {
            (
                if nba {
                    RuleCode::FOUL_FLAGRANT_2
                } else {
                    RuleCode::FOUL_DISQUALIFYING
                },
                2,
            )
        } else if !established_guard {
            (
                if nba {
                    RuleCode::FOUL_FLAGRANT_1
                } else {
                    RuleCode::FOUL_UNSPORTSMANLIKE
                },
                1,
            )
        } else {
            return None;
        };
        Some(RuleCallSnapshot {
            rule_code: code,
            ft_count: 2,
            foul_category: category,
            ..*call
        })
    }

    /// NBA Rule 4 §IV-i (transition take foul): the defender "does not make a
    /// play on the ball". The engine models that intent only through the
    /// coach-ordered intentional foul mode (`intentional_foul_mode`), so the
    /// upgrade is limited to it; ordinary steal attempts stay common fouls.
    /// Applies during the offense's transition window outside Q4/OT L2M.
    pub fn transition_take_qualifies(
        state: &GameState,
        ruleset: &RuleSet,
        call: &RuleCallSnapshot,
    ) -> bool {
        if ruleset.clocks.shot_clock_policy != ShotClockResetPolicy::NbaRule7
            || state.game_phase != GamePhase::LiveBall
            || (state.quarter >= 4 && state.game_clock_ds <= 1200)
        {
            return false;
        }
        let Some(off_side) = call.offending_side.team_index() else {
            return false;
        };
        if !state.team_states[off_side].intentional_foul_mode {
            return false;
        }
        let offense_idx = 1 - off_side;
        if state.transition_window_ds[offense_idx] == 0
            || state.possession_side != Some(call.offending_side.opponent())
        {
            return false;
        }
        let (Some(victim), Some(offender)) = (
            call.victim_roster_idx
                .and_then(|r| state.players.get(usize::from(r))),
            state.players.get(usize::from(call.offender_roster_idx)),
        ) else {
            return false;
        };
        if !victim
            .on_court_slot
            .is_some_and(|slot| usize::from(slot) / 5 == offense_idx)
            || !offender
                .on_court_slot
                .is_some_and(|slot| usize::from(slot) / 5 == off_side)
        {
            return false;
        }
        let attack_dir = crate::rules::attack_direction(state.quarter, offense_idx);
        attack_dir * offender.x_m <= attack_dir * victim.x_m + 0.3
    }

    /// NBA Rule 12B §V(6), currently limited to a foul on the ball handler in transition.
    /// Unlike the transition take foul, clear path remains applicable in Q4/OT L2M.
    pub fn clear_path_qualifies(
        state: &GameState,
        ruleset: &RuleSet,
        call: &RuleCallSnapshot,
    ) -> bool {
        if ruleset.clocks.shot_clock_policy != ShotClockResetPolicy::NbaRule7
            || state.game_phase != GamePhase::LiveBall
            || !matches!(
                call.rule_code,
                RuleCode::FOUL_REACH_COMMON | RuleCode::FOUL_BLOCKING
            )
            || call.is_shooting_foul
            || call.in_shooting_motion_before_whistle
            || call.basket_made_on_play
            || call.foul_occurred_after_shooting_motion_started
        {
            return false;
        }
        let Some(off_side) = call.offending_side.team_index() else {
            return false;
        };
        let offense_idx = 1 - off_side;
        // Only the modeled no-play-on-the-ball intent (coach-ordered intentional
        // foul) is upgraded: natural reach-ins are steal attempts and stay common
        // fouls (measured: the trailing-guard gamble fires up to 8 times a game,
        // far above the NBA clear-path rate, and would distort the calibration).
        if !state.team_states[off_side].intentional_foul_mode
            || state.transition_window_ds[offense_idx] == 0
            || state.possession_side != Some(call.offending_side.opponent())
        {
            return false;
        }
        let Some(victim) = call
            .victim_roster_idx
            .and_then(|r| state.players.get(usize::from(r)))
        else {
            return false;
        };
        let owner = match state.ball.owner_slot {
            Some(o) if (o as usize) / 5 == offense_idx => o,
            _ => return false,
        };
        if victim.on_court_slot != Some(owner) {
            return false;
        }
        let attack_dir = crate::rules::attack_direction(state.quarter, offense_idx);
        // NBA free-throw circle radius is six feet; use the configured lane length.
        let backcourt_circle_tip =
            -ruleset.court.length_m * 0.5 + ruleset.court.paint_length_m + 1.8288;
        attack_dir * state.ball.position_m[0] > backcourt_circle_tip
            && !state.players.iter().any(|p| {
                p.on_court_slot
                    .is_some_and(|slot| usize::from(slot) / 5 == off_side)
                    && attack_dir * p.x_m > attack_dir * victim.x_m
            })
    }
    pub(in crate::engine) fn apply_timeout_advance(
        &self,
        inbound: &mut InboundContext,
        side: CommandSide,
        advance: AdvanceOption,
    ) {
        if inbound.side != side || inbound.inbound_ball_at_disposal {
            return;
        }
        let team = side.team_index().unwrap();
        let attack_dir = crate::rules::attack_direction(self.state.quarter, team);
        let (origin, _) = self.inbound_spot_targets(inbound, attack_dir);
        if origin.0 * attack_dir >= 0.0 {
            return;
        }
        let retained = self.state.ball.last_team_control_side == Some(side)
            && !inbound.post_made_fg
            && !inbound.post_made_last_ft;
        let dribbled_or_passed = retained
            && (self.state.backcourt_8s_timer_ds != 0
                || self.state.ball.last_passer_roster_idx.is_some()
                || self.state.ball.owner_slot.is_some_and(|slot| {
                    let player =
                        self.state.team_states[team].active_lineup_slots[usize::from(slot) % 5];
                    self.state
                        .players
                        .get(usize::from(player))
                        .is_some_and(|p| p.dribbles_since_catch > 0)
                }));
        let from_foul = self.state.shot_clock_ds.is_some()
            && inbound
                .pending_shot_clock_ds
                .is_some_and(|pending| pending > self.state.shot_clock_ds.unwrap());
        apply_l2m_inbound_advance(
            inbound,
            advance,
            L2mInboundAdvanceContext {
                stoppage_sideline_side: inbound.sideline_side,
                quarter: self.state.quarter,
                game_clock_ds: self.state.game_clock_ds,
                consecutive_tos: self.state.team_states[team].consecutive_timeouts_used_in_deadball,
                had_dribble_or_pass_since_control: dribbled_or_passed,
                gained_from_opponent_foul: from_foul,
                ruleset: &self.ruleset,
            },
        );
    }

    pub(in crate::engine) fn enter_timeout_state(
        &mut self,
        reason_tag: u8,
        duration_ds: u16,
        charged_side: CommandSide,
    ) {
        let suspended = match self.state.game_phase {
            GamePhase::InboundSetup => self
                .state
                .inbound_context
                .take()
                .map(SuspendedGameState::Inbound),
            GamePhase::JumpBall => self
                .state
                .jump_ball_context
                .take()
                .map(SuspendedGameState::JumpBall),
            GamePhase::FreeThrows => Some(SuspendedGameState::FreeThrows),
            _ => {
                // LiveBall timeout: suspend as Inbound at NearestToInterruption
                let side = self.state.possession_side.unwrap_or(charged_side);
                let [x, y, _] = self.state.ball.position_m;
                self.state.oob_spot_xy = [x, y];
                self.state.oob_is_endline = false;
                Some(SuspendedGameState::Inbound(InboundContext {
                    side,
                    spot: InboundSpot::NearestToInterruption,
                    sideline_side: CourtSideLine::from_y_m(y),
                    allow_endline_run: false,
                    stop_clock_until_touch: true,
                    inbound_ball_at_disposal: false,
                    inbound_touched_court_player: false,
                    inbound_5s_timer_ds: 0,
                    original_spot: InboundSpot::NearestToInterruption,
                    pending_shot_clock_ds: self.state.shot_clock_ds,
                    is_period_start_arrow_inbound: false,
                    allow_both_sides_advance: false,
                    post_made_fg: false,
                    post_made_last_ft: false,
                }))
            }
        };
        if let Some(s) = suspended {
            let _ = self.state.suspended_states.push(s);
        }
        if let Some(idx) = charged_side.team_index() {
            self.state.team_states[idx].consecutive_timeouts_used_in_deadball =
                self.state.team_states[idx]
                    .consecutive_timeouts_used_in_deadball
                    .saturating_add(1);
        }
        self.state.game_clock_running = false;
        self.state.shot_clock_running = false;
        self.state.game_phase = GamePhase::Timeout;
        self.action_ledgers[0].ato_pending = true;
        self.action_ledgers[1].ato_pending = true;
        self.state.timeout_sub_stage = 0;
        self.state.timeout_stage_ticks = 0;
        self.clear_pending_shot();
        self.state.ball.pass_ctx = None;
        self.state.ball.shot_ctx = None;
        self.state.ball.owner_slot = None;
        self.state.ball.ball_state = BallState::Dead;
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::harness::abort_flags::ALL_LIVE_EVENTS,
        );
        self.state.dead_time_pending = Some(DeadTimeRecord {
            duration_ds,
            reason_tag,
        });
        self.push_event(GameRecordEventPayload::TimeoutGranted {
            reason_tag,
            charged_side: charged_side as u8,
            home_to_rem: self.state.team_states[0].timeouts_remaining,
            away_to_rem: self.state.team_states[1].timeouts_remaining,
        });
    }

    pub(in crate::engine) fn step_deadtime_timeout(&mut self) {
        self.state.game_clock_running = false;
        self.state.game_clock_ticked_this_step = false;
        self.state.shot_clock_running = false;
        self.step_player_vertical_kinematics();

        let mut targets = [(0.0_f64, 0.0_f64); 10];
        let mut face_targets = [(0.0_f64, 0.0_f64); 10];
        for team_idx in 0..2 {
            let coach_x = if team_idx == 0 { -6.5 } else { 6.5 };
            let coach_y = -(self.geom.half_width_m + 1.8);
            for p_pos in 0..5 {
                let slot = team_idx * 5 + p_pos;
                targets[slot] = self.bench_spot_xy(team_idx, p_pos);
                face_targets[slot] = (coach_x, coach_y);
            }
        }

        // Stage 0 (WalkToBench): 场上 10 名球员平滑走向各自替补席（最多 14 拍 / 1.4s）
        if self.state.timeout_sub_stage == 0 {
            self.state.timeout_stage_ticks = self.state.timeout_stage_ticks.saturating_add(1);
            let arrived = self.step_deadball_walk_kinematics(targets, face_targets, 5.8, true);
            if arrived || self.state.timeout_stage_ticks >= 28 {
                self.state.timeout_sub_stage = 1;
                self.state.timeout_stage_ticks = 0;
            }
            return;
        }

        // Stage 1 (Huddle): 首拍执行暂停规则结算与换人，随后在替补席围拢停顿 6 拍（0.6s）后恢复比赛
        if self.state.timeout_stage_ticks == 0 {
            let dt = self
                .state
                .dead_time_pending
                .take()
                .unwrap_or(DeadTimeRecord {
                    duration_ds: self.ruleset.timeouts.team_to_ds,
                    reason_tag: 0,
                });
            self.push_event(GameRecordEventPayload::DeadTime {
                duration_ds: dt.duration_ds,
                reason_tag: dt.reason_tag,
            });
            apply_deadtime_stamina_recovery(&mut self.state.players, dt.reason_tag, &self.tunables);

            // Decay team momentum on timeout
            let decay = 1.0 - self.tunables.resolution.timeout_momentum_decay_ratio;
            for ts in self.state.team_states.iter_mut() {
                ts.team_momentum *= decay;
            }
            if dt.reason_tag == 1 && self.state.mandatory_timeout_state.slot_under_3m_taken {
                self.state.mandatory_timeout_state.slot_under_3m_completed = true;
            }
            apply_q4_timeout_caps(&mut self.state, &self.ruleset);

            // AI substitutions during timeout (incoming players spawn at bench sideline)
            if !self.lock_lineups {
                self.execute_stage2_coach_and_rotation();
            }
        }

        self.state.timeout_stage_ticks = self.state.timeout_stage_ticks.saturating_add(1);
        let _ = self.step_deadball_walk_kinematics(targets, face_targets, 3.0, true);
        if self.state.timeout_stage_ticks < 6 {
            return;
        }

        let advance_request = self.state.pending_post_commit_timeout.take();
        // Restore suspended state (players will walk from bench to court formation in the next phase)
        match self.state.suspended_states.pop() {
            Some(SuspendedGameState::Inbound(mut inb)) => {
                inb.inbound_ball_at_disposal = false;
                if let Some((adv_side, adv)) = advance_request {
                    self.apply_timeout_advance(&mut inb, adv_side, adv);
                }
                self.state.inbound_context = Some(inb);
                self.state.game_phase = GamePhase::InboundSetup;
            }
            Some(SuspendedGameState::JumpBall(jb)) => {
                self.state.jump_ball_context = Some(jb);
                self.state.game_phase = GamePhase::JumpBall;
            }
            Some(SuspendedGameState::FreeThrows) => {
                self.state.game_phase = GamePhase::FreeThrows;
            }
            None => {
                self.state.game_phase = GamePhase::InboundSetup;
            }
        }
        self.reset_possession_epoch();
        self.reset_substage_counters();
        if self.state.game_phase == GamePhase::FreeThrows {
            self.state.ft_sub_stage = 20;
        }
    }

    pub(crate) fn clear_pending_shot(&mut self) {
        self.pending_shot_off_screen = None;
        if let Some(shot) = self.state.ball.pending_release.take() {
            if let Some(player) = self
                .state
                .players
                .get_mut(usize::from(shot.shooter_roster_idx))
            {
                player.shot_windup_ticks = 0;
            }
        }
        self.state.shot_lifecycle = ShotLifecycleState::default();
    }

    pub(in crate::engine) fn reset_substage_counters(&mut self) {
        self.clear_pending_shot();
        self.state.shot_sub_stage = 0;
        self.state.shot_stage_ticks = 0;
        self.state.shot_gc_expired_pending = false;
        self.state.scramble_ticks = 0;
        self.intent.inbound_roles = None;
        self.state.inbound_sub_stage = 0;
        self.state.inbound_stage_ticks = 0;
        self.state.ft_sub_stage = 0;
        self.state.ft_stage_ticks = 0;
        self.state.ft_pending_made = false;
        self.state.timeout_sub_stage = 0;
        self.state.timeout_stage_ticks = 0;
    }

    pub(in crate::engine) fn reset_active_player_transient_states(&mut self) {
        self.clear_pending_shot();
        for p in self.state.players.iter_mut() {
            p.z_m = 0.0;
            p.vz_m_s = 0.0;
            p.oob_reentry_pending = false;
            p.dribbles_since_catch = 0;
            p.dribble_cycle_ds = 0;
            p.dribble_hand = 0;
            p.dribble_switch_ticks = 0;
            p.lgp_established_tick = None;
            p.paint_timer_ds = 0;
            p.exiting_paint_grace_ticks = 0;
            p.offball_cut_kind = 0;
            p.offball_cut_timer_ds = 0;
            p.offball_cut_side = 1;
            p.help_reaction_timer_ds = 0;
            p.help_target_valid = false;
            p.help_committed_xy = [0.0, 0.0];
            p.contact_recovery_ticks = 0;
            p.shot_windup_ticks = 0;
            p.pump_fake_ticks = 0;
            p.hip_ride_ticks = 0;
        }
    }

    pub(in crate::engine) fn step_deadtime_period_break(&mut self) {
        self.state.game_clock_running = false;
        self.state.game_clock_ticked_this_step = false;
        self.state.shot_clock_running = false;
        let reason_tag = if self.state.quarter == 2 { 4 } else { 3 };
        let dur = dead_time_duration_ds(&self.ruleset, reason_tag, self.state.quarter);
        self.push_event(GameRecordEventPayload::DeadTime {
            duration_ds: dur,
            reason_tag,
        });
        apply_deadtime_stamina_recovery(&mut self.state.players, reason_tag, &self.tunables);

        // Advance to next quarter
        self.state.quarter += 1;
        let q_sec = if self.state.quarter <= 4 {
            self.ruleset.clocks.quarter_sec
        } else {
            self.ruleset.clocks.ot_sec
        };
        set_clocks_exact_ds(
            &mut self.state,
            q_sec * 10,
            Some(self.ruleset.clocks.full_shot_clock_ds),
        );
        self.state.mandatory_timeout_state = MandatoryTimeoutState::default();

        // Team fouls & timeout caps per league
        if self.state.quarter <= 4 {
            for ts in self.state.team_states.iter_mut() {
                ts.period_team_fouls = 0;
                ts.l2m_period_fouls = 0;
            }
            if self.state.quarter == 4 {
                let cap = self.ruleset.timeouts.q4_enter_cap;
                for ts in self.state.team_states.iter_mut() {
                    ts.timeouts_remaining = ts.timeouts_remaining.min(cap);
                }
            } else if self.state.quarter == 3 && self.ruleset.timeouts.h2_to > 0 {
                // FIBA H2 reset if configured
                if matches!(
                    self.ruleset.clocks.shot_clock_policy,
                    ShotClockResetPolicy::FibaArt29
                ) {
                    for ts in self.state.team_states.iter_mut() {
                        ts.timeouts_remaining = self.ruleset.timeouts.h2_to;
                    }
                }
            }
        } else {
            // OT
            if self.ruleset.fouls.ot_team_foul_reset_each {
                for ts in self.state.team_states.iter_mut() {
                    ts.period_team_fouls = 0;
                    ts.l2m_period_fouls = 0;
                }
            }
            if self.ruleset.timeouts.ot_to > 0 {
                for ts in self.state.team_states.iter_mut() {
                    ts.timeouts_remaining = self.ruleset.timeouts.ot_to;
                }
            }
        }

        // AI subs during break
        if !self.lock_lineups {
            self.execute_stage2_coach_and_rotation();
        }

        self.reset_possession_epoch();

        // Determine period start mode
        let is_nba = self.ruleset.fouls.possession_start_mode == 0;
        let (start_mode, inbounding_side, spot) = if is_nba && self.state.quarter > 4 {
            (0u8, 0xFF, InboundSpot::BackcourtEndline)
        } else if is_nba {
            let winner = self.state.opening_tip_winner.unwrap_or(CommandSide::Home);
            let side = if self.state.quarter == 4 {
                winner
            } else {
                winner.opponent()
            };
            (1u8, side as u8, InboundSpot::BackcourtEndline)
        } else {
            (
                1u8,
                self.state.possession_arrow as u8,
                InboundSpot::CenterLineExtendedOppositeTable,
            )
        };

        if start_mode == 0 {
            self.state.game_phase = GamePhase::JumpBall;
            self.state.ball.last_team_control_side = None;
            self.state.shot_clock_ds = None;
            self.state.shot_clock_rem_10us = None;
            let defaults = [self.last_active_roster(0), self.last_active_roster(1)];
            let jumpers = self.policy_jumpers(
                defaults,
                crate::execution_hooks::SetPieceSelectionReason::OvertimeTip,
            );
            self.state.jump_ball_context = Some(JumpBallContext {
                spot: JumpBallSpot::CenterCircle,
                jumpers,
                toss_timer_ds: 10,
                ball_tossed: false,
                ball_tapped: false,
                is_opening_tip: false,
            });
        } else {
            let side = if inbounding_side == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            };
            self.state.game_phase = GamePhase::InboundSetup;
            self.reset_substage_counters();
            self.state.inbound_context = Some(InboundContext {
                side,
                spot,
                sideline_side: CourtSideLine::OppositeTableSide,
                allow_endline_run: false,
                stop_clock_until_touch: true,
                inbound_ball_at_disposal: false,
                inbound_touched_court_player: false,
                inbound_5s_timer_ds: 0,
                original_spot: spot,
                pending_shot_clock_ds: Some(self.ruleset.clocks.full_shot_clock_ds),
                is_period_start_arrow_inbound: !is_nba,
                allow_both_sides_advance: false,
                post_made_fg: false,
                post_made_last_ft: false,
            });
        }
        self.push_event(GameRecordEventPayload::PeriodStarted {
            quarter: self.state.quarter,
            start_mode,
            inbounding_side,
            inbound_spot: spot as u8,
            arrow_side: if is_nba {
                0xFF
            } else {
                self.state.possession_arrow as u8
            },
        });
    }

    pub(in crate::engine) fn reset_possession_epoch(&mut self) {
        self.clear_pending_shot();
        self.state.deferred_def_3s_violation = None;
        self.state.possession_id = self.state.possession_id.saturating_add(1);
        self.state.possession_tick = 0;
        self.state.play_phase_idx = [0, 0];
        self.state.play_phase_elapsed_ds = [0, 0];
        self.intent.play_status[0] = crate::intent_state::PlayStatus::Forming;
        self.intent.play_status[1] = crate::intent_state::PlayStatus::Forming;
        self.intent.pre_catch_scan = [None; 2];
        self.state.active_drive_corridor = 0;
        self.state.play_screen_contact_ds = [0, 0];
        self.state.transition_window_ds = [0, 0];
        self.state.transition_lanes = None;
        self.state.ball.last_passer_roster_idx = None;
        self.state.ball.last_pass_completed_tick = 0;
        self.state.screen_ready_ticks = [0, 0];
        self.state.active_drive_target_xy = [0.0, 0.0];
        self.state.pnr_read_branch = [0, 0];
        self.state.xout_rotator_slot = [None, None];
        self.state.xout_timer_ds = [0, 0];
        for p in self.state.players.iter_mut() {
            p.offball_cut_kind = 0;
            p.offball_cut_timer_ds = 0;
            p.help_target_valid = false;
            p.help_reaction_timer_ds = 0;
        }
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::abort_flags::POSSESSION_CHANGED
                | crate::engine::l3_cognition::abort_flags::BALL_OWNER_CHANGED,
        );
    }

    pub(in crate::engine) fn trigger_turnover_stoppage(
        &mut self,
        rule_code: RuleCode,
        off_side: CommandSide,
        offender_r: u8,
    ) {
        let off_idx = off_side.team_index().unwrap_or(0);
        self.record_defense_possession_outcome(1 - off_idx, off_idx, 0);
        self.push_event(GameRecordEventPayload::ViolationTriggered {
            offender_roster_idx: offender_r,
            team_side: off_side as u8,
            rule_code: rule_code as u16,
            footwork: self.footwork_telemetry_for(offender_r),
        });
        self.push_event(GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx: offender_r,
            team_side: off_side as u8,
            turnover_rule_code: rule_code as u16,
            stealer_roster_idx: 0xFF,
            is_live_steal: 0,
        });
        let mut spot = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        if rule_code == RuleCode::VIO_OFF_3S {
            let attack_dir = crate::rules::attack_direction(
                self.state.quarter,
                off_side.team_index().unwrap_or(0),
            );
            spot = [
                attack_dir * (self.geom.half_length_m - self.geom.paint_length_m),
                self.state.players[usize::from(offender_r)].y_m,
            ];
        } else if matches!(rule_code, RuleCode::VIO_BACKCOURT | RuleCode::VIO_8S)
            && matches!(
                self.ruleset.clocks.shot_clock_policy,
                ShotClockResetPolicy::NbaRule7
            )
        {
            spot[0] = 0.0;
        }
        self.state.oob_spot_xy = spot;
        self.state.oob_is_endline = false;
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code,
            offending_side: off_side,
            offender_roster_idx: offender_r,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(spot[1]),
            restart_shot_clock_ds: compute_shot_clock_reset(
                ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            ),
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
    }

    pub(in crate::engine) fn advance_backcourt_count(
        &mut self,
        side: CommandSide,
        handler: u8,
    ) -> bool {
        if !self.state.game_clock_ticked_this_step {
            return false;
        }
        self.state.backcourt_8s_timer_ds = self.state.backcourt_8s_timer_ds.saturating_add(1);
        if self.state.backcourt_8s_timer_ds < 80 {
            return false;
        }
        self.trigger_turnover_stoppage(RuleCode::VIO_8S, side, handler);
        true
    }

    pub(in crate::engine) fn trigger_shot_clock_violation(&mut self) {
        let off_side = self.state.possession_side.unwrap_or(CommandSide::Home);
        let t_idx = off_side.team_index().unwrap_or(0);
        let offender_r = self.first_active_roster(t_idx);
        self.trigger_turnover_stoppage(RuleCode::VIO_SHOT_CLOCK, off_side, offender_r);
    }

    pub(in crate::engine) fn open_pending_ruling(
        &mut self,
        ruling_id: u64,
        whistle_tick: u32,
        call: RuleCallSnapshot,
        period_expired: bool,
    ) {
        // NBA Rule 12B §VI / FIBA Art. 35.2：同拍两名异侧球员的个人犯规合并为双方犯规。
        // 保留首条裁决的 ruling_id 与挑战窗，仅把裁决改写为 FOUL_DOUBLE（offender=首方，victim=第二方）。
        if let Some(prev) = self.state.active_pending_ruling.as_mut() {
            let first = prev.perceived_call;
            if let Some(merged) = merge_same_tick_double_foul(
                first,
                call,
                prev.whistle_tick == whistle_tick,
                &self.ruleset,
            ) {
                prev.perceived_call = merged;
                prev.ground_truth = merged;
                prev.period_expired_after_ruling |= period_expired;
                prev.eligible_sides = eligible_challenge_sides_for_ruling(
                    &merged,
                    self.state.quarter,
                    self.state.game_clock_ds,
                    &self.ruleset,
                );
                return;
            }
        }
        let call = self.upgrade_to_clear_path_if_qualified(call);
        self.state.game_clock_running = false;
        self.state.shot_clock_running = false;
        self.state.game_phase = GamePhase::WhistlePendingCommit;
        self.state.offball_spacing_hysteresis = None;
        self.state.screen_read_persistence = None;
        self.clear_pending_shot();
        self.state.deferred_def_3s_violation = None;
        self.state.ball.pass_ctx = None;
        self.state.ball.shot_ctx = None;
        self.state.ball.owner_slot = None;
        self.state.ball.ball_state = BallState::Dead;
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::harness::abort_flags::ALL_LIVE_EVENTS,
        );
        let eligible = eligible_challenge_sides_for_ruling(
            &call,
            self.state.quarter,
            self.state.game_clock_ds,
            &self.ruleset,
        );
        // Check Stage 6a automatic mandatory timeout wrapping
        let mand = if period_expired {
            None
        } else {
            check_auto_mandatory_timeout(
                &mut self.state,
                &self.ruleset,
                self.canonical_team_ids,
                false,
            )
        };
        let window_kind = match mand {
            Some(side) => ChallengeWindowKind::TimeoutPending {
                reason: TimeoutReason::Mandatory { team_side: side },
            },
            None => ChallengeWindowKind::LiveDeadball,
        };
        let ruling = PendingRuling {
            ruling_id,
            whistle_tick,
            window_open_tick: self.state.sim_tick,
            request_seq: 0,
            window_epoch: 0,
            challenge_attempts_in_window: 0,
            window_state: ChallengeWindowState::Open,
            window_kind,
            perceived_call: call,
            ground_truth: call,
            eligible_sides: eligible,
            period_expired_after_ruling: period_expired,
        };
        self.push_event(GameRecordEventPayload::RefereeInitialCall {
            ruling_id,
            offending_side: call.offending_side as u8,
            offender_roster_idx: call.offender_roster_idx,
            initial_rule_code: call.rule_code as u16,
        });
        self.push_event(GameRecordEventPayload::ChallengeWindowOpenedRecord {
            ruling_id,
            whistle_tick,
            window_open_tick: self.state.sim_tick,
            window_epoch: 0,
            initial_rule_code: call.rule_code as u16,
            eligible_sides_mask: eligible.0,
            window_kind_tag: window_kind.window_kind_tag(),
        });
        self.state.active_pending_ruling = Some(ruling);
    }

    pub(in crate::engine) fn execute_commit_point(&mut self) {
        let ruling = match self.state.active_pending_ruling.take() {
            Some(r) => r,
            None => return,
        };
        let call = ruling.perceived_call;
        let mut resulting_side = call.offending_side.opponent();
        let mut ft_enqueued = 0u8;
        let mut mandatory_out_done = self.commit_special_foul_accounting(&ruling, call);
        if call.rule_code == RuleCode::FOUL_DOUBLE {
            resulting_side = self.double_foul_resulting_side(call);
        }

        // If foul, assess personal & team foul & check bonus（双方犯规已在上方完成双方记账）
        if call.rule_code.is_foul() && call.rule_code != RuleCode::FOUL_DOUBLE {
            let off_idx = call.offending_side.team_index().unwrap_or(0);
            let r = call.offender_roster_idx;
            let mut flags = 0u8;
            let mut counts_team = 0u8;
            if (r as usize) < 30 {
                let p = &mut self.state.players[r as usize];
                if call.rule_code.is_personal_foul() {
                    p.personal_fouls += 1;
                    let is_off_foul = call.rule_code.is_offensive_foul();
                    if self.ruleset.fouls.offensive_foul_counts_toward_team_fouls
                        || !is_off_foul
                        || p.fouled_out_staying_on_court
                    {
                        let team = &mut self.state.team_states[off_idx];
                        team.period_team_fouls = team.period_team_fouls.saturating_add(1);
                        if self.state.game_clock_ds <= 1200 {
                            team.l2m_period_fouls = team.l2m_period_fouls.saturating_add(1);
                        }
                        counts_team = 1;
                    }
                    if p.personal_fouls >= self.ruleset.fouls.foul_out_limit {
                        flags |= 0x01;
                        if p.foul_out_seq.is_none() {
                            p.foul_out_seq = Some(self.state.next_foul_out_seq);
                            self.state.next_foul_out_seq += 1;
                        }
                    }
                }
            }
            self.push_event(GameRecordEventPayload::FoulAssessedRecord {
                ruling_id: ruling.ruling_id,
                rule_code: call.rule_code as u16,
                offending_side: call.offending_side as u8,
                offender_roster_idx: r,
                foul_category: call.foul_category,
                counts_team_foul: counts_team,
                resulting_personal_fouls: if (r as usize) < 30 {
                    self.state.players[r as usize].personal_fouls
                } else {
                    0
                },
                ejected_or_fouled_out_flags: flags,
            });

            // NBA Rule 3 §I: a disqualified player stays (a) or the last fouled-out
            // substitute re-enters after an ejection/injury (b); either way the team
            // is assessed a technical foul, administered before the personal foul shots.
            let mut short_handed_tech = None;
            if (r as usize) < 30 {
                let already_retained =
                    self.state.players[usize::from(r)].fouled_out_staying_on_court;
                if already_retained {
                    // Rule 3 §I-a: every later foul by a retained player is treated alike.
                    short_handed_tech = Some(r);
                } else if flags & 1 != 0 || self.state.players[usize::from(r)].ejected {
                    short_handed_tech = self.enforce_mandatory_out_for(call.offending_side, r);
                }
            }
            mandatory_out_done = true;

            let ft_cnt = if call.ft_count > 0 {
                call.ft_count
            } else if counts_team != 0
                && !call.rule_code.is_offensive_foul()
                && is_team_in_bonus(
                    &self.state.team_states[off_idx],
                    self.state.quarter,
                    self.state.game_clock_ds,
                    &self.ruleset.fouls,
                    0,
                )
            {
                2
            } else {
                0
            };
            if ft_cnt > 0 {
                ft_enqueued = ft_enqueued.saturating_add(ft_cnt);
                let shooter_r = call
                    .victim_roster_idx
                    .filter(|&victim| {
                        (victim as usize) < 30
                            && self.state.players[usize::from(victim)]
                                .on_court_slot
                                .is_some()
                    })
                    .unwrap_or_else(|| {
                        let team = 1 - off_idx;
                        let fallback = self.first_active_roster(team);
                        if matches!(
                            call.rule_code,
                            RuleCode::FOUL_TECH_CONDUCT
                                | RuleCode::FOUL_TECH_EXCESSIVE_TIMEOUT
                                | RuleCode::FOUL_TECH_FLOPPING
                        ) {
                            self.policy_lineup_selection::<crate::execution_hooks::FreeThrowShooter>(
                                team,
                                fallback,
                                crate::execution_hooks::SetPieceSelectionReason::TechnicalFreeThrow,
                            )
                        } else {
                            fallback
                        }
                    });
                self.state.ft_series_queue.push(FtSeriesSpec {
                    shooter_roster_idx: shooter_r,
                    total_shots: ft_cnt,
                    shots_remaining: ft_cnt,
                    is_technical_or_flagrant: matches!(
                        call.rule_code,
                        RuleCode::FOUL_FLAGRANT_1
                            | RuleCode::FOUL_FLAGRANT_2
                            | RuleCode::FOUL_UNSPORTSMANLIKE
                            | RuleCode::FOUL_DISQUALIFYING
                            | RuleCode::FOUL_TECH_CONDUCT
                            | RuleCode::FOUL_TECH_EXCESSIVE_TIMEOUT
                            | RuleCode::FOUL_TECH_FLOPPING
                            | RuleCode::FOUL_CLEAR_PATH
                            | RuleCode::FOUL_AWAY_FROM_PLAY
                            | RuleCode::FOUL_TRANSITION_TAKE
                    ),
                    on_complete: if call.rule_code == RuleCode::FOUL_TECH_EXCESSIVE_TIMEOUT {
                        PostFtOutcome::RetainedInbound {
                            side: resulting_side,
                            spot: InboundSpot::NearestToInterruption,
                        }
                    } else if matches!(
                        call.rule_code,
                        RuleCode::FOUL_AWAY_FROM_PLAY | RuleCode::FOUL_TRANSITION_TAKE
                    ) {
                        PostFtOutcome::RetainedInbound {
                            side: self.state.possession_side.unwrap_or(resulting_side),
                            spot: InboundSpot::NearestToInterruption,
                        }
                    } else if matches!(
                        call.rule_code,
                        RuleCode::FOUL_CLEAR_PATH
                            | RuleCode::FOUL_FLAGRANT_1
                            | RuleCode::FOUL_FLAGRANT_2
                            | RuleCode::FOUL_UNSPORTSMANLIKE
                            | RuleCode::FOUL_DISQUALIFYING
                            | RuleCode::FOUL_TECH_CONDUCT
                            | RuleCode::FOUL_TECH_FLOPPING
                    ) {
                        // NBA Rule 12B §IV/§7 §IV-c 与 FIBA Art. 37.2.2/38.3.2：罚毕由罚球方（=被犯规方/非犯规方）发球；
                        // 普通技犯无球权方变化时由原球权方发球（`TECH_CONDUCT` 场景由 `resulting_side` 决定）。
                        // Technicals (conduct, flopping) leave the ball with the team that
                        // had it; flagrant / unsportsmanlike / clear path go to the offended team.
                        let retained = if matches!(
                            call.rule_code,
                            RuleCode::FOUL_TECH_CONDUCT | RuleCode::FOUL_TECH_FLOPPING
                        ) {
                            self.state.possession_side.unwrap_or(resulting_side)
                        } else {
                            call.offending_side.opponent()
                        };
                        PostFtOutcome::RetainedInbound {
                            side: retained,
                            spot: if self.ruleset.fouls.possession_start_mode == 0 {
                                if matches!(
                                    call.rule_code,
                                    RuleCode::FOUL_FLAGRANT_1 | RuleCode::FOUL_FLAGRANT_2
                                ) {
                                    InboundSpot::FreeThrowLineExtended
                                } else {
                                    InboundSpot::NearestToInterruption
                                }
                            } else if matches!(
                                call.rule_code,
                                RuleCode::FOUL_UNSPORTSMANLIKE | RuleCode::FOUL_DISQUALIFYING
                            ) {
                                InboundSpot::FibaFrontcourtThrowInLine
                            } else {
                                InboundSpot::NearestToInterruption
                            },
                        }
                    } else {
                        PostFtOutcome::LiveReboundOnLastMiss
                    },
                });
                self.state.game_phase = GamePhase::FreeThrows;
                self.state.ft_sub_stage = 20;
                self.state.ft_stage_ticks = 0;
            }
            if let Some(offender) = short_handed_tech {
                self.assess_short_handed_technical(
                    ruling.ruling_id,
                    call.offending_side,
                    offender,
                    1,
                );
                ft_enqueued = ft_enqueued.saturating_add(1);
                self.state.game_phase = GamePhase::FreeThrows;
                self.state.ft_sub_stage = 20;
                self.state.ft_stage_ticks = 0;
            }
        }

        if call.rule_code == RuleCode::VIO_DEF_3S {
            let off_idx = call.offending_side.team_index().unwrap_or(0);
            self.push_event(GameRecordEventPayload::ViolationTriggered {
                offender_roster_idx: call.offender_roster_idx,
                team_side: call.offending_side as u8,
                rule_code: call.rule_code as u16,
                footwork: self.footwork_telemetry_for(call.offender_roster_idx),
            });
            resulting_side = call.offending_side.opponent();
            let ft_shooter = call
                .victim_roster_idx
                .filter(|&r| {
                    (r as usize) < 30 && self.state.players[r as usize].on_court_slot.is_some()
                })
                .unwrap_or_else(|| {
                    let team = 1 - off_idx;
                    let fallback = self.first_active_roster(team);
                    self.policy_lineup_selection::<crate::execution_hooks::FreeThrowShooter>(
                        team,
                        fallback,
                        crate::execution_hooks::SetPieceSelectionReason::DefensiveThreeSeconds,
                    )
                });
            ft_enqueued = 1;
            self.state.ft_series_queue.push(FtSeriesSpec {
                shooter_roster_idx: ft_shooter,
                total_shots: 1,
                shots_remaining: 1,
                is_technical_or_flagrant: true,
                on_complete: PostFtOutcome::RetainedInbound {
                    side: resulting_side,
                    spot: InboundSpot::FrontcourtSideline28ft,
                },
            });
            self.state.game_phase = GamePhase::FreeThrows;
            self.state.ft_sub_stage = 20;
            self.state.ft_stage_ticks = 0;
        } else if call.rule_code == RuleCode::HELD_BALL
            && self.ruleset.fouls.possession_start_mode == 1
        {
            resulting_side = self.state.possession_arrow;
        }

        if call.rule_code == RuleCode::NONE && !call.basket_made_on_play {
            resulting_side = self.state.possession_side.unwrap_or(CommandSide::Home);
        }
        // 双方犯规（NBA 12B §VI-c / FIBA Art. 35.2.4）：有控球/发球方维持原方；均无控球时 NBA 中圈跳球 / FIBA 交替箭头。
        let double_foul_jump = call.rule_code == RuleCode::FOUL_DOUBLE
            && !call.basket_made_on_play
            && self.state.possession_side.is_none()
            && self.state.inbound_context.is_none();
        if double_foul_jump {
            resulting_side = if self.ruleset.fouls.possession_start_mode == 1 {
                self.state.possession_arrow
            } else {
                CommandSide::System
            };
        }

        let sc = if matches!(
            call.rule_code,
            RuleCode::FOUL_FLAGRANT_1 | RuleCode::FOUL_FLAGRANT_2 | RuleCode::FOUL_CLEAR_PATH
        ) {
            Some(self.ruleset.clocks.full_shot_clock_ds)
        } else if matches!(
            call.rule_code,
            RuleCode::FOUL_UNSPORTSMANLIKE | RuleCode::FOUL_DISQUALIFYING
        ) {
            Some(self.ruleset.clocks.reset_shot_clock_ds)
        } else if matches!(
            call.rule_code,
            RuleCode::FOUL_TECH_CONDUCT
                | RuleCode::WHISTLE_INADVERTENT
                | RuleCode::VIO_JUMP_BALL
                | RuleCode::FOUL_INBOUND_BEFORE_RELEASE
                | RuleCode::FOUL_AWAY_FROM_PLAY
                | RuleCode::FOUL_TRANSITION_TAKE
        ) {
            self.non_scoring_restart_side_and_clock(call, &mut resulting_side)
        } else if call.rule_code == RuleCode::HELD_BALL || double_foul_jump {
            if self.ruleset.fouls.possession_start_mode == 0
                || self.state.ball.last_team_control_side == Some(resulting_side)
            {
                self.state.shot_clock_ds
            } else {
                let attack_dir = crate::rules::attack_direction(
                    self.state.quarter,
                    resulting_side.team_index().unwrap_or(0),
                );
                let scenario = if self.state.oob_spot_xy[0] * attack_dir > 0.0 {
                    ShotClockScenario::TurnoverOpponentToOwnFrontcourt
                } else {
                    ShotClockScenario::TurnoverOpponentToOwnBackcourt
                };
                compute_shot_clock_reset(
                    scenario,
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            }
        } else if call.rule_code == RuleCode::FOUL_DOUBLE {
            if call.basket_made_on_play
                || (self.ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::NbaRule7
                    && !call.ball_in_frontcourt_at_call)
            {
                Some(self.ruleset.clocks.full_shot_clock_ds)
            } else {
                self.state.shot_clock_ds
            }
        } else if call.rule_code == RuleCode::VIO_DEF_3S {
            compute_shot_clock_reset(
                ShotClockScenario::OffenseFrontcourtNonShotDefFoul,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            )
        } else {
            call.restart_shot_clock_ds.or_else(|| {
                compute_shot_clock_reset(
                    ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            })
        };
        if ft_enqueued != 0 {
            self.state.shot_clock_ds = sc;
            self.state.shot_clock_rem_10us = sc.map(|ds| u32::from(ds) * SUB_DS_UNITS);
        }
        self.push_event(GameRecordEventPayload::RulingFinalized {
            ruling_id: ruling.ruling_id,
            final_rule_code: call.rule_code as u16,
            offending_side: call.offending_side as u8,
            offender_roster_idx: call.offender_roster_idx,
            points_delta_signed: 0,
            ft_shots_enqueued: ft_enqueued,
            resulting_possession_side: resulting_side as u8,
            foul_out_or_ejected_flag: 0,
            restored_game_clock_ds: self.state.game_clock_ds,
            new_shot_clock_ds: encode_shot_clock_opt(sc),
        });

        if !mandatory_out_done {
            self.enforce_mandatory_out_for(call.offending_side, call.offender_roster_idx);
        }
        if self.check_fiba_loss_by_default() {
            return;
        }
        if ft_enqueued > 0 {
            self.reset_substage_counters();
            self.state.game_phase = GamePhase::FreeThrows;
            self.state.ft_sub_stage = 20;
            self.state.ft_stage_ticks = 0;
        } else if ruling.period_expired_after_ruling || self.state.game_clock_rem_10us == 0 {
            self.handle_period_expiration();
        } else if call.rule_code == RuleCode::HELD_BALL
            || double_foul_jump
            || (call.rule_code == RuleCode::WHISTLE_INADVERTENT
                && self.state.possession_side.is_none()
                && self.state.inbound_context.is_none())
        {
            if self.ruleset.fouls.possession_start_mode == 0 {
                let mut home_r = self.last_active_roster(0);
                let mut away_r = self.last_active_roster(1);
                let mut designated = [false; 2];
                for rr in [Some(call.offender_roster_idx), call.victim_roster_idx]
                    .into_iter()
                    .flatten()
                {
                    if (rr as usize) < 30 && self.state.players[rr as usize].on_court_slot.is_some()
                    {
                        if (rr as usize) < 15 {
                            home_r = rr;
                            designated[0] = true;
                        } else {
                            away_r = rr;
                            designated[1] = true;
                        }
                    }
                }
                if home_r == ROSTER_IDX_NONE {
                    home_r = self.first_active_roster(0);
                }
                if away_r == ROSTER_IDX_NONE {
                    away_r = self.first_active_roster(1);
                }
                let mut jumpers = [home_r, away_r];
                for (team, jumper) in jumpers.iter_mut().enumerate() {
                    if !designated[team] {
                        *jumper = self.policy_lineup_selection::<crate::execution_hooks::Jumper>(
                            team,
                            *jumper,
                            crate::execution_hooks::SetPieceSelectionReason::WhistleRestartTip,
                        );
                    }
                }
                self.state.game_phase = GamePhase::JumpBall;
                self.reset_substage_counters();
                self.state.shot_clock_running = false;
                self.state.jump_ball_context = Some(JumpBallContext {
                    spot: if call.rule_code == RuleCode::HELD_BALL {
                        JumpBallSpot::NearestCircle
                    } else {
                        JumpBallSpot::CenterCircle
                    },
                    jumpers,
                    toss_timer_ds: 5,
                    ball_tossed: false,
                    ball_tapped: false,
                    is_opening_tip: false,
                });
            } else {
                let arrow_side = self.state.possession_arrow;
                self.state.game_phase = GamePhase::InboundSetup;
                self.reset_substage_counters();
                self.state.inbound_context = Some(InboundContext {
                    side: arrow_side,
                    spot: InboundSpot::NearestToInterruption,
                    sideline_side: call.stoppage_sideline_side,
                    allow_endline_run: false,
                    stop_clock_until_touch: true,
                    inbound_ball_at_disposal: false,
                    inbound_touched_court_player: false,
                    inbound_5s_timer_ds: 0,
                    original_spot: InboundSpot::NearestToInterruption,
                    pending_shot_clock_ds: sc,
                    is_period_start_arrow_inbound: true,
                    allow_both_sides_advance: false,
                    post_made_fg: false,
                    post_made_last_ft: false,
                });
            }
        } else {
            let after_made_fg = call.basket_made_on_play
                && matches!(call.rule_code, RuleCode::NONE | RuleCode::FOUL_DOUBLE);
            let spot = if after_made_fg && call.rule_code == RuleCode::FOUL_DOUBLE {
                InboundSpot::BackcourtEndline
            } else {
                call.interruption_spot
            };
            self.state.game_phase = GamePhase::InboundSetup;
            self.reset_substage_counters();
            self.state.inbound_context = Some(InboundContext {
                side: resulting_side,
                spot,
                sideline_side: call.stoppage_sideline_side,
                allow_endline_run: after_made_fg,
                stop_clock_until_touch: true,
                inbound_ball_at_disposal: false,
                inbound_touched_court_player: false,
                inbound_5s_timer_ds: 0,
                original_spot: spot,
                pending_shot_clock_ds: sc,
                is_period_start_arrow_inbound: false,
                allow_both_sides_advance: false,
                post_made_fg: after_made_fg,
                post_made_last_ft: false,
            });
        }

        if matches!(
            self.state.game_phase,
            GamePhase::GameOver | GamePhase::PeriodBreak
        ) {
            self.state.pending_post_commit_timeout = None;
            self.state.pending_deadball_timeouts = [None; 2];
        } else if let ChallengeWindowKind::TimeoutPending {
            reason: TimeoutReason::Mandatory { team_side },
        } = ruling.window_kind
        {
            self.enter_timeout_state(1, self.ruleset.timeouts.mandatory_to_ds, team_side);
        } else if !self.consume_queued_timeout() {
            self.state.pending_post_commit_timeout = None;
        }
    }

    fn double_foul_resulting_side(&self, call: RuleCallSnapshot) -> CommandSide {
        let side = self
            .state
            .inbound_context
            .as_ref()
            .map(|inb| inb.side)
            .or(self.state.possession_side)
            .unwrap_or(call.offending_side.opponent());
        if call.basket_made_on_play {
            side.opponent()
        } else {
            side
        }
    }

    fn commit_special_foul_accounting(
        &mut self,
        ruling: &PendingRuling,
        call: RuleCallSnapshot,
    ) -> bool {
        if call.rule_code == RuleCode::FOUL_DOUBLE {
            let assessed = [
                (call.offender_roster_idx, call.offending_side),
                (
                    call.victim_roster_idx.unwrap_or(ROSTER_IDX_NONE),
                    call.offending_side.opponent(),
                ),
            ];
            let counts_team =
                self.ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::FibaArt29;
            for (r, side) in assessed {
                if usize::from(r) >= 30 {
                    continue;
                }
                let player = &mut self.state.players[usize::from(r)];
                player.personal_fouls += 1;
                let fouled_out = player.personal_fouls >= self.ruleset.fouls.foul_out_limit;
                if fouled_out && player.foul_out_seq.is_none() {
                    player.foul_out_seq = Some(self.state.next_foul_out_seq);
                    self.state.next_foul_out_seq += 1;
                }
                if counts_team {
                    let team = &mut self.state.team_states[side.team_index().unwrap_or(0)];
                    team.period_team_fouls = team.period_team_fouls.saturating_add(1);
                    if self.state.game_clock_ds <= 1200 {
                        team.l2m_period_fouls = team.l2m_period_fouls.saturating_add(1);
                    }
                }
                self.push_event(GameRecordEventPayload::FoulAssessedRecord {
                    ruling_id: ruling.ruling_id,
                    rule_code: call.rule_code as u16,
                    offending_side: side as u8,
                    offender_roster_idx: r,
                    foul_category: call.foul_category,
                    counts_team_foul: u8::from(counts_team),
                    resulting_personal_fouls: self.state.players[usize::from(r)].personal_fouls,
                    ejected_or_fouled_out_flags: u8::from(fouled_out),
                });
                if let Some(offender) = self.enforce_mandatory_out_for(side, r) {
                    self.assess_short_handed_technical(ruling.ruling_id, side, offender, 1);
                }
            }
            return true;
        }
        if call.rule_code == RuleCode::FOUL_TECH_CONDUCT
            && usize::from(call.offender_roster_idx) < 30
        {
            let player = &mut self.state.players[usize::from(call.offender_roster_idx)];
            player.tech_unsportsmanlike_count = player.tech_unsportsmanlike_count.saturating_add(1);
            if player.tech_unsportsmanlike_count >= 2 {
                player.ejected = true;
                if let Some(offender) =
                    self.enforce_mandatory_out_for(call.offending_side, call.offender_roster_idx)
                {
                    self.assess_short_handed_technical(
                        ruling.ruling_id,
                        call.offending_side,
                        offender,
                        1,
                    );
                }
                return true;
            }
        }
        if matches!(
            call.rule_code,
            RuleCode::FOUL_FLAGRANT_1
                | RuleCode::FOUL_FLAGRANT_2
                | RuleCode::FOUL_UNSPORTSMANLIKE
                | RuleCode::FOUL_DISQUALIFYING
        ) && usize::from(call.offender_roster_idx) < 30
        {
            let player = &mut self.state.players[usize::from(call.offender_roster_idx)];
            match call.rule_code {
                RuleCode::FOUL_FLAGRANT_1 => {
                    player.flagrant1_count = player.flagrant1_count.saturating_add(1)
                }
                RuleCode::FOUL_FLAGRANT_2 => {
                    player.flagrant2_count = player.flagrant2_count.saturating_add(1)
                }
                RuleCode::FOUL_UNSPORTSMANLIKE => {
                    player.unsportsmanlike_fouls = player.unsportsmanlike_fouls.saturating_add(1)
                }
                _ => player.disqualifying_count = player.disqualifying_count.saturating_add(1),
            }
            // NBA Rule 12A §V-l-12: F2 (or a second F1) ejects; FIBA Art. 37.2.2: a second U or any D ejects.
            let ejected = match call.rule_code {
                RuleCode::FOUL_FLAGRANT_2 | RuleCode::FOUL_DISQUALIFYING => true,
                RuleCode::FOUL_FLAGRANT_1 => player.flagrant1_count >= 2,
                RuleCode::FOUL_UNSPORTSMANLIKE => {
                    self.ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::FibaArt29
                        && player.unsportsmanlike_fouls >= 2
                }
                _ => false,
            };
            if ejected {
                player.ejected = true;
            }
        }
        false
    }

    /// Returns the player whose team is assessed the Rule 3 §I technical foul:
    /// a disqualified player retained on the court (I-a) or the last fouled-out
    /// substitute restored after an ejection or injury (I-b). `None` when an
    /// eligible substitute simply replaces the player.
    fn enforce_mandatory_out_for(&mut self, side: CommandSide, roster_idx: u8) -> Option<u8> {
        if usize::from(roster_idx) >= 30 {
            return None;
        }
        let player = &self.state.players[usize::from(roster_idx)];
        if !is_mandatory_out(player) || player.fouled_out_staying_on_court {
            return None;
        }
        if let Some(replacement) = retain_or_restore_nba_short_handed_player(
            &mut self.state,
            side,
            roster_idx,
            &self.ruleset,
        ) {
            let out_time = self.state.players[usize::from(roster_idx)].court_time_live_ds;
            if replacement != roster_idx {
                self.push_event(GameRecordEventPayload::SubstitutionApplied {
                    team_side: side as u8,
                    out_roster_idx: roster_idx,
                    in_roster_idx: replacement,
                    sub_priority_tier: 0,
                    out_player_cum_court_time_ds: out_time,
                });
            }
            Some(replacement)
        } else if !self.state.game_clock_ticked_this_step {
            // 活球结束当拍维持帧上的计时阵容；换人最迟在下一拍恢复比赛前（Stage 2）处理。
            let _ = self.replace_disqualified_player(side, roster_idx);
            None
        } else {
            None
        }
    }

    fn non_scoring_restart_side_and_clock(
        &self,
        call: RuleCallSnapshot,
        resulting_side: &mut CommandSide,
    ) -> Option<u16> {
        if matches!(
            call.rule_code,
            RuleCode::FOUL_AWAY_FROM_PLAY | RuleCode::FOUL_TRANSITION_TAKE
        ) {
            *resulting_side = self.state.possession_side.unwrap_or(*resulting_side);
        } else if call.rule_code == RuleCode::VIO_JUMP_BALL {
            *resulting_side = call.offending_side.opponent();
        } else if call.rule_code == RuleCode::FOUL_INBOUND_BEFORE_RELEASE {
            // Throw-in administration: the throw-in team keeps the ball against a
            // defensive foul; an offensive foul turns the ball over.
            let throw_in_side = self.state.inbound_context.as_ref().map(|inb| inb.side);
            *resulting_side = match throw_in_side {
                Some(side) if side != call.offending_side => side,
                _ => call.offending_side.opponent(),
            };
        } else if call.rule_code == RuleCode::WHISTLE_INADVERTENT {
            *resulting_side = self
                .state
                .possession_side
                .or_else(|| self.state.inbound_context.as_ref().map(|inb| inb.side))
                .unwrap_or(call.offending_side.opponent());
        }
        let turnover_restart = call.rule_code == RuleCode::VIO_JUMP_BALL
            || (call.rule_code == RuleCode::FOUL_INBOUND_BEFORE_RELEASE
                && self
                    .state
                    .inbound_context
                    .as_ref()
                    .is_none_or(|inb| inb.side == call.offending_side));
        if turnover_restart {
            compute_shot_clock_reset(
                ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            )
        } else if call.rule_code == RuleCode::FOUL_TRANSITION_TAKE {
            // Rule 7 §IV: a retained possession resets to 24 in the backcourt and
            // to 14-or-keep in the frontcourt.
            if call.ball_in_frontcourt_at_call {
                compute_shot_clock_reset(
                    ShotClockScenario::OffenseFrontcourtNonShotDefFoul,
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            } else {
                Some(self.ruleset.clocks.full_shot_clock_ds)
            }
        } else if call.rule_code == RuleCode::FOUL_INBOUND_BEFORE_RELEASE {
            // The interrupted throw-in keeps its pending shot clock.
            self.state
                .inbound_context
                .as_ref()
                .and_then(|inb| inb.pending_shot_clock_ds)
                .or(self.state.shot_clock_ds)
        } else {
            self.state.shot_clock_ds
        }
    }

    /// Rule 3 §I-a/b administrative technical: one free throw by any player of
    /// the offended team, then the ball to the team that had possession.
    fn assess_short_handed_technical(
        &mut self,
        ruling_id: u64,
        offending_side: CommandSide,
        offender_r: u8,
        foul_category: u8,
    ) {
        self.push_event(GameRecordEventPayload::FoulAssessedRecord {
            ruling_id,
            rule_code: RuleCode::FOUL_TECH_CONDUCT as u16,
            offending_side: offending_side as u8,
            offender_roster_idx: offender_r,
            foul_category,
            // NBA Rule 12A: technical fouls never count toward the team-foul bonus.
            counts_team_foul: 0,
            resulting_personal_fouls: self.state.players[usize::from(offender_r)].personal_fouls,
            ejected_or_fouled_out_flags: 0,
        });
        let team_idx = 1 - offending_side.team_index().unwrap_or(0);
        let fallback = self.first_active_roster(team_idx);
        let shooter = self.policy_lineup_selection::<crate::execution_hooks::FreeThrowShooter>(
            team_idx,
            fallback,
            crate::execution_hooks::SetPieceSelectionReason::TechnicalFreeThrow,
        );
        let retained = self
            .state
            .possession_side
            .or_else(|| self.state.inbound_context.as_ref().map(|inb| inb.side))
            .unwrap_or(offending_side.opponent());
        // Pushed after the personal foul series so it is popped first (Rule 12A §V-g).
        let _ = self.state.ft_series_queue.push(FtSeriesSpec {
            shooter_roster_idx: shooter,
            total_shots: 1,
            shots_remaining: 1,
            is_technical_or_flagrant: true,
            on_complete: PostFtOutcome::RetainedInbound {
                side: retained,
                spot: InboundSpot::NearestToInterruption,
            },
        });
    }

    pub(in crate::engine) fn consume_queued_timeout(&mut self) -> bool {
        let (allowed, first) = match self.state.game_phase {
            GamePhase::InboundSetup => {
                let Some(inbound) = &self.state.inbound_context else {
                    return false;
                };
                let p = inbound_window_permissions(&self.state, inbound, &self.ruleset);
                ([p.home_can_timeout, p.away_can_timeout], inbound.side)
            }
            GamePhase::JumpBall => ([true; 2], CommandSide::Home),
            GamePhase::FreeThrows if self.ruleset.timeouts.to_between_fts_allowed => (
                [true; 2],
                self.state.possession_side.unwrap_or(CommandSide::Home),
            ),
            _ => return false,
        };
        for side in [first, first.opponent()] {
            let team = side.team_index().unwrap();
            if !allowed[team] {
                continue;
            }
            let Some(advance) = self.state.pending_deadball_timeouts[team].take() else {
                continue;
            };
            if let Some((reason, duration, charged)) =
                charge_team_timeout_with_mandatory_slots(&mut self.state, side, &self.ruleset)
            {
                if self.state.pending_post_commit_timeout.is_none() {
                    self.state.pending_post_commit_timeout = Some((side, advance));
                }
                if let Some(inbound) = self.state.inbound_context.as_mut() {
                    if self.ruleset.clocks.shot_clock_policy == ShotClockResetPolicy::FibaArt29 {
                        inbound.allow_both_sides_advance = true;
                    }
                }
                self.enter_timeout_state(reason, duration, charged);
                return true;
            }
        }
        false
    }

    pub(in crate::engine) fn execute_stage7_dynamics(&mut self) -> Result<(), RngBudgetExceeded> {
        if !self.state.game_clock_ticked_this_step {
            return Ok(());
        }
        for team_idx in 0..2 {
            let ts = &mut self.state.team_states[team_idx];
            ts.team_momentum *= 0.999;
            ts.on_court_chemistry += (1.0 - ts.on_court_chemistry) * 0.003;
            let offset = team_idx * 15;
            for (rank, snap) in self.teams[team_idx].players.iter().enumerate() {
                let player = &mut self.state.players[offset + rank];
                let on_court = player.on_court_slot.is_some();
                let contact = player.on_court_slot.map_or(0, |slot| {
                    self.state.slot_contact_timer_ds[usize::from(slot)]
                });
                if on_court {
                    player.court_time_live_ds += 1;
                }
                player.rhythm_score *= 0.999;
                let roster_idx = offset + rank;
                let contact_impulse_ns = player.on_court_slot.map_or(0.0, |slot| {
                    self.transient_tick_contact_impulse_ns[usize::from(slot)]
                });
                let speed = libm::hypot(player.vx_m_s, player.vy_m_s);
                update_stamina_live_tick(
                    player,
                    snap,
                    on_court,
                    StaminaTickKinematics {
                        prev_vel_xyz: self.transient_tick_start_vel[roster_idx],
                        has_prev_vel: self.transient_tick_start_vel_valid,
                        contact_impulse_ns,
                        high_contact_load: contact >= 2,
                    },
                    &self.tunables,
                );
                match player.injury_state {
                    PlayerInjuryState::MinorOut {
                        recovery_remaining_live_ticks,
                    } if !on_court => {
                        player.injury_state = if recovery_remaining_live_ticks <= 1 {
                            PlayerInjuryState::Healthy
                        } else {
                            PlayerInjuryState::MinorOut {
                                recovery_remaining_live_ticks: recovery_remaining_live_ticks - 1,
                            }
                        };
                    }
                    PlayerInjuryState::Healthy
                        if contact >= 3
                            && speed >= 2.0
                            && self.tunables.stamina.injury_base_prob > 0.0 =>
                    {
                        let durability = f64::from(snap.attributes[AttrIdx::Durability]) / 99.0;
                        let probability = (self.tunables.stamina.injury_base_prob
                            * (1.0 - 0.80 * durability)
                            * (0.25 + player_fatigue(player, &self.tunables)))
                        .clamp(0.0, 1.0);
                        let sample = sample_u53_checked(
                            self.philox_key,
                            self.state.possession_id,
                            self.state.possession_tick,
                            &mut self.state.rng_sample_counters.0,
                            canonical_actor_id(self.canonical_team_ids[team_idx], rank),
                            RngPurpose::InjuryAndMomentumRoll,
                        )?;
                        if sample < probability {
                            player.injury_state = if sample < probability * 0.08 {
                                PlayerInjuryState::OutForGame
                            } else {
                                PlayerInjuryState::MinorOut {
                                    recovery_remaining_live_ticks: 600,
                                }
                            };
                        }
                    }
                    _ => {}
                }
            }
        }
        apply_q4_timeout_caps(&mut self.state, &self.ruleset);
        Ok(())
    }

    pub(in crate::engine) fn record_shot_rhythm(&mut self, roster: u8, made: bool) {
        let player = &mut self.state.players[usize::from(roster)];
        let adjustment = if made { 0.16 } else { -0.10 };
        player.rhythm_score = (player.rhythm_score + adjustment).clamp(-1.0, 1.0);
        let team = usize::from(roster) / 15;
        if made {
            self.state.team_states[team].team_momentum =
                (self.state.team_states[team].team_momentum + 0.10).min(1.0);
            self.state.team_states[1 - team].team_momentum =
                (self.state.team_states[1 - team].team_momentum - 0.08).max(-1.0);
        }
    }

    pub(in crate::engine) fn handle_period_expiration(&mut self) {
        self.state.deferred_def_3s_violation = None;
        self.reset_substage_counters();
        self.intent.play_status[0] = crate::intent_state::PlayStatus::Forming;
        self.intent.play_status[1] = crate::intent_state::PlayStatus::Forming;
        self.intent.pre_catch_scan = [None; 2];
        self.state.ball_fx_flags = 0;
        self.state.ball_fx_timer_ds = 0;
        self.state.slot_contact_timer_ds = [0; 10];
        self.state.game_clock_running = false;
        self.state.shot_clock_running = false;
        self.state.ball.pass_ctx = None;
        self.state.ball.shot_ctx = None;
        self.state.ball.owner_slot = None;
        self.state.ball.ball_state = BallState::Dead;
        let h_pts = self.state.team_states[0].score_on_court;
        let a_pts = self.state.team_states[1].score_on_court;
        if self.check_fiba_loss_by_default() {
            return;
        }
        if self.state.quarter >= 4 && h_pts != a_pts {
            self.end_game_normal_or_cap(GameEndReason::Normal);
        } else {
            self.state.game_phase = GamePhase::PeriodBreak;
        }
    }

    pub(in crate::engine) fn end_game_normal_or_cap(&mut self, reason: GameEndReason) {
        self.state.game_clock_running = false;
        self.state.shot_clock_running = false;
        self.state.game_phase = GamePhase::GameOver;
        self.state.end_reason = Some(reason);
        self.state.command_queue.clear();
    }
    /// FIBA Art. 21: default when fewer than two players are ready and no
    /// eligible replacement can bring the team back to two.
    pub(in crate::engine) fn check_fiba_loss_by_default(&mut self) -> bool {
        if self.ruleset.fouls.short_handed_rule != 1 || self.state.game_phase == GamePhase::GameOver
        {
            return false;
        }
        let short_side = (0..2).find(|&team_idx| {
            let offset = team_idx * 15;
            let roster = &self.state.players[offset..offset + self.teams[team_idx].players.len()];
            roster
                .iter()
                .filter(|p| {
                    (p.on_court_slot.is_some() && !is_mandatory_out(p))
                        || is_player_eligible_for_sub_in(p, &self.ruleset, 1, true)
                })
                .take(2)
                .count()
                < 2
        });
        let Some(loser_idx) = short_side else {
            return false;
        };
        let winner_idx = 1 - loser_idx;
        if self.state.team_states[winner_idx].score_on_court
            <= self.state.team_states[loser_idx].score_on_court
        {
            self.state.team_states[winner_idx].score_official_override = Some(2);
            self.state.team_states[loser_idx].score_official_override = Some(0);
        }
        self.state.pending_post_commit_timeout = None;
        self.state.pending_deadball_timeouts = [None; 2];
        self.end_game_normal_or_cap(GameEndReason::FibaLossByDefault);
        self.record_game_ended(GameEndReason::FibaLossByDefault);
        true
    }

    pub(in crate::engine) fn record_game_ended(&mut self, reason: GameEndReason) {
        let h = self.state.team_states[0]
            .score_official_override
            .unwrap_or(self.state.team_states[0].score_on_court);
        let a = self.state.team_states[1]
            .score_official_override
            .unwrap_or(self.state.team_states[1].score_on_court);
        let winner = if h > a {
            0
        } else if a > h {
            1
        } else {
            0xFF
        };
        let mut court_times = [0u32; 30];
        for (i, p) in self.state.players.iter().enumerate() {
            court_times[i] = p.court_time_live_ds;
        }
        self.push_event(GameRecordEventPayload::GameEnded {
            score_home_official: h,
            score_away_official: a,
            on_court_score_home: self.state.team_states[0].score_on_court,
            on_court_score_away: self.state.team_states[1].score_on_court,
            winner_side: winner,
            end_reason: reason as u8,
            final_quarter: self.state.quarter,
            final_court_time_ds: FinalCourtTimeDs(court_times),
        });
    }

    /// Expose direct Comments II-L helper for deterministic verification & rule enforcement.
    pub fn trigger_comments_iil_if_needed(&mut self) {
        if let Some((delta_ds, new_gc_ds, new_sc_wire)) =
            try_apply_comments_iil_deduction(&mut self.state, &self.ruleset)
        {
            let mut mask = 0u16;
            let mut indices = [0xFFu8; 10];
            for team_idx in 0..2 {
                for p_pos in 0..5 {
                    let s = team_idx * 5 + p_pos;
                    let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                    if r != ROSTER_IDX_NONE {
                        mask |= 1u16 << s;
                        indices[s] = r;
                        let elapsed = &mut self.state.players[r as usize].court_time_live_ds;
                        *elapsed = elapsed.saturating_add_signed(-i32::from(delta_ds));
                    }
                }
            }
            self.push_event(GameRecordEventPayload::ClockAdjusted {
                adjust_reason: 0,
                delta_game_clock_ds_signed: delta_ds,
                new_game_clock_ds: new_gc_ds,
                new_shot_clock_ds: new_sc_wire,
                affected_slot_mask: mask,
                affected_roster_indices: indices,
            });
        }
    }

    pub(in crate::engine) fn check_paint_clocks(&mut self, offense: CommandSide) {
        if !matches!(
            self.state.game_phase,
            GamePhase::LiveBall | GamePhase::ShotInFlight
        ) || !self.state.game_clock_ticked_this_step
        {
            return;
        }
        let off = offense.team_index().unwrap();
        let def = 1 - off;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off);
        let attackers = self.state.team_states[off].active_lineup_slots;
        let defenders = self.state.team_states[def].active_lineup_slots;
        if !self.state.ball_in_frontcourt {
            for roster in attackers
                .into_iter()
                .chain(defenders)
                .filter(|&r| r != ROSTER_IDX_NONE)
            {
                self.state.players[usize::from(roster)].paint_timer_ds = 0;
            }
            return;
        }
        let shot = self.state.ball.shot_ctx.as_ref();
        let shooter = shot.map(|ctx| ctx.shooter_roster_idx);
        let shot_in_flight = shot.is_some();
        let owner = self
            .state
            .ball
            .owner_slot
            .map(|slot| attackers[usize::from(slot) % 5]);
        for r in attackers.into_iter().filter(|&r| r != ROSTER_IDX_NONE) {
            let radius = self.teams[off].players[usize::from(r) % 15]
                .physical
                .collision_radius_m();
            let player = &mut self.state.players[usize::from(r)];
            if shot_in_flight
                || !self
                    .geom
                    .footprint_intersects_paint(player.x_m, player.y_m, attack_dir, 0.0, radius)
            {
                player.paint_timer_ds = 0;
                continue;
            }
            if player.vy_m_s * player.y_m.signum() > 1.0 || -attack_dir * player.vx_m_s > 1.2 {
                player.exiting_paint_grace_ticks = 5;
            }
            player.paint_timer_ds = player.paint_timer_ds.saturating_add(1);
            let finishing_drive = owner == Some(r)
                && player.paint_timer_ds <= 34
                && player.action_state == PlayerActionState::Drive
                && player.vx_m_s * attack_dir > 0.0;
            if player.paint_timer_ds > 30
                && player.exiting_paint_grace_ticks == 0
                && !finishing_drive
            {
                self.trigger_turnover_stoppage(RuleCode::VIO_OFF_3S, offense, r);
                return;
            }
        }
        if !self.ruleset.clocks.defensive_3sec_enabled {
            return;
        }
        for r in defenders.into_iter().filter(|&r| r != ROSTER_IDX_NONE) {
            let radius = self.teams[def].players[usize::from(r) % 15]
                .physical
                .collision_radius_m();
            let player = &self.state.players[usize::from(r)];
            let (x, y) = (player.x_m, player.y_m);
            let in_paint = self.geom.footprint_intersects_paint(
                x,
                y,
                attack_dir,
                self.geom.defensive_3s_paint_expand_m(),
                radius,
            );
            let guard_reach_m = self.geom.defensive_3s_guard_reach_m();
            let guarding = attackers
                .iter()
                .filter_map(|&r| self.state.players.get(usize::from(r)))
                .any(|attacker| libm::hypot(attacker.x_m - x, attacker.y_m - y) <= guard_reach_m);
            let timer = &mut self.state.players[usize::from(r)].paint_timer_ds;
            if !in_paint || guarding {
                *timer = 0;
                continue;
            }
            *timer = timer.saturating_add(1);
            if *timer <= 30 {
                continue;
            }
            if shot_in_flight {
                self.state.deferred_def_3s_violation = Some((r, true));
            } else {
                self.open_defensive_three_seconds(offense, r, owner.or(shooter));
            }
            return;
        }
    }

    pub(in crate::engine) fn open_defensive_three_seconds(
        &mut self,
        offense: CommandSide,
        defender: u8,
        shooter: Option<u8>,
    ) {
        let y = self.state.players[usize::from(defender)].y_m;
        let attack_dir =
            crate::rules::attack_direction(self.state.quarter, offense.team_index().unwrap_or(0));
        self.state.oob_spot_xy = [self.geom.frontcourt_sideline_inbound_x(attack_dir), y];
        self.state.oob_is_endline = false;
        let ruling_id = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::VIO_DEF_3S,
            offending_side: offense.opponent(),
            offender_roster_idx: defender,
            victim_roster_idx: shooter,
            ft_count: 1,
            ball_in_frontcourt_at_call: true,
            interruption_spot: InboundSpot::FrontcourtSideline28ft,
            stoppage_sideline_side: CourtSideLine::from_y_m(y),
            restart_shot_clock_ds: compute_shot_clock_reset(
                ShotClockScenario::OffenseFrontcourtNonShotDefFoul,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            ),
            foul_category: 2,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(
            ruling_id,
            self.state.sim_tick,
            call,
            self.state.game_clock_rem_10us == 0,
        );
    }
}
