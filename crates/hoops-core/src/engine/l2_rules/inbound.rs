//! L2 界外发球（Inbound）站位、发球人选择、5 秒违例与发球前接触裁决。

use crate::engine::{frames::footwork_for_catch, RefereeOverride, SimulationEngine};
use crate::execution_hooks;
use crate::model::SUB_DS_UNITS;
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rules::{
    advance_clocks_sub_ds, charge_team_timeout_with_mandatory_slots, inbound_window_permissions,
};
use crate::{enums::*, events::*, state::*};

impl SimulationEngine {
    /// Minimum pre-impulse closing speed (m/s) of a defender into the inbound
    /// receiver for the contact to be a foul before the throw-in is released.
    pub const INBOUND_BUMP_MIN_CLOSING_SPEED_M_S: f64 = 2.0;
    /// Probability per qualifying contact tick that a pre-release bump is
    /// whistled. The inbound formation re-creates the same collision when the
    /// throw-in is re-administered, so a deterministic call would loop forever
    /// (measured: seed 520 reached 3 567 fouls per team); the draw makes the
    /// loop a geometric series that ends almost immediately.
    pub const INBOUND_BUMP_PROB_PER_CONTACT_TICK: f64 = 0.01;

    /// Returns the defender who bumped the inbound receiver this tick, if any.
    fn inbound_receiver_bump(
        &self,
        def_idx: usize,
        pg_slot: u8,
        contact_pairs: &[(u8, u8)],
    ) -> Option<u8> {
        let bumped = contact_pairs.iter().any(|&(a, b)| {
            let other = if a == pg_slot {
                b
            } else if b == pg_slot {
                a
            } else {
                return false;
            };
            usize::from(other) / 5 == def_idx
        });
        if !bumped
            || self.transient_contact_closing_m_s[usize::from(pg_slot)]
                < Self::INBOUND_BUMP_MIN_CLOSING_SPEED_M_S
        {
            return None;
        }
        (0..5)
            .map(|p| self.state.team_states[def_idx].active_lineup_slots[p])
            .find(|&r| r != ROSTER_IDX_NONE)
    }

    pub(in crate::engine) fn set_piece_alignment(
        &mut self,
        team_idx: usize,
        cue: execution_hooks::AlignmentCue,
        fixed_slots: [bool; 5],
    ) -> [u8; 5] {
        const IDENTITY: [u8; 5] = [0, 1, 2, 3, 4];
        let team = self.team_policy_observation(team_idx);
        let policy = self
            .policies
            .at::<execution_hooks::SetPieceAlignment>(team.side);
        if !policy.is_registered() {
            return IDENTITY;
        }
        let observation = execution_hooks::AlignmentObservation {
            team,
            cue,
            fixed_slots,
        };
        let proposal = execution_hooks::decide_without_rng(
            policy,
            &observation,
            &[],
            &IDENTITY,
            |p| Some(*p),
            |permutation| {
                let mut used = [false; 5];
                for (slot, &source) in permutation.iter().enumerate() {
                    let source = usize::from(source);
                    if source >= 5 || used[source] || (fixed_slots[slot] && source != slot) {
                        return false;
                    }
                    used[source] = true;
                }
                true
            },
        );
        self.accept_policy::<execution_hooks::SetPieceAlignment>(team_idx, proposal)
            .unwrap_or(IDENTITY)
    }

    /// Advance a dead/loose ball continuously toward `target` at most `max_step_m` per tick
    /// (deterministic, checkpoint-safe, zero new state fields). Returns `true` once within reach.
    pub(in crate::engine) fn advance_dead_ball_transfer(
        &mut self,
        target: [f64; 3],
        max_step_m: f64,
    ) -> bool {
        let cur = self.state.ball.position_m;
        let dx = target[0] - cur[0];
        let dy = target[1] - cur[1];
        let dz = target[2] - cur[2];
        let dist = libm::sqrt(dx * dx + dy * dy + dz * dz);
        if dist <= max_step_m || dist <= 1e-6 {
            self.state.ball.position_m = target;
            self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
            return true;
        }
        // Distance-proportional smooth toss/roll speed (no jarring fixed 9.5 m/s magnet snap)
        let horiz_d = libm::hypot(dx, dy);
        let step_m = (dist * 0.42).clamp(0.28_f64.min(max_step_m), max_step_m);
        let frac = (step_m / dist).min(1.0);
        let nx = cur[0] + dx * frac;
        let ny = cur[1] + dy * frac;
        // Subtle gentle chest-toss arc proportional to remaining horizontal distance
        let arc_z = if horiz_d > 0.8 {
            (horiz_d * 0.045).min(0.18)
        } else {
            0.0
        };
        let nz = (cur[2] + dz * frac + arc_z * frac).clamp(0.15, 2.2);
        self.state.ball.position_m = [nx, ny, nz];
        self.state.ball.velocity_m_s = [
            (nx - cur[0]) / 0.1,
            (ny - cur[1]) / 0.1,
            (nz - cur[2]) / 0.1,
        ];
        false
    }

    pub(in crate::engine) fn inbound_roles_started(&self, inb: &InboundContext) -> bool {
        self.state.inbound_sub_stage != 0
            || self.state.inbound_stage_ticks != 0
            || inb.inbound_ball_at_disposal
    }

