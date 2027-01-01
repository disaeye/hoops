//! L2 篮板争抢、界外违例（OOB）、0.3 秒规则与误哨裁决。

use crate::engine::l1_physics::feasibility;
use crate::engine::{
    frames::footwork_for_catch, RefereeOverride, SimulationEngine,
    INADVERTENT_WHISTLE_PROB_PER_LIVE_TICK,
};
use crate::physics::MAX_CCD_ACTORS;
use crate::resolve::{apply_badges_for_hook, compute_rebound_weight, select_rebound_winner};
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::rules::{
    advance_clocks_sub_ds, compute_shot_clock_reset, set_clocks_exact_ds, ShotClockScenario,
};
use crate::{config_ir::*, enums::*, events::*, state::*};

pub(in crate::engine) fn live_ball_03s_restriction_applies(
    ruleset: &RuleSet,
    dead_ball_restart: bool,
    residual_ds: u16,
) -> bool {
    let min_ds = ruleset.clocks.min_catch_and_shoot_ds;
    let applies = dead_ball_restart || ruleset.clocks.live_rebound_03s_enabled;
    min_ds > 0 && applies && residual_ds < min_ds
}

#[allow(dead_code)]
pub(in crate::engine) fn is_aerial_rebound_tap(
    player_z_m: f64,
    action_state: PlayerActionState,
) -> bool {
    player_z_m > 0.02 && action_state == PlayerActionState::ReboundJump
}

#[allow(dead_code)]
pub(in crate::engine) fn live_ball_03s_allows_shot(
    form: crate::resolve::ShotForm,
    is_aerial_tap: bool,
) -> bool {
    is_aerial_tap || form == crate::resolve::ShotForm::Dunk
}

