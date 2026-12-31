//! L2 实时身体接触与犯规裁决（投篮动作接触、移动掩护、带球撞人/阻挡灰区与假摔）。

use super::contact_rules::{defender_verticality_intrusion, illegal_blocking_intrusion_severity};
use crate::config_ir::AttrIdx;
use crate::engine::{
    attacker_path_direct_to_rim, charge_contact_candidate, charge_contact_is_legal,
    defender_is_vertical_shot_contest, fiba_ncsc_suppresses_charge,
    nba_restricted_area_forbids_charge, player_has_foot_in_restricted_area,
    shooting_motion_foul_probability, ChargeAttacker, ChargeDefender, SimulationEngine,
    FLOPPING_PROB_PER_UNCALLED_CONTACT,
};
use crate::physics::MAX_CONTACT_PAIRS_PER_TICK;
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::rules::{compute_shot_clock_reset, ShotClockScenario};
use crate::RefereeOverride;
use crate::{enums::*, events::*, state::*};

impl SimulationEngine {
    /// 记录一次延后投篮犯规：投篮动作已启动但球尚未离手时，防守人接触投篮人
    /// （NBA Rule 4 §XI / Case Book 51、54；FIBA Art. 15.1.2–15.1.5、OBRI 15-4/15-7）。
    /// 犯规在飞行结算时按命中与否转成 `1` 次或 `2/3` 次罚球，两表在犯规瞬间停止。
    pub(in crate::engine) fn record_deferred_shooting_foul(
        &mut self,
        off_idx: usize,
        shooter_r: u8,
        defender_r: u8,
        shooter_xy: (f64, f64),
    ) {
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_SHOOTING,
            offending_side: def_side,
            offender_roster_idx: defender_r,
            victim_roster_idx: Some(shooter_r),
            points_if_made: 0,
            ft_count: 0,
            is_shooting_foul: true,
            in_shooting_motion_before_whistle: true,
            foul_occurred_after_shooting_motion_started: true,
            whistle_after_shooting_motion_started: true,
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            interruption_spot: InboundSpot::FrontcourtSideline28ft,
            stoppage_sideline_side: CourtSideLine::from_y_m(shooter_xy.1),
            restart_shot_clock_ds: Some(self.ruleset.clocks.reset_shot_clock_ds),
            foul_category: 0,
            ..RuleCallSnapshot::default()
        };
        let Some(mut pending) = self.state.ball.pending_release else {
            return;
        };
        if pending.deferred_foul.is_some() {
            return;
        }
        pending.deferred_foul = Some(DeferredShotFoul {
            call,
            whistle_tick: self.state.sim_tick,
            whistle_game_clock_ds: self.state.game_clock_ds,
        });
        self.state.ball.pending_release = Some(pending);
        // 鸣哨即停表：两表在犯规瞬间停止，罚球数于投篮终结时确定。
        self.state.game_clock_running = false;
        self.state.shot_clock_running = false;
    }

    /// Flopping: body contact on the ball handler that drew no call (reached only
    /// after every contact-foul roll declined) is sold as a foul; the handler's
    /// team is assessed a technical foul (one free throw, no personal foul,
    /// possession unchanged).
    pub(in crate::engine) fn flopping_fires(
        &mut self,
        contact_pairs: &[(u8, u8)],
    ) -> Result<bool, RngBudgetExceeded> {
        let Some(handler_slot) = self.state.ball.owner_slot else {
            return Ok(false);
        };
        let marginal_contact = contact_pairs
            .iter()
            .any(|&(a, b)| a == handler_slot || b == handler_slot);
        if !marginal_contact {
            return Ok(false);
        }
        let forced = self.debug_referee_override == Some(RefereeOverride::Flopping);
        let u = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            0x0F,
            RngPurpose::RefereeNoise,
        )?;
        if !forced && u >= FLOPPING_PROB_PER_UNCALLED_CONTACT {
            return Ok(false);
        }
        let handler_r = self.state.team_states[usize::from(handler_slot) / 5].active_lineup_slots
            [usize::from(handler_slot) % 5];
        if handler_r == ROSTER_IDX_NONE {
            return Ok(false);
        }
        let rid = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        self.state.oob_spot_xy = [self.state.ball.position_m[0], self.state.ball.position_m[1]];
        self.state.oob_is_endline = false;
        let call = RuleCallSnapshot {
            rule_code: RuleCode::FOUL_TECH_FLOPPING,
            offending_side: if usize::from(handler_slot) / 5 == 0 {
                CommandSide::Home
            } else {
                CommandSide::Away
            },
            offender_roster_idx: handler_r,
            victim_roster_idx: None,
            ft_count: 1,
            interruption_spot: InboundSpot::NearestToInterruption,
            stoppage_sideline_side: CourtSideLine::from_y_m(self.state.ball.position_m[1]),
            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
            ..RuleCallSnapshot::default()
        };
        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
        Ok(true)
    }

    pub(in crate::engine) fn evaluate_live_contact_fouls(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        contact_pairs: &[(u8, u8)],
    ) -> Result<bool, RngBudgetExceeded> {
        if contact_pairs.is_empty() {
            return Ok(false);
        }
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let owner_slot_opt = self.state.ball.owner_slot;
        let is_nba = self.ruleset.fouls.goaltend_mode == 0;

        // Sort contact pairs deterministically in a fixed-capacity scratch array.
        let mut sorted = [(u8::MAX, u8::MAX, u8::MAX); MAX_CONTACT_PAIRS_PER_TICK];
        let mut sorted_len = 0usize;
        for &(sa, sb) in contact_pairs {
            let ta = usize::from(sa) / 5;
            let tb = usize::from(sb) / 5;
            if ta == tb {
                continue;
            }
            let (off_s, def_s) = if ta == off_idx { (sa, sb) } else { (sb, sa) };
            let dr = self.state.team_states[def_idx].active_lineup_slots[usize::from(def_s % 5)];
            if dr == ROSTER_IDX_NONE {
                continue;
            }
            let d_rank = (dr as usize).saturating_sub(def_idx * 15);
            if sorted_len >= MAX_CONTACT_PAIRS_PER_TICK {
                break;
            }
            let d_cid = canonical_actor_id(self.canonical_team_ids[def_idx], d_rank);
            sorted[sorted_len] = (off_s, def_s, d_cid);
            sorted_len += 1;
        }
        sorted[..sorted_len].sort_unstable_by_key(|x| x.2);

        for &(off_s, def_s, d_cid) in &sorted[..sorted_len] {
            let off_s = usize::from(off_s);
            let def_s = usize::from(def_s);
            let or_idx = self.state.team_states[off_idx].active_lineup_slots[off_s % 5];
            let dr_idx = self.state.team_states[def_idx].active_lineup_slots[def_s % 5];
            if or_idx == ROSTER_IDX_NONE || dr_idx == ROSTER_IDX_NONE {
                continue;
            }
            let op = self.state.players[or_idx as usize];
            let dp = self.state.players[dr_idx as usize];
            let o_spd = libm::hypot(op.vx_m_s, op.vy_m_s);

            // 投篮动作已启动（NBA Rule 4 §XI / FIBA Art. 15.1.2–15.1.3）：此后防守人接触投篮人
            // 一律按投篮犯规处理，并让该次投篮延续至飞行结算（OBRI 15-4/15-7：罚球数与命中与否
            // 在投篮终结时确定）。仅当防守人已建立合法防守位置（构成进攻撞人）时仍按撞人处理。
            // `GroundPrep` 不单凭 `pending_release` 转为投篮犯规；`AirRise` 与历史无 `SHL1`
            // 前摇检查点（`ShotPhase::None`）沿用既有投篮动作判罚语义。
            let shooting_motion_started = self.player_has_pending_shot(or_idx)
                && self.state.shot_lifecycle.phase != ShotPhase::GroundPrep;
            if owner_slot_opt == Some(off_s as u8) && shooting_motion_started {
                let has_lgp = dp
                    .lgp_established_tick
                    .is_some_and(|t| self.state.sim_tick.saturating_sub(t) >= 2);
                let charge_legal_position = has_lgp
                    && charge_contact_is_legal(
                        ChargeAttacker {
                            xy: (op.x_m, op.y_m),
                            velocity: (op.vx_m_s, op.vy_m_s),
                            jump_tick: op.footwork.jump_tick,
                        },
                        ChargeDefender {
                            xy: (dp.x_m, dp.y_m),
                            velocity: (dp.vx_m_s, dp.vy_m_s),
                            facing_rad: dp.facing_rad,
                            lgp_established_tick: dp.lgp_established_tick,
                        },
                        self.state.sim_tick,
                    );
                if !charge_legal_position {
                    let already_called = self
                        .state
                        .ball
                        .pending_release
                        .is_some_and(|pending| pending.deferred_foul.is_some());
                    if !already_called {
                        let o_rank = (or_idx as usize).saturating_sub(off_idx * 15);
                        let d_rank = (dr_idx as usize).saturating_sub(def_idx * 15);
                        let draw_foul = self.teams[off_idx]
                            .players
                            .get(o_rank)
                            .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::DrawFoul]));
                        let def_interior = self.teams[def_idx]
                            .players
                            .get(d_rank)
                            .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::InteriorDefense]));
                        let contact_dist = libm::hypot(op.x_m - dp.x_m, op.y_m - dp.y_m);
                        let rim_xy = self.geom.rim_xy(attack_dir);
                        let o_dist_rim = libm::hypot(op.x_m - rim_xy.0, op.y_m - rim_xy.1);
                        let def_closing_v = if contact_dist > 1.0e-4 {
                            (dp.vx_m_s * (op.x_m - dp.x_m) + dp.vy_m_s * (op.y_m - dp.y_m))
                                / contact_dist
                        } else {
                            0.0
                        };
                        // 落实垂直起跳原则（Verticality）：合法垂直起跳/正面站立干扰不判投篮犯规，
                        // 仅在出手上升阶段发生手臂/躯干非法侵占圆柱体时按侵占强度吹罚。
                        let vert_intrusion = defender_verticality_intrusion(
                            (op.x_m, op.y_m),
                            (dp.x_m, dp.y_m),
                            (dp.vx_m_s, dp.vy_m_s),
                            dp.z_m,
                            dp.vz_m_s,
                            dp.action_state,
                        );
                        let windup_scale = if vert_intrusion <= 0.0 {
                            0.0
                        } else if o_dist_rim <= 3.6 {
                            (0.36 + (def_closing_v - 0.7).clamp(0.0, 2.5) * 0.18) * vert_intrusion
                        } else if contact_dist < 0.92 {
                            (0.14 + (def_closing_v - 1.2).clamp(0.0, 2.5) * 0.12) * vert_intrusion
                        } else {
                            0.0
                        };
                        let p_shoot_foul = (shooting_motion_foul_probability(
                            self.tunables.referee.shooting_foul_contact_base,
                            draw_foul,
                            def_interior,
                            contact_dist,
                        ) * windup_scale)
                            .clamp(0.0, 0.30);
                        if p_shoot_foul > 0.0 {
                            let u = sample_u53_checked(
                                self.philox_key,
                                self.state.possession_id,
                                self.state.possession_tick,
                                &mut self.state.rng_sample_counters.0,
                                d_cid,
                                RngPurpose::ContactAndFoulRoll,
                            )?;
                            let has_custom_ref = self.decision_router.has_custom_referee_provider();
                            let should_invoke_ref = self.decision_router.should_invoke(
                                Self::policy_side(def_idx),
                                crate::decision::DecisionKind::RefereeCall,
                            );
                            let in_gray_zone = has_custom_ref
                                || (should_invoke_ref
                                    && p_shoot_foul > 0.04
                                    && u >= p_shoot_foul * 0.65
                                    && u <= p_shoot_foul * 1.35);
                            let call_shoot_foul = if in_gray_zone {
                                let view_conf =
                                    self.compute_referee_view_confidence(op.x_m, op.y_m);
                                let intensity = (p_shoot_foul / 0.35).clamp(0.15, 0.95);
                                let gz_ev = super::referee_decision::GrayZoneContactEvent::new(
                                    self.state.sim_tick,
                                    &self.referee_profile,
                                    super::referee_decision::GrayZoneKind::ShootingContact,
                                    or_idx,
                                    dr_idx,
                                    intensity,
                                    view_conf,
                                    def_idx,
                                );
                                let verdict = self.adjudicate_gray_zone(&gz_ev);
                                if has_custom_ref {
                                    verdict == super::referee_decision::RefereeVerdict::ShootingFoul
                                } else {
                                    u < p_shoot_foul
                                }
                            } else {
                                u < p_shoot_foul
                            };
                            if call_shoot_foul {
                                self.record_deferred_shooting_foul(
                                    off_idx,
                                    or_idx,
                                    dr_idx,
                                    (op.x_m, op.y_m),
                                );
                            }
                        }
                    }
                    // 投篮动作已启动且防守人未建立合法防守位置：不再判阻挡，
                    // 命中与否在投篮终结时确定（OBRI 15-4/15-7）。
                    continue;
                }
                // 防守人已建立合法防守位置：仍按进攻撞人 / 阻挡分支处理。
            }

            // 1. Illegal moving screen (`SetScreen` while still moving > SCREEN_PLANTED_MAX_SPEED_M_S)
            let screen_max_spd = crate::engine::l1_physics::screens::SCREEN_PLANTED_MAX_SPEED_M_S;
            if op.action_state == PlayerActionState::SetScreen
                && (o_spd > screen_max_spd || self.moving_screen_attempt[off_s])
            {
                let o_rank = (or_idx as usize).saturating_sub(off_idx * 15);
                let scr_attr = self.teams[off_idx]
                    .players
                    .get(o_rank)
                    .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::ScreenSetting]));
                // 规则约束（NBA Rule 12B §III）：掩护人移动超合法静立阈值发生身体碰撞须按超速与撞击强度吹罚移动掩护
                let excess_spd = (o_spd - screen_max_spd).max(0.0);
                let impact_spd = libm::hypot(op.vx_m_s - dp.vx_m_s, op.vy_m_s - dp.vy_m_s);
                let speed_factor = (0.03 + excess_spd * 0.22 + (impact_spd - 1.2).max(0.0) * 0.06)
                    .clamp(0.03, 0.72);
                let skill_scale = (1.28 - scr_attr / 99.0 * 0.45).clamp(0.75, 1.25);
                let p_ill = (speed_factor * skill_scale).clamp(0.025, 0.78);
                let u = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    d_cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                let forced = self.debug_referee_override == Some(RefereeOverride::MovingScreen);
                let has_custom_ref = self.decision_router.has_custom_referee_provider();
                let should_invoke_ref = self.decision_router.should_invoke(
                    Self::policy_side(off_idx),
                    crate::decision::DecisionKind::RefereeCall,
                );
                let screen_gray_zone = !forced
                    && (has_custom_ref
                        || (should_invoke_ref && u >= p_ill * 0.65 && u <= p_ill * 1.35));
                let call_illegal_screen = if forced {
                    true
                } else if screen_gray_zone {
                    let view_conf = self.compute_referee_view_confidence(op.x_m, op.y_m);
                    let intensity = ((o_spd - 0.5) / 1.5).clamp(0.2, 0.95);
                    let gz_ev = super::referee_decision::GrayZoneContactEvent::new(
                        self.state.sim_tick,
                        &self.referee_profile,
                        super::referee_decision::GrayZoneKind::MovingScreen,
                        or_idx,
                        dr_idx,
                        intensity,
                        view_conf,
                        off_idx,
                    );
                    let verdict = self.adjudicate_gray_zone(&gz_ev);
                    if has_custom_ref {
                        verdict == super::referee_decision::RefereeVerdict::IllegalScreen
                    } else {
                        u < p_ill
                    }
                } else {
                    u < p_ill
                };
                if call_illegal_screen {
                    if forced {
                        self.debug_referee_override = None;
                    }
                    self.record_defense_possession_outcome(def_idx, off_idx, 0);
                    self.push_event(GameRecordEventPayload::TurnoverCommitted {
                        offender_roster_idx: or_idx,
                        team_side: off_idx as u8,
                        turnover_rule_code: RuleCode::FOUL_ILLEGAL_SCREEN as u16,
                        stealer_roster_idx: 0xFF,
                        is_live_steal: 0,
                    });
                    self.state.oob_spot_xy = [op.x_m, op.y_m];
                    self.state.oob_is_endline = false;
                    let rid = self.state.next_ruling_id;
                    self.state.next_ruling_id += 1;
                    let call = RuleCallSnapshot {
                        rule_code: RuleCode::FOUL_ILLEGAL_SCREEN,
                        offending_side: off_side,
                        offender_roster_idx: or_idx,
                        victim_roster_idx: Some(dr_idx),
                        ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                        interruption_spot: InboundSpot::NearestToInterruption,
                        stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                        restart_shot_clock_ds: compute_shot_clock_reset(
                            if (op.x_m * (-attack_dir)) > 0.0 {
                                ShotClockScenario::TurnoverOpponentToOwnFrontcourt
                            } else {
                                ShotClockScenario::TurnoverOpponentToOwnBackcourt
                            },
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        ),
                        foul_category: 0,
                        ..RuleCallSnapshot::default()
                    };
                    self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                    return Ok(true);
                }
            }

            // 2. Drive contact: LGP Charge vs Blocking Foul (respecting NBA RA/LDB & FIBA NCSC)
            if owner_slot_opt == Some(off_s as u8)
                && charge_contact_candidate(op.action_state, o_spd, op.z_m, op.vz_m_s)
            {
                let has_lgp = dp
                    .lgp_established_tick
                    .is_some_and(|t| self.state.sim_tick.saturating_sub(t) >= 2);
                let charge_legal_position = has_lgp
                    && charge_contact_is_legal(
                        ChargeAttacker {
                            xy: (op.x_m, op.y_m),
                            velocity: (op.vx_m_s, op.vy_m_s),
                            jump_tick: op.footwork.jump_tick,
                        },
                        ChargeDefender {
                            xy: (dp.x_m, dp.y_m),
                            velocity: (dp.vx_m_s, dp.vy_m_s),
                            facing_rad: dp.facing_rad,
                            lgp_established_tick: dp.lgp_established_tick,
                        },
                        self.state.sim_tick,
                    );
                let defender_rank = usize::from(dr_idx) % 15;
                let defender_radius = self.teams[def_idx].players[defender_rank]
                    .physical
                    .collision_radius_m();
                // The NBA arc test uses foot/cylinder geometry in either state; FIBA NCSC
                // separately requires grounded contact with the marked semi-circle.
                let defender_projected_foot_in_ra = player_has_foot_in_restricted_area(
                    &self.geom,
                    (dp.x_m, dp.y_m),
                    dp.facing_rad,
                    defender_radius * 0.8,
                    attack_dir,
                );
                let defender_foot_in_contact =
                    defender_projected_foot_in_ra && dp.z_m <= 0.02 && dp.vz_m_s <= 0.0;
                let attacker_airborne = op.z_m > 0.02 || op.vz_m_s > 0.05;
                let attacker_shooting_or_passing = matches!(
                    op.action_state,
                    PlayerActionState::ShootJumper
                        | PlayerActionState::Layup
                        | PlayerActionState::Dunk
                        | PlayerActionState::Pass
                );
                let is_primary_defender =
                    usize::from(self.state.defense_plans[def_idx].matchups()[def_s % 5])
                        == off_s % 5;
                let defender_had_legal_guard_before_jump =
                    dp.lgp_established_tick.is_some_and(|lgp_tick| {
                        op.footwork
                            .jump_tick
                            .is_none_or(|jump_tick| lgp_tick < jump_tick)
                    });
                let defender_vertical_shot_contest = defender_is_vertical_shot_contest(
                    attacker_airborne,
                    attacker_shooting_or_passing,
                    dp.z_m > 0.02 || dp.vz_m_s > 0.05,
                    dp.action_state,
                    libm::hypot(dp.vx_m_s, dp.vy_m_s),
                    defender_had_legal_guard_before_jump,
                );
                let nba_ra_forbids_charge = is_nba
                    && nba_restricted_area_forbids_charge(
                        is_primary_defender,
                        defender_projected_foot_in_ra,
                        op.caught_ball_inside_ldb,
                        attacker_path_direct_to_rim(
                            (op.x_m, op.y_m),
                            (op.vx_m_s, op.vy_m_s),
                            self.geom.rim_xy(attack_dir),
                        ),
                    );
                let to_rim = (
                    self.geom.rim_xy(attack_dir).0 - op.x_m,
                    self.geom.rim_xy(attack_dir).1 - op.y_m,
                );
                let attacker_speed = libm::hypot(op.vx_m_s, op.vy_m_s);
                let rim_distance = libm::hypot(to_rim.0, to_rim.1);
                let attacking_into_ncsc =
                    self.geom.is_in_restricted_area(op.x_m, op.y_m, attack_dir)
                        && attacker_speed > 0.5
                        && rim_distance > 1.0e-6
                        && (op.vx_m_s * to_rim.0 + op.vy_m_s * to_rim.1)
                            / (attacker_speed * rim_distance)
                            > 0.0;
                let fiba_ncsc_suppresses_charge = !is_nba
                    && fiba_ncsc_suppresses_charge(
                        defender_foot_in_contact,
                        owner_slot_opt == Some(off_s as u8),
                        attacker_airborne,
                        attacker_shooting_or_passing,
                        attacking_into_ncsc,
                    );
                let restricted_area_blocks_charge =
                    nba_ra_forbids_charge || fiba_ncsc_suppresses_charge;
                let play_on_vertical_or_ncsc = (fiba_ncsc_suppresses_charge
                    && charge_legal_position)
                    || (nba_ra_forbids_charge && defender_vertical_shot_contest);
                if charge_legal_position && !restricted_area_blocks_charge {
                    let u = sample_u53_checked(
                        self.philox_key,
                        self.state.possession_id,
                        self.state.possession_tick,
                        &mut self.state.rng_sample_counters.0,
                        d_cid,
                        RngPurpose::ContactAndFoulRoll,
                    )?;
                    let p_charge =
                        (self.tunables.referee.charge_block_contact_scale * 0.157).clamp(0.0, 1.0);
                    let has_custom_ref = self.decision_router.has_custom_referee_provider();
                    let should_invoke_ref = self.decision_router.should_invoke(
                        Self::policy_side(off_idx),
                        crate::decision::DecisionKind::RefereeCall,
                    );
                    let in_charge_gray_zone = has_custom_ref
                        || (should_invoke_ref
                            && p_charge > 0.03
                            && u >= p_charge * 0.55
                            && u <= p_charge * 1.45);
                    let call_charge = if in_charge_gray_zone {
                        let contact_xy = [(op.x_m + dp.x_m) * 0.5, (op.y_m + dp.y_m) * 0.5];
                        let view_conf =
                            self.compute_referee_view_confidence(contact_xy[0], contact_xy[1]);
                        let intensity = (p_charge / 0.22).clamp(0.20, 0.95);
                        let gz_ev = super::referee_decision::GrayZoneContactEvent::new(
                            self.state.sim_tick,
                            &self.referee_profile,
                            super::referee_decision::GrayZoneKind::BlockOrCharge,
                            or_idx,
                            dr_idx,
                            intensity,
                            view_conf,
                            off_idx,
                        );
                        let verdict = self.adjudicate_gray_zone(&gz_ev);
                        if has_custom_ref {
                            verdict == super::referee_decision::RefereeVerdict::ChargeFoul
                        } else {
                            u < p_charge
                        }
                    } else {
                        u < p_charge
                    };
                    if call_charge {
                        self.record_defense_possession_outcome(def_idx, off_idx, 0);
                        self.push_event(GameRecordEventPayload::TurnoverCommitted {
                            offender_roster_idx: or_idx,
                            team_side: off_idx as u8,
                            turnover_rule_code: RuleCode::FOUL_CHARGE as u16,
                            stealer_roster_idx: 0xFF,
                            is_live_steal: 0,
                        });
                        self.state.oob_spot_xy = [op.x_m, op.y_m];
                        self.state.oob_is_endline = false;
                        let rid = self.state.next_ruling_id;
                        self.state.next_ruling_id += 1;
                        let call = RuleCallSnapshot {
                            rule_code: RuleCode::FOUL_CHARGE,
                            offending_side: off_side,
                            offender_roster_idx: or_idx,
                            victim_roster_idx: Some(dr_idx),
                            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                            interruption_spot: InboundSpot::NearestToInterruption,
                            stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                            restart_shot_clock_ds: compute_shot_clock_reset(
                                if (op.x_m * (-attack_dir)) > 0.0 {
                                    ShotClockScenario::TurnoverOpponentToOwnFrontcourt
                                } else {
                                    ShotClockScenario::TurnoverOpponentToOwnBackcourt
                                },
                                self.state.shot_clock_ds,
                                self.state.game_clock_ds,
                                &self.ruleset,
                            ),
                            foul_category: 0,
                            ..RuleCallSnapshot::default()
                        };
                        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                        return Ok(true);
                    }
                } else if play_on_vertical_or_ncsc {
                    // NBA verticality and FIBA Art. 33.10 suppress the charge outcome only
                    // when the defender has maintained a legal guarding position; legal defense
                    // is not automatically a block either.
                    continue;
                } else if !charge_legal_position || nba_ra_forbids_charge {
                    let has_custom_ref = self.decision_router.has_custom_referee_provider();
                    let raw_block_intrusion = illegal_blocking_intrusion_severity(
                        ChargeAttacker {
                            xy: (op.x_m, op.y_m),
                            velocity: (op.vx_m_s, op.vy_m_s),
                            jump_tick: op.footwork.jump_tick,
                        },
                        ChargeDefender {
                            xy: (dp.x_m, dp.y_m),
                            velocity: (dp.vx_m_s, dp.vy_m_s),
                            facing_rad: dp.facing_rad,
                            lgp_established_tick: dp.lgp_established_tick,
                        },
                    );
                    // NBA 合理冲撞区内非垂直协防切入仍构成非法阻挡，而正常横移跟防躯干接触归类为合法对抗/降速吸收
                    let block_intrusion = if nba_ra_forbids_charge && !defender_vertical_shot_contest {
                        raw_block_intrusion.max(0.45)
                    } else {
                        raw_block_intrusion
                    };
                    if block_intrusion <= 0.0 && !has_custom_ref {
                        continue;
                    }
                    let o_rank = (or_idx as usize).saturating_sub(off_idx * 15);
                    let draw_foul = self.teams[off_idx]
                        .players
                        .get(o_rank)
                        .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::DrawFoul]));
                    let fatigue = player_fatigue(&dp, &self.tunables);
                    let p_block = (self.tunables.referee.charge_block_contact_scale
                        * (0.070
                            + 0.140 * block_intrusion
                            + 0.040 * (draw_foul / 99.0)
                            + 0.025 * fatigue))
                        .clamp(0.0, 0.076);
                    let u = sample_u53_checked(
                        self.philox_key,
                        self.state.possession_id,
                        self.state.possession_tick,
                        &mut self.state.rng_sample_counters.0,
                        d_cid,
                        RngPurpose::ContactAndFoulRoll,
                    )?;
                    let should_invoke_ref = self.decision_router.should_invoke(
                        Self::policy_side(def_idx),
                        crate::decision::DecisionKind::RefereeCall,
                    );
                    let in_block_gray_zone = has_custom_ref
                        || (should_invoke_ref
                            && p_block > 0.04
                            && u >= p_block * 0.60
                            && u <= p_block * 1.40);
                    let call_block = if in_block_gray_zone {
                        let contact_xy = [(op.x_m + dp.x_m) * 0.5, (op.y_m + dp.y_m) * 0.5];
                        let view_conf =
                            self.compute_referee_view_confidence(contact_xy[0], contact_xy[1]);
                        let intensity = (p_block / 0.25).clamp(0.20, 0.95);
                        let gz_ev = super::referee_decision::GrayZoneContactEvent::new(
                            self.state.sim_tick,
                            &self.referee_profile,
                            super::referee_decision::GrayZoneKind::BlockOrCharge,
                            or_idx,
                            dr_idx,
                            intensity,
                            view_conf,
                            def_idx,
                        );
                        let verdict = self.adjudicate_gray_zone(&gz_ev);
                        if has_custom_ref {
                            verdict == super::referee_decision::RefereeVerdict::BlockFoul
                        } else {
                            u < p_block
                        }
                    } else {
                        u < p_block
                    };
                    if call_block {
                        let restart_sc = compute_shot_clock_reset(
                            if self.state.ball_in_frontcourt {
                                ShotClockScenario::OffenseFrontcourtNonShotDefFoul
                            } else {
                                ShotClockScenario::OffenseBackcourtRetain {
                                    is_foul_or_kick: true,
                                }
                            },
                            self.state.shot_clock_ds,
                            self.state.game_clock_ds,
                            &self.ruleset,
                        );
                        self.state.oob_spot_xy = [op.x_m, op.y_m];
                        self.state.oob_is_endline = false;
                        let rid = self.state.next_ruling_id;
                        self.state.next_ruling_id += 1;
                        let call = RuleCallSnapshot {
                            rule_code: RuleCode::FOUL_BLOCKING,
                            offending_side: def_side,
                            offender_roster_idx: dr_idx,
                            victim_roster_idx: Some(or_idx),
                            ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                            interruption_spot: InboundSpot::NearestToInterruption,
                            stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                            restart_shot_clock_ds: restart_sc,
                            foul_category: 0,
                            ..RuleCallSnapshot::default()
                        };
                        self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                        return Ok(true);
                    }
                }
            } else if owner_slot_opt.is_some()
                && owner_slot_opt != Some(off_s as u8)
                && self.state.ball.shot_ctx.is_none()
                && op.action_state != PlayerActionState::SetScreen
                && op.action_state != PlayerActionState::BoxOut
                && dp.action_state != PlayerActionState::BoxOut
                && op.z_m <= 0.02
                && dp.z_m <= 0.02
                && self.state.game_phase == GamePhase::LiveBall
            {
                // 3. Off-ball contact adjudication: illegal chucking/holding (defense) vs push-off (offense)
                let rel_spd = libm::hypot(op.vx_m_s - dp.vx_m_s, op.vy_m_s - dp.vy_m_s);
                let sustained_offball = self.state.slot_contact_timer_ds[off_s] >= 3
                    && self.state.slot_contact_timer_ds[def_s] >= 3;
                if rel_spd > 3.20 || (sustained_offball && rel_spd > 2.15) {
                    let has_lgp = dp
                        .lgp_established_tick
                        .is_some_and(|t| self.state.sim_tick.saturating_sub(t) >= 2);
                    let dx = dp.x_m - op.x_m;
                    let dy = dp.y_m - op.y_m;
                    let d_len = libm::hypot(dx, dy).max(0.05);
                    let closing_v =
                        ((op.vx_m_s - dp.vx_m_s) * dx + (op.vy_m_s - dp.vy_m_s) * dy) / d_len;
                    if has_lgp && o_spd > 3.2 && closing_v > 2.0 {
                        let u = sample_u53_checked(
                            self.philox_key,
                            self.state.possession_id,
                            self.state.possession_tick,
                            &mut self.state.rng_sample_counters.0,
                            d_cid,
                            RngPurpose::ContactAndFoulRoll,
                        )?;
                        // 无球进攻人高速强推已建立合法位置的防守人 -> 进攻推人犯规
                        let p_pushoff = (0.005 + (closing_v - 2.0) * 0.0045).clamp(0.005, 0.016);
                        if u < p_pushoff {
                            self.record_defense_possession_outcome(def_idx, off_idx, 0);
                            self.push_event(GameRecordEventPayload::TurnoverCommitted {
                                offender_roster_idx: or_idx,
                                team_side: off_idx as u8,
                                turnover_rule_code: RuleCode::FOUL_CHARGE as u16,
                                stealer_roster_idx: 0xFF,
                                is_live_steal: 0,
                            });
                            self.state.oob_spot_xy = [op.x_m, op.y_m];
                            self.state.oob_is_endline = false;
                            let rid = self.state.next_ruling_id;
                            self.state.next_ruling_id += 1;
                            let call = RuleCallSnapshot {
                                rule_code: RuleCode::FOUL_CHARGE,
                                offending_side: off_side,
                                offender_roster_idx: or_idx,
                                victim_roster_idx: Some(dr_idx),
                                ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                                interruption_spot: InboundSpot::NearestToInterruption,
                                stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                                restart_shot_clock_ds: compute_shot_clock_reset(
                                    if (op.x_m * (-attack_dir)) > 0.0 {
                                        ShotClockScenario::TurnoverOpponentToOwnFrontcourt
                                    } else {
                                        ShotClockScenario::TurnoverOpponentToOwnBackcourt
                                    },
                                    self.state.shot_clock_ds,
                                    self.state.game_clock_ds,
                                    &self.ruleset,
                                ),
                                foul_category: 0,
                                ..RuleCallSnapshot::default()
                            };
                            self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                            return Ok(true);
                        }
                    } else if !has_lgp {
                        let u = sample_u53_checked(
                            self.philox_key,
                            self.state.possession_id,
                            self.state.possession_tick,
                            &mut self.state.rng_sample_counters.0,
                            d_cid,
                            RngPurpose::ContactAndFoulRoll,
                        )?;
                        // 无球防守人未站稳持续拉拽或非法顶撞切入者 -> 无球拉人/阻挡犯规
                        let d_rank = (dr_idx as usize).saturating_sub(def_idx * 15);
                        let def_disc = self.teams[def_idx]
                            .players
                            .get(d_rank)
                            .map_or(70.0, |p| f64::from(p.attributes[AttrIdx::PerimeterDefense]));
                        let fatigue = player_fatigue(&dp, &self.tunables);
                        let p_hold = (0.0012
                            + (rel_spd - 2.15).max(0.0) * 0.0012
                            + (1.0 - def_disc / 99.0) * 0.0018
                            + 0.0012 * fatigue)
                            .clamp(0.0008, 0.0045);
                        if u < p_hold {
                            let restart_sc = compute_shot_clock_reset(
                                if self.state.ball_in_frontcourt {
                                    ShotClockScenario::OffenseFrontcourtNonShotDefFoul
                                } else {
                                    ShotClockScenario::OffenseBackcourtRetain {
                                        is_foul_or_kick: true,
                                    }
                                },
                                self.state.shot_clock_ds,
                                self.state.game_clock_ds,
                                &self.ruleset,
                            );
                            self.state.oob_spot_xy = [op.x_m, op.y_m];
                            self.state.oob_is_endline = false;
                            let rid = self.state.next_ruling_id;
                            self.state.next_ruling_id += 1;
                            let call = RuleCallSnapshot {
                                rule_code: RuleCode::FOUL_AWAY_FROM_PLAY,
                                offending_side: def_side,
                                offender_roster_idx: dr_idx,
                                victim_roster_idx: Some(or_idx),
                                ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                                interruption_spot: InboundSpot::NearestToInterruption,
                                stoppage_sideline_side: CourtSideLine::from_y_m(op.y_m),
                                restart_shot_clock_ds: restart_sc,
                                foul_category: 0,
                                ..RuleCallSnapshot::default()
                            };
                            self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    /// 解析己方防守策略配置的 `HackTarget` 目标进攻槽位（严格只读己方防守计划 与公开球员属性，0-alloc）。
    pub(in crate::engine) fn hack_target_slot(
        &self,
        def_idx: usize,
        opponent_team_id: &str,
    ) -> Option<usize> {
        let adjustment = self
            .active_defense_gameplan(def_idx)?
            .opponent_adjustments
            .iter()
            .find(|adj| {
                adj.opponent_team_id.as_str() == opponent_team_id
                    && adj.adjustment == crate::config_ir::OpponentAdjustmentV2::HackTarget
            })
            .copied()?;
        if adjustment.strength <= 0.0 {
            return None;
        }
        let off_idx = 1 - def_idx;
        let lineup = self.state.team_states[off_idx].active_lineup_slots;
        adjustment
            .target
            .map(usize::from)
            .filter(|&slot| slot < 5 && lineup[slot] != ROSTER_IDX_NONE)
            .or_else(|| {
                (0..5)
                    .filter(|&slot| lineup[slot] != ROSTER_IDX_NONE)
                    .max_by(|&a, &b| {
                        let ra = usize::from(lineup[a]) % 15;
                        let rb = usize::from(lineup[b]) % 15;
                        self.teams[off_idx].players[ra].functional.scores[0]
                            .total_cmp(&self.teams[off_idx].players[rb].functional.scores[0])
                    })
            })
    }

    /// L3 防守故意犯规 / HackTarget 执行链路（0-alloc 常规路径，仅读己方 `team_states[def_idx]`、`defense_plans[def_idx]`、
    /// 当前防守计划与公开物理坐标，交由 L2 `open_pending_ruling` 统一完成 Clear Path / Transition Take /
    /// Away-From-Play / Flagrant 升级裁决）。
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn commit_defensive_intentional_foul(
        &mut self,
        off_side: CommandSide,
        off_idx: usize,
        def_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        (ox, oy): (f64, f64),
    ) -> bool {
        if !self.state.team_states[def_idx].intentional_foul_mode || self.state.possession_tick < 4
        {
            return false;
        }
        let handler_pos = usize::from(owner_slot) % 5;
        let hack_target = self.hack_target_slot(def_idx, self.teams[off_idx].team_id.as_str());
        if !hack_target.is_none_or(|target| target == handler_pos) {
            return false;
        }

        let guard_pos = (0..5).find(|&dp| {
            usize::from(self.state.defense_plans[def_idx].matchups()[dp]) == handler_pos
        });
        let def_r = guard_pos
            .map(|dp| self.state.team_states[def_idx].active_lineup_slots[dp])
            .filter(|&roster| roster != ROSTER_IDX_NONE)
            .unwrap_or_else(|| self.first_active_roster(def_idx));
        if def_r == ROSTER_IDX_NONE {
            return false;
        }

        let def_policy_side = Self::policy_side(def_idx);
        let has_custom_gm = self.decision_router.has_custom_provider(
            def_policy_side,
            crate::decision::DecisionKind::GameManagement,
        );
        if self.decision_router.should_invoke(
            def_policy_side,
            crate::decision::DecisionKind::GameManagement,
        ) {
            let mut gm_ctx = std::collections::BTreeMap::new();
            gm_ctx.insert(
                "situation".to_string(),
                "intentional_foul_window".to_string(),
            );
            let legal = vec![
                crate::decision::LegalAction {
                    id: "commit_intentional_foul".to_string(),
                    label: "Commit Intentional Foul".to_string(),
                    description: "Foul the ball handler immediately to stop the clock.".to_string(),
                    code_score: Some(1.0),
                },
                crate::decision::LegalAction {
                    id: "play_straight_defense".to_string(),
                    label: "Play Straight Defense".to_string(),
                    description: "Defend without fouling and force a tough shot or turnover."
                        .to_string(),
                    code_score: Some(0.2),
                },
            ];
            let mut rng = || 0.5;
            if let Some(chosen) = self.invoke_decision(
                def_idx,
                crate::decision::DecisionKind::GameManagement,
                None,
                "Decide whether to commit an intentional foul or play straight defense.",
                legal,
                gm_ctx,
                &mut rng,
            ) {
                if has_custom_gm && chosen == "play_straight_defense" {
                    return false;
                }
            }
        }

        let def_side = off_side.opponent();
        let mut victim_r = owner_r;
        let mut offender_r = def_r;
        let observation = self.team_policy_observation(def_idx);
        let policy = self
            .policies
            .at::<crate::execution_hooks::SelectFoulActors>(observation.side);
        let mut choices = [crate::execution_hooks::FoulActors {
            defender: def_r,
            opponent: owner_r,
        }; 26];
        let mut choice_count = usize::from(def_r != ROSTER_IDX_NONE);

        if hack_target.is_none() {
            let guard_dist = libm::hypot(
                self.state.players[usize::from(def_r)].x_m - ox,
                self.state.players[usize::from(def_r)].y_m - oy,
            );
            let mut nearest: Option<(f64, u8, u8)> = None;
            for o_pos in 0..5 {
                let o_r = self.state.team_states[off_idx].active_lineup_slots[o_pos];
                if o_r == ROSTER_IDX_NONE || o_r == owner_r {
                    continue;
                }
                for d_pos in 0..5 {
                    let d_r = self.state.team_states[def_idx].active_lineup_slots[d_pos];
                    if d_r == ROSTER_IDX_NONE || d_r == def_r {
                        continue;
                    }
                    let op = &self.state.players[usize::from(o_r)];
                    let dp = &self.state.players[usize::from(d_r)];
                    let d = libm::hypot(op.x_m - dp.x_m, op.y_m - dp.y_m);
                    if d <= 1.1 {
                        if nearest.is_none_or(|n| d < n.0) {
                            nearest = Some((d, o_r, d_r));
                        }
                        if guard_dist > 3.0 && choice_count < choices.len() {
                            choices[choice_count] = crate::execution_hooks::FoulActors {
                                defender: d_r,
                                opponent: o_r,
                            };
                            choice_count += 1;
                        }
                    }
                }
            }
            if let Some((_, o_r, d_r)) = nearest {
                if guard_dist > 3.0 {
                    victim_r = o_r;
                    offender_r = d_r;
                }
            }
        }

        let legacy = crate::execution_hooks::FoulActors {
            defender: offender_r,
            opponent: victim_r,
        };
        let choices = &choices[..choice_count];
        let proposed = crate::execution_hooks::decide_without_rng(
            policy,
            &observation,
            choices,
            &legacy,
            |default| Some(*default),
            |choice| {
                choices.contains(choice)
                    || (choice.defender == offender_r && choice.opponent == victim_r)
            },
        );
        if let Some(actors) =
            self.accept_policy::<crate::execution_hooks::SelectFoulActors>(def_idx, proposed)
        {
            let away_from_play = actors.opponent != owner_r
                && self.state.quarter >= 4
                && self.state.game_clock_ds <= 1200;
            let rule_code = if away_from_play {
                crate::enums::RuleCode::FOUL_AWAY_FROM_PLAY
            } else {
                crate::enums::RuleCode::FOUL_REACH_COMMON
            };
            let ft_count = u8::from(away_from_play);
            let rid = self.state.next_ruling_id;
            self.state.next_ruling_id += 1;
            let call = crate::state::RuleCallSnapshot {
                rule_code,
                offending_side: def_side,
                offender_roster_idx: actors.defender,
                victim_roster_idx: Some(actors.opponent),
                ft_count,
                ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                interruption_spot: crate::enums::InboundSpot::NearestToInterruption,
                stoppage_sideline_side: crate::enums::CourtSideLine::from_y_m(oy),
                restart_shot_clock_ds: crate::rules::compute_shot_clock_reset(
                    crate::rules::ShotClockScenario::OffenseFrontcourtNonShotDefFoul,
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                ),
                foul_category: 0,
                ..crate::state::RuleCallSnapshot::default()
            };
            self.open_pending_ruling(rid, self.state.sim_tick, call, false);
            return true;
        }
        false
    }
}