    /// 1v1 沙箱死球/回合重置：跳过界外发球，直接执行弧顶 Check-Ball 恢复活球。
    /// 严格保持 Home/Away 180° 几何对称（进攻方位于弧顶三分线外，防守方位于篮筐连线内侧 ~1.5m）。
    fn execute_1v1_check_ball(
        &mut self,
        team_idx: usize,
        def_idx: usize,
        attack_dir: f64,
        inb: InboundContext,
    ) {
        let off_pos = self.first_active_pos(team_idx);
        let off_r = self.first_active_roster(team_idx);
        let off_slot = (team_idx * 5 + off_pos) as u8;
        let def_r = self.first_active_roster(def_idx);

        let (rim_x, rim_y) = self.geom.rim_xy(attack_dir);
        let top_dist = self.geom.three_arc_radius_m + 0.45;
        let off_x = rim_x - attack_dir * top_dist;
        let off_y = rim_y;
        let def_x = off_x + attack_dir * 1.5;
        let def_y = rim_y;

        let off_facing = if attack_dir > 0.0 {
            0.0
        } else {
            core::f64::consts::PI
        };
        let def_facing = if attack_dir > 0.0 {
            core::f64::consts::PI
        } else {
            0.0
        };

        if off_r != ROSTER_IDX_NONE {
            let p = &mut self.state.players[usize::from(off_r)];
            p.x_m = off_x;
            p.y_m = off_y;
            p.z_m = 0.0;
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.vz_m_s = 0.0;
            p.facing_rad = off_facing;
            p.oob_reentry_pending = false;
            p.dribbles_since_catch = 0;
            p.dribble_cycle_ds = 0;
            p.dribble_hand = 0;
            p.dribble_switch_ticks = 0;
            p.caught_ball_inside_ldb = false;
            p.action_state = PlayerActionState::Idle;
            p.action_timer_ds = 0;
            p.feet_set_ticks = 4;
            p.footwork.dribble_status = DribbleStatus::LiveTripleThreat;
        }
        if def_r != ROSTER_IDX_NONE {
            let d = &mut self.state.players[usize::from(def_r)];
            d.x_m = def_x;
            d.y_m = def_y;
            d.z_m = 0.0;
            d.vx_m_s = 0.0;
            d.vy_m_s = 0.0;
            d.vz_m_s = 0.0;
            d.facing_rad = def_facing;
            d.oob_reentry_pending = false;
            d.action_state = PlayerActionState::Idle;
            d.action_timer_ds = 0;
            d.feet_set_ticks = 4;
        }

        self.intent.inbound_roles = None;
        self.state.oob_is_endline = false;
        self.state.ball.position_m = [off_x, off_y, 1.25];
        self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(off_slot);
        self.state.ball.last_touched_by_slot = Some(off_slot);
        self.state.ball.last_team_control_side = Some(inb.side);
        self.state.ball.shot_ctx = None;
        self.state.ball.pass_ctx = None;
        self.clear_pending_shot();
        self.state.ball.rim_touched_this_shot = false;
        self.state.ball.backboard_contact_this_shot = BackboardContact::None;

        self.state.possession_side = Some(inb.side);
        self.state.ball_in_frontcourt = true;
        self.state.backcourt_8s_timer_ds = 0;
        self.state.game_clock_running = true;
        let full_sc = self.ruleset.clocks.full_shot_clock_ds;
        let target_sc = inb.pending_shot_clock_ds.or(Some(full_sc));
        let new_sc = target_sc.filter(|&s| self.state.game_clock_ds > s);
        self.state.shot_clock_ds = new_sc;
        self.state.shot_clock_rem_10us = new_sc.map(|s| (s as u32) * SUB_DS_UNITS);
        self.state.shot_clock_running = new_sc.is_some();

        self.refresh_live_ball_03s_restriction(true);
        self.reset_possession_epoch();
        self.reset_substage_counters();
        self.start_offensive_possession(team_idx, false, false);
        self.state.last_stoppage_resume_event_seq = self.state.next_event_seq.saturating_sub(1);
        self.state
            .recent_reviewable_events
            .mark_stoppage_occurred(self.state.last_stoppage_resume_event_seq);
        self.state.team_states[0].consecutive_timeouts_used_in_deadball = 0;
        self.state.team_states[1].consecutive_timeouts_used_in_deadball = 0;

        self.state.game_phase = GamePhase::LiveBall;
        self.push_event(GameRecordEventPayload::PossessionEstablished {
            possession_id: self.state.possession_id,
            side: inb.side as u8,
            handler_roster_idx: off_r,
            trigger_kind: 1,
            new_shot_clock_ds: self.state.shot_clock_ds.unwrap_or(0xFFFF),
        });
    }