impl SimulationEngine {
    pub(in crate::engine) fn trigger_oob_violation(
        &mut self,
        oob_x: f64,
        oob_y: f64,
        last_touch_slot: Option<u8>,
        prior_offense: CommandSide,
        from_rim_scramble: bool,
        is_shot_miss_oob_before_control: bool,
    ) {
        let offending_side = last_touch_slot.map_or(prior_offense, |s| {
            if s < 5 {
                CommandSide::Home
            } else {
                CommandSide::Away
            }
        });
        let offender_idx = offending_side.team_index().unwrap_or(0);
        let offender_r = last_touch_slot
            .and_then(|s| {
                let t = (s as usize) / 5;
                let r = self.state.team_states[t].active_lineup_slots[(s as usize) % 5];
                (r != ROSTER_IDX_NONE).then_some(r)
            })
            .unwrap_or_else(|| self.first_active_roster(offender_idx));

        let awarded_side = offending_side.opponent();
        let awarded_idx = awarded_side.team_index().unwrap_or(0);
        let awarded_dir = crate::rules::attack_direction(self.state.quarter, awarded_idx);

        self.state.oob_spot_xy = [oob_x, oob_y];
        self.state.oob_is_endline = (libm::fabs(oob_x) / self.geom.half_length_m)
            >= (libm::fabs(oob_y) / self.geom.half_width_m);
        self.trigger_comments_iil_if_needed();

        let restart_sc = if awarded_side == prior_offense {
            if from_rim_scramble {
                compute_shot_clock_reset(
                    ShotClockScenario::ScrambleFoulOrOobKeepFrontcourt,
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            } else if self.state.ball_in_frontcourt {
                self.state.shot_clock_ds
            } else {
                compute_shot_clock_reset(
                    ShotClockScenario::OffenseBackcourtRetain {
                        is_foul_or_kick: false,
                    },
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            }
        } else {
            self.record_defense_possession_outcome(awarded_idx, 1 - awarded_idx, 0);
            let in_awarded_fc = (oob_x * awarded_dir) > 0.0;
            let scenario = if in_awarded_fc {
                ShotClockScenario::TurnoverOpponentToOwnFrontcourt
            } else {
                ShotClockScenario::TurnoverOpponentToOwnBackcourt
            };
            let sc = compute_shot_clock_reset(
                scenario,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            );
            if is_shot_miss_oob_before_control {
                self.push_event(GameRecordEventPayload::ReboundSecured {
                    rebounder_roster_idx: 0xFF,
                    rebound_team: awarded_idx as u8,
                    is_offensive: 0,
                    is_deadball_team_reb: 1,
                    scramble_origin: 3,
                    new_shot_clock_ds: encode_shot_clock_opt(sc),
                });
            } else {
                self.push_event(GameRecordEventPayload::TurnoverCommitted {
                    offender_roster_idx: offender_r,
                    team_side: offending_side as u8,
                    turnover_rule_code: RuleCode::VIO_OOB as u16,
                    stealer_roster_idx: 0xFF,
                    is_live_steal: 0,
                });
            }
            sc
        };

        self.push_event(GameRecordEventPayload::ViolationTriggered {
            offender_roster_idx: offender_r,
            team_side: offending_side as u8,
            rule_code: RuleCode::VIO_OOB as u16,
            footwork: self.footwork_telemetry_for(offender_r),
        });
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::VIO_OOB,
            offending_side,
            offender_roster_idx: offender_r,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(oob_y),
            restart_shot_clock_ds: restart_sc,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
    }

    /// 更新 0.3 秒规则限制标记：残余时钟不足 0.3 秒时，除空中点拨与直扣外的常规接球跳投一律无效。
    /// `dead_ball_restart` 覆盖发球与末罚触球（两联赛均适用）；`live_rebound_03s_enabled` 覆盖 NBA 活球篮板
    /// （Comments II-L），FIBA Art. 16.2.5 活球篮板不适用。
    pub(in crate::engine) fn refresh_live_ball_03s_restriction(&mut self, dead_ball_restart: bool) {
        let residual_ds = self
            .state
            .game_clock_ds
            .min(self.state.shot_clock_ds.unwrap_or(self.state.game_clock_ds));
        self.state.ball.live_ball_03s_restricted =
            live_ball_03s_restriction_applies(&self.ruleset, dead_ball_restart, residual_ds);
    }

    /// Physically deflects a loose ball near the sideline/baseline back toward the court interior
    /// when reached by a legally in-bounds player. Preserves 180-deg Home/Away symmetry and
    /// never teleports the player or creates an invisible wall.
    #[allow(clippy::too_many_arguments)]
    fn execute_boundary_save_inbounds(
        &mut self,
        saver_slot: u8,
        saver_r: u8,
        bx: f64,
        by: f64,
        dist_endline: f64,
        dist_sideline: f64,
        waiting_for_first_ft_touch: bool,
    ) {
        if waiting_for_first_ft_touch {
            self.start_free_throw_rebound_game_clock();
        }
        let in_x = if dist_endline <= 1.10 {
            -bx.signum() * 3.8
        } else {
            -bx * 0.15
        };
        let in_y = if dist_sideline <= 1.10 {
            -by.signum() * 3.2
        } else {
            -by * 0.20
        };
        let norm = libm::hypot(in_x, in_y).max(1.0e-6);
        let save_speed_xy = 4.6;
        self.state.ball.velocity_m_s = [
            (in_x / norm) * save_speed_xy,
            (in_y / norm) * save_speed_xy,
            2.15,
        ];
        self.state.ball.last_touched_by_slot = Some(saver_slot);
        if saver_r != ROSTER_IDX_NONE {
            let sp = &mut self.state.players[usize::from(saver_r)];
            if dist_endline <= 1.10 && sp.x_m.signum() * sp.vx_m_s > 0.0 {
                sp.vx_m_s *= 0.30;
            }
            if dist_sideline <= 1.10 && sp.y_m.signum() * sp.vy_m_s > 0.0 {
                sp.vy_m_s *= 0.30;
            }
            if sp.z_m <= 0.01 {
                sp.vz_m_s = 1.8;
            }
            sp.action_state = PlayerActionState::ReboundJump;
            sp.action_timer_ds = 4;
        }
    }

    pub(in crate::engine) fn start_free_throw_rebound_game_clock(&mut self) {
        // A legal FT-rebound touch starts game time, but the 0.3 s shot restriction is
        // evaluated only when a player gains control (at ReboundSecured / PossessionEstablished).
        self.state.game_clock_running = true;
        if matches!(
            self.ruleset.clocks.shot_clock_policy,
            ShotClockResetPolicy::NbaRule7
        ) {
            self.state.comments_iil_origin_clocks = Some(CommentsIILOrigin {
                kind: 1,
                start_gc_rem_10us: self.state.game_clock_rem_10us,
                start_sc_rem_10us: self.state.shot_clock_rem_10us,
            });
        }
    }

    pub(in crate::engine) fn step_rebound_scramble(&mut self) -> Result<(), RngBudgetExceeded> {
        self.step_player_vertical_kinematics();
        self.state.scramble_ticks = self.state.scramble_ticks.saturating_add(1);
        let origin = self
            .state
            .scramble_origin
            .unwrap_or(ScrambleOrigin::FromRimContact {
                prior_offense: CommandSide::Home,
            });
        let prior_offense = origin.prior_offense();
        let prior_off_idx = prior_offense.team_index().unwrap_or(0);
        let prior_off_dir = crate::rules::attack_direction(self.state.quarter, prior_off_idx);
        let from_rim_or_ft = matches!(
            origin,
            ScrambleOrigin::FromRimContact { .. } | ScrambleOrigin::FromFreeThrowMiss { .. }
        );

        // 末罚不中的比赛时钟在球员首次合法触球时启动；此前争抢中的球路与走位不消耗比赛时间。
        let waiting_for_first_ft_touch = matches!(origin, ScrambleOrigin::FromFreeThrowMiss { .. })
            && !self.state.game_clock_running;
        let (_, gc_exp, _sc_exp) = if waiting_for_first_ft_touch {
            self.state.game_clock_ticked_this_step = false;
            (0, false, false)
        } else {
            advance_clocks_sub_ds(&mut self.state, 1.0)
        };
        if gc_exp {
            self.handle_period_expiration();
            return Ok(());
        }
        // The clock may have expired on an earlier in-flight tick; checking only `sc_exp`
        // loses the pending FIBA 29.1.2 decision once the remnant is already zero.
        let shot_clock_expired = self.state.shot_clock_rem_10us == Some(0);
        if shot_clock_expired && matches!(origin, ScrambleOrigin::FromLoosePass { .. }) {
            self.trigger_shot_clock_violation();
            return Ok(());
        }
        let airball_clock_expired =
            matches!(origin, ScrambleOrigin::FromNoRimMissOrBlock { .. }) && shot_clock_expired;
        let fiba_airball_control_pending = airball_clock_expired
            && self
                .ruleset
                .clocks
                .shot_clock_airball_defense_control_continues;
        // NBA: no rim touch always ends in a violation. FIBA: wait until a clear rebound
        // control decision is available, but do not reset the clock in the meantime.
        if airball_clock_expired && !fiba_airball_control_pending {
            self.trigger_shot_clock_violation();
            return Ok(());
        }
        // 自由球/篮板争抢每拍更新全员 WorldBelief 并运行 L3 认知闭环（不破坏现有抢板物理与裁决）
        self.step_l3_cognition(prior_off_idx, 1 - prior_off_idx);

        let first_floor_contact = self.advance_ball_with_floor();

        let bx = self.state.ball.position_m[0];
        let by = self.state.ball.position_m[1];
        let bz = self.state.ball.position_m[2];
        let is_nba = self.ruleset.fouls.goaltend_mode == 0;
        // No player has control while the engine remains in ReboundScramble. A missed
        // field goal / last free throw going out before recovery is a team rebound regardless
        // of how long the loose ball was airborne or how many uncontrolled tips occurred.
        let shot_miss_oob_before_control = matches!(
            origin,
            ScrambleOrigin::FromRimContact { .. }
                | ScrambleOrigin::FromFreeThrowMiss { .. }
                | ScrambleOrigin::FromNoRimMissOrBlock { .. }
        );
        // Detect exact mid-tick OOB floor bounces even if the ball rebounds above z=0.14
        // by tick end, so a ball that already touched the floor OOB can never be saved.
        let mid_tick_oob_landing =
            first_floor_contact.filter(|&[lx, ly]| self.geom.is_out_of_bounds(lx, ly));
        if mid_tick_oob_landing.is_some()
            || (bz <= 0.14 && self.geom.is_out_of_bounds(bx, by))
            || libm::fabs(bx) >= self.geom.half_length_m + 0.70
            || libm::fabs(by) >= self.geom.half_width_m + 0.70
            || self.geom.is_over_or_behind_backboard(
                self.state.ball.position_m,
                prior_off_dir,
                is_nba,
            )
        {
            // FIBA Art. 29.1.2 only disregards an expired signal when the defense gains
            // immediate, clear control. A loose airball going out before such control is
            // still a shot-clock violation, not an ordinary out-of-bounds restart.
            if fiba_airball_control_pending {
                self.trigger_shot_clock_violation();
                return Ok(());
            }
            let [oob_x, oob_y] = mid_tick_oob_landing.unwrap_or([bx, by]);
            self.trigger_oob_violation(
                oob_x,
                oob_y,
                self.state.ball.last_touched_by_slot,
                prior_offense,
                from_rim_or_ft,
                shot_miss_oob_before_control,
            );
            return Ok(());
        }

        // Move players aggressively toward loose ball / rebounding spots
        let reb_plans =
            self.plan_shot_or_rebound_motor_plans(prior_off_idx, 1 - prior_off_idx, false);
        self.step_shot_or_rebound_kinematics(&reb_plans)?;

        // Update player OOB reentry status after horizontal movement
        for team_idx in 0..2 {
            for p_pos in 0..5 {
                let r = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r != ROSTER_IDX_NONE {
                    let p = &mut self.state.players[r as usize];
                    if p.z_m <= 0.02 {
                        if self.geom.is_out_of_bounds(p.x_m, p.y_m) {
                            p.oob_reentry_pending = true;
                        } else if libm::fabs(p.x_m) <= self.geom.half_length_m - 0.05
                            && libm::fabs(p.y_m) <= self.geom.half_width_m - 0.05
                        {
                            p.oob_reentry_pending = false;
                        }
                    }
                }
            }
        }

        let dist_endline = self.geom.half_length_m - libm::fabs(bx);
        let dist_sideline = self.geom.half_width_m - libm::fabs(by);
        let min_boundary_clearance = dist_endline.min(dist_sideline);
        let bvx = self.state.ball.velocity_m_s[0];
        let bvy = self.state.ball.velocity_m_s[1];
        let moving_out_x = dist_endline <= 1.10 && bx.signum() * bvx > 0.35;
        let moving_out_y = dist_sideline <= 1.10 && by.signum() * bvy > 0.35;
        let moving_in_fast_x = dist_endline <= 1.10 && bx.signum() * bvx < -1.5;
        let moving_in_fast_y = dist_sideline <= 1.10 && by.signum() * bvy < -1.5;
        let near_boundary_threat = min_boundary_clearance <= 1.10
            && (moving_out_x
                || moving_out_y
                || (min_boundary_clearance <= 0.45 && !moving_in_fast_x && !moving_in_fast_y));

        // Wait until ball descends into reach before resolving scramble
        let still_rising_or_high = (self.state.ball.velocity_m_s[2] > 0.35 || bz > 3.15)
            && (fiba_airball_control_pending || self.state.scramble_ticks < 14);
        let too_soon = !near_boundary_threat
            && self.state.scramble_ticks < 3
            && !(self.state.scramble_ticks >= 2
                && bz <= 2.30
                && self.state.ball.velocity_m_s[2] <= 0.0);
        // Even with FIBA's expired-clock exception pending, do not resolve an empty
        // candidate set while the ball is still physically unreachable. Wait for a real
        // rebound/control opportunity before deciding whether the defense can continue play.
        if still_rising_or_high || too_soon {
            return Ok(());
        }

        // Hard physical reach cutoff + true geometric box-out detection (NO cross-court teleports)
        let bx = self.state.ball.position_m[0];
        let by = self.state.ball.position_m[1];
        let bz = self.state.ball.position_m[2];
        let reach_lim = if self.state.scramble_ticks >= 26 {
            2.20
        } else if self.state.scramble_ticks >= 18 && bz <= 2.40 {
            1.95
        } else {
            1.55
        };

        // At most ten active players can reach one rebound; keep the hot-path candidate set on stack.
        let mut cands = [(0xFF, 0xFF, 0.0_f64, 0.0_f64); MAX_CCD_ACTORS];
        let mut cands_len = 0usize;
        let mut best_fallback: Option<(u8, u8, f64, f64)> = None;
        // (slot, roster_idx, cid, d2) for a legally in-bounds player able to lunge-save a ball near OOB.
        let mut best_boundary_saver: Option<(u8, u8, u8, f64)> = None;
        for team_idx in 0..2 {
            let is_off = (team_idx == 0 && prior_offense == CommandSide::Home)
                || (team_idx == 1 && prior_offense == CommandSide::Away);
            let offset = team_idx * 15;
            for p_pos in 0..5 {
                let slot = (team_idx * 5 + p_pos) as u8;
                let r_idx = self.state.team_states[team_idx].active_lineup_slots[p_pos];
                if r_idx == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = (r_idx as usize) - offset;
                let p = &self.state.players[r_idx as usize];
                let snap = &self.teams[team_idx].players[rank];
                let standing_reach_m = snap.physical.standing_reach_cm / 100.0;
                let hand_reach_z = standing_reach_m + p.z_m.max(0.0);
                let d2 = libm::hypot(p.x_m - bx, p.y_m - by);
                let dz_reach = (bz - hand_reach_z).max(0.0);
                let d3 = libm::hypot(d2, dz_reach);
                let cid = canonical_actor_id(self.canonical_team_ids[team_idx], rank);

                // A player who is grounded OOB or jumped from OOB without re-establishing
                // in-bounds (`oob_reentry_pending`) has out-of-bounds status even while airborne.
                let player_oob_status = p.oob_reentry_pending
                    || (p.z_m <= 0.02 && self.geom.is_out_of_bounds(p.x_m, p.y_m));
                let opp_last_touch = self
                    .state
                    .ball
                    .last_touched_by_slot
                    .is_some_and(|s| usize::from(s) / 5 != team_idx);
                if player_oob_status
                    && opp_last_touch
                    && !feasibility::is_loose_ball_playable_inbounds(
                        &self.geom,
                        [bx, by],
                        [
                            self.state.ball.velocity_m_s[0],
                            self.state.ball.velocity_m_s[1],
                        ],
                        0.30,
                        0.15,
                    )
                {
                    continue;
                }

                // Unified Path 1 & Path 2 rule: when a loose ball has already crossed the
                // boundary line (`min_boundary_clearance < 0.0`) and was last touched by the
                // opponent, an in-bounds player will not reach out to touch it and forfeit possession.
                if min_boundary_clearance < 0.0 && opp_last_touch {
                    continue;
                }

                if near_boundary_threat
                    && !fiba_airball_control_pending
                    && !player_oob_status
                    && d2 <= reach_lim + 0.35
                    && bz <= hand_reach_z + 0.22
                {
                    let is_better = best_boundary_saver.is_none_or(|(_, _, best_cid, best_d2)| {
                        d2 < best_d2 - 1.0e-6 || ((d2 - best_d2).abs() <= 1.0e-6 && cid < best_cid)
                    });
                    if is_better {
                        best_boundary_saver = Some((slot, r_idx, cid, d2));
                    }
                }

                if d2 <= 2.25 && bz <= hand_reach_z + 0.25 && best_fallback.is_none_or(|b| d2 < b.3)
                {
                    best_fallback = Some((slot, cid, 1.0, d2));
                }

                if d2 > reach_lim || bz > hand_reach_z + 0.18 {
                    continue;
                }

                let rim_xy_reb = self.geom.rim_xy(prior_off_dir);
                let boxout_disadv = is_off
                    && self.state.team_states[1 - team_idx]
                        .active_lineup_slots
                        .iter()
                        .copied()
                        .filter(|&r| r != ROSTER_IDX_NONE)
                        .any(|r| {
                            let defender = &self.state.players[usize::from(r)];
                            let wedged_ball =
                                crate::physics::shot::wedged_between_ball_and_rebounder(
                                    (p.x_m, p.y_m),
                                    (defender.x_m, defender.y_m),
                                    (bx, by),
                                );
                            let wedged_rim = from_rim_or_ft
                                && crate::physics::shot::wedged_between_ball_and_rebounder(
                                    (p.x_m, p.y_m),
                                    (defender.x_m, defender.y_m),
                                    rim_xy_reb,
                                );
                            wedged_ball || wedged_rim
                        });

                let reb_attr = if is_off {
                    snap.attributes[AttrIdx::OffensiveRebound]
                } else {
                    snap.attributes[AttrIdx::DefensiveRebound]
                };
                let vert = snap.attributes[AttrIdx::Vertical];
                let hustle = snap.attributes[AttrIdx::Hustle];
                let fat_pen = player_fatigue(p, &self.tunables);
                let w = compute_rebound_weight(
                    d2,
                    reb_attr,
                    vert,
                    hustle,
                    boxout_disadv,
                    fat_pen,
                    &self.tunables,
                );
                let w = if !is_off && p.action_state == PlayerActionState::BoxOut {
                    apply_badges_for_hook(w, 7, &snap.badge_indices, &self.badges)
                } else {
                    w
                };
                // Factor actual 3D hand reach & physical verticality into aerial rebound contests.
                let w = if bz > 2.20 {
                    let reach_margin = (hand_reach_z - bz).clamp(-0.20, 0.55);
                    let aerial_reach_mult = (0.78 + 0.55 * (reach_margin + 0.20)).clamp(0.70, 1.25);
                    let jump_bonus =
                        if p.z_m > 0.05 && p.action_state == PlayerActionState::ReboundJump {
                            1.10
                        } else {
                            1.0
                        };
                    w * aerial_reach_mult * jump_bonus
                } else {
                    w
                };
                // Biomechanics: the shooter recovering from release/landing right after a rim
                // miss cannot instantaneously out-jump coiled defenders (action_state often already
                // cleared during ShotFlight, so gate on the scramble window itself).
                let is_last_shooter = is_off && self.state.ball.last_touched_by_slot == Some(slot);
                let w = if from_rim_or_ft && is_last_shooter && self.state.scramble_ticks <= 8 {
                    w * 0.42
                } else {
                    w
                };
                // Physical box-out advantage is already modeled by `boxout_disadv` inside
                // `compute_rebound_weight` plus defender box-out geometry; do not apply
                // an artificial unboxed-out offensive rebound suppression multiplier.
                assert!(
                    cands_len < MAX_CCD_ACTORS,
                    "rebound candidate capacity exceeded"
                );
                cands[cands_len] = (slot, cid, w.max(0.0), d3);
                cands_len += 1;
            }
        }
        if fiba_airball_control_pending
            && cands[..cands_len]
                .iter()
                .any(|candidate| (candidate.0 as usize) / 5 == prior_off_idx)
        {
            self.trigger_shot_clock_violation();
            return Ok(());
        }
        if cands_len == 0 {
            if let Some((save_slot, save_r, _, _)) = best_boundary_saver {
                self.execute_boundary_save_inbounds(
                    save_slot,
                    save_r,
                    bx,
                    by,
                    dist_endline,
                    dist_sideline,
                    waiting_for_first_ft_touch,
                );
                return Ok(());
            }
            if self.state.scramble_ticks >= 26 {
                if let Some(fb) = best_fallback {
                    cands[cands_len] = fb;
                    cands_len += 1;
                }
            }
            if cands_len == 0 {
                if fiba_airball_control_pending {
                    self.trigger_shot_clock_violation();
                }
                return Ok(());
            }
        }
        cands[..cands_len].sort_unstable_by_key(|c| c.1);
        // Check loose-ball foul when opponents collide inside rebound pocket
        if fiba_airball_control_pending {
            let defensive_cand = cands[..cands_len]
                .iter()
                .any(|candidate| (candidate.0 as usize) / 5 != prior_off_idx);
            let offensive_cand = cands[..cands_len]
                .iter()
                .any(|candidate| (candidate.0 as usize) / 5 == prior_off_idx);
            if !defensive_cand || offensive_cand {
                // A contested rebound or an offensive recovery is not immediate, clear defensive control.
                self.trigger_shot_clock_violation();
                return Ok(());
            }
        }

        let candidates = &cands[..cands_len];
        let has_home_cand = candidates.iter().any(|c| c.0 < 5);
        let has_away_cand = candidates.iter().any(|c| c.0 >= 5);
        if has_home_cand && has_away_cand {
            let contact_cand = candidates
                .iter()
                .find(|c| self.state.slot_contact_timer_ds[c.0 as usize] > 0)
                .copied();
            if let Some((f_slot, f_cid, _, _)) = contact_cand {
                let u_lb = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    f_cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                if u_lb < 0.032 {
                    let off_t = (f_slot as usize) / 5;
                    let def_t = 1 - off_t;
                    let off_r =
                        self.state.team_states[off_t].active_lineup_slots[(f_slot as usize) % 5];
                    let opp_cand = candidates
                        .iter()
                        .find(|c| (c.0 as usize) / 5 == def_t)
                        .copied();
                    let opp_r = opp_cand.map_or_else(
                        || self.last_active_roster(def_t),
                        |c| self.state.team_states[def_t].active_lineup_slots[(c.0 as usize) % 5],
                    );
                    let f_side = if off_t == 0 {
                        CommandSide::Home
                    } else {
                        CommandSide::Away
                    };
                    let restart_sc = if f_side.opponent() == prior_offense && from_rim_or_ft {
                        compute_shot_clock_reset(
                            ShotClockScenario::ScrambleFoulOrOobKeepFrontcourt,
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        )
                    } else {
                        compute_shot_clock_reset(
                            ShotClockScenario::LiveStealOrDefRebound,
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        )
                    };
                    self.state.oob_spot_xy = [bx, by];
                    self.state.oob_is_endline = false;
                    let rid = self.state.next_ruling_id;
                    self.state.next_ruling_id += 1;
                    let call = RuleCallSnapshot {
                        rule_code: RuleCode::FOUL_LOOSE_BALL,
                        offending_side: f_side,
                        offender_roster_idx: off_r,
                        victim_roster_idx: Some(opp_r),
                        ball_in_frontcourt_at_call: true,
                        interruption_spot: InboundSpot::NearestToInterruption,
                        stoppage_sideline_side: CourtSideLine::from_y_m(by),
                        restart_shot_clock_ds: restart_sc,
                        foul_category: 0,
                        ..RuleCallSnapshot::default()
                    };
                    self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                    return Ok(());
                }
            }
        }

        let from_loose_pass = matches!(origin, ScrambleOrigin::FromLoosePass { .. });
        let u_tip = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            0xFF,
            RngPurpose::ReboundBounce,
        )?;
        if u_tip < self.tunables.resolution.rebound_tip_continue_prob
            && self.state.scramble_ticks < 9
            && bz > 1.35
        {
            if waiting_for_first_ft_touch {
                self.start_free_throw_rebound_game_clock();
            }
            if fiba_airball_control_pending {
                self.trigger_shot_clock_violation();
                return Ok(());
            }
            let tip_slot = candidates
                .iter()
                .min_by(|a, b| a.3.partial_cmp(&b.3).unwrap_or(core::cmp::Ordering::Equal))
                .map(|c| c.0)
                .unwrap_or(candidates[0].0);
            let tip_team = (tip_slot as usize) / 5;
            let tip_r =
                self.state.team_states[tip_team].active_lineup_slots[(tip_slot as usize) % 5];
            if tip_r != ROSTER_IDX_NONE {
                let (tx, ty, tz, t_oob_pending) = {
                    let tp = &self.state.players[tip_r as usize];
                    (tp.x_m, tp.y_m, tp.z_m, tp.oob_reentry_pending)
                };
                if t_oob_pending || (tz <= 0.02 && self.geom.is_out_of_bounds(tx, ty)) {
                    self.state.ball.last_touched_by_slot = Some(tip_slot);
                    self.trigger_oob_violation(
                        tx,
                        ty,
                        Some(tip_slot),
                        prior_offense,
                        from_rim_or_ft,
                        false,
                    );
                    return Ok(());
                }
                if !from_loose_pass {
                    let tp = &mut self.state.players[tip_r as usize];
                    if tp.z_m <= 0.01 {
                        tp.vz_m_s = 2.5;
                    }
                    tp.action_state = PlayerActionState::ReboundJump;
                    tp.action_timer_ds = 5;
                }
            }
            self.state.ball.last_touched_by_slot = Some(tip_slot);
            self.state.ball.velocity_m_s[2] = 2.15;
            self.state.ball.velocity_m_s[0] *= 0.55;
            self.state.ball.velocity_m_s[1] += (u_tip - 0.15) * 1.4;
            return Ok(());
        }

        if let Some((win_slot, _)) = select_rebound_winner(
            candidates,
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
        )? {
            let win_team_idx = (win_slot as usize) / 5;
            let win_side = if win_team_idx == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            };
            let is_off = win_side == prior_offense;
            if waiting_for_first_ft_touch {
                self.start_free_throw_rebound_game_clock();
            }
            if fiba_airball_control_pending && is_off {
                self.trigger_shot_clock_violation();
                return Ok(());
            }
            let win_r =
                self.state.team_states[win_team_idx].active_lineup_slots[(win_slot as usize) % 5];
            let win_attack_dir = crate::rules::attack_direction(self.state.quarter, win_team_idx);
            let (wx, wy, wz) = {
                let wp = &self.state.players[win_r as usize];
                (wp.x_m, wp.y_m, wp.z_m)
            };

            // Grounded OOB rebounder OR airborne player who jumped from OOB without
            // re-establishing in-bounds (`oob_reentry_pending`) triggers immediate VIO_OOB!
            if self.state.players[win_r as usize].oob_reentry_pending
                || (wz <= 0.02 && self.geom.is_out_of_bounds(wx, wy))
            {
                self.state.ball.last_touched_by_slot = Some(win_slot);
                self.trigger_oob_violation(
                    wx,
                    wy,
                    Some(win_slot),
                    prior_offense,
                    from_rim_or_ft,
                    false,
                );
                return Ok(());
            }

            // Physically grounded sideline/baseline save: when a legally in-bounds player reaches
            // a loose rebound at max stretch or while carrying high outward momentum near the line,
            // deflect/save it back into the court interior instead of carrying it OOB.
            if near_boundary_threat && !fiba_airball_control_pending {
                let (wvx, wvy) = {
                    let wp = &self.state.players[win_r as usize];
                    (wp.vx_m_s, wp.vy_m_s)
                };
                let win_d2 = libm::hypot(wx - bx, wy - by);
                let player_endline_clear = self.geom.half_length_m - libm::fabs(wx);
                let player_sideline_clear = self.geom.half_width_m - libm::fabs(wy);
                let player_outward_spd = (if player_endline_clear <= 0.90 {
                    (wx.signum() * wvx).max(0.0)
                } else {
                    0.0
                })
                .max(if player_sideline_clear <= 0.90 {
                    (wy.signum() * wvy).max(0.0)
                } else {
                    0.0
                });
                let ball_already_past_line = self.geom.is_out_of_bounds(bx, by);
                let must_save_tip = ball_already_past_line
                    || (win_d2 > reach_lim * 0.78 && player_outward_spd > 1.5)
                    || (player_outward_spd > 2.4
                        && player_endline_clear.min(player_sideline_clear) <= 0.65);
                if must_save_tip {
                    self.execute_boundary_save_inbounds(
                        win_slot,
                        win_r,
                        bx,
                        by,
                        dist_endline,
                        dist_sideline,
                        waiting_for_first_ft_touch,
                    );
                    return Ok(());
                }
                // Clean in-bounds boundary secure: plant feet and decelerate outward momentum.
                let wp = &mut self.state.players[win_r as usize];
                if player_endline_clear <= 1.10 && wx.signum() * wp.vx_m_s > 0.0 {
                    wp.vx_m_s *= 0.25;
                }
                if player_sideline_clear <= 1.10 && wy.signum() * wp.vy_m_s > 0.0 {
                    wp.vy_m_s *= 0.25;
                }
            }

            let loose_pass_offender = origin.passer_roster_idx().unwrap_or(0xFF);

            let scenario = if is_off && from_loose_pass {
                // A loose pass recovery is not a rebound: keep the current clock.
                ShotClockScenario::OffReboundNoRimAirballOrBlock
            } else if is_off {
                match origin {
                    ScrambleOrigin::FromNoRimMissOrBlock { .. } => {
                        ShotClockScenario::OffReboundNoRimAirballOrBlock
                    }
                    _ => ShotClockScenario::OffReboundAfterRimOrFtMiss,
                }
            } else {
                ShotClockScenario::LiveStealOrDefRebound
            };

            let new_sc = compute_shot_clock_reset(
                scenario,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            );

            // Check NBA Rule 7 §II-III: airball defense recovery after 24s expired
            if !is_off
                && matches!(origin, ScrambleOrigin::FromNoRimMissOrBlock { .. })
                && shot_clock_expired
                && !self
                    .ruleset
                    .clocks
                    .shot_clock_airball_defense_control_continues
            {
                self.trigger_shot_clock_violation();
                return Ok(());
            }

            if !is_off || !from_loose_pass {
                let gc_ds = self.state.game_clock_ds;
                set_clocks_exact_ds(&mut self.state, gc_ds, new_sc);
                self.state.shot_clock_running = new_sc.is_some();
            }
            self.state.possession_side = Some(win_side);
            if !is_off {
                self.record_defense_possession_outcome(win_team_idx, 1 - win_team_idx, 0);
                self.reset_possession_epoch();
                if from_loose_pass {
                    self.start_offensive_possession(win_team_idx, false, true);
                }
            } else {
                self.state.play_phase_idx[win_team_idx] = 0;
                self.state.play_phase_elapsed_ds[win_team_idx] = 0;
                if from_loose_pass {
                    self.intent.play_status[win_team_idx] = crate::intent_state::PlayStatus::Broken;
                    self.intent.follow_play_carry[win_team_idx] = None;
                } else {
                    self.intent.play_status[win_team_idx] =
                        crate::intent_state::PlayStatus::Forming;
                }
                self.intent.pre_catch_scan[win_team_idx] = None;
                self.state.play_screen_contact_ds[win_team_idx] = 0;
                self.state.transition_window_ds[win_team_idx] = 0;
                self.state.ball.last_passer_roster_idx = None;
            }
            self.state.game_phase = GamePhase::LiveBall;
            self.state.ball.ball_state = BallState::Held;
            self.state.ball.owner_slot = Some(win_slot);
            self.state.ball.last_touched_by_slot = Some(win_slot);
            self.state.ball.last_team_control_side = Some(win_side);
            {
                let wp = &mut self.state.players[win_r as usize];
                let made_aerial_rebound = !from_loose_pass && (wp.z_m > 0.02 || wp.vz_m_s > 0.0);
                wp.action_state = if made_aerial_rebound {
                    PlayerActionState::ReboundJump
                } else {
                    PlayerActionState::Catch
                };
                wp.action_timer_ds = 5;
                wp.feet_set_ticks = 0;
                wp.dribbles_since_catch = 0;
                wp.dribble_cycle_ds = 0;
                wp.dribble_hand = 0;
                wp.dribble_switch_ticks = 0;
                wp.caught_ball_inside_ldb = self.geom.is_in_ldb(wx, wy, win_attack_dir);
                wp.footwork = footwork_for_catch(
                    wp.z_m > 0.02 || wp.vz_m_s > 0.0,
                    self.state.sim_tick,
                    self.state.game_clock_ds,
                );
            };
            self.state.scramble_ticks = 0;
            // 捕获瞬间保留球的连续物理位置；下一拍持球手部同步再跟随球员身体。
            self.state.ball.position_m = [bx, by, bz];
            self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
            self.state.ball_in_frontcourt =
                self.player_control_is_in_frontcourt(win_team_idx, win_r, bx);
            self.state.backcourt_8s_timer_ds = 0;
            self.state.scramble_origin = None;
            if from_loose_pass {
                // Temporary bad-pass attribution must not leak into assist attribution.
                self.state.ball.last_passer_roster_idx = None;
            }
            self.refresh_live_ball_03s_restriction(matches!(
                origin,
                ScrambleOrigin::FromFreeThrowMiss { .. }
            ));
            // A defensive board starts a new offense only after live control is committed.
            if !is_off && !from_loose_pass {
                self.start_offensive_possession(win_team_idx, false, true);
            }
            // 前场篮板（OREB）与进攻方捡回失误球不走 reset_harnesses_for_new_possession，必须显式唤醒全员重评
            self.interrupt_harnesses_on_world_event(if is_off {
                crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
            } else {
                crate::engine::l3_cognition::harness::abort_flags::POSSESSION_CHANGED
                    | crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
            });

            let sc_wire = match (is_off, origin) {
                (true, ScrambleOrigin::FromNoRimMissOrBlock { .. })
                | (true, ScrambleOrigin::FromLoosePass { .. }) => 0xFFFE,
                _ => encode_shot_clock_opt(self.state.shot_clock_ds),
            };
            let no_rebound_stat = from_loose_pass;
            let loose_pass_defensive_recovery = !is_off && from_loose_pass;

            if loose_pass_defensive_recovery {
                self.push_event(GameRecordEventPayload::TurnoverCommitted {
                    offender_roster_idx: loose_pass_offender,
                    team_side: prior_off_idx as u8,
                    turnover_rule_code: RuleCode::NONE as u16,
                    stealer_roster_idx: 0xFF,
                    is_live_steal: 0,
                });
            } else if !no_rebound_stat {
                self.push_event(GameRecordEventPayload::ReboundSecured {
                    rebounder_roster_idx: win_r,
                    rebound_team: win_team_idx as u8,
                    is_offensive: if is_off { 1 } else { 0 },
                    is_deadball_team_reb: 0,
                    scramble_origin: origin.tag(),
                    new_shot_clock_ds: sc_wire,
                });
            }

            if is_off {
                // 同一回合内重新拿到控制（进攻篮板、救回散球）不是新的回合：不发
                // PossessionEstablished（ISS-013），新的进攻计时由 ReboundSecured 携带。
                // 若救回者正是传球的接球目标，记为险些失手的传球完成。
                if from_loose_pass
                    && self.intent.loose_pass_target == Some(win_r)
                    && loose_pass_offender != win_r
                {
                    self.push_event(GameRecordEventPayload::PassCompleted {
                        passer_roster_idx: loose_pass_offender,
                        catcher_roster_idx: win_r,
                        bobbled_recovered: 1,
                    });
                }
            } else {
                self.push_event(GameRecordEventPayload::PossessionEstablished {
                    possession_id: self.state.possession_id,
                    side: win_team_idx as u8,
                    handler_roster_idx: win_r,
                    trigger_kind: if loose_pass_defensive_recovery { 3 } else { 2 },
                    new_shot_clock_ds: sc_wire,
                });
            }
            self.intent.loose_pass_target = None;
        }
        Ok(())
    }

    /// Inadvertent whistle (Rule 6 §V(a)(8)): play stops with no infraction; the
    /// team in control keeps the ball and its shot clock, a loose ball goes to a
    /// center-circle jump ball (NBA) or the arrow (FIBA) at the commit point.
    pub(in crate::engine) fn inadvertent_whistle_fires(
        &mut self,
    ) -> Result<bool, RngBudgetExceeded> {
        let forced = self.debug_referee_override == Some(RefereeOverride::InadvertentWhistle);
        let u = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            0xFF,
            RngPurpose::RefereeNoise,
        )?;
        if !forced && u >= INADVERTENT_WHISTLE_PROB_PER_LIVE_TICK {
            return Ok(false);
        }
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        self.state.oob_spot_xy = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        self.state.oob_is_endline = false;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::WHISTLE_INADVERTENT,
            offending_side: CommandSide::System,
            offender_roster_idx: ROSTER_IDX_NONE,
            victim_roster_idx: None,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(self.state.ball.position_m[1]),
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
        Ok(true)
    }
}