    pub(in crate::engine) fn choose_inbound_roles(
        &mut self,
        team_idx: usize,
        inb: &InboundContext,
    ) -> (usize, usize) {
        let lineup = self.state.team_states[team_idx].active_lineup_slots;
        let preferred_initiator = if inb.spot == InboundSpot::BackcourtEndline {
            4usize
        } else {
            3usize
        };
        let initiator = if lineup[preferred_initiator] != ROSTER_IDX_NONE {
            preferred_initiator as u8
        } else {
            self.last_active_pos(team_idx) as u8
        };
        let receiver_pos = {
            let cand = self.preferred_handler_pos(team_idx, Some(usize::from(initiator)));
            if lineup[cand] != ROSTER_IDX_NONE {
                cand
            } else {
                self.first_active_pos(team_idx)
            }
        };
        let default = execution_hooks::SetPieceRoles {
            initiator,
            receiver: receiver_pos as u8,
        };
        let slots = |roles: execution_hooks::SetPieceRoles| {
            (usize::from(roles.initiator), usize::from(roles.receiver))
        };
        if let Some((side, previous_lineup, roles)) = self.intent.inbound_roles {
            if side == inb.side
                && [roles.initiator, roles.receiver].into_iter().all(|slot| {
                    let slot = usize::from(slot);
                    lineup[slot] != ROSTER_IDX_NONE && previous_lineup[slot] == lineup[slot]
                })
            {
                return slots(roles);
            }
        } else if self.inbound_roles_started(inb) {
            // Older checkpoints omit the legacy pair. Pick it by the old rule,
            // not by a policy that may have been installed after the walk began.
            self.intent.inbound_roles = Some((inb.side, lineup, default));
            return slots(default);
        }
        let team = self.team_policy_observation(team_idx);
        let policy = self.policies.at::<execution_hooks::InboundRoles>(team.side);
        if !policy.is_registered() {
            self.intent.inbound_roles = Some((inb.side, lineup, default));
            return slots(default);
        }
        let observation = execution_hooks::InboundRolesObservation {
            team,
            spot: inb.spot,
            suggested: default,
        };
        let mut candidates = [default; 20];
        let mut count = 0;
        for (a, &thrower) in lineup.iter().enumerate() {
            for (b, &receiver) in lineup.iter().enumerate() {
                if a != b && thrower != ROSTER_IDX_NONE && receiver != ROSTER_IDX_NONE {
                    candidates[count] = execution_hooks::SetPieceRoles {
                        initiator: a as u8,
                        receiver: b as u8,
                    };
                    count += 1;
                }
            }
        }
        let candidates = &candidates[..count];
        let proposed = execution_hooks::decide_without_rng(
            policy,
            &observation,
            candidates,
            &default,
            |value| Some(*value),
            |roles| candidates.contains(roles),
        );
        let roles = self
            .accept_policy::<execution_hooks::InboundRoles>(team_idx, proposed)
            .unwrap_or_else(|| {
                if candidates.contains(&default) {
                    default
                } else {
                    candidates.first().copied().unwrap_or(default)
                }
            });
        self.intent.inbound_roles = Some((inb.side, lineup, roles));
        slots(roles)
    }

    pub(in crate::engine) fn step_inbound_setup(&mut self) -> Result<(), RngBudgetExceeded> {
        self.step_player_vertical_kinematics();
        let mut inb = match self.state.inbound_context.take() {
            Some(i) => i,
            None => {
                self.state.game_phase = GamePhase::LiveBall;
                return Ok(());
            }
        };
        let team_idx = inb.side.team_index().unwrap_or(0);
        let def_idx = 1 - team_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, team_idx);
        // 1v1 Top-of-Key Check-Ball：进攻方仅 1 名活跃球员时跳过界外发球直接弧顶发球进入 LiveBall。
        if self.active_slot_count(team_idx) == 1 {
            self.execute_1v1_check_ball(team_idx, def_idx, attack_dir, inb);
            return Ok(());
        }
        let (inb_xy, mut recv_xy) = self.inbound_spot_targets(&inb, attack_dir);
        let frontcourt_or_midcourt_inbound = match inb.spot {
            InboundSpot::BackcourtEndline => false,
            InboundSpot::NearestToInterruption | InboundSpot::OriginalInboundSpot => {
                inb_xy.0 * attack_dir >= 0.0
            }
            InboundSpot::CenterLineExtendedOppositeTable
            | InboundSpot::FrontcourtSideline28ft
            | InboundSpot::FreeThrowLineExtended
            | InboundSpot::FibaFrontcourtThrowInLine => true,
        };
        let nba_l2m_frontcourt_inbound =
            crate::rules::nba_l2m_frontcourt_or_midcourt_inbound_to_backcourt_allowed(
                &self.ruleset,
                self.state.quarter,
                self.state.game_clock_ds,
                frontcourt_or_midcourt_inbound,
            );
        if nba_l2m_frontcourt_inbound {
            // NBA 第四节或加时最后两分钟，前场或中线发球允许直接传入后场。
            recv_xy.0 = -attack_dir * 1.4;
        }

        if !inb.inbound_ball_at_disposal {
            self.state.inbound_context = Some(inb);
            if self.consume_queued_timeout() {
                return Ok(());
            }
            inb = self.state.inbound_context.take().unwrap();
        }

        // AI coach timeout on opponent scoring run or clutch Q4/OT run (strictly respecting inbound_window_permissions)
        if (self.state.quarter > 1 || self.state.q1_game_clock_ever_started)
            && !inb.inbound_ball_at_disposal
            && (inb.post_made_fg || inb.post_made_last_ft)
            && self.state.inbound_stage_ticks == 0
        {
            let perms = inbound_window_permissions(&self.state, &inb, &self.ruleset);
            let can_to = if team_idx == 0 {
                perms.home_can_timeout
            } else {
                perms.away_can_timeout
            };
            if can_to
                && self.state.team_states[team_idx].timeouts_remaining > 0
                && self
                    .state
                    .sim_tick
                    .saturating_sub(self.state.last_timeout_tick[team_idx])
                    >= 1200
                && self.choose_auto_timeout(team_idx, def_idx)
                    == execution_hooks::TimeoutChoice::Call
            {
                if let Some((rtag, dur, ch)) = charge_team_timeout_with_mandatory_slots(
                    &mut self.state,
                    inb.side,
                    &self.ruleset,
                ) {
                    self.state.last_timeout_tick[team_idx] = self.state.sim_tick;
                    self.state.scoring_run_pts = [0, 0];
                    if self.ruleset.challenges.mode == 2 {
                        inb.allow_both_sides_advance = true;
                    }
                    self.state.inbound_context = Some(inb);
                    self.enter_timeout_state(rtag, dur, ch);
                    return Ok(());
                }
            }
        }

        // Helper closure to advance live clock cleanly during running-clock post-make inbounds
        let adv_live_inbound_clock = |engine: &mut Self, inb_ctx: &InboundContext| -> bool {
            if !inb_ctx.stop_clock_until_touch && engine.state.game_clock_running {
                let (_, gc_exp, _) = advance_clocks_sub_ds(&mut engine.state, 1.0);
                if gc_exp {
                    engine.handle_period_expiration();
                    return true;
                }
            }
            false
        };

        // No role has been used if a timeout took this tick. Lock the pair only
        // now, just before the first formation or approach consumes it.
        let (inbounder_pos, receiver_pos) = self.choose_inbound_roles(team_idx, &inb);
        let inbounder_slot = (team_idx * 5 + inbounder_pos) as u8;
        let pg_slot = (team_idx * 5 + receiver_pos) as u8;

        // 死球发球（犯规/出界/暂停后/节初）不再瞬移站位，直接进入 Stage 1 由物理引擎走位就位
        if !inb.post_made_fg && !inb.post_made_last_ft && self.state.inbound_sub_stage == 0 {
            self.state.inbound_sub_stage = 1;
            self.state.inbound_stage_ticks = 0;
            if !inb.inbound_ball_at_disposal {
                self.state.ball.ball_state = BallState::Dead;
                self.state.ball.owner_slot = None;
                self.state.ball.last_passer_roster_idx = None;
            }
        }

        // Stage 0 (NetDrop): Ball falls visibly through the net & bounces softly under basket after a make
        if self.state.inbound_sub_stage == 0 {
            self.state.inbound_stage_ticks = self.state.inbound_stage_ticks.saturating_add(1);
            self.state.ball.ball_state = BallState::Loose;
            self.state.ball.owner_slot = None;
            self.state.ball.last_passer_roster_idx = None;
            self.advance_ball_with_floor();
            // Soft baseline/stanchion containment on NetDrop so post-make ball settles naturally under rim
            let max_x = self.geom.half_length_m + 0.65;
            if libm::fabs(self.state.ball.position_m[0]) > max_x {
                self.state.ball.position_m[0] = self.state.ball.position_m[0].clamp(-max_x, max_x);
                self.state.ball.velocity_m_s[0] *= -0.25;
            }
            if self.state.ball.position_m[2] <= crate::model::BALL_RADIUS_M + 0.04 {
                self.state.ball.velocity_m_s[0] *= 0.72;
                self.state.ball.velocity_m_s[1] *= 0.72;
            }
            let _ = self.step_inbound_approach_kinematics(
                team_idx,
                def_idx,
                inb_xy,
                recv_xy,
                inbounder_pos,
                receiver_pos,
            )?;
            if adv_live_inbound_clock(self, &inb) {
                return Ok(());
            }
            if self.state.inbound_stage_ticks >= 8 {
                self.state.inbound_sub_stage = 1;
                self.state.inbound_stage_ticks = 0;
            }
            self.state.inbound_context = Some(inb);
            return Ok(());
        }

        // Stage 1 (RetrieveAndSet): Inbounder steps behind line with ball & scans while teammates break upcourt
        if self.state.inbound_sub_stage == 1 {
            self.state.inbound_stage_ticks = self.state.inbound_stage_ticks.saturating_add(1);
            let contact_pairs = self.step_inbound_approach_kinematics(
                team_idx,
                def_idx,
                inb_xy,
                recv_xy,
                inbounder_pos,
                receiver_pos,
            )?;
            // Contact on the receiver before the throw-in is released (Rule 12B §I-4):
            // a defensive bump re-administers the throw-in from the original spot
            // with a fresh five-second count and the pending shot clock.
            if let Some(bump) =
                self.inbound_receiver_bump(def_idx, pg_slot, contact_pairs.as_slice())
            {
                let forced = self.debug_referee_override == Some(RefereeOverride::InboundBump);
                let u = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    0x1F,
                    RngPurpose::RefereeNoise,
                )?;
                if !forced && u >= Self::INBOUND_BUMP_PROB_PER_CONTACT_TICK {
                    self.state.inbound_context = Some(inb);
                    return Ok(());
                }
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                let call = RuleCallSnapshot {
                    rule_code: RuleCode::FOUL_INBOUND_BEFORE_RELEASE,
                    offending_side: if def_idx == 0 {
                        CommandSide::Home
                    } else {
                        CommandSide::Away
                    },
                    offender_roster_idx: bump,
                    victim_roster_idx: Some(
                        self.state.team_states[team_idx].active_lineup_slots
                            [usize::from(pg_slot) % 5],
                    ),
                    ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                    interruption_spot: inb.spot,
                    stoppage_sideline_side: inb.sideline_side,
                    ..RuleCallSnapshot::default()
                };
                self.state.inbound_context = Some(inb);
                self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                return Ok(());
            }

            let inb_r = self.state.team_states[team_idx].active_lineup_slots[inbounder_pos];
            let (mut inb_x, mut inb_y) = if inb_r != ROSTER_IDX_NONE {
                let p = &self.state.players[inb_r as usize];
                (p.x_m, p.y_m)
            } else {
                inb_xy
            };
            let is_endline_spot = inb.spot == InboundSpot::BackcourtEndline
                || (self.state.oob_is_endline
                    && matches!(
                        inb.spot,
                        InboundSpot::NearestToInterruption | InboundSpot::OriginalInboundSpot
                    ));
            let mut inbounder_behind_line = if is_endline_spot {
                libm::fabs(inb_x) >= self.geom.half_length_m + 0.10
            } else {
                libm::fabs(inb_x) >= self.geom.half_length_m + 0.10
                    || libm::fabs(inb_y) >= self.geom.half_width_m + 0.10
            };
            let max_walk_ticks = if !inb.post_made_fg && !inb.post_made_last_ft {
                55
            } else {
                32
            };
            if !inbounder_behind_line
                && self.state.inbound_stage_ticks >= max_walk_ticks
                && inb_r != ROSTER_IDX_NONE
            {
                // Bounded continuous step toward inbound spot instead of teleporting.
                let ip = &mut self.state.players[inb_r as usize];
                let dx = inb_xy.0 - ip.x_m;
                let dy = inb_xy.1 - ip.y_m;
                let d = libm::hypot(dx, dy);
                let step = d.min(0.58);
                if d > 1e-6 {
                    ip.x_m += dx / d * step;
                    ip.y_m += dy / d * step;
                    ip.vx_m_s = dx / d * (step / 0.1);
                    ip.vy_m_s = dy / d * (step / 0.1);
                } else {
                    ip.vx_m_s = 0.0;
                    ip.vy_m_s = 0.0;
                }
                inb_x = ip.x_m;
                inb_y = ip.y_m;
                inbounder_behind_line = if is_endline_spot {
                    libm::fabs(inb_x) >= self.geom.half_length_m + 0.10
                } else {
                    libm::fabs(inb_x) >= self.geom.half_length_m + 0.10
                        || libm::fabs(inb_y) >= self.geom.half_width_m + 0.10
                };
            }

            let d_to_spot = libm::hypot(inb_x - inb_xy.0, inb_y - inb_xy.1);
            let d_to_ball = libm::hypot(
                inb_x - self.state.ball.position_m[0],
                inb_y - self.state.ball.position_m[1],
            );

            if inbounder_behind_line
                && (d_to_spot <= 1.25
                    || self.state.inbound_stage_ticks >= max_walk_ticks
                    || ((inb.post_made_fg || inb.post_made_last_ft)
                        && self.state.inbound_stage_ticks >= 12))
            {
                if inb.inbound_ball_at_disposal
                    || self.advance_dead_ball_transfer([inb_x, inb_y, 1.45], 0.95)
                {
                    inb.inbound_ball_at_disposal = true;
                    self.state.ball.ball_state = BallState::Held;
                    self.state.ball.owner_slot = Some(inbounder_slot);
                    self.state.ball.last_touched_by_slot = Some(inbounder_slot);
                    self.state.ball.position_m = [inb_x, inb_y, 1.45];
                    self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
                } else {
                    self.state.ball.ball_state = BallState::Dead;
                    self.state.ball.owner_slot = None;
                }
            } else if !inb.post_made_fg && !inb.post_made_last_ft {
                // 死球发球发球人走位途中，裁判持球连续移向发球点，到达后移交发球人
                self.state.ball.ball_state = BallState::Dead;
                self.state.ball.owner_slot = None;
                let _ = self.advance_dead_ball_transfer([inb_xy.0, inb_xy.1, 1.15], 0.95);
            } else if d_to_ball <= 1.35 {
                if self.advance_dead_ball_transfer([inb_x, inb_y, 1.25], 0.95) {
                    self.state.ball.ball_state = BallState::Held;
                    self.state.ball.owner_slot = Some(inbounder_slot);
                } else {
                    self.state.ball.ball_state = BallState::Loose;
                    self.state.ball.owner_slot = None;
                }
            } else if self.state.inbound_stage_ticks >= 6 {
                // Smoothly feed the loose post-make ball toward the inbounder without teleporting
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                let _ = self.advance_dead_ball_transfer([inb_x, inb_y, 1.15], 0.95);
            } else {
                // Ball waits gently under rim until inbounder reaches it
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                self.advance_ball_with_floor();
            }

            if adv_live_inbound_clock(self, &inb) {
                return Ok(());
            }

            if inb.inbound_ball_at_disposal {
                inb.inbound_5s_timer_ds = inb.inbound_5s_timer_ds.saturating_add(1);
                if inb.inbound_5s_timer_ds >= 50 {
                    if inb.is_period_start_arrow_inbound
                        && self.ruleset.fouls.possession_start_mode == 1
                    {
                        self.state.possession_arrow = inb.side.opponent();
                    }
                    self.trigger_turnover_stoppage(RuleCode::VIO_5S_INBOUND, inb.side, inb_r);
                    return Ok(());
                }
            }

            let pg_r = self.state.team_states[team_idx].active_lineup_slots[receiver_pos];
            let (pg_x, pg_y) = if pg_r != ROSTER_IDX_NONE {
                let p = &self.state.players[pg_r as usize];
                (p.x_m, p.y_m)
            } else {
                recv_xy
            };
            let pg_dist = libm::hypot(pg_x - recv_xy.0, pg_y - recv_xy.1);
            let pg_inbounds = !self.geom.is_out_of_bounds(pg_x, pg_y);
            let pg_frontcourt_legal = !frontcourt_or_midcourt_inbound
                || nba_l2m_frontcourt_inbound
                || (pg_x * attack_dir > 0.48
                    && (pg_r == ROSTER_IDX_NONE
                        || self.player_control_is_in_frontcourt(
                            team_idx,
                            pg_r,
                            pg_x - attack_dir * 0.28,
                        )))
                || inb.inbound_5s_timer_ds >= 45;
            let ready_to_pass = if !inb.post_made_fg && !inb.post_made_last_ft {
                inbounder_behind_line
                    && pg_inbounds
                    && pg_frontcourt_legal
                    && inb.inbound_ball_at_disposal
                    && inb.inbound_5s_timer_ds >= 6
                    && ((self.state.inbound_stage_ticks >= 12 && pg_dist <= 2.4)
                        || self.state.inbound_stage_ticks >= 32)
            } else {
                inbounder_behind_line
                    && pg_inbounds
                    && inb.inbound_ball_at_disposal
                    && inb.inbound_5s_timer_ds >= 7
                    && ((self.state.inbound_stage_ticks >= 14 && pg_dist <= 2.4)
                        || self.state.inbound_stage_ticks >= 22)
            };

            let release = ready_to_pass
                && (inb_r == ROSTER_IDX_NONE || {
                    let player = self.player_policy_observation(team_idx, inb_r);
                    let proposed = execution_hooks::decide_without_rng(
                        self.policies.at_player::<execution_hooks::InboundRelease>(
                            player,
                            self.player_policy_slot(player.roster),
                        ),
                        &player,
                        &[false, true],
                        &(),
                        |_| Some(true),
                        |_| true,
                    );
                    let mut allow_rel = self
                        .accept_policy::<execution_hooks::InboundRelease>(team_idx, proposed)
                        == Some(true);
                    if allow_rel {
                        let side = Self::policy_side(team_idx);
                        let has_custom_inb = self.decision_router.has_custom_provider_for_actor(
                            side,
                            Some(inb_r),
                            crate::decision::DecisionKind::OnBallDecision,
                        );
                        if self.decision_router.should_invoke_for_actor(
                            side,
                            Some(inb_r),
                            crate::decision::DecisionKind::OnBallDecision,
                        ) {
                            let mut dctx = std::collections::BTreeMap::new();
                            dctx.insert("sub_decision".to_string(), "inbound_release".to_string());
                            let legal = vec![
                                crate::decision::LegalAction {
                                    id: "release_inbound".to_string(),
                                    label: "Release Inbound Pass".to_string(),
                                    description:
                                        "Throw the inbound pass to the selected receiver now"
                                            .to_string(),
                                    code_score: Some(1.0),
                                },
                                crate::decision::LegalAction {
                                    id: "hold_inbound".to_string(),
                                    label: "Hold Inbound".to_string(),
                                    description:
                                        "Hold the ball briefly to wait for better separation"
                                            .to_string(),
                                    code_score: Some(0.3),
                                },
                            ];
                            let mut rng = || 0.5;
                            if let Some(chosen_id) = self.invoke_decision(
                                team_idx,
                                crate::decision::DecisionKind::OnBallDecision,
                                Some(inb_r),
                                "Decide whether to release the inbound pass now or hold briefly.",
                                legal,
                                dctx,
                                &mut rng,
                            ) {
                                if has_custom_inb {
                                    allow_rel = chosen_id == "release_inbound";
                                }
                            }
                        }
                    }
                    allow_rel
                });
            if release {
                let target_x = if frontcourt_or_midcourt_inbound && !nba_l2m_frontcourt_inbound {
                    if attack_dir > 0.0 {
                        pg_x.max(0.55)
                    } else {
                        pg_x.min(-0.55)
                    }
                } else {
                    pg_x
                };
                if inb_r != ROSTER_IDX_NONE {
                    let ip = &mut self.state.players[inb_r as usize];
                    ip.action_state = PlayerActionState::Pass;
                    ip.action_timer_ds = 4;
                    ip.facing_rad = libm::atan2(pg_y - inb_y, target_x - inb_x);
                }
                self.state.inbound_pass_start_m = [inb_x, inb_y, 1.45];
                self.state.inbound_pass_target_m = [target_x, pg_y, 1.25];
                self.state.ball.ball_state = BallState::PassFlight;
                self.state.ball.owner_slot = None;
                self.state.ball.last_touched_by_slot = Some(inbounder_slot);
                self.state.inbound_sub_stage = 2;
                self.state.inbound_stage_ticks = 0;
                self.interrupt_harnesses_on_world_event(
                    crate::engine::l3_cognition::harness::abort_flags::PASS_IN_FLIGHT
                        | crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED,
                );
            }
            self.state.inbound_context = Some(inb);
            return Ok(());
        }

        // Stage 2 (InboundPassFlight): 锁定出手时的发球目标点，采用与活球传球统一的
        // 真实重力弹道推进，并允许防守方在路径中拦截/拨飞发球。
        self.state.inbound_stage_ticks = self.state.inbound_stage_ticks.saturating_add(1);
        let inb_reentry_xy = self
            .geom
            .inbounds_nav_bounds(0.65)
            .clamp(inb_xy.0, inb_xy.1);
        let locked_target_xy = (
            self.state.inbound_pass_target_m[0],
            self.state.inbound_pass_target_m[1],
        );
        let pg_roster = self.state.team_states[team_idx].active_lineup_slots[receiver_pos];
        let inb_roster = self.state.team_states[team_idx].active_lineup_slots[inbounder_pos];
        let pass_dist = libm::hypot(
            self.state.inbound_pass_target_m[0] - self.state.inbound_pass_start_m[0],
            self.state.inbound_pass_target_m[1] - self.state.inbound_pass_start_m[1],
        );
        let inb_pass_skill = if inb_roster != ROSTER_IDX_NONE {
            let psnap = &self.teams[team_idx].players[usize::from(inb_roster) % 15];
            (0.65 * f64::from(psnap.attributes[crate::AttrIdx::PassAccuracy])
                + 0.35 * f64::from(psnap.attributes[crate::AttrIdx::Strength]))
                / 99.0
        } else {
            0.65
        };
        let inb_dur_s = crate::physics::pass::dynamic_duration_s(
            crate::physics::pass::CHEST,
            self.state.inbound_pass_start_m,
            self.state.inbound_pass_target_m,
            inb_pass_skill,
            0.20,
            if pass_dist > 8.0 { 0.55 } else { 0.25 },
            self.tunables.physics.pass_speed_min_max,
        );
        let total_flight = (inb_dur_s * 10.0).round().clamp(2.0, 12.0) as u8;
        let duration_s = f64::from(total_flight.max(1)) * 0.1;
        let frac = (self.state.inbound_stage_ticks as f64 / total_flight.max(1) as f64).min(1.0);
        let prev_ball_pos = self.state.ball.position_m;
        let new_ball_pos = crate::physics::pass::position_at(
            crate::physics::pass::CHEST,
            self.state.inbound_pass_start_m,
            self.state.inbound_pass_target_m,
            frac,
            duration_s,
        );
        self.state.ball.position_m = new_ball_pos;
        self.state.ball.velocity_m_s =
            core::array::from_fn(|k| 10.0 * (new_ball_pos[k] - prev_ball_pos[k]));
        self.state.ball.ball_state = BallState::PassFlight;
        self.state.ball.owner_slot = None;

        if let (Some(passer_slot_typed), Some(target_slot_typed)) = (
            CourtSlot::from_team_pos(team_idx, inbounder_pos),
            CourtSlot::from_team_pos(team_idx, receiver_pos),
        ) {
            let inb_pass_ctx = PassFlightContext {
                passer_slot: passer_slot_typed,
                target_slot: target_slot_typed,
                pass_kind: crate::physics::pass::CHEST,
                is_extra_pass: false,
                ticks_elapsed: u16::from(self.state.inbound_stage_ticks),
                total_flight_ticks: u16::from(total_flight),
                start_pos_m: self.state.inbound_pass_start_m,
                target_pos_m: self.state.inbound_pass_target_m,
                intercepted_by: None,
                will_bobble: false,
            };
            if self.evaluate_pass_corridor_interference(
                crate::engine::l2_rules::pass_flight::PassCorridorContext {
                    pass: inb_pass_ctx,
                    pass_team: team_idx,
                    def_idx,
                    off_side: inb.side,
                    def_side: inb.side.opponent(),
                    pass_r: inb_roster,
                    recv_r: pg_roster,
                    frac,
                },
            )? {
                self.state.inbound_context = None;
                self.intent.inbound_roles = None;
                self.state.oob_is_endline = false;
                if self.state.game_phase == GamePhase::InboundSetup {
                    self.state.game_phase = GamePhase::LiveBall;
                    self.state.game_clock_running = true;
                }
                return Ok(());
            }
        }

        let _ = self.step_inbound_approach_kinematics(
            team_idx,
            def_idx,
            inb_reentry_xy,
            locked_target_xy,
            inbounder_pos,
            receiver_pos,
        )?;
        let (pg_cur_x, pg_cur_y) = if pg_roster != ROSTER_IDX_NONE {
            let p = &self.state.players[pg_roster as usize];
            self.geom.inbounds_nav_bounds(0.08).clamp(p.x_m, p.y_m)
        } else {
            locked_target_xy
        };

        if self.state.inbound_stage_ticks < total_flight {
            if adv_live_inbound_clock(self, &inb) {
                return Ok(());
            }
            self.state.inbound_context = Some(inb);
            return Ok(());
        }

        // Complete inbound catch by PG cleanly inside court lines
        self.intent.inbound_roles = None;
        inb.inbound_touched_court_player = true;
        let nav_in = self.geom.inbounds_nav_bounds(0.08);
        let (pg_x, pg_y) = if pg_roster != ROSTER_IDX_NONE {
            let p = &mut self.state.players[pg_roster as usize];
            if self.geom.is_out_of_bounds(p.x_m, p.y_m) {
                let (cl_x, cl_y) = nav_in.clamp(p.x_m, p.y_m);
                p.x_m = cl_x;
                p.y_m = cl_y;
            }
            p.oob_reentry_pending = false;
            p.dribbles_since_catch = 0;
            p.dribble_cycle_ds = 0;
            p.dribble_hand = 0;
            p.dribble_switch_ticks = 0;
            p.caught_ball_inside_ldb = self.geom.is_in_ldb(p.x_m, p.y_m, attack_dir);
            p.vx_m_s = 0.0;
            p.vy_m_s = 0.0;
            p.action_state = PlayerActionState::Catch;
            p.action_timer_ds = 4;
            p.feet_set_ticks = 0;
            p.footwork = footwork_for_catch(
                p.z_m > 0.02 || p.vz_m_s > 0.0,
                self.state.sim_tick,
                self.state.game_clock_ds,
            );
            (p.x_m, p.y_m)
        } else {
            (pg_cur_x, pg_cur_y)
        };
        // Inbounder re-enters the court via normal locomotion (NavigationVelocity::reentry_target)
        // instead of teleporting across the boundary line.
        let inb_r = self.state.team_states[team_idx].active_lineup_slots[inbounder_pos];
        if inb_r != ROSTER_IDX_NONE {
            let (ix, iy) = {
                let ip = &mut self.state.players[inb_r as usize];
                ip.oob_reentry_pending = self.geom.is_out_of_bounds(ip.x_m, ip.y_m);
                ip.action_state = PlayerActionState::Jog;
                self.geom.inbounds_nav_bounds(0.55).clamp(ip.x_m, ip.y_m)
            };
            self.transient_target_xy[usize::from(inbounder_slot)] = (ix, iy);
        }
        self.state.oob_is_endline = false;

        self.state.ball.position_m = [pg_x, pg_y, 1.25];
        self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(pg_slot);
        self.state.ball.last_touched_by_slot = Some(pg_slot);
        let retained_control = self.state.ball.last_team_control_side == Some(inb.side);
        self.state.ball.last_team_control_side = Some(inb.side);
        self.state.ball.rim_touched_this_shot = false;
        self.state.ball.backboard_contact_this_shot = BackboardContact::None;
        self.state.possession_side = Some(inb.side);
        let inbound_catch_ball_x =
            pg_x + libm::cos(self.state.players[usize::from(pg_roster)].facing_rad) * 0.28;
        self.state.ball_in_frontcourt =
            self.player_control_is_in_frontcourt(team_idx, pg_roster, inbound_catch_ball_x);
        let l2m_frontcourt_inbound_to_backcourt =
            nba_l2m_frontcourt_inbound && !self.state.ball_in_frontcourt;
        if frontcourt_or_midcourt_inbound
            && !self.state.ball_in_frontcourt
            && !l2m_frontcourt_inbound_to_backcourt
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_BACKCOURT, inb.side, pg_roster);
            return Ok(());
        }
        if !retained_control
            || self.state.ball_in_frontcourt
            || inb.post_made_fg
            || inb.post_made_last_ft
            || l2m_frontcourt_inbound_to_backcourt
        {
            self.state.backcourt_8s_timer_ds = 0;
        }

        if inb.is_period_start_arrow_inbound {
            // Flip alternating arrow upon inbound completion
            self.state.possession_arrow = inb.side.opponent();
        }

        // Clocks start upon legal touch on court
        self.state.game_clock_running = true;
        if !inb.is_period_start_arrow_inbound
            || matches!(
                self.ruleset.clocks.shot_clock_policy,
                ShotClockResetPolicy::NbaRule7
            )
        {
            let target_sc = inb.pending_shot_clock_ds;
            let new_sc = target_sc.filter(|&s| self.state.game_clock_ds > s);
            self.state.shot_clock_ds = new_sc;
            self.state.shot_clock_rem_10us = new_sc.map(|s| (s as u32) * SUB_DS_UNITS);
            self.state.shot_clock_running = new_sc.is_some();
        } else {
            // FIBA Art. 29.2.1 period-start inbound: game_clock runs on first touch, shot_clock starts on control
            let new_sc = inb
                .pending_shot_clock_ds
                .filter(|&s| self.state.game_clock_ds > s);
            self.state.shot_clock_ds = new_sc;
            self.state.shot_clock_rem_10us = new_sc.map(|s| (s as u32) * SUB_DS_UNITS);
            self.state.shot_clock_running = true;
        }

        self.refresh_live_ball_03s_restriction(true);

        // Record Comments II-L baseline on NBA stopped-clock inbound
        if inb.stop_clock_until_touch
            && matches!(
                self.ruleset.clocks.shot_clock_policy,
                ShotClockResetPolicy::NbaRule7
            )
        {
            self.state.comments_iil_origin_clocks = Some(CommentsIILOrigin {
                kind: 0,
                start_gc_rem_10us: self.state.game_clock_rem_10us,
                start_sc_rem_10us: self.state.shot_clock_rem_10us,
            });
        }

        self.reset_possession_epoch();
        self.reset_substage_counters();
        let inb_team_idx = inb.side.team_index().unwrap_or(0);
        let is_ato_inb = inb.allow_both_sides_advance
            || (!inb.post_made_fg && !inb.post_made_last_ft && self.state.ball_in_frontcourt);
        self.start_offensive_possession(inb_team_idx, is_ato_inb, false);
        self.state.last_stoppage_resume_event_seq = self.state.next_event_seq.saturating_sub(1);
        self.state
            .recent_reviewable_events
            .mark_stoppage_occurred(self.state.last_stoppage_resume_event_seq);
        self.state.team_states[0].consecutive_timeouts_used_in_deadball = 0;
        self.state.team_states[1].consecutive_timeouts_used_in_deadball = 0;

        let (_, gc_exp, sc_exp) = advance_clocks_sub_ds(&mut self.state, 0.5);
        self.state.game_phase = GamePhase::LiveBall;
        self.push_event(GameRecordEventPayload::PossessionEstablished {
            possession_id: self.state.possession_id,
            side: inb.side as u8,
            handler_roster_idx: pg_roster,
            trigger_kind: 1,
            new_shot_clock_ds: self.state.shot_clock_ds.unwrap_or(0xFFFF),
        });
        if gc_exp {
            self.handle_period_expiration();
        } else if sc_exp {
            self.trigger_shot_clock_violation();
        }
        Ok(())
    }
}
